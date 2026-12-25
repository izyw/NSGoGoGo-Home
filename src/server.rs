use std::marker::PhantomData;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use hickory_server::net::runtime::Time;
use hickory_server::proto::op::{
    Header, HeaderCounts, Message, MessageType, Metadata, OpCode, ResponseCode,
};
use hickory_server::proto::rr::rdata::opt::{EdnsCode, EdnsOption};
use hickory_server::proto::rr::{Record, RecordType};
use hickory_server::server::{Request, RequestHandler, ResponseHandler, ResponseInfo, Server};
use hickory_server::zone_handler::MessageResponseBuilder;
use rustls::server::ResolvesServerCert;
use tokio::net::TcpListener;
use tracing::{debug, warn};

use crate::cert::CertStore;
use crate::config::Config;
use crate::resolver::Resolver;
use crate::tunnel::TUNNEL_HTTP_PATH;

#[derive(Clone)]
pub struct ForwardHandler {
    resolver: Arc<Resolver>,
    /// OpenWrt/dnsmasq 转发器模式：回环来源携带完整 ECS 时还原真实客户端 IP。
    trust_ecs_client: bool,
}

impl ForwardHandler {
    pub fn new(resolver: Arc<Resolver>) -> Self {
        Self {
            resolver,
            trust_ecs_client: false,
        }
    }

    pub fn with_ecs_client_trust(resolver: Arc<Resolver>, trust_ecs_client: bool) -> Self {
        Self {
            resolver,
            trust_ecs_client,
        }
    }

    async fn send_error<R: ResponseHandler>(
        &self,
        request: &Request,
        mut response_handle: R,
        code: ResponseCode,
        ede_code: u16,
        ede_text: &'static str,
    ) -> ResponseInfo {
        let mut edns = request.edns.clone();
        if let Some(edns) = edns.as_mut() {
            // RFC 8914 Extended DNS Error 的 EDNS option code 是 15；未知选项会原样编码。
            edns.options_mut().insert(ede_option(ede_code, ede_text));
            self.resolver.metrics.inc_ede_generated();
        }
        let builder = MessageResponseBuilder::new(&request.queries, edns.as_ref());
        let response = builder.error_msg(&request.metadata, code);
        match response_handle.send_response(response).await {
            Ok(info) => info,
            Err(err) => {
                warn!(%err, "发送错误响应失败");
                fallback_info(request, code)
            }
        }
    }

    async fn send_forwarded<R: ResponseHandler>(
        &self,
        request: &Request,
        mut response_handle: R,
        mut response: Message,
    ) -> ResponseInfo {
        let mut metadata = response.metadata;
        metadata.id = request.metadata.id;
        metadata.message_type = MessageType::Response;
        metadata.op_code = request.metadata.op_code;
        metadata.recursion_desired = request.metadata.recursion_desired;
        metadata.recursion_available = true;
        metadata.checking_disabled = request.metadata.checking_disabled;

        // RFC 7830/8467：对带 EDNS 的加密 DNS 响应做 Padding，隐藏响应长度。
        let padding_block = self.resolver.edns_padding_block();
        if request.edns.is_some() && padding_block >= 2 {
            let _ = crate::privacy::pad_edns_message(&mut response, padding_block);
        }
        let edns = if request.edns.is_some() {
            response.edns.as_ref()
        } else {
            None
        };
        let builder = MessageResponseBuilder::new(&request.queries, edns);
        let message_response = builder.build(
            metadata,
            response.answers.iter(),
            response.authorities.iter(),
            std::iter::empty::<&Record>(),
            response.additionals.iter(),
        );
        match response_handle.send_response(message_response).await {
            Ok(info) => info,
            Err(err) => {
                warn!(%err, "发送转发响应失败");
                fallback_info(request, ResponseCode::ServFail)
            }
        }
    }
}

#[async_trait]
impl RequestHandler for ForwardHandler {
    fn fast_udp_response(&self, raw: &[u8], src: SocketAddr) -> Option<Vec<u8>> {
        self.resolver
            .fast_udp_reply(raw, src.ip(), self.trust_ecs_client)
    }

