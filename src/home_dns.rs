//! 局域网明文 DNS 入口（UDP/TCP 53，可配置）：复用 NSGoGoGo 高性能转发处理器，
//! 将局域网设备的普通 DNS 请求按国内外域名分流，加密转发到 DoH/DoH3/DoT/DoQ 上游。

use std::io::{BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, Result};
use hickory_server::Server;
use hickory_server::server::RequestCapture;
use tokio::net::TcpListener;
use tracing::{debug, info, warn};

use crate::config::HomeConfig;
use crate::resolver::Resolver;
use crate::server::ForwardHandler;

const MAX_TCP_CONNECTIONS: usize = 256;

/// 绑定 Home 唯一的阻塞式 UDP socket；多个数据面 OS 线程共享它，
/// 内核每来一包唤醒一个等待线程，天然按实时负载分配。
/// 配合 recvmmsg/sendmmsg 批量收发，避免 SO_REUSEPORT 固定哈希的冷热不均与 Tokio 调度唤醒延迟。
fn bind_udp_socket(addr: SocketAddr) -> Result<std::net::UdpSocket> {
    let domain = if addr.is_ipv4() {
        socket2::Domain::IPV4
    } else {
        socket2::Domain::IPV6
    };
    let socket = socket2::Socket::new(domain, socket2::Type::DGRAM, Some(socket2::Protocol::UDP))
        .with_context(|| format!("创建 UDP socket 失败: {addr}"))?;
    #[cfg(not(windows))]
    socket
        .set_reuse_address(true)
        .with_context(|| format!("设置 SO_REUSEADDR 失败: {addr}"))?;
    socket
        .set_nonblocking(false)
        .with_context(|| format!("设置阻塞 UDP socket 失败: {addr}"))?;
    // 大收包/发包缓冲，避免突发流量时内核丢包（受 rmem_max/wmem_max 限制，失败可忽略）。
    let _ = socket.set_recv_buffer_size(4 * 1024 * 1024);
    let _ = socket.set_send_buffer_size(4 * 1024 * 1024);
    socket.bind(&addr.into()).with_context(|| {
        format!("绑定局域网 DNS UDP 失败: {addr}（53 端口需要 root 或 CAP_NET_BIND_SERVICE）")
    })?;
    Ok(socket.into())
}

fn valid_peer(src: SocketAddr) -> bool {
    if src.port() == 0 {
        return false;
    }
    match src.ip() {
        IpAddr::V4(v4) => !v4.is_unspecified() && !v4.is_broadcast(),
        IpAddr::V6(v6) => !v6.is_unspecified(),
    }
}

