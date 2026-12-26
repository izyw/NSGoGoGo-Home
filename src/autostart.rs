//! 开机自启与平台识别：Windows 同时写入当前用户 `HKCU\...\Run` 和启动文件夹备用 `.vbs`
//! （两者都带 `--config <路径> [--hidden]`，互为保险；重复启动由启动器单实例逻辑静默处理），
//! 其他平台目前不提供该开关（Linux/OpenWrt 由 systemd/procd/init 管理）。

use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;

use serde::Serialize;

pub const RUN_VALUE_NAME: &str = "NSGoGoGoHome";
#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const STARTUP_APPROVED_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
#[cfg(windows)]
const STARTUP_SCRIPT_NAME: &str = "NSGoGoGoHome.vbs";

#[derive(Debug, Clone, Serialize)]
pub struct AutostartStatus {
    pub supported: bool,
    pub enabled: bool,
    pub mechanism: &'static str,
    /// 当前 Run 注册表中保存的命令行（用于面板自检）。
    #[serde(default)]
    pub command: String,
    /// 启动文件夹备用脚本是否存在且与当前程序/配置一致。
    #[serde(default)]
    pub backup_script: bool,
    /// 已启用但注册表命令/备用脚本与当前程序不一致（会被自动修复）。
    #[serde(default)]
    pub needs_repair: bool,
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
        let exe = std::env::current_exe().ok();
        let hidden = launcher_pref_hidden(_config_path);
        let expected = exe
            .as_ref()
            .map(|program| command_line_for(program, _config_path, hidden))
            .unwrap_or_default();
        let stored = windows_reg_read().unwrap_or_default();
        let run_ok = !expected.is_empty() && stored.eq_ignore_ascii_case(&expected);
        let script_ok = !expected.is_empty() && startup_vbs_matches(&expected);
        let script_exists = startup_vbs_path().is_some_and(|path| path.exists());
        let enabled = !stored.trim().is_empty() || script_exists;
        let needs_repair = enabled && exe.is_some() && (!run_ok || !script_ok);
        AutostartStatus {
            supported: true,
            enabled,
            mechanism: "hkcu-run+startup-vbs",
            command: stored,
            backup_script: script_ok,
            needs_repair,
        }
    }
    #[cfg(not(windows))]
    {
        AutostartStatus {
            supported: false,
            enabled: false,
            mechanism: "unsupported",
            command: String::new(),
            backup_script: false,
            needs_repair: false,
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
            if !stored.eq_ignore_ascii_case(&cmd) {
                return Err(format!(
                    "开机自启写入校验失败（注册表值：{stored}，期望：{cmd}）"
                ));
            }
            // 启动文件夹备用脚本：即使 Run 项被启动项管理工具禁用或丢失，Explorer 仍会执行它。
            if let Err(err) = write_startup_vbs(&exe, _config_path, hidden) {
                autostart_log(&format!("startup vbs write failed: {err}"));
            }
        } else {
            let mut errors = Vec::new();
            if windows_reg_read().is_some() {
                if let Err(err) = windows_reg_delete() {
                    errors.push(format!("删除注册表 Run 项失败: {err}"));
                } else if windows_reg_read().is_some() {
                    errors.push("取消开机自启后注册表值仍存在".to_string());
                }
            }
            if let Err(err) = remove_startup_vbs() {
                errors.push(format!("删除启动文件夹备用脚本失败: {err}"));
            }
            if !errors.is_empty() {
                return Err(errors.join("；"));
            }
        }
        Ok(status(_config_path))
    }
    #[cfg(not(windows))]
    {
        Err("仅 Windows 版支持开机自启开关".to_string())
    }
}

