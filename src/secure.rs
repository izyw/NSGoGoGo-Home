//! 敏感文件与密钥/token 文件权限工具。
//!
//! 原则：
//! - 密钥、token、ACME 账户等敏感文件创建时就使用最终权限（避免先 0644 再 chmod 的竞态窗口）；
//! - 读取时检查权限，拒绝 world 任意权限与 group 写权限；token 文件允许 0640（root:nsgogogo 服务组只读）；
//! - 原子替换使用同目录唯一临时文件 + rename，失败清理临时文件。

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail};
use rand::RngCore;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_path_for(path: &Path) -> PathBuf {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("secret");
    let tmp_name = format!(".{name}.tmp.{}.{seq}", std::process::id());
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(tmp_name),
        _ => PathBuf::from(tmp_name),
    }
}

/// 检查敏感文件权限是否足够收紧：禁止 world 任意权限与 group 写权限。
/// 允许 0600/0640/0440 这类只读或 root:group 只读形式。
pub fn ensure_private_file(path: &Path, label: &str) -> Result<()> {
    let meta = fs::metadata(path)
        .with_context(|| format!("读取{label}文件元数据失败: {}", path.display()))?;
    if !meta.is_file() {
        bail!("{label}不是普通文件: {}", path.display());
    }
    #[cfg(unix)]
    {
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o007 != 0 || mode & 0o020 != 0 {
            bail!(
                "{label}权限过宽（{:o}）: {}；请设置为 600 或 640（例如 chmod 600 {}）",
                mode,
                path.display(),
                path.display()
            );
        }
    }
    #[cfg(not(unix))]
    let _ = meta;
    Ok(())
}

/// 读取敏感文件前强制检查权限，返回原始文本。
pub fn read_secret_file(path: &Path, label: &str) -> Result<String> {
    ensure_private_file(path, label)?;
    fs::read_to_string(path).with_context(|| format!("读取{label}失败: {}", path.display()))
}

/// 读取敏感文件并去掉首尾空白；空文件报错。
pub fn read_secret_trimmed(path: &Path, label: &str) -> Result<String> {
    let value = read_secret_file(path, label)?.trim().to_string();
    if value.is_empty() {
        bail!("{label}为空: {}", path.display());
    }
    Ok(value)
}

/// 如果文件权限过宽，尽量收紧为指定权限（用于旧版本遗留文件的升级兼容）。
/// 返回是否执行了修改。不会因为 chmod 失败而中断业务，由调用方决定是否记录告警。
pub fn harden_permissions_best_effort(path: &Path, mode: u32) -> bool {
    #[cfg(unix)]
    {
        let Ok(meta) = fs::metadata(path) else {
            return false;
        };
        if meta.permissions().mode() & 0o777 == mode & 0o777 {
            return false;
        }
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).is_ok()
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        false
    }
}

/// 原子替换目标文件；Windows 的 `std::fs::rename` 不能覆盖已存在文件，此时先移除目标再改名。
/// Unix 保持 `rename(2)` 原子替换语义。
pub fn replace_file(tmp: &Path, target: &Path) -> std::io::Result<()> {
    match fs::rename(tmp, target) {
        Ok(()) => Ok(()),
        Err(first_err) => {
            #[cfg(windows)]
            {
                if target.exists() {
                    fs::remove_file(target)?;
                    return fs::rename(tmp, target);
                }
                Err(first_err)
            }
            #[cfg(not(windows))]
            {
                Err(first_err)
            }
        }
    }
}