struct ConnectionGuard(Arc<AtomicUsize>);

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// 每条 TCP 连接一个阻塞线程：直接按 2 字节长度前缀读请求，命中走与 UDP 相同的 wire 模板
/// 快路径并立即写回（TCP_NODELAY），慢路径/复杂查询交给 Tokio 上 hickory 完整流水线处理
/// （CaptureResponseHandler 捕获编码后的响应字节）并按连接顺序写回，保证语义不变。
fn handle_tcp_connection(
    stream: TcpStream,
    src_addr: SocketAddr,
    trust_ecs_client: bool,
    resolver: Arc<Resolver>,
    capture: RequestCapture<ForwardHandler>,
    runtime: tokio::runtime::Handle,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let mut reader = BufReader::with_capacity(16 * 1024, &stream);
    let mut writer = &stream;
    let mut len_buf = [0u8; 2];
    let mut query = Vec::with_capacity(1024);
    let mut reply = Vec::with_capacity(1024);
    let mut frame = Vec::with_capacity(1024);
    loop {
        if reader.read_exact(&mut len_buf).is_err() {
            return;
        }
        let question_len = u16::from_be_bytes(len_buf) as usize;
        if question_len == 0 {
            return;
        }
        query.resize(question_len, 0);
        if reader.read_exact(&mut query).is_err() {
            return;
        }
        if resolver.fast_tcp_reply_into(&query, src_addr.ip(), trust_ecs_client, &mut reply) {
            let Ok(reply_len) = u16::try_from(reply.len()) else {
                return;
            };
            frame.clear();
            frame.extend_from_slice(&reply_len.to_be_bytes());
            frame.extend_from_slice(&reply);
            if writer.write_all(&frame).is_err() {
                return;
            }
            continue;
        }
        let raw = query.clone();
        let capture = capture.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        runtime.spawn(async move {
            let replies = capture.handle_tcp_to_bytes(raw, src_addr).await;
            let _ = tx.send(replies);
        });
        match rx.recv_timeout(Duration::from_secs(15)) {
            Ok(replies) => {
                for response in replies {
                    let Ok(response_len) = u16::try_from(response.len()) else {
                        return;
                    };
                    frame.clear();
                    frame.extend_from_slice(&response_len.to_be_bytes());
                    frame.extend_from_slice(&response);
                    if writer.write_all(&frame).is_err() {
                        return;
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                debug!(%src_addr, "TCP slow-path query timed out");
                return;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// 可移植 UDP 数据面：每个线程阻塞 `recv_from`，命中直接 `send_to`，慢路径交给 Tokio/hickory。
/// Windows 默认使用；Linux/OpenWrt 默认仍使用共享阻塞 socket + recvmmsg 批量路径。
/// 设置 `NSGG_PORTABLE_UDP=1` 可在 Linux 上强制走此路径用于测试（与 Windows 数据面完全相同的代码）。
fn spawn_portable_udp_workers(
    socket: std::net::UdpSocket,
    workers: usize,
    resolver: Arc<Resolver>,
    capture: RequestCapture<ForwardHandler>,
    runtime: tokio::runtime::Handle,
    trust_ecs_client: bool,
) -> Result<()> {
    let socket = Arc::new(socket);
    for idx in 0..workers.max(1) {
        let socket = socket.clone();
        let resolver = resolver.clone();
        let capture = capture.clone();
        let runtime = runtime.clone();
        std::thread::Builder::new()
            .name(format!("nsgg-udp-{idx}"))
            .stack_size(256 * 1024)
            .spawn(move || {
                let mut recv_buf = vec![0u8; 65_535];
                let mut reply = Vec::with_capacity(1024);
                let mut consecutive_errors = 0u32;
                loop {
                    match socket.recv_from(&mut recv_buf) {
                        Ok((len, src)) => {
                            consecutive_errors = 0;
                            if !valid_peer(src) {
                                continue;
                            }
                            let raw = &recv_buf[..len];
                            if resolver.fast_udp_reply_into(
                                raw,
                                src.ip(),
                                trust_ecs_client,
                                &mut reply,
                            ) {
                                if let Err(err) = socket.send_to(&reply, src) {
                                    debug!(%err, %src, "portable UDP fast-path send failed");
                                }
                                continue;
                            }
                            let raw = raw.to_vec();
                            let capture = capture.clone();
                            let socket = socket.clone();
                            runtime.spawn(async move {
                                let replies = capture.handle_udp_to_bytes(raw, src).await;
                                for response in replies {
                                    if let Err(err) = socket.send_to(&response, src) {
                                        warn!(%err, %src, "portable UDP slow-path send failed");
                                    }
                                }
                            });
                        }
                        Err(err) => {
                            if err.kind() == std::io::ErrorKind::Interrupted {
                                continue;
                            }
                            consecutive_errors = consecutive_errors.saturating_add(1);
                            warn!(%err, "portable UDP recv_from failed");
                            if consecutive_errors >= 20 {
                                std::thread::sleep(Duration::from_millis(50));
                            }
                        }
                    }
                }
            })
            .with_context(|| "启动 UDP 数据面线程失败".to_string())?;
    }
    Ok(())
}

pub async fn run(cfg: &HomeConfig, resolver: Arc<Resolver>) -> Result<()> {
    let ip: IpAddr = cfg
        .listen
        .parse()
        .with_context(|| format!("home.listen 不是合法 IP: {}", cfg.listen))?;
    let addr = SocketAddr::new(ip, cfg.dns_port);
    let udp_workers = cfg.effective_udp_workers().max(1);
    let mut udp_socket = Some(bind_udp_socket(addr)?);
    let tcp = TcpListener::bind(addr).await.with_context(|| {
        format!("绑定局域网 DNS TCP 失败: {addr}（53 端口需要 root 或 CAP_NET_BIND_SERVICE）")
    })?;

    let handler = ForwardHandler::with_ecs_client_trust(resolver.clone(), cfg.trust_ecs_client);
    #[cfg_attr(windows, allow(unused_mut))]
    let mut server = Server::new(handler);
    let portable_udp = cfg!(windows) || std::env::var_os("NSGG_PORTABLE_UDP").is_some();
    #[cfg(unix)]
    if !portable_udp {
        server
            .register_blocking_socket_shared(
                udp_socket.take().expect("udp socket must exist"),
                udp_workers,
            )
            .with_context(|| format!("启动共享 UDP 数据面线程失败: {addr}"))?;
    }
    let capture = server.capture_handle();
    drop(server);
    let runtime = tokio::runtime::Handle::current();
    if portable_udp {
        spawn_portable_udp_workers(
            udp_socket.take().expect("udp socket must exist"),
            udp_workers,
            resolver.clone(),
            capture.clone(),
            runtime.clone(),
            cfg.trust_ecs_client,
        )?;
    }
    info!(
        %addr,
        udp_workers,
        portable_udp,
        "NSGoGoGo Home LAN DNS listening (UDP 阻塞数据面 + wire 快路径；TCP 阻塞连接线程 + wire 快路径)"
    );
    let active_tcp = Arc::new(AtomicUsize::new(0));
    loop {
        let (stream, src_addr) = match tcp.accept().await {
            Ok(pair) => pair,
            Err(error) => {
                debug!(%error, "TCP accept error");
                tokio::time::sleep(Duration::from_millis(10)).await;
                continue;
            }
        };
        if !valid_peer(src_addr) {
            continue;
        }
        let mut admitted = false;
        let mut active = active_tcp.load(Ordering::Relaxed);
        loop {
            if active >= MAX_TCP_CONNECTIONS {
                break;
            }
            match active_tcp.compare_exchange_weak(
                active,
                active + 1,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    admitted = true;
                    break;
                }
                Err(actual) => active = actual,
            }
        }
        if !admitted {
            warn!(%src_addr, "TCP connection limit reached, rejecting connection");
            continue;
        }
        let std_stream = match stream.into_std() {
            Ok(stream) => stream,
            Err(error) => {
                active_tcp.fetch_sub(1, Ordering::Relaxed);
                debug!(%error, "TCP into_std failed");
                continue;
            }
        };
        let _ = std_stream.set_nonblocking(false);
        let _ = std_stream.set_nodelay(true);
        let sock_ref = socket2::SockRef::from(&std_stream);
        let _ = sock_ref.set_recv_buffer_size(4 * 1024 * 1024);
        let _ = sock_ref.set_send_buffer_size(4 * 1024 * 1024);
        let active_guard = active_tcp.clone();
        let resolver = resolver.clone();
        let capture = capture.clone();
        let runtime_handle = runtime.clone();
        let trust_ecs_client = cfg.trust_ecs_client;
        let spawned = std::thread::Builder::new()
            .name("nsgg-tcp".to_string())
            .stack_size(512 * 1024)
            .spawn(move || {
                let _guard = ConnectionGuard(active_guard);
                handle_tcp_connection(
                    std_stream,
                    src_addr,
                    trust_ecs_client,
                    resolver,
                    capture,
                    runtime_handle,
                );
            });
        if let Err(error) = spawned {
            active_tcp.fetch_sub(1, Ordering::Relaxed);
            warn!(%error, "spawn TCP connection thread failed");
        }
    }
}