/// Windows：如果已启用但注册表/备用启动脚本与当前程序路径或 `--hidden` 偏好不一致，自动重写修复。
/// 返回需要写入启动器日志的说明（未启用或无需修复返回 None）。
pub fn ensure_healthy(_config_path: &Path) -> Option<String> {
    #[cfg(windows)]
    {
        let st = status(_config_path);
        if st.enabled && st.needs_repair {
            match set(true, _config_path) {
                Ok(new) if !new.needs_repair => Some("开机自启注册表/备用启动脚本已自动修复".to_string()),
                Ok(new) => Some(format!(
                    "开机自启自动修复不完整（run={} backup_script={}）",
                    !new.command.is_empty(),
                    new.backup_script
                )),
                Err(err) => Some(format!("开机自启自动修复失败：{err}")),
            }
        } else {
            None
        }
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// 面板 Windows 自检：读取 `launcher.log` 最后若干行（非 Windows 返回空）。
pub fn launcher_log_tail(_max_lines: usize) -> Vec<String> {
    #[cfg(windows)]
    {
        let path = crate::config::windows_log_dir().join("launcher.log");
        let Ok(text) = std::fs::read_to_string(path) else {
            return Vec::new();
        };
        let lines: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
        let start = lines.len().saturating_sub(_max_lines.max(1));
        lines[start..].iter().map(|line| line.to_string()).collect()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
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
    if rc == 0 || rc == 2 {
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

#[cfg(windows)]
fn startup_dir() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .map(|p| PathBuf::from(p).join("AppData").join("Roaming"))
        })?;
    Some(
        appdata
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Startup"),
    )
}

#[cfg(windows)]
fn startup_vbs_path() -> Option<PathBuf> {
    startup_dir().map(|dir| dir.join(STARTUP_SCRIPT_NAME))
}

fn startup_vbs_body(command: &str) -> String {
    let escaped = command.replace('"', "\"\"");
    format!("Set sh = CreateObject(\"WScript.Shell\")\r\nsh.Run \"{escaped}\", 0, False\r\n")
}

#[cfg(windows)]
fn write_startup_vbs(exe: &Path, config_path: &Path, hidden: bool) -> Result<(), String> {
    let Some(path) = startup_vbs_path() else {
        return Err("无法定位启动文件夹（APPDATA 未设置）".to_string());
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|err| format!("创建启动文件夹失败：{err}"))?;
    }
    let command = command_line_for(exe, config_path, hidden);
    let body = startup_vbs_body(&command);
    // WSH 读取带 BOM 的 UTF-16LE 可正确处理中文用户名/路径。
    let mut bytes = vec![0xFF, 0xFE];
    for unit in body.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    std::fs::write(&path, bytes).map_err(|err| format!("写入启动脚本失败：{err}"))
}

#[cfg(windows)]
fn remove_startup_vbs() -> Result<(), String> {
    let Some(path) = startup_vbs_path() else {
        return Ok(());
    };
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("删除启动脚本失败：{err}")),
    }
}

#[cfg(windows)]
fn startup_vbs_matches(expected_command: &str) -> bool {
    let Some(path) = startup_vbs_path() else {
        return false;
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return false;
    };
    let body = if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[lo, hi]| u16::from_le_bytes([lo, hi]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    body == startup_vbs_body(expected_command)
}

#[cfg(windows)]
fn autostart_log(message: &str) {
    use std::io::Write;
    let dir = crate::config::windows_log_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("launcher.log"))
    {
        let _ = writeln!(file, "[{stamp}] autostart: {message}");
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
    fn startup_vbs_escapes_quotes_in_command() {
        let command = "\"C:\\Program Files\\NSGoGoGo Home\\NSGoGoGo-Home.exe\" --config \"C:\\Users\\me\\AppData\\Local\\NSGoGoGo Home\\config.toml\" --hidden";
        let body = startup_vbs_body(command);
        assert!(body.contains("CreateObject(\"WScript.Shell\")"));
        assert!(body.contains("\"\"\"C:\\Program Files\\NSGoGoGo Home\\NSGoGoGo-Home.exe\"\" --config \"\"C:\\Users\\me\\AppData\\Local\\NSGoGoGo Home\\config.toml\"\" --hidden\""));
        assert!(body.ends_with("0, False\r\n"));
    }

    #[test]
    fn platform_is_known() {
        assert!(!platform().is_empty());
    }
}