/// 原子写入文件：临时文件从创建起就是 `mode` 权限，写入并 sync 后 rename。
pub fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> Result<()> {
    #[cfg(not(unix))]
    let _ = mode;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("创建目录失败: {}", parent.display()))?;
    }
    let tmp = temp_path_for(path);
    let result = (|| -> Result<()> {
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        options.mode(mode & 0o777);
        let mut file = options
            .open(&tmp)
            .with_context(|| format!("创建临时文件失败: {}", tmp.display()))?;
        file.write_all(bytes)
            .with_context(|| format!("写入临时文件失败: {}", tmp.display()))?;
        file.sync_all()
            .with_context(|| format!("同步临时文件失败: {}", tmp.display()))?;
        #[cfg(unix)]
        fs::set_permissions(&tmp, fs::Permissions::from_mode(mode & 0o777))
            .with_context(|| format!("设置临时文件权限失败: {}", tmp.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
        return result;
    }
    if let Err(err) = replace_file(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err).with_context(|| format!("原子替换文件失败: {}", path.display()));
    }
    Ok(())
}

/// 生成随机 token（小写十六进制，每个字节两个字符）。
pub fn random_hex(n_bytes: usize) -> String {
    let mut buf = vec![0u8; n_bytes];
    rand::rng().fill_bytes(&mut buf);
    let mut out = String::with_capacity(n_bytes * 2);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in buf {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// 原子写入敏感文件，保留已有文件属主/权限（去掉 world 权限）；用于把新 token 同步到密钥文件。
pub fn write_secret_preserve_owner(path: &Path, value: &str, label: &str) -> Result<()> {
    let meta = fs::metadata(path)
        .with_context(|| format!("读取{label}文件信息失败: {}", path.display()))?;
    if !meta.is_file() {
        bail!("{label}不是普通文件: {}", path.display());
    }
    let data = format!("{}\n", value.trim());
    #[cfg(unix)]
    {
        let mode = (meta.permissions().mode() & 0o777) & !0o007;
        let uid = meta.uid();
        let gid = meta.gid();
        let tmp = temp_path_for(path);
        let result = (|| -> Result<()> {
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&tmp)
                .with_context(|| format!("创建临时文件失败: {}", tmp.display()))?;
            file.write_all(data.as_bytes())?;
            file.sync_all()?;
            drop(file);
            fs::set_permissions(&tmp, fs::Permissions::from_mode(mode))
                .with_context(|| format!("设置临时文件权限失败: {}", tmp.display()))?;
            std::os::unix::fs::chown(&tmp, Some(uid), Some(gid))
                .with_context(|| format!("保持临时文件属主失败: {}", tmp.display()))?;
            Ok(())
        })();
        if let Err(err) = result {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        if let Err(err) = replace_file(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(err).with_context(|| format!("原子替换{label}文件失败: {}", path.display()));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        write_atomic(path, data.as_bytes(), 0o600)
            .with_context(|| format!("原子替换{label}文件失败: {}", path.display()))
    }
}

/// 原地轮换已有的 token/密钥文件：保留原来的 uid/gid 与权限（去掉 world 权限），
/// 使用原子替换，返回新值但不打印到日志。
pub fn rotate_secret_file(path: &Path, label: &str) -> Result<String> {
    let token = random_hex(24);
    write_secret_preserve_owner(path, &token, label)?;
    Ok(token)
}

/// 读取文件的全部字节（内部辅助，供调用方按需使用）。
#[allow(dead_code)]
pub fn read_all(path: &Path) -> Result<Vec<u8>> {
    let mut file =
        fs::File::open(path).with_context(|| format!("打开文件失败: {}", path.display()))?;
    let mut data = Vec::new();
    file.read_to_end(&mut data)
        .with_context(|| format!("读取文件失败: {}", path.display()))?;
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nsgg-secure-{tag}-{}-{}",
            std::process::id(),
            random_hex(4)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn write_atomic_uses_restrictive_mode_and_cleans_temp() {
        let dir = temp_dir("write");
        let path = dir.join("secret.txt");
        write_atomic(&path, b"hello\n", 0o600).unwrap();
        #[cfg(unix)]
        {
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        assert!(
            fs::read_dir(&dir).unwrap().all(|e| !e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".tmp."))
        );
        assert!(read_secret_trimmed(&path, "测试").unwrap() == "hello");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn read_secret_rejects_world_readable_and_group_writable() {
        let dir = temp_dir("perm");
        let path = dir.join("token");
        fs::write(&path, "abcdef\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_secret_file(&path, "Token").is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o660)).unwrap();
        assert!(read_secret_file(&path, "Token").is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        assert!(read_secret_file(&path, "Token").is_ok());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(read_secret_file(&path, "Token").is_ok());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn rotate_preserves_mode_and_changes_value() {
        let dir = temp_dir("rotate");
        let path = dir.join("token");
        fs::write(&path, "old\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        let token = rotate_secret_file(&path, "Token").unwrap();
        assert_eq!(token.len(), 48);
        assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(fs::read_to_string(&path).unwrap().trim(), token);
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);
        fs::remove_dir_all(&dir).unwrap();
    }
}
