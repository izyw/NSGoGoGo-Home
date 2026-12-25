use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use bytes::{Buf, Bytes};
use hickory_server::proto::op::{Message, MessageType, ResponseCode};
use quinn::VarInt;
use tokio::time::timeout;

use crate::resolver::Resolver;
use crate::tunnel::TUNNEL_HTTP_PATH;

/// 专用二进制帧协议的 ALPN（QUIC 同端口上与旧版 `h3` ALPN 共存）。
pub const TUNNEL_FRAME_ALPN: &[u8] = b"nsgg-tunnel/1";
const FRAME_MAGIC: &[u8; 4] = b"NSGF";
const FRAME_VERSION: u8 = 1;
const MAX_FRAME_BODY: usize = 70_000;
const MAX_AUTH_LEN: usize = 2048;
const MAX_TOKEN_LEN: usize = 512;
const MAX_NODE_LEN: usize = 255;
const QUIC_SERVER_IDLE: Duration = Duration::from_secs(30);
const QUIC_MAX_STREAMS: u32 = 128;

type H3ReqStream = h3::server::RequestStream<h3_quinn::BidiStream<Bytes>, Bytes>;

/// 入口 A 构造的二进制请求帧：
/// `[u32 总长度][u16 鉴权帧长度][鉴权帧][u16 DNS 长度][DNS wire]`
/// 鉴权帧：`magic[4] version[1] group_len[1] group sender_len[1] sender timestamp[8] nonce[16] token_len[2] token`
pub(crate) fn encode_request_frame(
    group: &str,
    sender: &str,
    timestamp: u64,
    nonce: &[u8; 16],
    token: &[u8],
    dns_wire: &[u8],
) -> Result<Vec<u8>> {
    if group.is_empty() || group.len() > MAX_NODE_LEN {
        bail!("隧道帧分组名长度非法");
    }
    if sender.is_empty() || sender.len() > MAX_NODE_LEN {
        bail!("隧道帧节点标识长度非法");
    }
    if token.is_empty() || token.len() > MAX_TOKEN_LEN {
        bail!("隧道帧认证信息长度非法");
    }
    if dns_wire.len() > u16::MAX as usize {
        bail!("隧道帧 DNS 报文过大");
    }
    let mut auth = Vec::with_capacity(64 + group.len() + sender.len() + token.len());
    auth.extend_from_slice(FRAME_MAGIC);
    auth.push(FRAME_VERSION);
    auth.push(group.len() as u8);
    auth.extend_from_slice(group.as_bytes());
    auth.push(sender.len() as u8);
    auth.extend_from_slice(sender.as_bytes());
    auth.extend_from_slice(&timestamp.to_be_bytes());
    auth.extend_from_slice(nonce);
    auth.extend_from_slice(&(token.len() as u16).to_be_bytes());
    auth.extend_from_slice(token);
    if auth.len() > u16::MAX as usize {
        bail!("隧道帧鉴权段过长");
    }
    let body_len = 2 + auth.len() + 2 + dns_wire.len();
    if body_len > MAX_FRAME_BODY {
        bail!("隧道帧超过最大长度");
    }
    let mut frame = Vec::with_capacity(4 + body_len);
    frame.extend_from_slice(&(body_len as u32).to_be_bytes());
    frame.extend_from_slice(&(auth.len() as u16).to_be_bytes());
    frame.extend_from_slice(&auth);
    frame.extend_from_slice(&(dns_wire.len() as u16).to_be_bytes());
    frame.extend_from_slice(dns_wire);
    Ok(frame)
}

pub(crate) struct ParsedFrameRequest {
    pub group: String,
    pub sender: String,
    pub timestamp: u64,
    pub nonce_hex: String,
    pub token: Vec<u8>,
    pub dns: Vec<u8>,
}

fn take<'a>(buf: &mut &'a [u8], n: usize, what: &str) -> Result<&'a [u8]> {
    if buf.len() < n {
        bail!("隧道帧格式错误：缺少{what}");
    }
    let (head, tail) = buf.split_at(n);
    *buf = tail;
    Ok(head)
}