    fn fast_udp_response_into(&self, raw: &[u8], src: SocketAddr, out: &mut Vec<u8>) -> bool {
        self.resolver
            .fast_udp_reply_into(raw, src.ip(), self.trust_ecs_client, out)
    }

    fn fast_tcp_response(&self, raw: &[u8], src: SocketAddr) -> Option<Vec<u8>> {
        self.resolver
            .fast_tcp_reply(raw, src.ip(), self.trust_ecs_client)
    }

    fn fast_tcp_response_into(&self, raw: &[u8], src: SocketAddr, out: &mut Vec<u8>) -> bool {
        self.resolver
            .fast_tcp_reply_into(raw, src.ip(), self.trust_ecs_client, out)
    }

    async fn handle_request<R: ResponseHandler, T: Time>(
        &self,
        request: &Request,
        response_handle: R,
    ) -> ResponseInfo {
        let _ = PhantomData::<T>;
        self.resolver.metrics.inc_queries();
        let connection_src = request.src().ip();

        // hickory 已经解析过请求；直接复用其结构，避免对原始 wire 再解析一次。
        let mut message = Message::new(
            request.metadata.id,
            MessageType::Query,
            request.metadata.op_code,
        );
        message.metadata = request.metadata;
        message.queries = request
            .queries
            .queries()
            .iter()
            .map(|q| q.original().clone())
            .collect();
        // 普通查询的 answers/authorities/additionals 通常为空；缓存命中路径无需它们，
        // 上游查询也会自行清空这些段，因此这里不再做无用克隆。
        message.edns = request.edns.clone();
        // OpenWrt 下 dnsmasq 从 127.0.0.1 转发并通过 add-subnet 附带完整客户端 ECS；
        // 仅在显式开启时信任该 ECS 还原真实客户端 IP（未开启则保持连接来源地址）。
        let src = effective_client_ip(connection_src, &message, self.trust_ecs_client);

        // 对等隧道的请求带有内部 EDNS 标记；先鉴权并直接按对端指定分组解析，
        // 不走普通客户端 ACL（否则对端公网 IP 不在个人白名单里会被拒绝）。
        if let Some(peer_check) = self.resolver.check_peer_request(&message) {
            let started = Instant::now();
            let outcome = match peer_check {
                Ok(group) => self.resolver.resolve_from_peer(&group, &message, src).await,
                Err(reason) => {
                    debug!(%src, %reason, "peer tunnel request rejected");
                    self.resolver.metrics.inc_peer_refused();
                    return self
                        .send_error(
                            request,
                            response_handle,
                            ResponseCode::Refused,
                            18,
                            "peer request refused",
                        )
                        .await;
                }
            };
            self.resolver
                .metrics
                .observe_request_latency(started.elapsed());
            return match outcome {
                Ok(response) => {
                    self.send_forwarded(request, response_handle, response)
                        .await
                }
                Err(err) => {
                    warn!(%src, %err, "peer tunnel query failed");
                    self.resolver.metrics.inc_servfail();
                    self.send_error(
                        request,
                        response_handle,
                        ResponseCode::ServFail,
                        22,
                        "upstream resolution failed",
                    )
                    .await
                }
            };
        }

        let access = self.resolver.access.load_full();
        if !access.allowed(src) {
            self.resolver.metrics.inc_acl_refused();
            self.resolver
                .log_refused(&message, src, "REFUSED", "来源地址不在 ACL 白名单");
            debug!(%src, "source not in allowlist");
            return self
                .send_error(
                    request,
                    response_handle,
                    ResponseCode::Refused,
                    18,
                    "source address not allowed",
                )
                .await;
        }
        let view = self.resolver.view_for(src);
        let decision = access.check_rate(src, view.as_ref().and_then(|v| v.rate_limit));
        match decision {
            crate::acl::RateDecision::Allow => {}
            crate::acl::RateDecision::PerIp => {
                self.resolver.metrics.inc_rate_limited();
                self.resolver
                    .log_refused(&message, src, "REFUSED", "当前来源 IP 触发限速");
                debug!(%src, "rate limited");
                return self
                    .send_error(
                        request,
                        response_handle,
                        ResponseCode::Refused,
                        18,
                        "rate limit exceeded",
                    )
                    .await;
            }
            crate::acl::RateDecision::Prefix => {
                self.resolver.metrics.inc_prefix_limited();
                self.resolver
                    .log_refused(&message, src, "REFUSED", "当前来源前缀触发限速");
                debug!(%src, "prefix rate limited");
                return self
                    .send_error(
                        request,
                        response_handle,
                        ResponseCode::Refused,
                        18,
                        "prefix rate limit exceeded",
                    )
                    .await;
            }
            crate::acl::RateDecision::DynamicBlock => {
                self.resolver.metrics.inc_dynamically_blocked();
                self.resolver
                    .log_refused(&message, src, "REFUSED", "当前来源被临时动态封禁");
                debug!(%src, "source temporarily blocked");
                return self
                    .send_error(
                        request,
                        response_handle,
                        ResponseCode::Refused,
                        18,
                        "source temporarily blocked",
                    )
                    .await;
            }
        }

        if message.metadata.op_code != OpCode::Query {
            self.resolver
                .log_refused(&message, src, "REFUSED", "不支持的 DNS opcode");
            return self
                .send_error(
                    request,
                    response_handle,
                    ResponseCode::Refused,
                    18,
                    "opcode not supported",
                )
                .await;
        }
        if message.queries.len() != 1 {
            self.resolver
                .log_refused(&message, src, "FORMERR", "请求必须且只能包含 1 个问题");
            return self
                .send_error(
                    request,
                    response_handle,
                    ResponseCode::FormErr,
                    24,
                    "exactly one question required",
                )
                .await;
        }
        let qtype = message.queries[0].query_type();
        if matches!(qtype, RecordType::ANY | RecordType::AXFR | RecordType::IXFR) {
            self.resolver
                .log_refused(&message, src, "REFUSED", "ANY/AXFR/IXFR 查询类型已禁用");
            return self
                .send_error(
                    request,
                    response_handle,
                    ResponseCode::Refused,
                    18,
                    "query type not allowed",
                )
                .await;
        }
        if request.signature.is_some() {
            self.resolver
                .log_refused(&message, src, "NOTAUTH", "不支持 TSIG 签名请求");
            return self
                .send_error(
                    request,
                    response_handle,
                    ResponseCode::NotAuth,
                    18,
                    "TSIG not supported",
                )
                .await;
        }

        let resolve_started = Instant::now();
        let (outcome, cache_hit) = self.resolver.resolve_tracked(&message, src, view).await;
        self.resolver
            .metrics
            .observe_request_latency(resolve_started.elapsed());
        if access.abuse_enabled() {
            let bytes = match &outcome {
                Ok(response) => response.to_vec().map(|wire| wire.len()).unwrap_or(0),
                Err(_) => 0,
            };
            access.record_outcome(src, bytes, cache_hit);
        }
        match outcome {
            Ok(response) => {
                self.send_forwarded(request, response_handle, response)
                    .await
            }
            Err(err) => {
                warn!(%src, %err, "解析失败");
                self.resolver.metrics.inc_servfail();
                self.send_error(
                    request,
                    response_handle,
                    ResponseCode::ServFail,
                    22,
                    "upstream resolution failed",
                )
                .await
            }
        }
    }
}

