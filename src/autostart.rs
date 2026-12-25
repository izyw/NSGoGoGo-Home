//! 开机自启与平台识别：Windows 使用当前用户 `HKCU\\...\\Run` 注册表项（登录后自动启动，无需管理员）；
//! 其他平台目前不提供该开关（Linux/OpenWrt 由 systemd/procd/init 管理）。

use std::path::Path;

use serde::Serialize;

pub const RUN_VALUE_NAME: &str = "NSGoGoGoHome";
#[cfg(windows)]
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

#[derive(Debug, Clone, Serialize)]
pub struct AutostartStatus {
    pub supported: bool,
    pub enabled: bool,
    pub mechanism: &'static str,
}

pub fn platform() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "linux") {
        if Path::new("/etc/openwrt_release").exists() {
            "openwrt"
        } else {
            "linux"
        }
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "unknown"
    }
}

/// Windows 注册表 Run 项的命令行：默认启动小窗口模式（不带 `--server`），并携带配置文件路径。
pub fn command_line(exe: &Path, config_path: &Path) -> String {
    format!("\"{}\" --config \"{}\"", exe.display(), config_path.display())
}

pub fn status(_config_path: &Path) -> AutostartStatus {
    #[cfg(windows)]
    {
        let enabled = windows_reg_query().unwrap_or(false);
        AutostartStatus {
            supported: true,
            enabled,
            mechanism: "hkcu-run",
        }
    }
    #[cfg(not(windows))]
    {
        AutostartStatus {
            supported: false,
            enabled: false,
            mechanism: "unsupported",
        }
    }
}

pub fn set(_enabled: bool, _config_path: &Path) -> Result<AutostartStatus, String> {
    #[cfg(windows)]
    {
        let exe = std::env::current_exe().map_err(|err| format!("无法获取程序路径: {err}"))?;
        let cmd = command_line(&exe, _config_path);
        if _enabled {
            let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
            let reg = format!("{root}\\System32\\reg.exe");
            let out = hidden_command(&reg)
                .args([
                    "add", RUN_KEY, "/v", RUN_VALUE_NAME, "/t", "REG_SZ", "/d", &cmd, "/f",
                ])
                .output()
                .map_err(|err| format!("调用 reg.exe 失败: {err}"))?;
            if !out.status.success() {
                return Err(format!(
                    "写入开机自启失败: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
        } else if windows_reg_query().unwrap_or(false) {
            let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
            let reg = format!("{root}\\System32\\reg.exe");
            let out = hidden_command(&reg)
                .args(["delete", RUN_KEY, "/v", RUN_VALUE_NAME, "/f"])
                .output()
                .map_err(|err| format!("调用 reg.exe 失败: {err}"))?;
            if !out.status.success() {
                return Err(format!(
                    "取消开机自启失败: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
        }
        Ok(status(_config_path))
    }
    #[cfg(not(windows))]
    {
        Err("仅 Windows 版支持开机自启开关".to_string())
    }
}

#[cfg(windows)]
fn hidden_command(program: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = std::process::Command::new(program);
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

#[cfg(windows)]
fn windows_reg_query() -> Option<bool> {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let reg = format!("{root}\\System32\\reg.exe");
    let out = hidden_command(&reg)
        .args(["query", RUN_KEY, "/v", RUN_VALUE_NAME])
        .output()
        .ok()?;
    Some(out.status.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line_quotes_exe_and_config() {
        let line = command_line(
            Path::new(r"C:\Program Files\NSGoGoGo Home\NSGoGoGo-Home.exe"),
            Path::new(r"C:\Users\me\AppData\Local\NSGoGoGo Home\config.toml"),
        );
        assert!(line.starts_with('"'));
        assert!(line.contains(r#"" --config ""#));
        assert!(line.ends_with('"'));
        assert!(!line.contains("--server"));
    }

    #[test]
    fn platform_is_known() {
        assert!(!platform().is_empty());
    }
}
