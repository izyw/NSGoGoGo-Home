use std::fmt;
use std::fs::File;
use std::io::{BufReader, Cursor};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use arc_swap::ArcSwap;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use x509_parser::prelude::{FromDer, GeneralName, X509Certificate};

/// 可在运行时热替换的证书存储。
pub struct CertStore {
    current: Arc<ArcSwap<CertifiedKey>>,
    cert_path: PathBuf,
    key_path: PathBuf,
    last_modified: std::sync::Mutex<Option<(SystemTime, SystemTime)>>,
    expires_at: AtomicI64,
}

impl fmt::Debug for CertStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CertStore")
            .field("cert_path", &self.cert_path)
            .field("key_path", &self.key_path)
            .finish()
    }
}

impl CertStore {
    pub fn load(cert_path: &Path, key_path: &Path) -> Result<Arc<Self>> {
        let key = load_key(cert_path, key_path)?;
        let mtimes = file_mtimes(cert_path, key_path);
        let expires_at = expires_in_secs(cert_path)
            .map(|remaining| now_unix() + remaining)
            .unwrap_or(0);
        Ok(Arc::new(Self {
            current: Arc::new(ArcSwap::from_pointee(key)),
            cert_path: cert_path.to_path_buf(),
            key_path: key_path.to_path_buf(),
            last_modified: std::sync::Mutex::new(mtimes),
            expires_at: AtomicI64::new(expires_at),
        }))
    }

    /// 健康检查用：证书到期剩余秒数，直接读内存缓存，不读盘、不解析 X.509。
    pub fn remaining_secs(&self) -> Option<i64> {
        let expires_at = self.expires_at.load(Ordering::Relaxed);
        if expires_at <= 0 {
            None
        } else {
            Some(expires_at - now_unix())
        }
    }

    fn reload_if_changed(&self) -> Result<bool> {
        let mtimes = file_mtimes(&self.cert_path, &self.key_path);
        {
            let guard = self.last_modified.lock().unwrap_or_else(|e| e.into_inner());
            if *guard == mtimes {
                return Ok(false);
            }
        }
        let key = load_key(&self.cert_path, &self.key_path)?;
        let expires_at = expires_in_secs(&self.cert_path)
            .map(|remaining| now_unix() + remaining)
            .unwrap_or(0);
        self.current.store(Arc::new(key));
        self.expires_at.store(expires_at, Ordering::Relaxed);
        let mut guard = self.last_modified.lock().unwrap_or_else(|e| e.into_inner());
        *guard = mtimes;
        Ok(true)
    }

    /// 每 5 秒检查证书文件是否变化，变化后热加载（无需重启监听）。
    pub fn spawn_watcher(self: &Arc<Self>) {
        let store = self.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(5));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                match store.reload_if_changed() {
                    Ok(true) => tracing::info!(
                        cert = %store.cert_path.display(),
                        "TLS certificate reloaded (hot swap)"
                    ),
                    Ok(false) => {}
                    Err(err) => {
                        tracing::warn!(%err, "TLS certificate reload failed; keeping previous certificate")
                    }
                }
            }
        });
    }
}

impl ResolvesServerCert for CertStore {
    fn resolve(&self, _client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.current.load_full())
    }
}

fn file_mtimes(cert_path: &Path, key_path: &Path) -> Option<(SystemTime, SystemTime)> {
    let c = std::fs::metadata(cert_path).ok()?.modified().ok()?;
    let k = std::fs::metadata(key_path).ok()?.modified().ok()?;
    Some((c, k))
}