/// RFC 8914 Extended DNS Error：option-code=15，data=2 字节 info-code + UTF-8 文本。
fn ede_option(info_code: u16, text: &str) -> EdnsOption {
    let mut data = Vec::with_capacity(2 + text.len());
    data.extend_from_slice(&info_code.to_be_bytes());
    data.extend_from_slice(text.as_bytes());
    EdnsOption::Unknown(15, data)
}

fn fallback_info(request: &Request, code: ResponseCode) -> ResponseInfo {
    let mut metadata = Metadata::response_from_request(&request.metadata);
    metadata.response_code = code;
    ResponseInfo::from(Header {
        metadata,
        counts: HeaderCounts::default(),
    })
}

/// 构造带 TLS 1.3 session ticket 的服务端配置，让断线重连不再做完整握手。
/// 默认所有协议仅允许 TLS 1.3；只有显式 `[tls] allow_tls12 = true` 的 DoH/DoT
/// 才回退允许 TLS 1.2 以兼容旧客户端。0-RTT early data 始终显式禁用。
/// rustls 的 `Ticketer::new()` 内部是 `TicketRotator`：每 6 小时轮换密钥、票据寿命 12 小时。
#[allow(deprecated)]
pub(crate) fn tls_server_config(
    alpn: &[u8],
    cert_resolver: Arc<dyn ResolvesServerCert>,
    quic_only: bool,
    allow_tls12: bool,
) -> Result<Arc<rustls::ServerConfig>> {
    tls_server_config_alpns(&[alpn], cert_resolver, quic_only, allow_tls12)
}

