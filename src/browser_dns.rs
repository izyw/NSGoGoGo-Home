//! Windows 浏览器内置安全 DNS（DoH）只读检测：读取 Chrome / Edge 用户配置中的
//! `dns_over_https`。当 mode = "secure" 时，浏览器会自行直连 DoH 服务器解析域名，
//! 绕过 Windows 系统 DNS 与 NSGoGoGo Home；网络体检据此给出关闭/调整步骤。
//! 仅读取当前用户 `%LOCALAPPDATA%` 下的 Preferences 文件，不修改浏览器配置。

use std::path::Path;

#[derive(Debug, Clone)]
pub struct BrowserDohSetting {
    pub browser: String,
    pub profile: String,
    pub mode: String,
    pub template: String,
}

fn scan_doh_file(
    path: &Path,
    browser: &str,
    profile: &str,
    out: &mut Vec<BrowserDohSetting>,
) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return;
    };
    let Some(doh) = value.get("dns_over_https") else {
        return;
    };
    let mode = doh
        .get("mode")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string();
    let template = doh
        .get("templates")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string();
    // Chrome 159 把 dns_over_https 存在 User Data\Local State；旧版/其它配置可能在 Profile\Preferences。
    // 两种位置都扫，同一浏览器+模板只记一次。
    if out.iter().any(|item| {
        item.browser == browser && item.template == template && item.mode == mode
    }) {
        return;
    }
    out.push(BrowserDohSetting {
        browser: browser.to_string(),
        profile: profile.to_string(),
        mode,
        template,
    });
}

fn scan_user_data(root: &Path, browser: &str, out: &mut Vec<BrowserDohSetting>) {
    if !root.is_dir() {
        return;
    }
    scan_doh_file(&root.join("Local State"), browser, "Local State", out);
    let mut profiles: Vec<String> = vec!["Default".to_string()];
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("Profile ") {
                profiles.push(name);
            }
        }
    }
    for profile in profiles {
        let prefs = root.join(&profile).join("Preferences");
        scan_doh_file(&prefs, browser, &profile, out);
    }
}

pub fn detect_browser_doh_settings() -> Vec<BrowserDohSetting> {
    #[cfg(target_os = "windows")]
    {
        let Some(local) = std::env::var_os("LOCALAPPDATA") else {
            return Vec::new();
        };
        let base = std::path::PathBuf::from(local);
        let mut out = Vec::new();
        scan_user_data(
            &base.join("Google").join("Chrome").join("User Data"),
            "Chrome",
            &mut out,
        );
        scan_user_data(
            &base.join("Microsoft").join("Edge").join("User Data"),
            "Edge",
            &mut out,
        );
        out
    }
    #[cfg(not(target_os = "windows"))]
    {
        Vec::new()
    }
}
