//! 本地域名条件转发：把 `.lan`、`home.arpa`、私有反向 PTR 等查询交给本机 dnsmasq，
//! 普通公网域名仍然走国内/国外分组的上游。
//!
//! 用于 OpenWrt “Home 直接监听局域网 53，dnsmasq 只负责 DHCP 与本地域名”的模式。
//! 本地转发不写入 DNS 缓存，也不参与 prefetch；缓存命中快路径只多做一次轻量的后缀判断。

use std::collections::HashSet;
use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use hickory_server::proto::op::{Message, MessageType, OpCode};
use hickory_server::proto::rr::Name;
use hickory_server::proto::rr::rdata::opt::EdnsCode;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};

use crate::config::LocalForwardConfig;
use crate::tunnel::TUNNEL_EDNS_CODE;

#[derive(Debug, Clone)]
pub struct LocalForward {
    enabled: bool,
    address: SocketAddr,
    zones: HashSet<String>,
    zone_names: Vec<Name>,
    timeout: Duration,
}

impl Default for LocalForward {
    fn default() -> Self {
        Self {
            enabled: false,
            address: "127.0.0.1:53".parse().expect("valid default local forward address"),
            zones: HashSet::new(),
            zone_names: Vec::new(),
            timeout: Duration::from_millis(1500),
        }
    }
}

impl LocalForward {
    pub fn from_config(cfg: &LocalForwardConfig) -> Result<Self> {
        cfg.validate()?;
        let address: SocketAddr = cfg
            .address
            .trim()
            .parse()
            .with_context(|| format!("local_forward.address 不合法: {}", cfg.address))?;
        let mut zones = HashSet::new();
        let mut zone_names = Vec::new();
        for zone in &cfg.zones {
            let normalized = zone
                .trim()
                .trim_start_matches("*.")
                .trim_end_matches('.')
                .to_ascii_lowercase();
            if !normalized.is_empty() {
                zones.insert(normalized.clone());
                if let Ok(name) = Name::from_ascii(format!("{normalized}.")) {
                    zone_names.push(name);
                }
            }
        }
        Ok(Self {
            enabled: cfg.enabled && !zones.is_empty(),
            address,
            zones,
            zone_names,
            timeout: Duration::from_millis(cfg.timeout_ms),
        })
    }

    pub fn is_active(&self) -> bool {
        self.enabled
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// 判断域名是否命中本地转发后缀（按 DNS 标签边界匹配，`evil-lan` 不会匹配 `lan`）。
    pub fn matches(&self, qname: &str) -> bool {
        if !self.enabled {
            return false;
        }
        let name = qname.trim().trim_end_matches('.').to_ascii_lowercase();
        if name.is_empty() {
            return false;
        }
        if self.zones.contains(&name) {
            return true;
        }
        for (idx, _) in name.match_indices('.') {
            let suffix = &name[idx + 1..];
            if self.zones.contains(suffix) {
                return true;
            }
        }
        false
    }

    /// 用 hickory Name 直接匹配后缀（不分配字符串，供热路径使用）。
    pub fn matches_name(&self, qname: &Name) -> bool {
        if !self.enabled {
            return false;
        }
        self.zone_names.iter().any(|zone| zone.zone_of(qname))
    }

    pub async fn query(&self, request: &Message) -> Result<Message> {
        if !self.enabled {
            bail!("本地转发未启用");
        }
        let query = build_local_query(request);
        let bytes = query.to_vec().context("编码本地转发 DNS 查询失败")?;
        let response = self.exchange_udp(&bytes).await?;
        validate_local_response(&query, &response)?;
        Ok(response)
    }

    async fn exchange_udp(&self, bytes: &[u8]) -> Result<Message> {
        let bind_addr = if self.address.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        };
        let exchange = async {
            let socket = UdpSocket::bind(bind_addr)
                .await
                .context("创建本地转发 UDP socket 失败")?;
            socket
                .connect(self.address)
                .await
                .context("连接本地 dnsmasq 失败")?;
            socket
                .send(bytes)
                .await
                .context("发送本地 DNS 查询失败")?;
            let mut buf = vec![0u8; 4096];
            let n = socket
                .recv(&mut buf)
                .await
                .context("接收本地 DNS 响应失败")?;
            buf.truncate(n);
            let response = Message::from_vec(&buf).context("解析本地 DNS UDP 响应失败")?;
            if response.metadata.truncation {
                return self.exchange_tcp(bytes).await;
            }
            Ok(response)
        };
        tokio::time::timeout(self.timeout, exchange)
            .await
            .map_err(|_| anyhow!("本地 DNS 转发超时"))?
    }