fn read_u8(buf: &mut &[u8], what: &str) -> Result<u8> {
    Ok(take(buf, 1, what)?[0])
}

fn read_u16(buf: &mut &[u8], what: &str) -> Result<u16> {
    let bytes = take(buf, 2, what)?;
    Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
}

fn read_u64(buf: &mut &[u8], what: &str) -> Result<u64> {
    let bytes = take(buf, 8, what)?;
    let mut arr = [0u8; 8];
    arr.copy_from_slice(bytes);
    Ok(u64::from_be_bytes(arr))
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

pub(crate) fn parse_request_body(body: &[u8]) -> std::result::Result<ParsedFrameRequest, String> {
    let mut cursor = body;
    let auth_len = read_u16(&mut cursor, "鉴权长度").map_err(|e| e.to_string())? as usize;
    if auth_len == 0 || auth_len > MAX_AUTH_LEN {
        return Err(format!("隧道帧鉴权段长度非法: {auth_len}"));
    }
    let auth = take(&mut cursor, auth_len, "鉴权帧").map_err(|e| e.to_string())?;
    let mut ac = auth;
    let magic = take(&mut ac, 4, "帧魔数").map_err(|e| e.to_string())?;
    if magic != FRAME_MAGIC {
        return Err("隧道帧魔数不匹配".to_string());
    }
    let version = read_u8(&mut ac, "帧版本").map_err(|e| e.to_string())?;
    if version != FRAME_VERSION {
        return Err(format!("不支持的隧道帧版本: {version}"));
    }
    let group_len = read_u8(&mut ac, "分组长度").map_err(|e| e.to_string())? as usize;
    if group_len == 0 || group_len > MAX_NODE_LEN {
        return Err("隧道帧分组长度非法".to_string());
    }
    let group = take(&mut ac, group_len, "分组").map_err(|e| e.to_string())?;
    let group = std::str::from_utf8(group)
        .map_err(|_| "隧道帧分组不是 UTF-8".to_string())?
        .to_string();
    let sender_len = read_u8(&mut ac, "节点标识长度").map_err(|e| e.to_string())? as usize;
    if sender_len == 0 || sender_len > MAX_NODE_LEN {
        return Err("隧道帧节点标识长度非法".to_string());
    }
    let sender = take(&mut ac, sender_len, "节点标识").map_err(|e| e.to_string())?;
    let sender = std::str::from_utf8(sender)
        .map_err(|_| "隧道帧节点标识不是 UTF-8".to_string())?
        .to_string();
    let timestamp = read_u64(&mut ac, "时间戳").map_err(|e| e.to_string())?;
    let nonce = take(&mut ac, 16, "nonce").map_err(|e| e.to_string())?;
    let nonce_hex = hex_encode(nonce);
    let token_len = read_u16(&mut ac, "Token 长度").map_err(|e| e.to_string())? as usize;
    if token_len == 0 || token_len > MAX_TOKEN_LEN {
        return Err("隧道帧 Token 长度非法".to_string());
    }
    let token = take(&mut ac, token_len, "Token")
        .map_err(|e| e.to_string())?
        .to_vec();
    if !ac.is_empty() {
        return Err("隧道帧鉴权段有多余字节".to_string());
    }
    let dns_len = read_u16(&mut cursor, "DNS 长度").map_err(|e| e.to_string())? as usize;
    let dns = take(&mut cursor, dns_len, "DNS 报文")
        .map_err(|e| e.to_string())?
        .to_vec();
    if !cursor.is_empty() {
        return Err("隧道帧 DNS 段后有多余字节".to_string());
    }
    if dns.len() < 12 {
        return Err("隧道帧 DNS 报文过短".to_string());
    }
    Ok(ParsedFrameRequest {
        group,
        sender,
        timestamp,
        nonce_hex,
        token,
        dns,
    })
}

pub(crate) fn build_response_frame(status: u8, payload: &[u8]) -> Vec<u8> {
    let body_len = 1 + payload.len();
    let mut frame = Vec::with_capacity(4 + body_len);
    frame.extend_from_slice(&(body_len as u32).to_be_bytes());
    frame.push(status);
    frame.extend_from_slice(payload);
    frame
}

pub(crate) fn parse_response_body(body: &[u8]) -> Result<(u8, &[u8])> {
    if body.is_empty() {
        bail!("隧道响应帧为空");
    }
    Ok((body[0], &body[1..]))
}

pub(crate) async fn read_frame_body(recv: &mut quinn::RecvStream) -> Result<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf)
        .await
        .context("读取隧道帧长度失败")?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_BODY {
        bail!("隧道帧长度非法: {len}");
    }
    let mut body = vec![0u8; len];
    recv.read_exact(&mut body)
        .await
        .context("读取隧道帧主体失败")?;
    Ok(body)
}

