use std::io::Cursor;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use quinn::crypto::rustls::QuicClientConfig;
use rustls::{ClientConfig, RootCertStore};

/// 共享的 QUIC 客户端传输（用于上游 DoQ / DoH3）。
/// 一个上游实例持有一个 endpoint；连接池保存在具体 Transport 中。
pub struct QuicTransport {
    endpoint: quinn::Endpoint,
    config: quinn::ClientConfig,
    addr: SocketAddr,
    host: String,
}

impl QuicTransport {
    pub fn new(addr: SocketAddr, host: &str, alpn: &[u8], timeout: Duration) -> Result<Self> {
        Self::new_with_ca(addr, host, alpn, timeout, None)
    }

    /// 与 `new` 相同，但可选地把私有/自签 CA 证书追加到信任库（双机隧道测试或私有部署）。
    pub fn new_with_ca(
        addr: SocketAddr,
        host: &str,
        alpn: &[u8],
        timeout: Duration,
        ca_cert_path: Option<&Path>,
    ) -> Result<Self> {
        let host = host.trim();
        if host.is_empty() {
            anyhow::bail!("QUIC 客户端缺少证书校验主机名/SNI");
        }
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        if let Some(path) = ca_cert_path {
            let pem = std::fs::read(path)
                .with_context(|| format!("读取 QUIC CA 证书失败: {}", path.display()))?;
            let mut reader = Cursor::new(pem);
            let mut added = 0usize;
            for cert in rustls_pemfile::certs(&mut reader) {
                let cert = cert.context("解析 QUIC CA 证书失败")?;
                roots
                    .add(cert)
                    .with_context(|| format!("加载 QUIC CA 证书失败: {}", path.display()))?;
                added += 1;
            }
            if added == 0 {
                anyhow::bail!("QUIC CA 证书文件不含 PEM 证书: {}", path.display());
            }
        }
        #[allow(deprecated)]
        let mut tls = ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        // 仅做 1-RTT TLS 1.3 会话恢复（复用服务端 ticketer），缩短 H3 重连握手；不开启 0-RTT。
        tls.resumption = rustls::client::Resumption::in_memory_sessions(64);
        tls.alpn_protocols = vec![alpn.to_vec()];
        let crypto =
            QuicClientConfig::try_from(tls).context("构造 QUIC TLS 配置失败（ALPN/证书）")?;
        let mut config = quinn::ClientConfig::new(Arc::new(crypto));
        let mut transport = quinn::TransportConfig::default();
        // 跨国路径丢包/带宽抖动常见；BBR 更适应高 BDP 路径，提升 DoH3/DoQ 上游尾部吞吐。
        transport.congestion_controller_factory(Arc::new(quinn::congestion::BbrConfig::default()));
        transport.keep_alive_interval(Some(Duration::from_secs(25)));
        transport.max_idle_timeout(Some(
            Duration::from_secs(1800)
                .try_into()
                .context("设置 QUIC idle timeout 失败")?,
        ));
        config.transport_config(Arc::new(transport));
        let bind: SocketAddr = if addr.is_ipv6() {
            "[::]:0".parse().context("构造 IPv6 本地绑定地址失败")?
        } else {
            "0.0.0.0:0".parse().context("构造 IPv4 本地绑定地址失败")?
        };
        let endpoint = quinn::Endpoint::client(bind).context("创建 QUIC endpoint 失败")?;
        let _ = timeout;
        Ok(Self {
            endpoint,
            config,
            addr,
            host: host.to_string(),
        })
    }

    pub async fn connect(&self, timeout: Duration) -> Result<quinn::Connection> {
        let connecting = self
            .endpoint
            .connect_with(self.config.clone(), self.addr, &self.host)
            .context("发起 QUIC 连接失败")?;
        let connection = tokio::time::timeout(timeout, connecting)
            .await
            .context("QUIC 连接超时")?
            .context("QUIC 握手失败")?;
        Ok(connection)
    }
}
