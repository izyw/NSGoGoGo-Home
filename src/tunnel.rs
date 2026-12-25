use std::collections::{HashMap, HashSet};
use std::fs;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use bytes::{Buf, Bytes};
use hickory_server::proto::op::{Edns, Message, MessageType, OpCode, Query};
use hickory_server::proto::rr::rdata::opt::{ClientSubnet, EdnsCode, EdnsOption};
use hickory_server::proto::rr::{Name, RecordType};
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use serde::Serialize;
use tokio::sync::Mutex as TokioMutex;

use crate::config::{TunnelConfig, TunnelTransport};
use crate::ecs::EcsSettings;
use crate::quic::QuicTransport;
use crate::tunnel_quic::{
    TUNNEL_FRAME_ALPN, encode_request_frame, parse_response_body, read_frame_body,
};
use crate::upstream::validate_response;

/// 私有 EDNS option，仅在 NSGoGoGo→NSGoGoGo 的对等 DoH 隧道中使用。
/// 转发给真实上游之前会被 `Upstream::prepare_query_with_policy` 移除。
pub const TUNNEL_EDNS_CODE: u16 = 65001;
pub const TUNNEL_HTTP_PATH: &str = "/peer-dns-query";
const MAX_EDNS_PAYLOAD: u16 = 1232;
/// v2 隧道请求格式：`NSGG-TUNNEL-V2\0group\0node\0timestamp\0nonce\0token`。
/// 时间戳窗口 + 一次性 nonce 防重放；token 仍只出现在加密的 TLS 隧道内。
const TUNNEL_PAYLOAD_MAGIC: &[u8] = b"NSGG-TUNNEL-V2";
const TUNNEL_TIMESTAMP_SKEW_SECS: u64 = 300;
const TUNNEL_REPLAY_CACHE_MAX: usize = 8192;

/// 单次隧道 DNS 查询的总预算（与旧版 HTTP/2 总超时一致）。
const TUNNEL_TOTAL_TIMEOUT: Duration = Duration::from_secs(5);
/// 专用 QUIC 二进制帧在 auto 模式下的单次尝试预算。
const FRAME_AUTO_ATTEMPT_TIMEOUT: Duration = Duration::from_millis(2000);
/// 二进制帧 QUIC 建连（含 Retry 地址验证）子预算。
const FRAME_CONNECT_TIMEOUT: Duration = Duration::from_millis(1500);
/// H3 在 auto 模式下单次尝试预算：必须先快速失败再回退 H2/H3，不能把 5 秒全耗在 QUIC 上。
const H3_AUTO_ATTEMPT_TIMEOUT: Duration = Duration::from_millis(1800);
/// QUIC 建连（含地址验证/重试）子预算；跨境 RTT 高但不应拖满整个查询超时。
const H3_CONNECT_TIMEOUT: Duration = Duration::from_millis(1800);
/// H3 失败后的冷却时间：指数退避，避免对端未开放 UDP 时每个查询都等一次 H3 超时。
const H3_RETRY_BASE_MS: u64 = 15_000;
const H3_RETRY_MAX_MS: u64 = 300_000;

type H3SendRequest = h3::client::SendRequest<h3_quinn::OpenStreams, Bytes>;

struct FrameSession {
    id: u64,
    conn: quinn::Connection,
}

/// 入口节点持有的专用 QUIC 二进制帧隧道状态（ALPN nsgg-tunnel/1）。
struct TunnelFrame {
    transport: QuicTransport,
    session: TokioMutex<Option<FrameSession>>,
    next_id: AtomicU64,
    cooldown_until_ms: AtomicU64,
    consecutive_failures: AtomicU32,
}

struct H3Session {
    id: u64,
    send: H3SendRequest,
}

/// 入口节点持有的 HTTP/3（QUIC）隧道客户端状态。
/// 一条 QUIC 连接通过多路复用承载并发 DNS 流；失败后按冷却时间自动探测重建。
struct TunnelH3 {
    transport: QuicTransport,
    url: String,
    session: TokioMutex<Option<H3Session>>,
    next_id: AtomicU64,
    cooldown_until_ms: AtomicU64,
    consecutive_failures: AtomicU32,
}

/// 隧道运行状态（供健康接口/终端面板展示）。
#[derive(Debug, Default)]
pub struct TunnelStatus {
    last_success_unix: AtomicU64,
    last_failure_unix: AtomicU64,
    successes: AtomicU64,
    failures: AtomicU64,
    /// 实际完成转发的专用 QUIC 帧、H3、H2 查询数（含预热）。
    frame_successes: AtomicU64,
    frame_failures: AtomicU64,
    h3_successes: AtomicU64,
    h2_successes: AtomicU64,
    h3_failures: AtomicU64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TunnelStatusSnapshot {
    pub last_success_unix: u64,
    pub last_failure_unix: u64,
    pub successes: u64,
    pub failures: u64,
    pub frame_successes: u64,
    pub frame_failures: u64,
    pub h3_successes: u64,
    pub h2_successes: u64,
    pub h3_failures: u64,
}

impl TunnelStatus {
    fn record_success(&self) {
        self.successes.fetch_add(1, Ordering::Relaxed);
        self.last_success_unix.store(unix_now(), Ordering::Relaxed);
    }

