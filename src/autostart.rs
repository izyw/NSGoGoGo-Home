//! 开机自启与平台识别：Windows 直接通过注册表 API 写入当前用户 `HKCU\...\Run`（登录后自动启动，无需管理员）；
//! 其他平台目前不提供该开关（Linux/OpenWrt 由 systemd/procd/init 管理）。

use std::path::Path;

use serde::Serialize;

pub const RUN_VALUE_NAME: &str = "NSGoGoGoHome";
#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const STARTUP_APPROVED_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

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
    command_line_for(exe, config_path, false)
}

/// 登录启动命令行；`hidden=true` 时附加 `--hidden`，不依赖 launcher.json 也能隐藏到托盘。
pub fn command_line_for(exe: &Path, config_path: &Path, hidden: bool) -> String {
    let mut line = format!("\"{}\" --config \"{}\"", exe.display(), config_path.display());
    if hidden {
        line.push_str(" --hidden");
    }
    line
}

/// 读取启动器偏好中的「启动时隐藏到托盘」，用于把 `--hidden` 写进登录命令行。
#[cfg(windows)]
fn launcher_pref_hidden(config_path: &Path) -> bool {
    let Some(dir) = config_path.parent() else {
        return false;
    };
    let path = dir.join("launcher.json");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|value| {
            value
                .get("hide_on_startup")
                .and_then(|flag| flag.as_bool())
        })
        .unwrap_or(false)
}

pub fn status(_config_path: &Path) -> AutostartStatus {
    #[cfg(windows)]
    {
        let enabled = windows_reg_read().is_some_and(|value| !value.trim().is_empty());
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
        if _enabled {
            let exe = std::env::current_exe().map_err(|err| format!("无法获取程序路径: {err}"))?;
            if !exe.is_file() {
                return Err(format!("程序文件不存在：{}", exe.display()));
            }
            let hidden = launcher_pref_hidden(_config_path);
            let cmd = command_line_for(&exe, _config_path, hidden);
            windows_reg_write(&cmd).map_err(|err| format!("写入开机自启失败: {err}"))?;
            // 清除 Windows 任务管理器“启动应用”里可能残留的禁用标记，确保下次登录会启动。
            delete_startup_approved();
            let stored = windows_reg_read().unwrap_or_default();
            if !stored.contains(&exe.file_name().unwrap_or_default().to_string_lossy().to_string()) {
                return Err(format!(
                    "开机自启写入校验失败（注册表值：{stored}）"
                ));
            }
        } else if windows_reg_read().is_some() {
            windows_reg_delete().map_err(|err| format!("取消开机自启失败: {err}"))?;
            if windows_reg_read().is_some() {
                return Err("取消开机自启后注册表值仍存在".to_string());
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
fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn windows_reg_read() -> Option<String> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_SZ};
    let subkey = to_wide(RUN_KEY);
    let value = to_wide(RUN_VALUE_NAME);
    let mut size = 0u32;
    let rc = unsafe {
        RegGetValueW(
            windows_sys::Win32::System::Registry::HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if rc != 0 || size == 0 {
        return None;
    }
    let mut buf = vec![0u16; (size as usize).div_ceil(2)];
    let mut out_size = size;
    let rc = unsafe {
        RegGetValueW(
            windows_sys::Win32::System::Registry::HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut out_size,
        )
    };
    if rc != 0 {
        return None;
    }
    let len = (out_size as usize / 2).min(buf.len());
    let text = String::from_utf16_lossy(&buf[..len]);
    Some(text.trim_end_matches('\0').to_string())
}

#[cfg(windows)]
fn windows_reg_write(value: &str) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{RegSetKeyValueW, REG_SZ};
    let subkey = to_wide(RUN_KEY);
    let name = to_wide(RUN_VALUE_NAME);
    let data = to_wide(value);
    let rc = unsafe {
        RegSetKeyValueW(
            windows_sys::Win32::System::Registry::HKEY_CURRENT_USER,
            subkey.as_ptr(),
            name.as_ptr(),
            REG_SZ,
            data.as_ptr().cast(),
            (data.len() * std::mem::size_of::<u16>()) as u32,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(format!("RegSetKeyValueW 返回错误码 {rc}"))
    }
}

#[cfg(windows)]
fn windows_reg_delete() -> Result<(), String> {
    use windows_sys::Win32::System::Registry::RegDeleteKeyValueW;
    let subkey = to_wide(RUN_KEY);
    let name = to_wide(RUN_VALUE_NAME);
    let rc = unsafe {
        RegDeleteKeyValueW(
            windows_sys::Win32::System::Registry::HKEY_CURRENT_USER,
            subkey.as_ptr(),
            name.as_ptr(),
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(format!("RegDeleteKeyValueW 返回错误码 {rc}"))
    }
}

#[cfg(windows)]
fn delete_startup_approved() {
    use windows_sys::Win32::System::Registry::RegDeleteKeyValueW;
    let subkey = to_wide(STARTUP_APPROVED_KEY);
    let name = to_wide(RUN_VALUE_NAME);
    unsafe {
        let _ = RegDeleteKeyValueW(
            windows_sys::Win32::System::Registry::HKEY_CURRENT_USER,
            subkey.as_ptr(),
            name.as_ptr(),
        );
    }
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
        assert!(!line.contains("--hidden"));
    }

    #[test]
    fn hidden_command_line_includes_hidden_flag() {
        let line = command_line_for(
            Path::new(r"C:\Program Files\NSGoGoGo Home\NSGoGoGo-Home.exe"),
            Path::new(r"C:\Users\me\AppData\Local\NSGoGoGo Home\config.toml"),
            true,
        );
        assert!(line.ends_with(" --hidden"));
    }

    #[test]
    fn platform_is_known() {
        assert!(!platform().is_empty());
    }
}
