use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use instant_acme::{
    Account, AccountCredentials, AuthorizationStatus, ChallengeType, Identifier, NewAccount,
    NewOrder, OrderStatus, RetryPolicy,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tracing::{error, info, warn};

use crate::cert;
use crate::config::AcmeConfig;

#[derive(Clone, Default)]
pub struct ChallengeStore {
    inner: Arc<Mutex<HashMap<String, String>>>,
}

impl ChallengeStore {
    pub async fn insert(&self, token: String, key_authorization: String) {
        self.inner.lock().await.insert(token, key_authorization);
    }

    pub async fn get(&self, token: &str) -> Option<String> {
        self.inner.lock().await.get(token).cloned()
    }
}

/// 启动一个只用于 ACME HTTP-01 挑战的临时 HTTP 服务器。
pub async fn spawn_http01_server(
    bind: SocketAddr,
    store: ChallengeStore,
) -> Result<(JoinHandle<()>, SocketAddr)> {
    let listener = TcpListener::bind(bind)
        .await
        .with_context(|| format!("绑定 ACME HTTP-01 端口失败: {bind}"))?;
    let local = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _peer)) => {
                    let store = store.clone();
                    tokio::spawn(async move {
                        if let Err(err) = serve_challenge_connection(stream, store).await {
                            tracing::debug!(%err, "HTTP-01 连接处理失败");
                        }
                    });
                }
                Err(err) => {
                    warn!(%err, "HTTP-01 accept 失败");
                    break;
                }
            }
        }
    });
    Ok((handle, local))
}

async fn serve_challenge_connection(mut stream: TcpStream, store: ChallengeStore) -> Result<()> {
    let mut buf = [0u8; 4096];
    let n = tokio::time::timeout(Duration::from_secs(3), stream.read(&mut buf))
        .await
        .context("读取 HTTP-01 请求超时")??;
    let request = String::from_utf8_lossy(&buf[..n]);
    let first_line = request.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let path = target.split('?').next().unwrap_or("");

    let (status, body) = if method == "GET" {
        if let Some(token) = path.strip_prefix("/.well-known/acme-challenge/") {
            match store.get(token).await {
                Some(value) => ("200 OK", value),
                None => ("404 Not Found", "not found".to_string()),
            }
        } else {
            ("404 Not Found", "not found".to_string())
        }
    } else {
        ("405 Method Not Allowed", "method not allowed".to_string())
    };

    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await?;
    Ok(())
}

/// 后台证书管理任务：启动时立即检查一次，之后按 check_interval 周期检查。
pub async fn run_manager(cfg: AcmeConfig, cert_path: PathBuf, key_path: PathBuf) {
    let interval = Duration::from_secs(cfg.check_interval_secs.max(10));
    loop {
        // 兜底：即使上次续期后 close 钩子失败，也在每个周期把 80 端口重新关上。
        if let Err(err) = close_80_if_configured(&cfg).await {
            error!(%err, "关闭 80 端口失败，将在下个周期重试");
        }
        match ensure_certificate(&cfg, &cert_path, &key_path).await {
            Ok(true) => info!(cert = %cert_path.display(), "ACME certificate installed/updated"),
            Ok(false) => {}
            Err(err) => error!(%err, "ACME 证书检查/续期失败"),
        }
        tokio::time::sleep(interval).await;
    }
}

async fn close_80_if_configured(cfg: &AcmeConfig) -> Result<()> {
    match cfg.close_80_command.as_deref() {
        Some(cmd) => run_hook(cmd, "close_80").await,
        None => Ok(()),
    }
}