    fn record_failure(&self) {
        self.failures.fetch_add(1, Ordering::Relaxed);
        self.last_failure_unix.store(unix_now(), Ordering::Relaxed);
    }

    fn record_frame_success(&self) {
        self.frame_successes.fetch_add(1, Ordering::Relaxed);
    }

    fn record_frame_failure(&self) {
        self.frame_failures.fetch_add(1, Ordering::Relaxed);
    }

    fn record_h3_success(&self) {
        self.h3_successes.fetch_add(1, Ordering::Relaxed);
    }

    fn record_h2_success(&self) {
        self.h2_successes.fetch_add(1, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> TunnelStatusSnapshot {
        TunnelStatusSnapshot {
            last_success_unix: self.last_success_unix.load(Ordering::Relaxed),
            last_failure_unix: self.last_failure_unix.load(Ordering::Relaxed),
            successes: self.successes.load(Ordering::Relaxed),
            failures: self.failures.load(Ordering::Relaxed),
            frame_successes: self.frame_successes.load(Ordering::Relaxed),
            frame_failures: self.frame_failures.load(Ordering::Relaxed),
            h3_successes: self.h3_successes.load(Ordering::Relaxed),
            h2_successes: self.h2_successes.load(Ordering::Relaxed),
            h3_failures: self.h3_failures.load(Ordering::Relaxed),
        }
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// 同一二进制内的可选对等隧道。
/// 入口节点用 `forward_groups` 指定要交给对端解析的组；
/// 出口节点用 `accept_groups` 指定允许代理解析的组。
pub struct Tunnel {
    node_id: String,
    peer_id: String,
    forward_groups: HashSet<String>,
    accept_groups: HashSet<String>,
    token: String,
    peer_url: Option<reqwest::Url>,
    client: Option<reqwest::Client>,
    frame: Option<TunnelFrame>,
    h3: Option<TunnelH3>,
    transport: TunnelTransport,
    ecs: EcsSettings,
    status: Arc<TunnelStatus>,
    /// 已接受的非重放 nonce -> 过期时间（unix 秒）；仅内存、进程内有效。
    seen_nonces: Mutex<HashMap<String, u64>>,
}

impl Tunnel {
    pub fn from_config(
        cfg: &TunnelConfig,
        ecs: EcsSettings,
        status: Arc<TunnelStatus>,
    ) -> Result<Option<Self>> {
        if !cfg.enabled {
            return Ok(None);
        }
        if cfg.node_id.trim().is_empty() {
            bail!("tunnel.node_id 不能为空");
        }
        let token = crate::secure::read_secret_trimmed(&cfg.key_file, "tunnel.key_file")
            .with_context(|| format!("读取 tunnel.key_file 失败: {}", cfg.key_file.display()))?;
        if token.len() < 16 {
            bail!("tunnel.key_file 内容太短（至少 16 个字符），请重新生成配对密钥");
        }

        let peer_socket = cfg
            .peer_addr
            .as_deref()
            .map(|addr_text| {
                addr_text
                    .parse::<SocketAddr>()
                    .with_context(|| format!("tunnel.peer_addr 不合法: {addr_text}"))
            })
            .transpose()?;
        let (peer_url, client) = if let Some(addr) = peer_socket {
            let path = TUNNEL_HTTP_PATH.trim_start_matches('/');
            let url = reqwest::Url::parse(&format!("https://{addr}/{path}"))
                .with_context(|| format!("构造对端 URL 失败: {addr}"))?;
            let keepalive = Duration::from_secs(25);
            let mut builder = reqwest::Client::builder()
                .https_only(true)
                .timeout(TUNNEL_TOTAL_TIMEOUT)
                .connect_timeout(Duration::from_secs(3))
                .redirect(reqwest::redirect::Policy::none())
                .tcp_nodelay(true)
                .tcp_keepalive(keepalive)
                .pool_idle_timeout(Duration::from_secs(1800))
                .http2_keep_alive_interval(keepalive)
                .http2_keep_alive_timeout(Duration::from_secs(10))
                .http2_keep_alive_while_idle(true);
            if let Some(ca_path) = &cfg.ca_cert_path {
                let pem = fs::read(ca_path).with_context(|| {
                    format!("读取 tunnel.ca_cert_path 失败: {}", ca_path.display())
                })?;
                let cert = reqwest::Certificate::from_pem(&pem).with_context(|| {
                    format!("解析 tunnel.ca_cert_path 失败: {}", ca_path.display())
                })?;
                builder = builder.add_root_certificate(cert);
            }
            let client = builder.build().context("创建隧道 HTTP 客户端失败")?;
            (Some(url), Some(client))
        } else {
            (None, None)
        };

        // 专用 QUIC 二进制帧客户端：auto / frame 模式且本节点要转发时初始化。
        let frame = if let Some(addr) = peer_socket
            && matches!(
                cfg.transport,
                TunnelTransport::Auto | TunnelTransport::Frame
            )
            && !cfg.forward_groups.is_empty()
        {
            let host = addr.ip().to_string();
            let transport = QuicTransport::new_with_ca(
                addr,
                &host,
                TUNNEL_FRAME_ALPN,
                TUNNEL_TOTAL_TIMEOUT,
                cfg.ca_cert_path.as_deref(),
            )
            .with_context(|| format!("初始化隧道 QUIC 二进制帧客户端失败（对端 {addr}）"))?;
            Some(TunnelFrame {
                transport,
                session: TokioMutex::new(None),
                next_id: AtomicU64::new(1),
                cooldown_until_ms: AtomicU64::new(0),
                consecutive_failures: AtomicU32::new(0),
            })
        } else {
            None
        };

        // H3（QUIC/HTTP3）客户端：auto（兼容旧出口）/ h3 模式且要转发时初始化。
        let h3 = if let Some(addr) = peer_socket
            && matches!(cfg.transport, TunnelTransport::Auto | TunnelTransport::H3)
            && !cfg.forward_groups.is_empty()
        {
            let host = addr.ip().to_string();
            let transport = QuicTransport::new_with_ca(
                addr,
                &host,
                b"h3",
                TUNNEL_TOTAL_TIMEOUT,
                cfg.ca_cert_path.as_deref(),
            )
            .with_context(|| format!("初始化隧道 QUIC/HTTP3 客户端失败（对端 {addr}）"))?;
            let path = TUNNEL_HTTP_PATH.trim_start_matches('/');
            Some(TunnelH3 {
                transport,
                url: format!("https://{addr}/{path}"),
                session: TokioMutex::new(None),
                next_id: AtomicU64::new(1),
                cooldown_until_ms: AtomicU64::new(0),
                consecutive_failures: AtomicU32::new(0),
            })
        } else {
            None
        };

        if !cfg.forward_groups.is_empty() && (peer_url.is_none() || client.is_none()) {
            bail!("tunnel.forward_groups 非空时必须配置 tunnel.peer_addr");
        }
        if cfg.transport == TunnelTransport::Frame
            && !cfg.forward_groups.is_empty()
            && frame.is_none()
        {
            bail!("tunnel.transport = \"frame\" 但 QUIC 二进制帧客户端未初始化");
        }
        if cfg.transport == TunnelTransport::H3 && !cfg.forward_groups.is_empty() && h3.is_none() {
            bail!("tunnel.transport = \"h3\" 但 HTTP/3 客户端未初始化");
        }

        Ok(Some(Self {
            node_id: cfg.node_id.trim().to_string(),
            peer_id: cfg.peer_id.trim().to_string(),
            forward_groups: cfg.forward_groups.iter().cloned().collect(),
            accept_groups: cfg.accept_groups.iter().cloned().collect(),
            token,
            peer_url,
            client,
            frame,
            h3,
            transport: cfg.transport,
            ecs,
            status,
            seen_nonces: Mutex::new(HashMap::new()),
        }))
    }

    pub fn forwards_group(&self, group: &str) -> bool {
        self.forward_groups.contains(group)
    }

    /// 启动时对所有转发组做连接预热；失败按 2s/5s/10s 退避重试。
    /// 预热查询不带业务 ECS，避免污染对端业务解析/缓存。
    pub async fn prewarm(&self) {
        let mut groups: Vec<String> = self.forward_groups.iter().cloned().collect();
        groups.sort();
        for group in groups {
            let Ok(name) = Name::from_ascii("example.com.") else {
                return;
            };
            for attempt in 0..4 {
                let mut query = Message::new(0, MessageType::Query, OpCode::Query);
                query.add_query(Query::query(name.clone(), RecordType::A));
                query.metadata.recursion_desired = true;
                query.edns = Some(Edns::new());
                let src = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
                let result = self.query_inner(&group, &query, src, false).await;
                self.record_result(&result);
                if result.is_ok() {
                    // auto 模式预热 H3 后，顺手建立 H2/TCP 备用连接，H3 抖动时回退无需再握手。
                    if self.transport == TunnelTransport::Auto
                        && self.client.is_some()
                        && let Err(err) = self
                            .query_h2(&group, &query, src, false, TUNNEL_TOTAL_TIMEOUT)
                            .await
                    {
                        tracing::debug!(group = %group, %err, "tunnel H2 fallback prewarm failed");
                    }
                    break;
                }
                if let Err(err) = result {
                    tracing::debug!(group = %group, attempt, %err, "tunnel prewarm attempt failed");
                }
                let delays = [2u64, 5, 10];
                if let Some(delay) = delays.get(attempt) {
                    tokio::time::sleep(Duration::from_secs(*delay)).await;
                }
            }
        }
    }

    fn record_result(&self, result: &Result<Message>) {
        match result {
            Ok(_) => self.status.record_success(),
            Err(_) => self.status.record_failure(),
        }
    }

    fn build_payload(&self, group: &str, nonce: &str) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.extend_from_slice(TUNNEL_PAYLOAD_MAGIC);
        payload.push(0);
        payload.extend_from_slice(group.as_bytes());
        payload.push(0);
        payload.extend_from_slice(self.node_id.as_bytes());
        payload.push(0);
        payload.extend_from_slice(unix_now().to_string().as_bytes());
        payload.push(0);
        payload.extend_from_slice(nonce.as_bytes());
        payload.push(0);
        payload.extend_from_slice(self.token.as_bytes());
        payload
    }

    /// 解析并鉴权对端请求。返回 None 表示不是隧道请求（走普通客户端流程）。
    /// 带隧道 option 但 token/组/时间戳/nonce 非法时返回 Some(Err(...))，必须拒绝，不能落入普通 ACL。
    pub fn check_peer_request(&self, message: &Message) -> Option<Result<String, String>> {
        let edns = message.edns.as_ref()?;
        let option = edns.options().get(EdnsCode::Unknown(TUNNEL_EDNS_CODE))?;
        let EdnsOption::Unknown(_, payload) = option else {
            return None;
        };
        let mut parts = payload.splitn(6, |b| *b == 0);
        let magic = match parts.next() {
            Some(magic) if magic == TUNNEL_PAYLOAD_MAGIC => magic,
            Some(_) => {
                return Some(Err(
                    "隧道请求版本过旧或格式错误：请升级两端 NSGoGoGo 后重新配对".to_string(),
                ));
            }
            None => return Some(Err("隧道请求格式错误：缺少魔数".to_string())),
        };
        let _ = magic;
        let group = match parts.next().and_then(|p| std::str::from_utf8(p).ok()) {
            Some(group) if !group.is_empty() => group.to_string(),
            _ => return Some(Err("隧道请求格式错误：缺少分组".to_string())),
        };
        let sender = match parts.next().and_then(|p| std::str::from_utf8(p).ok()) {
            Some(sender) => sender,
            None => return Some(Err("隧道请求格式错误：缺少节点标识".to_string())),
        };
        let timestamp_text = match parts.next().and_then(|p| std::str::from_utf8(p).ok()) {
            Some(value) if !value.is_empty() => value,
            _ => return Some(Err("隧道请求格式错误：缺少时间戳".to_string())),
        };
        let timestamp: u64 = match timestamp_text.parse() {
            Ok(value) => value,
            Err(_) => return Some(Err("隧道请求时间戳不合法".to_string())),
        };
        let nonce = match parts.next().and_then(|p| std::str::from_utf8(p).ok()) {
            Some(value)
                if (16..=64).contains(&value.len())
                    && value.bytes().all(|b| b.is_ascii_hexdigit()) =>
            {
                value.to_string()
            }
            _ => return Some(Err("隧道请求格式错误：缺少有效 nonce".to_string())),
        };
        let token = match parts.next() {
            Some(token) => token,
            None => return Some(Err("隧道请求格式错误：缺少认证信息".to_string())),
        };
        match self.check_peer_auth(&group, sender, timestamp, &nonce, token) {
            Ok(()) => Some(Ok(group)),
            Err(reason) => Some(Err(reason)),
        }
    }

    /// 二进制帧协议与 EDNS 隧道共用的鉴权：Token 常量时间比较、节点 ID、时间窗、nonce 重放、允许分组。
    pub(crate) fn check_peer_auth(
        &self,
        group: &str,
        sender: &str,
        timestamp: u64,
        nonce: &str,
        token: &[u8],
    ) -> Result<(), String> {
        if !constant_time_eq(token, self.token.as_bytes()) {
            return Err("隧道认证失败".to_string());
        }
        if !self.peer_id.is_empty() && sender != self.peer_id {
            return Err(format!(
                "隧道节点标识不匹配：期望 {}，收到 {sender}",
                self.peer_id
            ));
        }
        let now = unix_now();
        if now.abs_diff(timestamp) > TUNNEL_TIMESTAMP_SKEW_SECS {
            return Err("隧道请求时间戳超出允许窗口（可能过期或被重放）".to_string());
        }
        {
            let mut seen = self
                .seen_nonces
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            seen.retain(|_, expires| *expires > now);
            if seen.contains_key(nonce) {
                return Err("隧道请求重放（nonce 已使用）".to_string());
            }
            if seen.len() >= TUNNEL_REPLAY_CACHE_MAX {
                // 极端情况下清掉已过期/全部旧 nonce，避免无界增长；下次请求重新开始记录。
                seen.clear();
            }
            seen.insert(
                nonce.to_string(),
                now.saturating_add(TUNNEL_TIMESTAMP_SKEW_SECS),
            );
        }
        if !self.accept_groups.contains(group) {
            return Err(format!("隧道未允许转发该分组: {group}"));
        }
        Ok(())
    }

    fn prepare_tunnel_query(
        &self,
        group: &str,
        original: &Message,
        src: IpAddr,
        include_ecs: bool,
    ) -> Message {
        let mut query = original.clone();
        query.metadata.id = rand::random::<u16>();
        query.metadata.message_type = hickory_server::proto::op::MessageType::Query;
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
        edns.set_max_payload(MAX_EDNS_PAYLOAD);
        edns.options_mut()
            .remove(EdnsCode::Unknown(TUNNEL_EDNS_CODE));
        edns.options_mut().remove(EdnsCode::Subnet);
        if include_ecs && let Some((address, prefix)) = self.ecs.for_client(src) {
            edns.options_mut()
                .insert(EdnsOption::Subnet(ClientSubnet::new(address, prefix, 0)));
        }
        let nonce = format!(
            "{:016x}{:016x}",
            rand::random::<u64>(),
            rand::random::<u64>()
        );
        edns.options_mut().insert(EdnsOption::Unknown(
            TUNNEL_EDNS_CODE,
            self.build_payload(group, &nonce),
        ));
        query.edns = Some(edns);
        query
    }

    pub async fn query(&self, group: &str, original: &Message, src: IpAddr) -> Result<Message> {
        let result = self.query_inner(group, original, src, true).await;
        self.record_result(&result);
        result
    }

    fn frame_ready(&self) -> bool {
        self.frame
            .as_ref()
            .is_some_and(|f| unix_now_ms() >= f.cooldown_until_ms.load(Ordering::Relaxed))
    }

    fn note_frame_success(&self) {
        if let Some(frame) = self.frame.as_ref() {
            frame.consecutive_failures.store(0, Ordering::Relaxed);
            frame.cooldown_until_ms.store(0, Ordering::Relaxed);
        }
    }

    fn note_frame_failure(&self) {
        let Some(frame) = self.frame.as_ref() else {
            return;
        };
        let failures = frame
            .consecutive_failures
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        self.status.record_frame_failure();
        let shift = failures.saturating_sub(1).min(5);
        let delay_ms = H3_RETRY_BASE_MS
            .saturating_mul(1u64 << shift)
            .min(H3_RETRY_MAX_MS);
        frame
            .cooldown_until_ms
            .store(unix_now_ms().saturating_add(delay_ms), Ordering::Relaxed);
    }

    async fn invalidate_frame_session(&self, id: u64) {
        if let Some(frame) = self.frame.as_ref() {
            let mut guard = frame.session.lock().await;
            if guard.as_ref().is_some_and(|session| session.id == id) {
                *guard = None;
            }
        }
    }

    async fn ensure_frame_session(&self, deadline: Instant) -> Result<(u64, quinn::Connection)> {
        let frame = self
            .frame
            .as_ref()
            .ok_or_else(|| anyhow!("隧道 QUIC 二进制帧客户端未初始化"))?;
        let mut guard = frame.session.lock().await;
        if let Some(session) = guard.as_ref() {
            if session.conn.close_reason().is_none() {
                return Ok((session.id, session.conn.clone()));
            }
            *guard = None;
        }
        if self.transport == TunnelTransport::Auto
            && unix_now_ms() < frame.cooldown_until_ms.load(Ordering::Relaxed)
        {
            bail!("隧道二进制帧处于失败冷却期");
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            bail!("隧道二进制帧建连前超时");
        }
        let connect_budget = remaining.min(FRAME_CONNECT_TIMEOUT);
        let conn = frame
            .transport
            .connect(connect_budget)
            .await
            .context("隧道二进制帧 QUIC 连接失败")?;
        let id = frame.next_id.fetch_add(1, Ordering::Relaxed);
        *guard = Some(FrameSession {
            id,
            conn: conn.clone(),
        });
        tracing::debug!(session = id, "tunnel frame QUIC session established");
        Ok((id, conn))
    }

    /// 专用 QUIC 二进制帧路径：一条连接多路复用 DNS 流，无 HTTP 头/QPACK 开销。
    async fn query_frame(
        &self,
        group: &str,
        original: &Message,
        src: IpAddr,
        include_ecs: bool,
        timeout: Duration,
    ) -> Result<Message> {
        let deadline = Instant::now() + timeout;
        let query = self.prepare_tunnel_query(group, original, src, include_ecs);
        let mut wire_query = query.clone();
        if let Some(edns) = wire_query.edns.as_mut() {
            edns.options_mut()
                .remove(EdnsCode::Unknown(TUNNEL_EDNS_CODE));
        }
        let dns_wire = wire_query.to_vec().context("编码隧道帧 DNS 查询失败")?;
        let nonce: [u8; 16] = rand::random();
        let frame_bytes = encode_request_frame(
            group,
            &self.node_id,
            unix_now(),
            &nonce,
            self.token.as_bytes(),
            &dns_wire,
        )?;
        let (session_id, conn) = self.ensure_frame_session(deadline).await?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            self.invalidate_frame_session(session_id).await;
            bail!("隧道帧请求前超时（{} ms）", timeout.as_millis());
        }
        let exchange = async move {
            let (mut send, mut recv) = conn.open_bi().await.context("隧道帧打开双向流失败")?;
            send.write_all(&frame_bytes)
                .await
                .context("写入隧道帧失败")?;
            send.finish().context("结束隧道帧发送失败")?;
            let body = read_frame_body(&mut recv).await?;
            let (status, payload) = parse_response_body(&body)?;
            Ok::<(u8, Vec<u8>), anyhow::Error>((status, payload.to_vec()))
        };
        match tokio::time::timeout(remaining, exchange).await {
            Ok(Ok((0, payload))) => match self.decode_tunnel_response(&query, &payload) {
                Ok(message) => {
                    self.status.record_frame_success();
                    Ok(message)
                }
                Err(err) => {
                    self.invalidate_frame_session(session_id).await;
                    Err(err).with_context(|| format!("隧道帧分组 {group}"))
                }
            },
            Ok(Ok((status, payload))) => {
                let reason = String::from_utf8_lossy(&payload);
                Err(anyhow!("隧道对端帧拒绝/失败（status={status}）: {reason}"))
                    .with_context(|| format!("隧道帧分组 {group}"))
            }
            Ok(Err(err)) => {
                self.invalidate_frame_session(session_id).await;
                Err(err).with_context(|| format!("隧道帧分组 {group}"))
            }
            Err(_) => {
                self.invalidate_frame_session(session_id).await;
                bail!("隧道帧请求超时（{} ms）", timeout.as_millis());
            }
        }
    }

    fn h3_ready(&self) -> bool {
        self.h3
            .as_ref()
            .is_some_and(|h3| unix_now_ms() >= h3.cooldown_until_ms.load(Ordering::Relaxed))
    }

    fn note_h3_success(&self) {
        if let Some(h3) = self.h3.as_ref() {
            h3.consecutive_failures.store(0, Ordering::Relaxed);
            h3.cooldown_until_ms.store(0, Ordering::Relaxed);
        }
    }

    fn note_h3_failure(&self) {
        let Some(h3) = self.h3.as_ref() else {
            return;
        };
        let failures = h3
            .consecutive_failures
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        self.status.h3_failures.fetch_add(1, Ordering::Relaxed);
        let shift = failures.saturating_sub(1).min(5);
        let delay_ms = H3_RETRY_BASE_MS
            .saturating_mul(1u64 << shift)
            .min(H3_RETRY_MAX_MS);
        h3.cooldown_until_ms
            .store(unix_now_ms().saturating_add(delay_ms), Ordering::Relaxed);
    }

    async fn invalidate_h3_session(&self, id: u64) {
        if let Some(h3) = self.h3.as_ref() {
            let mut guard = h3.session.lock().await;
            if guard.as_ref().is_some_and(|session| session.id == id) {
                *guard = None;
            }
        }
    }

    async fn ensure_h3_session(&self, deadline: Instant) -> Result<(u64, H3SendRequest)> {
        let h3 = self
            .h3
            .as_ref()
            .ok_or_else(|| anyhow!("隧道 HTTP/3 客户端未初始化"))?;
        let mut guard = h3.session.lock().await;
        if let Some(session) = guard.as_ref() {
            return Ok((session.id, session.send.clone()));
        }
        // 并发请求在等锁期间若已被另一个失败任务打入冷却，直接快速失败让 auto 走 H2，
        // 避免一次 H3 故障引发 N 个请求排队各等一次 QUIC 建连超时。
        if self.transport == TunnelTransport::Auto
            && unix_now_ms() < h3.cooldown_until_ms.load(Ordering::Relaxed)
        {
            bail!("隧道 H3 处于失败冷却期");
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            bail!("隧道 H3 建连前超时");
        }
        let connect_budget = remaining.min(H3_CONNECT_TIMEOUT);
        let conn = h3
            .transport
            .connect(connect_budget)
            .await
            .context("隧道 H3 QUIC 连接失败")?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            bail!("隧道 H3 初始化前超时");
        }
        let (mut driver, send) =
            tokio::time::timeout(remaining, h3::client::new(h3_quinn::Connection::new(conn)))
                .await
                .map_err(|_| anyhow!("隧道 H3 初始化超时"))?
                .context("隧道 H3 初始化失败")?;
        tokio::spawn(async move {
            let err = std::future::poll_fn(|cx| driver.poll_close(cx)).await;
            tracing::debug!(%err, "tunnel H3 connection closed");
        });
        let id = h3.next_id.fetch_add(1, Ordering::Relaxed);
        let send_for_session = send.clone();
        *guard = Some(H3Session {
            id,
            send: send_for_session,
        });
        tracing::debug!(session = id, "tunnel H3 QUIC session established");
        Ok((id, send))
    }

    fn decode_tunnel_response(&self, query: &Message, bytes: &[u8]) -> Result<Message> {
        let mut message = Message::from_vec(bytes).context("解析隧道响应失败")?;
        if let Some(edns) = message.edns.as_mut() {
            edns.options_mut()
                .remove(EdnsCode::Unknown(TUNNEL_EDNS_CODE));
        }
        validate_response(query, &message).context("隧道对端返回了不可用响应")?;
        Ok(message)
    }

    /// HTTP/2 over TLS/TCP 路径（旧版对端兼容 / UDP 被限速时的回退）。
    async fn query_h2(
        &self,
        group: &str,
        original: &Message,
        src: IpAddr,
        include_ecs: bool,
        timeout: Duration,
    ) -> Result<Message> {
        let url = self
            .peer_url
            .as_ref()
            .ok_or_else(|| anyhow!("未配置 tunnel.peer_addr，无法转发到对端"))?;
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| anyhow!("隧道 HTTP/2 客户端未初始化"))?;
        // 每次尝试（含 H3 失败后的 H2 回退）重新生成 nonce，避免对端已处理旧 nonce 导致重放拒绝。
        let query = self.prepare_tunnel_query(group, original, src, include_ecs);
        let body = query.to_vec().context("编码隧道 H2 查询失败")?;
        let exchange = async {
            let response = client
                .post(url.clone())
                .header(CONTENT_TYPE, "application/dns-message")
                .header(ACCEPT, "application/dns-message")
                .body(body)
                .send()
                .await
                .map_err(|err| {
                    anyhow::Error::new(err).context(format!("隧道 H2 请求失败（对端 {url}）"))
                })?;
            let status = response.status();
            if !status.is_success() {
                bail!("隧道对端 H2 返回 HTTP {status}");
            }
            let bytes = response.bytes().await.context("读取隧道 H2 响应失败")?;
            Ok::<Vec<u8>, anyhow::Error>(bytes.to_vec())
        };
        let bytes = tokio::time::timeout(timeout, exchange)
            .await
            .map_err(|_| anyhow!("隧道 H2 请求超时（{} ms）", timeout.as_millis()))??;
        let message = self
            .decode_tunnel_response(&query, &bytes)
            .with_context(|| format!("隧道 H2 分组 {group}"))?;
        self.status.record_h2_success();
        Ok(message)
    }