async fn write_frame_bytes(send: &mut quinn::SendStream, frame: &[u8]) -> Result<()> {
    send.write_all(frame).await.context("写入隧道帧失败")?;
    send.finish().context("结束隧道发送流失败")?;
    Ok(())
}

fn finalize_response(response: &mut Message, query: &Message) {
    response.metadata.id = query.metadata.id;
    response.metadata.message_type = MessageType::Response;
    response.metadata.op_code = query.metadata.op_code;
    response.metadata.recursion_desired = query.metadata.recursion_desired;
    response.metadata.recursion_available = true;
    response.metadata.checking_disabled = query.metadata.checking_disabled;
}

fn dns_error_wire(query: &Message, rcode: ResponseCode) -> Vec<u8> {
    let mut response = Message::new(
        query.metadata.id,
        MessageType::Response,
        query.metadata.op_code,
    );
    response.metadata.recursion_desired = query.metadata.recursion_desired;
    response.metadata.recursion_available = true;
    response.metadata.checking_disabled = query.metadata.checking_disabled;
    for question in &query.queries {
        response.add_query(question.clone());
    }
    response.metadata.response_code = rcode;
    response.to_vec().unwrap_or_default()
}

/// 在 tunnel.listen 的 UDP socket 上启动自定义 QUIC Endpoint：
/// - ALPN `nsgg-tunnel/1`：专用二进制帧协议；
/// - ALPN `h3`：兼容 0.1.4 旧入口的 DoH3 隧道请求。
///
/// 同时注册两个 ALPN 后，旧客户端无需改动即可继续使用 H3；新客户端优先走帧协议。
pub async fn serve_quic_listener(
    socket: tokio::net::UdpSocket,
    tls_config: Arc<rustls::ServerConfig>,
    resolver: Arc<Resolver>,
    handshake_timeout: Duration,
) -> Result<()> {
    let std_socket = socket.into_std().context("转换隧道 UDP socket 失败")?;
    std_socket
        .set_nonblocking(true)
        .context("设置隧道 UDP socket 非阻塞失败")?;
    let crypto = quinn::crypto::rustls::QuicServerConfig::try_from(tls_config)
        .map_err(|e| anyhow!("构造隧道 QUIC 服务端 TLS 配置失败: {e}"))?;
    let mut server_config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    let mut transport = quinn::TransportConfig::default();
    transport.max_concurrent_bidi_streams(VarInt::from_u32(QUIC_MAX_STREAMS));
    transport.max_concurrent_uni_streams(VarInt::from_u32(4));
    transport.datagram_receive_buffer_size(None);
    transport.datagram_send_buffer_size(0);
    transport.max_idle_timeout(Some(
        QUIC_SERVER_IDLE
            .try_into()
            .context("设置隧道 QUIC 空闲超时失败")?,
    ));
    server_config.transport = Arc::new(transport);

    let endpoint = quinn::Endpoint::new(
        quinn::EndpointConfig::default(),
        Some(server_config),
        std_socket,
        Arc::new(quinn::TokioRuntime),
    )
    .context("创建隧道 QUIC Endpoint 失败")?;

    loop {
        let Some(incoming) = endpoint.accept().await else {
            break;
        };
        let resolver = resolver.clone();
        tokio::spawn(async move {
            match accept_incoming(incoming, handshake_timeout).await {
                Ok(Some(conn)) => {
                    if let Err(err) = dispatch_connection(conn, resolver).await {
                        tracing::debug!(%err, "tunnel QUIC connection ended");
                    }
                }
                Ok(None) => {}
                Err(err) => tracing::debug!(%err, "tunnel QUIC handshake failed"),
            }
        });
    }
    Ok(())
}

