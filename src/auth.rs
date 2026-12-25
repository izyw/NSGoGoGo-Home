//! 管理面板账号：默认 admin / admin，PBKDF2-HMAC-SHA256 加盐存储。
//!
//! 账号文件位于 `data_dir/admin.json`（0600）。首次启动自动创建默认账号并标记
//! `must_change=true`；面板登录后提示修改默认密码。

use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use ring::pbkdf2;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

use crate::util::{hex_decode, hex_encode, unix_secs};

const ITERATIONS: u32 = 100_000;
const SALT_LEN: usize = 16;
const HASH_LEN: usize = 32;
const MIN_PASSWORD_LEN: usize = 6;
const MAX_PASSWORD_LEN: usize = 128;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminAccount {
    pub username: String,
    pub salt_hex: String,
    pub hash_hex: String,
    pub iterations: u32,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub must_change: bool,
}

impl AdminAccount {
    pub fn default_admin() -> Result<Self> {
        Self::with_password("admin", "admin").map(|mut account| {
            account.must_change = true;
            account
        })
    }

    pub fn with_password(username: &str, password: &str) -> Result<Self> {
        let salt = random_bytes(SALT_LEN)?;
        let hash = derive(password.as_bytes(), &salt, ITERATIONS)?;
        Ok(Self {
            username: username.to_string(),
            salt_hex: hex_encode(&salt),
            hash_hex: hex_encode(&hash),
            iterations: ITERATIONS,
            updated_at: unix_secs(),
            must_change: false,
        })
    }

    pub fn load(path: &Path) -> Result<Option<Self>> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                return Err(err).with_context(|| format!("读取管理员账号失败: {}", path.display()));
            }
        };
        let account: Self = serde_json::from_str(&text)
            .with_context(|| format!("解析管理员账号失败: {}", path.display()))?;
        account.check()?;
        Ok(Some(account))
    }

    /// 读取已有账号；不存在时创建默认 admin/admin 并落盘（0600）。
    pub fn load_or_create(path: &Path) -> Result<Self> {
        if let Some(account) = Self::load(path)? {
            return Ok(account);
        }
        let account = Self::default_admin()?;
        account.save(path)?;
        tracing::warn!(
            path = %path.display(),
            "已创建默认管理员账号 admin/admin（请登录后尽快修改密码）"
        );
        Ok(account)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.check()?;
        let data = serde_json::to_vec_pretty(self).context("编码管理员账号失败")?;
        crate::secure::write_atomic(path, &data, 0o600)
            .with_context(|| format!("写入管理员账号失败: {}", path.display()))
    }

    fn check(&self) -> Result<()> {
        if self.username.trim().is_empty() {
            bail!("管理员用户名不能为空");
        }
        let salt =
            hex_decode(&self.salt_hex).ok_or_else(|| anyhow::anyhow!("管理员账号 salt 无效"))?;
        let hash =
            hex_decode(&self.hash_hex).ok_or_else(|| anyhow::anyhow!("管理员账号 hash 无效"))?;
        if salt.len() < 8 || hash.len() != HASH_LEN {
            bail!("管理员账号 salt/hash 长度无效");
        }
        if self.iterations < 10_000 || self.iterations > 10_000_000 {
            bail!("管理员账号迭代次数无效");
        }
        Ok(())
    }

    pub fn verify(&self, username: &str, password: &str) -> bool {
        if self.username != username || password.is_empty() || password.len() > MAX_PASSWORD_LEN {
            return false;
        }
        let (Some(salt), Some(hash)) = (hex_decode(&self.salt_hex), hex_decode(&self.hash_hex))
        else {
            return false;
        };
        let Ok(iterations) = NonZeroU32::try_from(self.iterations) else {
            return false;
        };
        pbkdf2::verify(
            pbkdf2::PBKDF2_HMAC_SHA256,
            iterations,
            &salt,
            password.as_bytes(),
            &hash,
        )
        .is_ok()
    }

    /// 校验当前密码并更新为新密码；成功后清除 must_change。
    pub fn change_password(&mut self, current: &str, new: &str, path: &Path) -> Result<()> {
        if !self.verify(&self.username, current) {
            bail!("当前密码不正确");
        }
        validate_new_password(new)?;
        let salt = random_bytes(SALT_LEN)?;
        let hash = derive(new.as_bytes(), &salt, ITERATIONS)?;
        self.salt_hex = hex_encode(&salt);
        self.hash_hex = hex_encode(&hash);
        self.iterations = ITERATIONS;
        self.updated_at = unix_secs();
        self.must_change = false;
        self.save(path)?;
        Ok(())
    }
}