/// 如果证书缺失、即将到期或未覆盖当前公网 IP，则立即签发一次。
pub async fn ensure_certificate(
    cfg: &AcmeConfig,
    cert_path: &Path,
    key_path: &Path,
) -> Result<bool> {
    let public_ip = resolve_public_ip(cfg).await?;
    let threshold = (cfg.renew_before_hours as i64) * 3600;
    let expires = cert::expires_in_secs(cert_path).ok();
    let has_ip = cert::cert_has_ip(cert_path, public_ip).unwrap_or(false);
    if !needs_renewal(expires, has_ip, threshold) {
        return Ok(false);
    }

    info!(
        ip = %public_ip,
        expires_in_secs = ?expires,
        has_ip,
        "ACME renewal triggered"
    );
    issue_and_install(cfg, public_ip, cert_path, key_path).await?;
    Ok(true)
}

fn needs_renewal(expires_in_secs: Option<i64>, has_ip: bool, threshold_secs: i64) -> bool {
    if !has_ip {
        return true;
    }
    match expires_in_secs {
        Some(secs) => secs <= threshold_secs,
        None => true,
    }
}

async fn issue_and_install(
    cfg: &AcmeConfig,
    ip: IpAddr,
    cert_path: &Path,
    key_path: &Path,
) -> Result<()> {
    let store = ChallengeStore::default();
    let bind: SocketAddr = cfg.http01_bind.parse().context("acme.http01_bind 不合法")?;
    let (server_handle, local_addr) = spawn_http01_server(bind, store.clone()).await?;
    info!(%local_addr, "HTTP-01 challenge server started");

    if let Some(cmd) = cfg.open_80_command.as_deref()
        && let Err(err) = run_hook(cmd, "open_80").await
    {
        server_handle.abort();
        return Err(err);
    }

    let result = issue_order(cfg, ip, store, cert_path, key_path).await;

    let close_result = match cfg.close_80_command.as_deref() {
        Some(cmd) => run_hook(cmd, "close_80").await,
        None => Ok(()),
    };
    server_handle.abort();
    result?;
    close_result?;
    Ok(())
}

async fn issue_order(
    cfg: &AcmeConfig,
    ip: IpAddr,
    store: ChallengeStore,
    cert_path: &Path,
    key_path: &Path,
) -> Result<()> {
    let account = load_or_create_account(cfg).await?;
    let identifiers = [Identifier::Ip(ip)];
    let mut order = account
        .new_order(&NewOrder::new(&identifiers).profile(&cfg.profile))
        .await
        .context("创建 ACME 订单失败")?;

    let mut authz_stream = order.authorizations();
    while let Some(result) = authz_stream.next().await {
        let mut authz = result.context("获取 ACME 授权失败")?;
        match authz.status {
            AuthorizationStatus::Pending => {}
            AuthorizationStatus::Valid => continue,
            other => bail!("ACME 授权状态异常: {other:?}"),
        }
        let mut challenge = authz
            .challenge(ChallengeType::Http01)
            .ok_or_else(|| anyhow!("该 ACME 授权没有 HTTP-01 挑战"))?;
        let token = challenge.token.clone();
        let key_authorization = challenge.key_authorization().as_str().to_string();
        store.insert(token, key_authorization).await;
        challenge
            .set_ready()
            .await
            .context("通知 ACME 挑战就绪失败")?;
    }

    let retry = RetryPolicy::default()
        .initial_delay(Duration::from_secs(1))
        .timeout(Duration::from_secs(120));
    let status = order
        .poll_ready(&retry)
        .await
        .context("等待 ACME 订单就绪失败")?;
    if status != OrderStatus::Ready {
        bail!("ACME 订单未就绪，状态: {status:?}");
    }

    let key_pem = order.finalize().await.context("ACME 订单 finalize 失败")?;
    let cert_pem = order
        .poll_certificate(&retry)
        .await
        .context("获取 ACME 证书失败")?;

    let remaining = cert::validate_new_cert(&cert_pem, ip)?;
    info!(ip = %ip, remaining_secs = remaining, "ACME certificate issued");

    if let Some(parent) = key_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if let Some(parent) = cert_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::secure::write_atomic(key_path, key_pem.as_bytes(), 0o600)?;
    crate::secure::write_atomic(cert_path, cert_pem.as_bytes(), 0o644)?;
    Ok(())
}