async fn accept_incoming(
    incoming: quinn::Incoming,
    handshake_timeout: Duration,
) -> Result<Option<quinn::Connection>> {
    // 与 DoH3 服务端一致：未验证的来源地址先做 Retry 地址验证，降低伪造源放大/握手 CPU。
    let connecting = if !incoming.remote_address_validated() && incoming.may_retry() {
        match incoming.retry() {
            Ok(()) => return Ok(None),
            Err(err) => err.into_incoming(),
        }
    } else {
        incoming
    };
    match timeout(handshake_timeout, connecting).await {
        Ok(Ok(conn)) => Ok(Some(conn)),
        Ok(Err(err)) => Err(anyhow!("隧道 QUIC 握手失败: {err}")),
        Err(_) => Err(anyhow!("隧道 QUIC 握手超时")),
    }
}

async fn dispatch_connection(conn: quinn::Connection, resolver: Arc<Resolver>) -> Result<()> {
    let protocol = conn
        .handshake_data()
        .and_then(|data| data.downcast::<quinn::crypto::rustls::HandshakeData>().ok())
        .and_then(|data| data.protocol);
    match protocol.as_deref() {
        Some(TUNNEL_FRAME_ALPN) => handle_frame_connection(conn, resolver).await,
        Some(b"h3") => handle_h3_connection(conn, resolver).await,
        other => {
            tracing::debug!(?other, "unknown tunnel QUIC ALPN");
            conn.close(VarInt::from_u32(0), b"unsupported ALPN");
            Ok(())
        }
    }
}

async fn handle_frame_connection(conn: quinn::Connection, resolver: Arc<Resolver>) -> Result<()> {
    let src = conn.remote_address().ip();
    loop {
        match conn.accept_bi().await {
            Ok((send, recv)) => {
                let resolver = resolver.clone();
                tokio::spawn(async move {
                    match timeout(
                        Duration::from_secs(6),
                        handle_frame_stream(send, recv, resolver, src),
                    )
                    .await
                    {
                        Ok(Ok(())) => {}
                        Ok(Err(err)) => {
                            tracing::debug!(%src, %err, "tunnel frame stream failed");
                        }
                        Err(_) => tracing::debug!(%src, "tunnel frame stream timeout"),
                    }
                });
            }
            Err(err) => {
                tracing::debug!(%src, %err, "tunnel frame connection closed");
                return Ok(());
            }
        }
    }
}