    /// QUIC/HTTP3 路径：一条持久 QUIC 连接多路复用所有 DNS 流。
    async fn query_h3(
        &self,
        group: &str,
        original: &Message,
        src: IpAddr,
        include_ecs: bool,
        timeout: Duration,
    ) -> Result<Message> {
        let h3 = self
            .h3
            .as_ref()
            .ok_or_else(|| anyhow!("隧道 HTTP/3 客户端未初始化"))?;
        let deadline = Instant::now() + timeout;
        let query = self.prepare_tunnel_query(group, original, src, include_ecs);
        let body = Bytes::from(query.to_vec().context("编码隧道 H3 查询失败")?);
        let (session_id, mut send) = self.ensure_h3_session(deadline).await?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            self.invalidate_h3_session(session_id).await;
            bail!("隧道 H3 请求前超时（{} ms）", timeout.as_millis());
        }
        let url = h3.url.clone();
        let exchange = async move {
            let request = http::Request::builder()
                .method(http::Method::POST)
                .uri(url.as_str())
                .header(CONTENT_TYPE, "application/dns-message")
                .header(ACCEPT, "application/dns-message")
                .body(())
                .context("构造隧道 H3 请求失败")?;
            let mut stream = send
                .send_request(request)
                .await
                .context("隧道 H3 发送请求失败")?;
            stream
                .send_data(body)
                .await
                .context("隧道 H3 写入请求体失败")?;
            stream.finish().await.context("隧道 H3 结束请求失败")?;
            let response = stream
                .recv_response()
                .await
                .context("隧道 H3 读取响应头失败")?;
            let status = response.status();
            if !status.is_success() {
                bail!("隧道对端 H3 返回 HTTP {status}");
            }
            let mut out = Vec::new();
            while let Some(mut chunk) =
                stream.recv_data().await.context("隧道 H3 读取响应体失败")?
            {
                while chunk.has_remaining() {
                    let slice = chunk.chunk();
                    out.extend_from_slice(slice);
                    let n = slice.len();
                    chunk.advance(n);
                }
            }
            Ok::<Vec<u8>, anyhow::Error>(out)
        };
        match tokio::time::timeout(remaining, exchange).await {
            Ok(Ok(bytes)) => match self.decode_tunnel_response(&query, &bytes) {
                Ok(message) => {
                    self.status.record_h3_success();
                    Ok(message)
                }
                Err(err) => {
                    self.invalidate_h3_session(session_id).await;
                    Err(err).with_context(|| format!("隧道 H3 分组 {group}"))
                }
            },
            Ok(Err(err)) => {
                self.invalidate_h3_session(session_id).await;
                Err(err).with_context(|| format!("隧道 H3 分组 {group}"))
            }
            Err(_) => {
                self.invalidate_h3_session(session_id).await;
                bail!("隧道 H3 请求超时（{} ms）", timeout.as_millis());
            }
        }
    }