/// 隧道专用 QUIC TLS 配置：同时支持专用二进制帧 ALPN 与旧版 h3 ALPN（同端口兼容）。
pub(crate) fn tunnel_quic_tls_config(
    cert_resolver: Arc<dyn ResolvesServerCert>,
) -> Result<Arc<rustls::ServerConfig>> {
    tls_server_config_alpns(
        &[crate::tunnel_quic::TUNNEL_FRAME_ALPN, b"h3"],
        cert_resolver,
        true,
        false,
    )
}

fn tls_server_config_alpns(
    alpns: &[&[u8]],
    cert_resolver: Arc<dyn ResolvesServerCert>,
    quic_only: bool,
    allow_tls12: bool,
) -> Result<Arc<rustls::ServerConfig>> {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ServerConfig::builder_with_provider(provider);
    let tls13_only = quic_only || !allow_tls12;
    let builder = if tls13_only {
        builder
            .with_protocol_versions(&[&rustls::version::TLS13])
            .context("构造 TLS 1.3-only 配置失败")?
    } else {
        builder
            .with_safe_default_protocol_versions()
            .context("构造兼容 TLS 1.2 的配置失败")?
    };
    let mut tls = builder
        .with_no_client_auth()
        .with_cert_resolver(cert_resolver);
    tls.alpn_protocols = alpns.iter().map(|alpn| alpn.to_vec()).collect();
    // 明确禁用 0-RTT early data（不以任何形式接受可重放的早期数据）。
    tls.max_early_data_size = 0;
    tls.ticketer = rustls::crypto::ring::Ticketer::new()
        .map_err(|e| anyhow::anyhow!("创建 TLS ticketer 失败: {e}"))?;
    Ok(Arc::new(tls))
}

/// 面板 HTTPS 配置：复用 DNS 的 IP 证书与热更新 CertStore，仅 TLS 1.3 + HTTP/1.1。
pub(crate) fn panel_tls_config(cert_store: Arc<CertStore>) -> Result<Arc<rustls::ServerConfig>> {
    tls_server_config(b"http/1.1", cert_store, false, false)
}