async fn handle_frame_stream(
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
    resolver: Arc<Resolver>,
    src: IpAddr,
) -> Result<()> {
    let body = match read_frame_body(&mut recv).await {
        Ok(body) => body,
        Err(err) => {
            let _ = write_frame_bytes(
                &mut send,
                &build_response_frame(3, format!("invalid frame: {err}").as_bytes()),
            )
            .await;
            return Ok(());
        }
    };
    let parsed = match parse_request_body(&body) {
        Ok(parsed) => parsed,
        Err(reason) => {
            write_frame_bytes(&mut send, &build_response_frame(3, reason.as_bytes())).await?;
            return Ok(());
        }
    };
    let query = match Message::from_vec(&parsed.dns) {
        Ok(query) => query,
        Err(err) => {
            write_frame_bytes(
                &mut send,
                &build_response_frame(4, format!("invalid DNS wire: {err}").as_bytes()),
            )
            .await?;
            return Ok(());
        }
    };
    let started = Instant::now();
    resolver.metrics.inc_queries();
    if let Err(reason) = resolver.check_peer_frame_auth(
        &parsed.group,
        &parsed.sender,
        parsed.timestamp,
        &parsed.nonce_hex,
        &parsed.token,
    ) {
        resolver.metrics.inc_peer_refused();
        write_frame_bytes(&mut send, &build_response_frame(1, reason.as_bytes())).await?;
        return Ok(());
    }
    match resolver.resolve_from_peer(&parsed.group, &query, src).await {
        Ok(mut response) => {
            resolver.metrics.observe_request_latency(started.elapsed());
            finalize_response(&mut response, &query);
            let wire = response.to_vec().context("编码隧道帧 DNS 响应失败")?;
            write_frame_bytes(&mut send, &build_response_frame(0, &wire)).await?;
        }
        Err(err) => {
            resolver.metrics.observe_request_latency(started.elapsed());
            resolver.metrics.inc_servfail();
            tracing::debug!(%src, error = %format!("{err:#}"), "tunnel frame peer query failed");
            write_frame_bytes(
                &mut send,
                &build_response_frame(2, b"upstream resolution failed"),
            )
            .await?;
        }
    }
    Ok(())
}

async fn handle_h3_connection(conn: quinn::Connection, resolver: Arc<Resolver>) -> Result<()> {
    let src = conn.remote_address().ip();
    let mut h3conn = timeout(
        Duration::from_secs(5),
        h3::server::Connection::new(h3_quinn::Connection::new(conn)),
    )
    .await
    .map_err(|_| anyhow!("隧道 H3 初始化超时"))?
    .map_err(|e| anyhow!("隧道 H3 初始化失败: {e}"))?;
    loop {
        match h3conn.accept().await {
            Ok(Some(request_resolver)) => {
                let resolver = resolver.clone();
                tokio::spawn(async move {
                    match request_resolver.resolve_request().await {
                        Ok((request, stream)) => {
                            match timeout(
                                Duration::from_secs(6),
                                handle_h3_stream(request, stream, resolver, src),
                            )
                            .await
                            {
                                Ok(Ok(())) => {}
                                Ok(Err(err)) => {
                                    tracing::debug!(%src, %err, "tunnel H3 stream failed");
                                }
                                Err(_) => tracing::debug!(%src, "tunnel H3 stream timeout"),
                            }
                        }
                        Err(err) => {
                            tracing::debug!(%src, %err, "tunnel H3 request resolve failed");
                        }
                    }
                });
            }
            Ok(None) => break,
            Err(err) => {
                tracing::debug!(%src, %err, "tunnel H3 connection closed");
                break;
            }
        }
    }
    Ok(())
}

async fn send_h3_response(
    stream: &mut H3ReqStream,
    status: u16,
    content_type: &str,
    body: &[u8],
) -> Result<()> {
    let response = http::Response::builder()
        .status(status)
        .header(http::header::CONTENT_TYPE, content_type)
        .header(http::header::CONTENT_LENGTH, body.len())
        .body(())
        .context("构造 H3 响应失败")?;
    stream
        .send_response(response)
        .await
        .map_err(|e| anyhow!("发送 H3 响应头失败: {e}"))?;
    if !body.is_empty() {
        stream
            .send_data(Bytes::copy_from_slice(body))
            .await
            .map_err(|e| anyhow!("发送 H3 响应体失败: {e}"))?;
    }
    stream
        .finish()
        .await
        .map_err(|e| anyhow!("结束 H3 响应流失败: {e}"))?;
    Ok(())
}