    async fn query_inner(
        &self,
        group: &str,
        original: &Message,
        src: IpAddr,
        include_ecs: bool,
    ) -> Result<Message> {
        if !self.forward_groups.contains(group) {
            bail!("分组 {group} 未配置为隧道转发");
        }
        if self.peer_url.is_none() || self.client.is_none() {
            bail!("未配置 tunnel.peer_addr 或隧道 HTTP 客户端未初始化");
        }
        let deadline = Instant::now() + TUNNEL_TOTAL_TIMEOUT;
        match self.transport {
            TunnelTransport::H2 => {
                self.query_h2(group, original, src, include_ecs, TUNNEL_TOTAL_TIMEOUT)
                    .await
            }
            TunnelTransport::Frame => {
                let result = self
                    .query_frame(group, original, src, include_ecs, TUNNEL_TOTAL_TIMEOUT)
                    .await;
                if result.is_ok() {
                    self.note_frame_success();
                } else {
                    self.note_frame_failure();
                }
                result
            }
            TunnelTransport::H3 => {
                let result = self
                    .query_h3(group, original, src, include_ecs, TUNNEL_TOTAL_TIMEOUT)
                    .await;
                if result.is_ok() {
                    self.note_h3_success();
                } else {
                    self.note_h3_failure();
                }
                result
            }
            TunnelTransport::Auto => {
                // 1) 专用 QUIC 二进制帧（首选）
                if self.frame_ready() {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    let budget = remaining.min(FRAME_AUTO_ATTEMPT_TIMEOUT);
                    if !budget.is_zero() {
                        match self
                            .query_frame(group, original, src, include_ecs, budget)
                            .await
                        {
                            Ok(message) => {
                                self.note_frame_success();
                                return Ok(message);
                            }
                            Err(frame_err) => {
                                if self.frame_ready() {
                                    self.note_frame_failure();
                                }
                                tracing::debug!(
                                    group,
                                    error = %format!("{frame_err:#}"),
                                    "tunnel frame failed, trying H3/H2 fallback"
                                );
                            }
                        }
                    }
                }
                // 2) 兼容旧出口的 HTTP/3 over QUIC
                if self.h3_ready() {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    let budget = remaining.min(H3_AUTO_ATTEMPT_TIMEOUT);
                    if !budget.is_zero() {
                        match self
                            .query_h3(group, original, src, include_ecs, budget)
                            .await
                        {
                            Ok(message) => {
                                self.note_h3_success();
                                return Ok(message);
                            }
                            Err(h3_err) => {
                                if self.h3_ready() {
                                    self.note_h3_failure();
                                }
                                tracing::debug!(
                                    group,
                                    error = %format!("{h3_err:#}"),
                                    "tunnel H3 failed, falling back to H2"
                                );
                            }
                        }
                    }
                }
                // 3) TLS/HTTP2 最后兜底
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    bail!("隧道 QUIC/H3 失败且总超时已用尽");
                }
                self.query_h2(group, original, src, include_ecs, remaining)
                    .await
            }
        }
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_server::proto::op::{Edns, Message, MessageType, OpCode};
    use hickory_server::proto::rr::rdata::opt::EdnsOption;