/// 绑定所有监听端口并启动 DNS 服务。此函数会一直运行，直到服务退出。
pub async fn run(
    config: Arc<Config>,
    resolver: Arc<Resolver>,
    cert_store: Arc<CertStore>,
) -> Result<()> {
    let listen_ip: IpAddr = config
        .server
        .listen_ip
        .parse()
        .with_context(|| format!("server.listen_ip 不合法: {}", config.server.listen_ip))?;
    let doh_addr = SocketAddr::new(listen_ip, config.server.doh_port);
    let dot_addr = SocketAddr::new(listen_ip, config.server.dot_port);
    let doq_addr = SocketAddr::new(listen_ip, config.server.doq_port);

    let doh_listeners = bind_tcp_listeners(doh_addr, config.server.tcp_workers)
        .with_context(|| format!("绑定 DoH TCP 失败: {doh_addr}"))?;
    let doh3_sockets = bind_udp_sockets(
        doh_addr,
        config.server.udp_workers,
        config.server.udp_socket_buffer_kb,
    )
    .with_context(|| format!("绑定 DoH3 UDP 失败: {doh_addr}"))?;
    let dot_listeners = bind_tcp_listeners(dot_addr, config.server.tcp_workers)
        .with_context(|| format!("绑定 DoT TCP 失败: {dot_addr}"))?;
    let doq_sockets = bind_udp_sockets(
        doq_addr,
        config.server.udp_workers,
        config.server.udp_socket_buffer_kb,
    )
    .with_context(|| format!("绑定 DoQ UDP 失败: {doq_addr}"))?;
    let tunnel_listeners = if config.tunnel.enabled {
        let tunnel_addr: SocketAddr = config
            .tunnel
            .listen
            .parse()
            .with_context(|| format!("tunnel.listen 不合法: {}", config.tunnel.listen))?;
        let tcp_listeners = bind_tcp_listeners(tunnel_addr, 1)
            .with_context(|| format!("绑定隧道 TCP(H2) 监听失败: {tunnel_addr}"))?;
        let h3_sockets = bind_udp_sockets(
            tunnel_addr,
            config.server.udp_workers,
            config.server.udp_socket_buffer_kb,
        )
        .with_context(|| format!("绑定隧道 UDP(H3/QUIC) 监听失败: {tunnel_addr}"))?;
        Some((tunnel_addr, tcp_listeners, h3_sockets))
    } else {
        None
    };
    let tunnel_listen_log = tunnel_listeners
        .as_ref()
        .map(|(addr, _, _)| format!("{addr} (TCP H2 + UDP QUIC frame/H3)"));

    let cert_resolver: Arc<dyn ResolvesServerCert> = cert_store;
    // 自定义 TLS 配置：启用 session tickets（默认 hickory 配置为 NeverProducesTickets，
    // 无论 DoH/DoT/DoH3/DoQ，客户端断线重连都要完整握手）。各协议 ALPN 不同，分别构建。
    // DoH/DoT 默认同样仅 TLS 1.3；只有 `[tls] allow_tls12 = true` 才兼容 TLS 1.2。
    let allow_tls12 = config.tls.allow_tls12;
    let h2_tls = tls_server_config(b"h2", cert_resolver.clone(), false, allow_tls12)?;
    let dot_tls = tls_server_config(b"dot", cert_resolver.clone(), false, allow_tls12)?;
    let h3_tls = tls_server_config(b"h3", cert_resolver.clone(), true, false)?;
    let doq_tls = tls_server_config(b"doq", cert_resolver.clone(), true, false)?;
    let handler = ForwardHandler::new(resolver.clone());
    let mut server = Server::new(handler);
    let timeout = config.handshake_timeout();

    for listener in doh_listeners {
        server.register_https_listener_with_tls_config(
            listener,
            timeout,
            h2_tls.clone(),
            None,
            config.server.doh_path.clone(),
        )?;
    }
    for socket in doh3_sockets {
        // 最后一个参数在 hickory H3 注册路径中原本未使用；本地补丁用它强制校验
        // 配置的 DoH 路径（与 H2 一致），路径不匹配直接返回 HTTP 404。
        server.register_h3_listener_with_tls_config(
            socket,
            timeout,
            h3_tls.clone(),
            Some(config.server.doh_path.clone()),
        )?;
    }
    for listener in dot_listeners {
        server.register_tls_listener_with_tls_config(listener, timeout, dot_tls.clone())?;
    }
    for socket in doq_sockets {
        server.register_quic_listener_and_tls_config(socket, timeout, doq_tls.clone())?;
    }
    if let Some((_, tcp_listeners, quic_sockets)) = tunnel_listeners {
        // HTTP/2 over TCP：兼容旧版对端以及 UDP 被限速线路的回退通道。
        for listener in tcp_listeners {
            server.register_https_listener_with_tls_config(
                listener,
                timeout,
                h2_tls.clone(),
                None,
                TUNNEL_HTTP_PATH.to_string(),
            )?;
        }
        // 隧道 UDP：自定义 QUIC Endpoint 同时承载专用二进制帧（优先）与旧版 H3 兼容 ALPN。
        if !quic_sockets.is_empty() {
            let tunnel_tls = tunnel_quic_tls_config(cert_resolver.clone())?;
            for socket in quic_sockets {
                let tls = tunnel_tls.clone();
                let resolver = resolver.clone();
                tokio::spawn(async move {
                    if let Err(err) =
                        crate::tunnel_quic::serve_quic_listener(socket, tls, resolver, timeout)
                            .await
                    {
                        warn!(%err, "tunnel QUIC listener exited");
                    }
                });
            }
        }
    }

    tracing::info!(
        doh = %format!("https://{doh_addr}{}", config.server.doh_path),
        doh3 = %doh_addr,
        dot = %dot_addr,
        doq = %doq_addr,
        udp_workers = config.server.udp_workers.max(1),
        tcp_workers = config.server.tcp_workers.max(1),
        tunnel = tunnel_listen_log,
        tunnel_transport = config.tunnel.transport.as_str(),
        "NSGoGoGo DNS listeners started"
    );

    server.block_until_done().await?;
    Ok(())
}