async fn handle_h3_stream(
    request: http::Request<()>,
    mut stream: H3ReqStream,
    resolver: Arc<Resolver>,
    src: IpAddr,
) -> Result<()> {
    if request.uri().path() != TUNNEL_HTTP_PATH {
        send_h3_response(
            &mut stream,
            404,
            "text/plain; charset=utf-8",
            b"not found\n",
        )
        .await?;
        return Ok(());
    }
    let mut body = Vec::new();
    while let Some(mut chunk) = stream
        .recv_data()
        .await
        .map_err(|e| anyhow!("读取 H3 请求体失败: {e}"))?
    {
        while chunk.has_remaining() {
            let slice = chunk.chunk();
            body.extend_from_slice(slice);
            let n = slice.len();
            chunk.advance(n);
            if body.len() > MAX_FRAME_BODY {
                bail!("H3 隧道请求体过大");
            }
        }
    }
    let query = Message::from_vec(&body).context("解析 H3 隧道 DNS 查询失败")?;
    let started = Instant::now();
    resolver.metrics.inc_queries();
    match resolver.check_peer_request(&query) {
        Some(Ok(group)) => match resolver.resolve_from_peer(&group, &query, src).await {
            Ok(mut response) => {
                resolver.metrics.observe_request_latency(started.elapsed());
                finalize_response(&mut response, &query);
                let wire = response.to_vec().context("编码 H3 隧道 DNS 响应失败")?;
                send_h3_response(&mut stream, 200, "application/dns-message", &wire).await?;
            }
            Err(err) => {
                resolver.metrics.observe_request_latency(started.elapsed());
                resolver.metrics.inc_servfail();
                tracing::debug!(%src, error = %format!("{err:#}"), "tunnel H3 peer query failed");
                let wire = dns_error_wire(&query, ResponseCode::ServFail);
                send_h3_response(&mut stream, 200, "application/dns-message", &wire).await?;
            }
        },
        Some(Err(reason)) => {
            resolver.metrics.inc_peer_refused();
            tracing::debug!(%src, %reason, "tunnel H3 peer request rejected");
            let wire = dns_error_wire(&query, ResponseCode::Refused);
            send_h3_response(&mut stream, 200, "application/dns-message", &wire).await?;
        }
        None => {
            send_h3_response(&mut stream, 403, "text/plain; charset=utf-8", b"forbidden").await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_codec_roundtrip_and_rejects_tampering() {
        let dns = b"\x12\x34\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00";
        let frame = encode_request_frame(
            "foreign",
            "node-a",
            1_700_000_000,
            &[0xab; 16],
            b"secret-token-0123456789abcdef",
            dns,
        )
        .unwrap();
        let body_len = u32::from_be_bytes(frame[..4].try_into().unwrap()) as usize;
        assert_eq!(body_len, frame.len() - 4);
        let parsed = parse_request_body(&frame[4..]).unwrap();
        assert_eq!(parsed.group, "foreign");
        assert_eq!(parsed.sender, "node-a");
        assert_eq!(parsed.timestamp, 1_700_000_000);
        assert_eq!(parsed.nonce_hex, "abababababababababababababababab");
        assert_eq!(parsed.token, b"secret-token-0123456789abcdef");
        assert_eq!(parsed.dns, dns);
        let mut bad = frame[4..].to_vec();
        bad[2] = b'X';
        assert!(parse_request_body(&bad).is_err());
        let mut bad_version = frame[4..].to_vec();
        bad_version[6] = 9;
        assert!(parse_request_body(&bad_version).is_err());
    }

    #[test]
    fn response_frame_roundtrip() {
        let frame = build_response_frame(0, b"dns-wire");
        let body_len = u32::from_be_bytes(frame[..4].try_into().unwrap()) as usize;
        let (status, payload) = parse_response_body(&frame[4..4 + body_len]).unwrap();
        assert_eq!(status, 0);
        assert_eq!(payload, b"dns-wire");
        let err = build_response_frame(2, b"upstream resolution failed");
        let (status, payload) = parse_response_body(&err[4..]).unwrap();
        assert_eq!(status, 2);
        assert_eq!(payload, b"upstream resolution failed");
    }
}