    #[test]
    fn token_compare_is_exact() {
        assert!(constant_time_eq(b"abcdef", b"abcdef"));
        assert!(!constant_time_eq(b"abcdef", b"abcdeg"));
        assert!(!constant_time_eq(b"abcdef", b"abcde"));
    }

    #[test]
    fn peer_request_requires_valid_token_and_group() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let key_path = std::env::temp_dir().join(format!(
            "nsgogogo-tunnel-test-{}-{nanos}.key",
            std::process::id()
        ));
        std::fs::write(&key_path, "0123456789abcdef0123456789abcdef\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let cfg = TunnelConfig {
            enabled: true,
            node_id: "node-b".into(),
            accept_groups: vec!["foreign".into()],
            key_file: key_path.clone(),
            ..TunnelConfig::default()
        };
        let ecs = EcsSettings::from_config(&crate::config::EcsConfig {
            enabled: true,
            ipv4_prefix: 24,
            ipv6_prefix: 56,
            fallback_subnet: None,
        })
        .unwrap();
        let tunnel = Tunnel::from_config(&cfg, ecs, Arc::new(TunnelStatus::default()))
            .unwrap()
            .unwrap();
        let mut query = Message::new(1, MessageType::Query, OpCode::Query);
        let nonce = "0123456789abcdef0123456789abcdef";
        let payload = format!(
            "NSGG-TUNNEL-V2\u{0}foreign\u{0}node-a\u{0}{}\u{0}{nonce}\u{0}0123456789abcdef0123456789abcdef",
            unix_now()
        )
        .into_bytes();
        let mut edns = Edns::new();
        edns.options_mut()
            .insert(EdnsOption::Unknown(TUNNEL_EDNS_CODE, payload));
        // 再来一条携带不同 nonce 的等价请求用于检查正常解析。
        let mut query2 = Message::new(2, MessageType::Query, OpCode::Query);
        let payload2 = format!(
            "NSGG-TUNNEL-V2\u{0}foreign\u{0}node-a\u{0}{}\u{0}{}\u{0}0123456789abcdef0123456789abcdef",
            unix_now(),
            "fedcba9876543210fedcba9876543210"
        )
        .into_bytes();
        let mut edns2 = Edns::new();
        edns2
            .options_mut()
            .insert(EdnsOption::Unknown(TUNNEL_EDNS_CODE, payload2));
        query2.edns = Some(edns2);
        query.edns = Some(edns);
        assert_eq!(
            tunnel.check_peer_request(&query).unwrap().unwrap(),
            "foreign"
        );
        // 同一个 nonce 第二次到达必须被拒绝（重放保护）。
        assert!(tunnel.check_peer_request(&query).unwrap().is_err());
        assert_eq!(
            tunnel.check_peer_request(&query2).unwrap().unwrap(),
            "foreign"
        );
        let mut bad = query2.clone();
        bad.edns
            .as_mut()
            .unwrap()
            .options_mut()
            .remove(EdnsCode::Unknown(TUNNEL_EDNS_CODE));
        bad.edns
            .as_mut()
            .unwrap()
            .options_mut()
            .insert(EdnsOption::Unknown(
                TUNNEL_EDNS_CODE,
                "NSGG-TUNNEL-V2\u{0}foreign\u{0}node-a\u{0}1700000000\u{0}abcdef0123456789abcdef0123456789\u{0}wrongwrongwrongwrongwrongwrong"
                    .as_bytes()
                    .to_vec(),
            ));
        assert!(tunnel.check_peer_request(&bad).unwrap().is_err());
        // 过期时间戳必须拒绝。
        let mut stale = Message::new(3, MessageType::Query, OpCode::Query);
        let mut edns3 = Edns::new();
        edns3.options_mut().insert(EdnsOption::Unknown(
            TUNNEL_EDNS_CODE,
            format!(
                "NSGG-TUNNEL-V2\u{0}foreign\u{0}node-a\u{0}{}\u{0}aaaabbbbccccddddeeeeffff00001111\u{0}0123456789abcdef0123456789abcdef",
                unix_now().saturating_sub(600)
            )
            .into_bytes(),
        ));
        stale.edns = Some(edns3);
        assert!(tunnel.check_peer_request(&stale).unwrap().is_err());
        let _ = std::fs::remove_file(key_path);
    }
}