fn bind_tcp_listeners(addr: SocketAddr, workers: usize) -> Result<Vec<TcpListener>> {
    use socket2::{Domain, Protocol, Socket, Type};

    let workers = workers.clamp(1, 32);
    let domain = if addr.is_ipv4() {
        Domain::IPV4
    } else {
        Domain::IPV6
    };
    let sock_addr: socket2::SockAddr = addr.into();
    let mut listeners = Vec::with_capacity(workers);
    for _ in 0..workers {
        let socket = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))
            .context("创建 TCP socket 失败")?;
        socket
            .set_reuse_address(true)
            .context("设置 SO_REUSEADDR 失败")?;
        // Linux 会把监听 socket 的 TCP_NODELAY 继承给 accept() 出来的连接；
        // DNS 小包响应可避免 Nagle + delayed ACK 带来的额外延迟。
        socket
            .set_tcp_nodelay(true)
            .context("设置 TCP_NODELAY 失败")?;
        if workers > 1 {
            #[cfg(unix)]
            socket
                .set_reuse_port(true)
                .context("设置 SO_REUSEPORT 失败")?;
        }
        socket
            .set_nonblocking(true)
            .context("设置 TCP 非阻塞失败")?;
        socket
            .bind(&sock_addr)
            .with_context(|| format!("TCP socket 绑定 {addr} 失败"))?;
        socket.listen(1024).context("TCP listen 失败")?;
        let std_listener: std::net::TcpListener = socket.into();
        listeners
            .push(TcpListener::from_std(std_listener).context("注册 Tokio TCP listener 失败")?);
    }
    Ok(listeners)
}

fn bind_udp_sockets(
    addr: SocketAddr,
    workers: usize,
    buffer_kb: usize,
) -> Result<Vec<tokio::net::UdpSocket>> {
    use socket2::{Domain, Protocol, Socket, Type};

    let workers = workers.clamp(1, 32);
    let buffer_bytes = buffer_kb.clamp(64, 16384).saturating_mul(1024);
    let domain = if addr.is_ipv4() {
        Domain::IPV4
    } else {
        Domain::IPV6
    };
    let sock_addr: socket2::SockAddr = addr.into();
    let mut sockets = Vec::with_capacity(workers);
    for _ in 0..workers {
        let socket = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))
            .context("创建 UDP socket 失败")?;
        if workers > 1 {
            #[cfg(unix)]
            socket
                .set_reuse_port(true)
                .context("设置 SO_REUSEPORT 失败")?;
        }
        let _ = socket.set_recv_buffer_size(buffer_bytes);
        let _ = socket.set_send_buffer_size(buffer_bytes);
        socket
            .set_nonblocking(true)
            .context("设置 UDP 非阻塞失败")?;
        socket
            .bind(&sock_addr)
            .with_context(|| format!("UDP socket 绑定 {addr} 失败"))?;
        let std_socket: std::net::UdpSocket = socket.into();
        sockets.push(
            tokio::net::UdpSocket::from_std(std_socket).context("注册 Tokio UDP socket 失败")?,
        );
    }
    Ok(sockets)
}