pub fn load_key(cert_path: &Path, key_path: &Path) -> Result<CertifiedKey> {
    let cert_file =
        File::open(cert_path).with_context(|| format!("打开证书失败: {}", cert_path.display()))?;
    let mut cert_reader = BufReader::new(cert_file);
    let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut cert_reader)
        .collect::<Result<Vec<_>, _>>()
        .with_context(|| format!("解析证书 PEM 失败: {}", cert_path.display()))?;
    if certs.is_empty() {
        bail!("证书文件中没有证书: {}", cert_path.display());
    }

    crate::secure::ensure_private_file(key_path, "TLS 私钥")?;
    let key_file =
        File::open(key_path).with_context(|| format!("打开私钥失败: {}", key_path.display()))?;
    let mut key_reader = BufReader::new(key_file);
    let key: PrivateKeyDer<'static> = rustls_pemfile::private_key(&mut key_reader)
        .with_context(|| format!("解析私钥 PEM 失败: {}", key_path.display()))?
        .ok_or_else(|| anyhow!("私钥文件中没有私钥: {}", key_path.display()))?;

    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let certified = CertifiedKey::from_der(certs, key, &provider)
        .map_err(|e| anyhow!("证书与私钥不匹配或不受支持: {e}"))?;
    certified
        .keys_match()
        .map_err(|e| anyhow!("证书与私钥不匹配: {e}"))?;
    Ok(certified)
}

/// 从证书 PEM 中读取到期时间与 SAN IP。
fn inspect_pem(pem: &[u8]) -> Result<(i64, Vec<IpAddr>)> {
    let mut reader = Cursor::new(pem);
    let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut reader)
        .collect::<Result<Vec<_>, _>>()
        .context("解析证书 PEM 失败")?;
    let der = certs.first().ok_or_else(|| anyhow!("证书 PEM 为空"))?;
    inspect_der(der.as_ref())
}

fn inspect_der(der: &[u8]) -> Result<(i64, Vec<IpAddr>)> {
    let (_, cert) =
        X509Certificate::from_der(der).map_err(|e| anyhow!("解析 X.509 证书失败: {e}"))?;
    let not_after = cert.validity().not_after.timestamp();
    let mut ips = Vec::new();
    if let Some(ext) = cert
        .subject_alternative_name()
        .map_err(|e| anyhow!("读取 SAN 扩展失败: {e}"))?
    {
        for name in &ext.value.general_names {
            if let GeneralName::IPAddress(bytes) = name {
                match bytes.len() {
                    4 => ips.push(IpAddr::V4(Ipv4Addr::new(
                        bytes[0], bytes[1], bytes[2], bytes[3],
                    ))),
                    16 => {
                        let mut arr = [0u8; 16];
                        arr.copy_from_slice(bytes);
                        ips.push(IpAddr::V6(Ipv6Addr::from(arr)));
                    }
                    _ => {}
                }
            }
        }
    }
    Ok((not_after, ips))
}

pub fn expires_in_secs(cert_path: &Path) -> Result<i64> {
    let bytes = std::fs::read(cert_path)
        .with_context(|| format!("读取证书失败: {}", cert_path.display()))?;
    let (not_after, _) = inspect_pem(&bytes)?;
    Ok(not_after - now_unix())
}

pub fn cert_has_ip(cert_path: &Path, ip: IpAddr) -> Result<bool> {
    let bytes = std::fs::read(cert_path)
        .with_context(|| format!("读取证书失败: {}", cert_path.display()))?;
    let (_, ips) = inspect_pem(&bytes)?;
    Ok(ips.contains(&ip))
}

/// 校验 ACME 返回的证书 PEM：必须覆盖指定 IP 且尚未过期，返回剩余秒数。
pub fn validate_new_cert(cert_pem: &str, ip: IpAddr) -> Result<i64> {
    let (not_after, ips) = inspect_pem(cert_pem.as_bytes())?;
    if !ips.contains(&ip) {
        bail!("新证书的 SAN 不包含目标 IP {ip}（SAN: {ips:?}）");
    }
    let remaining = not_after - now_unix();
    if remaining <= 0 {
        bail!("新证书已过期");
    }
    Ok(remaining)
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspect_generated_cert() {
        let certified = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()])
            .expect("generate self-signed cert");
        let pem = certified.cert.pem();
        let (not_after, ips) = inspect_pem(pem.as_bytes()).expect("inspect");
        assert!(not_after > now_unix());
        assert!(ips.contains(&"127.0.0.1".parse().unwrap()));
        assert!(validate_new_cert(&pem, "127.0.0.1".parse().unwrap()).unwrap() > 0);
    }
}