async fn load_or_create_account(cfg: &AcmeConfig) -> Result<Account> {
    if cfg.account_path.exists() {
        let _ = crate::secure::harden_permissions_best_effort(&cfg.account_path, 0o600);
        let data = std::fs::read(&cfg.account_path)
            .with_context(|| format!("读取 ACME 账户失败: {}", cfg.account_path.display()))?;
        let credentials: AccountCredentials =
            serde_json::from_slice(&data).context("解析 ACME 账户凭据失败")?;
        let builder = account_builder(cfg)?;
        let account = builder
            .from_credentials(credentials)
            .await
            .context("恢复 ACME 账户失败")?;
        return Ok(account);
    }

    let builder = account_builder(cfg)?;
    let (account, credentials) = builder
        .create(
            &NewAccount {
                contact: &[],
                terms_of_service_agreed: true,
                only_return_existing: false,
            },
            cfg.directory_url.clone(),
            None,
        )
        .await
        .context("创建 ACME 账户失败")?;
    if let Some(parent) = cfg.account_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_vec_pretty(&credentials)?;
    crate::secure::write_atomic(&cfg.account_path, &json, 0o600)?;
    Ok(account)
}

fn account_builder(cfg: &AcmeConfig) -> Result<instant_acme::AccountBuilder> {
    match &cfg.ca_root_path {
        Some(root) => Account::builder_with_root(root)
            .with_context(|| format!("加载 ACME 自定义根证书失败: {}", root.display())),
        None => Account::builder().context("创建 ACME 客户端失败"),
    }
}

async fn resolve_public_ip(cfg: &AcmeConfig) -> Result<IpAddr> {
    if let Some(ip) = cfg.ip.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return ip
            .parse::<IpAddr>()
            .with_context(|| format!("acme.ip 不合法: {ip}"));
    }

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()?;
    for url in [
        "http://metadata.tencentyun.com/latest/meta-data/public-ipv4",
        "https://api.ipify.org",
    ] {
        if let Ok(resp) = client.get(url).send().await
            && resp.status().is_success()
            && let Ok(text) = resp.text().await
            && let Ok(ip) = text.trim().parse::<IpAddr>()
        {
            return Ok(ip);
        }
    }
    bail!("无法自动获取公网 IP，请在配置中设置 acme.ip");
}

async fn run_hook(cmd: &str, label: &str) -> Result<()> {
    if label == "open_80" {
        info!(hook = label, command = cmd, "执行 80 端口防火墙钩子");
    } else {
        tracing::debug!(hook = label, command = cmd, "执行 80 端口防火墙钩子");
    }
    let status = Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .status()
        .await
        .with_context(|| format!("执行 {label} 钩子失败: {cmd}"))?;
    if !status.success() {
        bail!("{label} 钩子退出码非 0: {status}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renewal_decision() {
        assert!(needs_renewal(None, true, 86_400));
        assert!(needs_renewal(Some(86_400), true, 86_400));
        assert!(!needs_renewal(Some(86_401), true, 86_400));
        assert!(needs_renewal(Some(500_000), false, 86_400));
    }

    #[tokio::test]
    async fn challenge_server_returns_key_authorization() {
        let store = ChallengeStore::default();
        store
            .insert("tok123".to_string(), "tok123.thumbprint".to_string())
            .await;
        let (handle, addr) = spawn_http01_server("127.0.0.1:0".parse().unwrap(), store)
            .await
            .expect("bind");
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(b"GET /.well-known/acme-challenge/tok123 HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .unwrap();
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await.unwrap();
        let text = String::from_utf8_lossy(&buf);
        assert!(text.contains("200 OK"));
        assert!(text.ends_with("tok123.thumbprint"));
        handle.abort();
    }
}