pub fn validate_listen_config(config: &Config) -> Result<()> {
    if config.server.doh_port == config.server.dot_port {
        bail!("DoH 与 DoT 都使用 TCP，不能共用同一端口");
    }
    if config.server.doh_port == config.server.doq_port {
        bail!("DoH3 与 DoQ 都使用 UDP，不能共用同一端口");
    }
    if config.server.doh_port == 0 || config.server.dot_port == 0 || config.server.doq_port == 0 {
        bail!("监听端口不能为 0");
    }
    Ok(())
}

/// 从请求 EDNS 中读取完整客户端子网（IPv4 /32 或 IPv6 /128）。
pub fn ecs_client_ip(message: &Message) -> Option<IpAddr> {
    let edns = message.edns.as_ref()?;
    let option = edns.options().get(EdnsCode::Subnet)?;
    let EdnsOption::Subnet(subnet) = option else {
        return None;
    };
    let addr = subnet.addr();
    let prefix = subnet.source_prefix();
    let full = matches!((addr, prefix), (IpAddr::V4(_), 32) | (IpAddr::V6(_), 128));
    (full && !addr.is_unspecified() && !addr.is_loopback()).then_some(addr)
}

/// 计算请求的有效客户端 IP：仅当配置信任且连接来自回环时，才采用完整 ECS 中的 IP。
pub fn effective_client_ip(
    connection_src: IpAddr,
    message: &Message,
    trust_loopback_ecs: bool,
) -> IpAddr {
    if trust_loopback_ecs
        && connection_src.is_loopback()
        && let Some(ip) = ecs_client_ip(message)
    {
        return ip;
    }
    connection_src
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ede_option_encodes_code_and_text() {
        match ede_option(18, "rate limit exceeded") {
            EdnsOption::Unknown(code, data) => {
                assert_eq!(code, 15);
                assert_eq!(&data[..2], &18u16.to_be_bytes());
                assert_eq!(&data[2..], b"rate limit exceeded");
            }
            other => panic!("unexpected EDE option: {other:?}"),
        }
    }
    #[test]
    fn effective_client_ip_honors_full_ecs_only_from_trusted_loopback() {
        use hickory_server::proto::rr::rdata::opt::ClientSubnet;
        let mut msg = Message::new(1, MessageType::Query, OpCode::Query);
        let mut edns = hickory_server::proto::op::Edns::new();
        edns.options_mut()
            .insert(EdnsOption::Subnet(ClientSubnet::new(
                "192.168.1.50".parse().unwrap(),
                32,
                0,
            )));
        msg.edns = Some(edns);
        let loopback: IpAddr = "127.0.0.1".parse().unwrap();
        assert_eq!(
            effective_client_ip(loopback, &msg, true),
            "192.168.1.50".parse::<IpAddr>().unwrap()
        );
        assert_eq!(effective_client_ip(loopback, &msg, false), loopback);
        let lan: IpAddr = "192.168.1.9".parse().unwrap();
        assert_eq!(effective_client_ip(lan, &msg, true), lan);
        assert_eq!(ecs_client_ip(&msg), Some("192.168.1.50".parse().unwrap()));
        // 非完整前缀不可作为真实客户端 IP
        let mut partial = msg.clone();
        let mut edns2 = hickory_server::proto::op::Edns::new();
        edns2
            .options_mut()
            .insert(EdnsOption::Subnet(ClientSubnet::new(
                "192.168.1.0".parse().unwrap(),
                24,
                0,
            )));
        partial.edns = Some(edns2);
        assert_eq!(ecs_client_ip(&partial), None);
    }
}