pub fn validate_new_password(password: &str) -> Result<()> {
    let len = password.chars().count();
    if len < MIN_PASSWORD_LEN {
        bail!("新密码至少需要 {MIN_PASSWORD_LEN} 位");
    }
    if len > MAX_PASSWORD_LEN {
        bail!("新密码不能超过 {MAX_PASSWORD_LEN} 位");
    }
    Ok(())
}

fn derive(password: &[u8], salt: &[u8], iterations: u32) -> Result<Vec<u8>> {
    let iterations = NonZeroU32::try_from(iterations).context("PBKDF2 迭代次数不能为 0")?;
    let mut out = vec![0u8; HASH_LEN];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        iterations,
        salt,
        password,
        &mut out,
    );
    Ok(out)
}

fn random_bytes(len: usize) -> Result<Vec<u8>> {
    let mut buf = vec![0u8; len];
    SystemRandom::new()
        .fill(&mut buf)
        .map_err(|_| anyhow::anyhow!("系统随机数生成失败"))?;
    Ok(buf)
}

/// 生成随机会话令牌（32 字节十六进制）。
pub fn random_token() -> Result<String> {
    Ok(hex_encode(&random_bytes(32)?))
}

pub struct AdminStore {
    path: PathBuf,
    account: std::sync::RwLock<AdminAccount>,
}

impl AdminStore {
    pub fn load_or_create(path: PathBuf) -> Result<Self> {
        let account = AdminAccount::load_or_create(&path)?;
        Ok(Self {
            path,
            account: std::sync::RwLock::new(account),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn snapshot(&self) -> AdminAccount {
        self.account
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn verify(&self, username: &str, password: &str) -> bool {
        self.account
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .verify(username, password)
    }

    pub fn change_password(&self, current: &str, new: &str) -> Result<()> {
        let mut account = self
            .account
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        account.change_password(current, new, &self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "nsgg-home-admin-{tag}-{}-{}.json",
            std::process::id(),
            rand::random::<u32>()
        ))
    }

    #[test]
    fn default_admin_login_and_password_change() {
        let path = temp_path("default");
        let account = AdminAccount::load_or_create(&path).unwrap();
        assert!(account.must_change);
        assert!(account.verify("admin", "admin"));
        assert!(!account.verify("admin", "wrong"));
        assert!(!account.verify("root", "admin"));

        let store = AdminStore::load_or_create(path.clone());
        // 已存在：不应重建默认账号
        let store = store.unwrap();
        assert!(store.verify("admin", "admin"));
        assert!(store.change_password("admin", "NewPass123").is_ok());
        assert!(store.verify("admin", "NewPass123"));
        assert!(!store.verify("admin", "admin"));

        let reloaded = AdminAccount::load(&path).unwrap().unwrap();
        assert!(reloaded.verify("admin", "NewPass123"));
        assert!(!reloaded.must_change);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn rejects_short_new_password() {
        let mut account = AdminAccount::with_password("admin", "admin").unwrap();
        let path = temp_path("short");
        account.save(&path).unwrap();
        assert!(account.change_password("admin", "123", &path).is_err());
        assert!(account.verify("admin", "admin"));
        std::fs::remove_file(&path).ok();
        assert!(validate_new_password("12345").is_err());
        assert!(validate_new_password("123456").is_ok());
    }
}