    async fn exchange_tcp(&self, bytes: &[u8]) -> Result<Message> {
        let len = u16::try_from(bytes.len()).context("本地 TCP DNS 查询报文过长")?;
        tokio::time::timeout(self.timeout, async {
            let mut stream = TcpStream::connect(self.address)
                .await
                .context("连接本地 dnsmasq TCP 失败")?;
            stream.set_nodelay(true).ok();
            stream
                .write_all(&len.to_be_bytes())
                .await
                .context("发送本地 TCP DNS 长度失败")?;
            stream
                .write_all(bytes)
                .await
                .context("发送本地 TCP DNS 查询失败")?;
            let mut len_buf = [0u8; 2];
            stream
                .read_exact(&mut len_buf)
                .await
                .context("读取本地 TCP DNS 响应长度失败")?;
            let resp_len = usize::from(u16::from_be_bytes(len_buf));
            if resp_len < 12 {
                bail!("本地 TCP DNS 响应过短");
            }
            let mut buf = vec![0u8; resp_len];
            stream
                .read_exact(&mut buf)
                .await
                .context("读取本地 TCP DNS 响应失败")?;
            Message::from_vec(&buf).context("解析本地 DNS TCP 响应失败")
        })
        .await
        .map_err(|_| anyhow!("本地 TCP DNS 转发超时"))?
    }
}

fn build_local_query(request: &Message) -> Message {
    let mut query = request.clone();
    query.metadata.id = rand::random::<u16>();
    query.metadata.message_type = MessageType::Query;
    query.metadata.op_code = OpCode::Query;
    query.metadata.recursion_desired = true;
    query.metadata.recursion_available = false;
    query.metadata.authoritative = false;
    query.metadata.truncation = false;
    query.metadata.authentic_data = false;
    query.signature = None;
    query.answers.clear();
    query.authorities.clear();
    query.additionals.clear();

    let mut edns = query.edns.take().unwrap_or_default();
    edns.set_version(0);
    edns.set_max_payload(1232);
    edns.options_mut().remove(EdnsCode::Subnet);
    edns.options_mut()
        .remove(EdnsCode::Unknown(TUNNEL_EDNS_CODE));
    query.edns = Some(edns);
    query
}

fn validate_local_response(query: &Message, response: &Message) -> Result<()> {
    if response.metadata.message_type != MessageType::Response {
        bail!("本地 DNS 响应类型不是 Response");
    }
    if response.metadata.id != query.metadata.id {
        bail!("本地 DNS 响应 ID 不匹配");
    }
    let q = query.queries.first().context("本地查询缺少 Question 区")?;
    let rq = response
        .queries
        .first()
        .context("本地响应缺少 Question 区")?;
    if response.queries.len() != 1
        || rq.name() != q.name()
        || rq.query_type() != q.query_type()
        || rq.query_class() != q.query_class()
    {
        bail!("本地 DNS 响应 Question 与查询不匹配");
    }
    if response.metadata.truncation {
        bail!("本地 DNS 响应仍被截断");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_server::proto::op::Query;
    use hickory_server::proto::rr::rdata::A;
    use hickory_server::proto::rr::{Name, RData, Record, RecordType};
    use std::str::FromStr;

    fn test_forward(address: SocketAddr, zones: &[&str]) -> LocalForward {
        LocalForward::from_config(&LocalForwardConfig {
            enabled: true,
            address: address.to_string(),
            zones: zones.iter().map(|z| z.to_string()).collect(),
            timeout_ms: 500,
        })
        .unwrap()
    }

    fn test_query(name: &str) -> Message {
        let mut msg = Message::new(1234, MessageType::Query, OpCode::Query);
        msg.metadata.recursion_desired = true;
        msg.add_query(Query::query(
            Name::from_str(&format!("{name}.")).unwrap(),
            RecordType::A,
        ));
        msg
    }

    fn answer_for(query: &Message) -> Message {
        let mut response = query.clone();
        response.metadata.message_type = MessageType::Response;
        response.metadata.response_code = hickory_server::proto::op::ResponseCode::NoError;
        response.answers.clear();
        let q = query.queries.first().unwrap();
        response.add_answer(Record::from_rdata(
            q.name().clone(),
            60,
            RData::A(A::new(192, 168, 1, 10)),
        ));
        response
    }

    #[test]
    fn suffix_matching_respects_label_boundary() {
        let forward = test_forward("127.0.0.1:53".parse().unwrap(), &["lan", "home.arpa"]);
        assert!(forward.matches("host.lan."));
        assert!(forward.matches("a.b.home.arpa"));
        assert!(forward.matches("LAN"));
        assert!(!forward.matches("host.evil-lan"));
        assert!(!forward.matches("example.com"));
        let disabled = LocalForward::default();
        assert!(!disabled.matches("host.lan"));
    }

    #[tokio::test]
    async fn forwards_udp_query_and_handles_truncated_tcp_fallback() {
        // 1) UDP 正常返回
        let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let udp_addr = udp.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 2048];
            let (n, peer) = udp.recv_from(&mut buf).await.unwrap();
            let q = Message::from_vec(&buf[..n]).unwrap();
            let resp = answer_for(&q);
            let bytes = resp.to_vec().unwrap();
            udp.send_to(&bytes, peer).await.unwrap();
        });
        let forward = test_forward(udp_addr, &["lan"]);
        let query = test_query("nas.lan");
        let resp = forward.query(&query).await.unwrap();
        assert_eq!(resp.answers.len(), 1);

        // 2) UDP 返回 TC，自动切到同端口 TCP 重试
        let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = udp.local_addr().unwrap();
        let tcp_listener = tokio::net::TcpListener::bind(addr).await.unwrap();
        let tcp_used = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let tcp_used_bg = tcp_used.clone();
        let udp_task = tokio::spawn(async move {
            let mut buf = vec![0u8; 2048];
            let (n, peer) = udp.recv_from(&mut buf).await.unwrap();
            let q = Message::from_vec(&buf[..n]).unwrap();
            let mut resp = q.clone();
            resp.metadata.message_type = MessageType::Response;
            resp.metadata.truncation = true;
            let bytes = resp.to_vec().unwrap();
            udp.send_to(&bytes, peer).await.unwrap();
        });
        let tcp_task = tokio::spawn(async move {
            let (mut stream, _) = tcp_listener.accept().await.unwrap();
            tcp_used_bg.store(true, std::sync::atomic::Ordering::SeqCst);
            let mut len_buf = [0u8; 2];
            stream.read_exact(&mut len_buf).await.unwrap();
            let n = usize::from(u16::from_be_bytes(len_buf));
            let mut buf = vec![0u8; n];
            stream.read_exact(&mut buf).await.unwrap();
            let q = Message::from_vec(&buf).unwrap();
            let resp = answer_for(&q);
            let bytes = resp.to_vec().unwrap();
            stream
                .write_all(&(bytes.len() as u16).to_be_bytes())
                .await
                .unwrap();
            stream.write_all(&bytes).await.unwrap();
        });
        let tcp_fallback = test_forward(addr, &["lan"]);
        let resp = tcp_fallback.query(&query).await.unwrap();
        assert_eq!(resp.answers.len(), 1);
        assert!(tcp_used.load(std::sync::atomic::Ordering::SeqCst));
        udp_task.await.unwrap();
        tcp_task.await.unwrap();
    }
}
