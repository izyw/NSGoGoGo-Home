//! 面板可编辑的 Home 设置：国内外上游列表与自动更新配置。
//!
//! 持久化在 `data_dir/home-settings.json`（默认 /var/lib/nsgogogo-home/home-settings.json），
//! `config.toml` 只保存启动参数与默认值；两者在 `Config::load` 时合并，面板修改设置文件后
//! 约 3 秒内自动热重载。

use std::collections::HashSet;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::config::{Config, GroupsConfig, UpstreamConfig};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HomeUpstream {
    /// 稳定标识（面板编辑/删除使用）
    #[serde(default)]
    pub id: String,
    /// 写入 config 的上游名（唯一）
    #[serde(default)]
    pub name: String,
    /// 路由分组：domestic（国内）或 foreign（国外）
    pub group: String,
    /// doh / doh3 / dot / doq
    pub protocol: String,
    /// DoH/DoH3 为 https:// 地址；DoT/DoQ 为主机名
    pub address: String,
    /// 固定引导 IP:端口，避免依赖系统 DNS
    #[serde(default)]
    pub bootstrap: String,
    /// 是否向上游发送 ECS
    #[serde(default = "default_true")]
    pub ecs: bool,
    /// 可选代理（仅 DoH 支持，如 socks5h://127.0.0.1:1070 / http://127.0.0.1:1080）
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub proxy: String,
}

fn default_true() -> bool {
    true
}

/// 面板可修改的自动更新项（其余 update.* 仍来自 config.toml）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct HomeUpdateSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub manifest_url: String,
    #[serde(default)]
    pub auto_install: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HomeSettings {
    #[serde(default)]
    pub upstreams: Vec<HomeUpstream>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<HomeUpdateSettings>,
}

impl Default for HomeSettings {
    fn default() -> Self {
        Self {
            upstreams: default_upstreams(),
            update: None,
        }
    }
}

pub fn default_upstreams() -> Vec<HomeUpstream> {
    vec![
        HomeUpstream {
            id: "alidns".to_string(),
            name: "alidns".to_string(),
            group: "domestic".to_string(),
            protocol: "doh".to_string(),
            address: "https://dns.alidns.com/dns-query".to_string(),
            bootstrap: "223.5.5.5:443".to_string(),
            ecs: true,
            proxy: String::new(),
        },
        HomeUpstream {
            id: "dnspod".to_string(),
            name: "dnspod".to_string(),
            group: "domestic".to_string(),
            protocol: "doh".to_string(),
            address: "https://doh.pub/dns-query".to_string(),
            bootstrap: "1.12.12.12:443".to_string(),
            ecs: true,
            proxy: String::new(),
        },
        HomeUpstream {
            id: "cloudflare".to_string(),
            name: "cloudflare".to_string(),
            group: "foreign".to_string(),
            protocol: "doh".to_string(),
            address: "https://cloudflare-dns.com/dns-query".to_string(),
            bootstrap: "1.1.1.1:443".to_string(),
            ecs: true,
            proxy: String::new(),
        },
        HomeUpstream {
            id: "google".to_string(),
            name: "google".to_string(),
            group: "foreign".to_string(),
            protocol: "doh".to_string(),
            address: "https://dns.google/dns-query".to_string(),
            bootstrap: "8.8.8.8:443".to_string(),
            ecs: true,
            proxy: String::new(),
        },
    ]
}

impl HomeSettings {
    pub fn from_config(cfg: &Config) -> Self {
        let mut upstreams = Vec::new();
        let mut seen = HashSet::new();
        for (group, names) in [
            ("domestic", &cfg.groups.domestic),
            ("foreign", &cfg.groups.foreign),
        ] {
            for name in names {
                if !seen.insert(name.clone()) {
                    continue;
                }
                let Some(up) = cfg.upstreams.iter().find(|u| &u.name == name) else {
                    continue;
                };
                let address = match up.protocol.as_str() {
                    "doh" | "doh3" => up.url.clone().unwrap_or_default(),
                    "udp" | "tcp" => up.host.clone().unwrap_or_default(),
                    _ => up.host.clone().unwrap_or_default(),
                };
                upstreams.push(HomeUpstream {
                    id: up.name.clone(),
                    name: up.name.clone(),
                    group: group.to_string(),
                    protocol: up.protocol.clone(),
                    address,
                    bootstrap: up.bootstrap.clone(),
                    ecs: up.ecs,
                    proxy: up.proxy.clone().unwrap_or_default(),
                });
            }
        }
        Self {
            upstreams,
            update: None,
        }
    }

    /// 从设置文件加载；文件不存在返回 None。
    pub fn load(path: &Path) -> Result<Option<Self>> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("读取 Home 设置文件失败: {}", path.display()));
            }
        };
        let settings: Self = serde_json::from_str(&text)
            .with_context(|| format!("解析 Home 设置文件失败: {}", path.display()))?;
        settings
            .validate()
            .map_err(|err| anyhow::anyhow!("Home 设置文件无效: {err}"))?;
        Ok(Some(settings))
    }

    pub fn load_or_from_config(path: &Path, cfg: &Config) -> Result<Self> {
        if let Some(settings) = Self::load(path)? {
            return Ok(settings);
        }
        let derived = Self::from_config(cfg);
        if derived.upstreams.is_empty() {
            Ok(Self::default())
        } else {
            Ok(derived)
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate().map_err(|err| anyhow::anyhow!(err))?;
        let data = serde_json::to_vec_pretty(self).context("编码 Home 设置失败")?;
        crate::secure::write_atomic(path, &data, 0o640)
            .with_context(|| format!("写入 Home 设置文件失败: {}", path.display()))
    }

    /// 仅结构校验（是否可构建上游池由 Config 校验与 UpstreamPool::new 负责）。
    pub fn validate(&self) -> std::result::Result<(), String> {
        if self.upstreams.is_empty() {
            return Err("至少需要一个上游".to_string());
        }
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        for up in &self.upstreams {
            if up.id.trim().is_empty() {
                return Err("上游 id 不能为空".to_string());
            }
            if !ids.insert(up.id.trim().to_string()) {
                return Err(format!("上游 id 重复: {}", up.id));
            }
            let name = up.name.trim();
            if name.is_empty() {
                return Err(format!("上游 {} 缺少 name", up.id));
            }
            if !names.insert(name.to_string()) {
                return Err(format!("上游 name 重复: {name}"));
            }
            if !matches!(up.group.as_str(), "domestic" | "foreign") {
                return Err(format!("上游 {name} 的分组只能是 domestic 或 foreign"));
            }
            if !matches!(up.protocol.as_str(), "doh" | "doh3" | "dot" | "doq" | "udp" | "tcp") {
                return Err(format!(
                    "上游 {name} 的协议只能是 doh、doh3、dot、doq、udp 或 tcp"
                ));
            }
            let normalized = normalize_upstream(up)?;
            if normalized.bootstrap.is_empty() {
                return Err(format!("上游 {name} 缺少引导 IP（bootstrap）"));
            }
            parse_bootstrap(&normalized.bootstrap, default_port(&normalized))
                .map_err(|err| format!("上游 {name} 的引导地址无效: {err}"))?;
        }
        let domestic = self
            .upstreams
            .iter()
            .filter(|u| u.group == "domestic")
            .count();
        let foreign = self
            .upstreams
            .iter()
            .filter(|u| u.group == "foreign")
            .count();
        if domestic == 0 {
            return Err("至少需要保留一个国内上游".to_string());
        }
        if foreign == 0 {
            return Err("至少需要保留一个国外上游".to_string());
        }
        if let Some(update) = &self.update
            && !update.manifest_url.trim().is_empty()
        {
            let url = update.manifest_url.trim();
            let parsed: reqwest::Url = url
                .parse()
                .map_err(|_| "自动更新地址不是合法 URL".to_string())?;
            if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
                return Err("自动更新地址必须是 http(s):// 地址".to_string());
            }
        }
        Ok(())
    }

    /// 生成运行时配置里的 [[upstreams]] 与 [groups] 列表。
    pub fn to_config_parts(&self) -> Result<(Vec<UpstreamConfig>, GroupsConfig), String> {
        self.validate()?;
        let mut upstreams = Vec::with_capacity(self.upstreams.len());
        let mut groups = GroupsConfig::default();
        for raw in &self.upstreams {
            let up = normalize_upstream(raw)?;
            let (url, host) = match up.protocol.as_str() {
                "doh" | "doh3" => (Some(up.address.clone()), None),
                "udp" | "tcp" => (None, Some(up.address.clone())),
                _ => (None, Some(up.address.clone())),
            };
            let proxy = if up.proxy.trim().is_empty() {
                None
            } else {
                Some(up.proxy.trim().to_string())
            };
            upstreams.push(UpstreamConfig {
                name: up.name.clone(),
                protocol: up.protocol.clone(),
                url,
                host,
                bootstrap: up.bootstrap.clone(),
                ecs: up.ecs,
                timeout_ms: 2500,
                proxy,
            });
            match up.group.as_str() {
                "domestic" => groups.domestic.push(up.name.clone()),
                "foreign" => groups.foreign.push(up.name.clone()),
                _ => unreachable!(),
            }
        }
        Ok((upstreams, groups))
    }

    pub fn apply(&self, cfg: &mut Config) -> Result<(), String> {
        let (upstreams, groups) = self.to_config_parts()?;
        cfg.upstreams = upstreams;
        cfg.groups = groups;
        // Home 不暴露自定义分组/Views；避免旧配置引用已删除的上游而校验失败。
        cfg.groups.custom.clear();
        cfg.views.clear();
        if let Some(update) = &self.update {
            cfg.update.enabled = update.enabled;
            cfg.update.manifest_url = update.manifest_url.trim().to_string();
            cfg.update.auto_install = update.auto_install;
        }
        Ok(())
    }
}

/// Config::load 调用：若 home-settings.json 存在则合并进配置。
pub fn apply_to_config(cfg: &mut Config) -> Result<bool> {
    let Some(path) = cfg.home.settings_file.clone() else {
        return Ok(false);
    };
    let Some(settings) = HomeSettings::load(&path)? else {
        return Ok(false);
    };
    settings
        .apply(cfg)
        .map_err(|err| anyhow::anyhow!("应用 Home 设置失败: {err}"))?;
    tracing::info!(path = %path.display(), upstreams = settings.upstreams.len(), "已应用面板保存的上游/更新设置");
    Ok(true)
}

pub fn settings_path(cfg: &Config) -> std::path::PathBuf {
    cfg.home
        .settings_file
        .clone()
        .unwrap_or_else(|| cfg.home.data_dir.join("home-settings.json"))
}

/// 规整协议 + 地址：DoH 允许省略 https:// 与 /dns-query；DoT/DoQ 去掉协议前缀并只保留主机名。
pub fn normalize_upstream(input: &HomeUpstream) -> std::result::Result<HomeUpstream, String> {
    let protocol = input.protocol.trim().to_ascii_lowercase();
    if !matches!(
        protocol.as_str(),
        "doh" | "doh3" | "dot" | "doq" | "udp" | "tcp"
    ) {
        return Err(format!("不支持的协议: {protocol}"));
    }
    let address = input.address.trim();
    if address.is_empty() {
        return Err("上游地址不能为空".to_string());
    }
    let mut out = input.clone();
    out.protocol = protocol;
    out.proxy = crate::config::normalize_upstream_proxy(&out.protocol, &input.proxy)?;
    if matches!(out.protocol.as_str(), "udp" | "tcp") {
        let target = normalize_plain_address(address, &out.protocol)?;
        out.address = target.clone();
        // 明文上游没有独立 bootstrap；沿用 address 作为连接地址，兼容现有校验与测试按钮。
        out.bootstrap = target;
        return Ok(out);
    }
    out.address = match out.protocol.as_str() {
        "doh" | "doh3" => normalize_doh_address(address)?,
        "dot" | "doq" => normalize_host_address(address, &out.protocol)?,
        _ => unreachable!(),
    };
    let bootstrap = input.bootstrap.trim();
    out.bootstrap = if bootstrap.is_empty() {
        String::new()
    } else {
        parse_bootstrap(bootstrap, default_port(&out))?
    };
    Ok(out)
}

fn normalize_plain_address(address: &str, protocol: &str) -> std::result::Result<String, String> {
    let mut text = address.trim();
    for prefix in ["udp://", "tcp://"] {
        if let Some(rest) = text.strip_prefix(prefix) {
            text = rest;
            break;
        }
    }
    if let Some((before, _)) = text.split_once('/') {
        text = before;
    }
    if text.contains(char::is_whitespace) {
        return Err("明文 DNS 上游地址格式无效".to_string());
    }
    let normalized = parse_bootstrap(text, 53).map_err(|_| {
        format!("{protocol} 上游地址必须是 IP 或 IP:端口（例如 223.5.5.5 或 223.5.5.5:53）")
    })?;
    let addr: std::net::SocketAddr = normalized
        .parse()
        .map_err(|_| "明文 DNS 上游地址无效".to_string())?;
    if addr.ip().is_unspecified() || addr.ip().is_multicast() {
        return Err("明文 DNS 上游地址不能是未指定/组播地址".to_string());
    }
    Ok(normalized)
}

fn normalize_doh_address(address: &str) -> std::result::Result<String, String> {
    if address.len() > 2048 {
        return Err("DoH 地址过长".to_string());
    }
    let mut candidate = address.to_string();
    if let Some(rest) = candidate.strip_prefix("doh://") {
        candidate = format!("https://{rest}");
    }
    if candidate.starts_with("http://") {
        // 家庭网关默认只允许加密上游，避免明文 DNS 泄露。
        return Err("DoH/DoH3 上游必须使用 https://".to_string());
    }
    if !candidate.contains("://") {
        if candidate.contains(char::is_whitespace) || candidate.contains('/') {
            return Err("DoH 地址格式无效".to_string());
        }
        candidate = format!("https://{candidate}/dns-query");
    }
    let parsed: reqwest::Url = candidate
        .parse()
        .map_err(|_| "DoH 地址格式无效".to_string())?;
    if parsed.scheme() != "https" {
        return Err("DoH/DoH3 上游必须使用 https://".to_string());
    }
    if parsed.host_str().is_none() {
        return Err("DoH 地址缺少主机名".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("DoH 地址不允许包含用户名或密码".to_string());
    }
    if parsed.path().is_empty() || parsed.path() == "/" {
        return Ok(format!(
            "{}://{}/dns-query",
            parsed.scheme(),
            parsed.host_str().unwrap_or_default()
        ));
    }
    Ok(candidate)
}

fn normalize_host_address(address: &str, protocol: &str) -> std::result::Result<String, String> {
    let mut host = address.trim();
    for scheme in [
        "tls://", "dot://", "quic://", "doq://", "https://", "http://",
    ] {
        if let Some(rest) = host.strip_prefix(scheme) {
            host = rest;
            break;
        }
    }
    // 去掉路径（用户可能误贴 URL）
    if let Some((before, _)) = host.split_once('/') {
        host = before;
    }
    if host.is_empty() || host.len() > 260 || host.contains(char::is_whitespace) {
        return Err("DoT/DoQ 主机名格式无效".to_string());
    }
    // 允许 host:port；去端口（真实连接端口由 bootstrap 决定）
    let hostname = if host.starts_with('[') {
        let end = host
            .find(']')
            .ok_or_else(|| "IPv6 主机名格式无效".to_string())?;
        &host[1..end]
    } else if let Some((h, port)) = host.rsplit_once(':') {
        if port.chars().all(|c| c.is_ascii_digit()) && !h.contains(':') {
            h
        } else {
            host
        }
    } else {
        host
    };
    if hostname.is_empty() {
        return Err("DoT/DoQ 主机名格式无效".to_string());
    }
    rustls::pki_types::ServerName::try_from(hostname.to_string())
        .map_err(|_| format!("{protocol} 主机名不合法: {hostname}"))?;
    Ok(hostname.to_ascii_lowercase())
}

pub fn default_port(upstream: &HomeUpstream) -> u16 {
    match upstream.protocol.as_str() {
        "doh" | "doh3" => reqwest::Url::parse(&upstream.address)
            .ok()
            .and_then(|url| url.port_or_known_default())
            .unwrap_or(443),
        "udp" | "tcp" => upstream
            .address
            .parse::<std::net::SocketAddr>()
            .map(|addr| addr.port())
            .unwrap_or(53),
        _ => {
            // 如果用户输入带端口的 DoT/DoQ 地址，规整时已去掉端口；默认 853。
            853
        }
    }
}

/// 解析 bootstrap：允许 "IP" 或 "IP:端口"；返回规范 "IP:端口"（IPv6 使用 [addr]:port）。
pub fn parse_bootstrap(input: &str, default_port: u16) -> std::result::Result<String, String> {
    let text = input.trim();
    if text.is_empty() {
        return Err("引导 IP 不能为空".to_string());
    }
    if let Ok(addr) = text.parse::<std::net::SocketAddr>() {
        if addr.port() == 0 {
            return Err("端口不能为 0".to_string());
        }
        return Ok(format_socket_addr(addr));
    }
    let ip: std::net::IpAddr = text
        .parse()
        .map_err(|_| "请填写 IP 或 IP:端口（例如 223.5.5.5:443）".to_string())?;
    if default_port == 0 {
        return Err("端口不能为 0".to_string());
    }
    Ok(format_socket_addr(std::net::SocketAddr::new(
        ip,
        default_port,
    )))
}

fn format_socket_addr(addr: std::net::SocketAddr) -> String {
    addr.to_string()
}

/// 从规整后的上游地址中取出用于系统解析的主机名。
pub fn host_for_lookup(upstream: &HomeUpstream) -> std::result::Result<String, String> {
    match upstream.protocol.as_str() {
        "doh" | "doh3" => reqwest::Url::parse(&upstream.address)
            .ok()
            .and_then(|url| url.host_str().map(str::to_string))
            .ok_or_else(|| "DoH 地址缺少主机名".to_string()),
        "udp" | "tcp" => parse_bootstrap(&upstream.address, 53),
        _ => Ok(upstream.address.clone()),
    }
}

/// 面板/测试按钮用：为缺失 bootstrap 的上游解析系统 DNS 得到固定 IP。
pub async fn resolve_bootstrap(upstream: &HomeUpstream) -> std::result::Result<String, String> {
    if !upstream.bootstrap.trim().is_empty() {
        return parse_bootstrap(&upstream.bootstrap, default_port(upstream));
    }
    if let Some(preset) = preset_bootstrap(upstream) {
        return Ok(preset);
    }
    if matches!(upstream.protocol.as_str(), "udp" | "tcp") {
        return parse_bootstrap(&upstream.address, 53);
    }
    let host = host_for_lookup(upstream)?;
    let port = default_port(upstream);
    // 优先把主机名当作 IP 字面量处理。
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return Ok(format_socket_addr(std::net::SocketAddr::new(ip, port)));
    }
    let lookup = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tokio::net::lookup_host((host.as_str(), port)),
    )
    .await
    .map_err(|_| "解析引导 IP 超时，请手动填写 bootstrap（IP:端口）".to_string())?
    .map_err(|_| "系统 DNS 无法解析该主机名，请手动填写 bootstrap（IP:端口）".to_string())?;
    lookup
        .into_iter()
        .next()
        .map(format_socket_addr)
        .ok_or_else(|| "未解析到可用 IP，请手动填写 bootstrap（IP:端口）".to_string())
}

/// 内置常用上游的推荐引导 IP:端口（与面板预设保持一致）。
/// 某些域名解析到多台服务器，其中并非每台都提供 DoH/DoT/DoQ 服务，优先使用已知可用节点。
pub fn preset_bootstrap(upstream: &HomeUpstream) -> Option<String> {
    if matches!(upstream.protocol.as_str(), "udp" | "tcp") {
        return None;
    }
    let host = host_for_lookup(upstream).ok()?.to_ascii_lowercase();
    let ip = match (upstream.protocol.as_str(), host.as_str()) {
        ("doh" | "doh3", "dns.alidns.com") => "223.5.5.5",
        ("doh" | "doh3", "doh.pub") => "1.12.12.12",
        ("doh" | "doh3", "doh.360.cn") => "101.226.4.6",
        ("dot", "dns.alidns.com") => "223.5.5.5",
        ("doh" | "doh3", "cloudflare-dns.com") => "1.1.1.1",
        ("doh" | "doh3", "dns.google") => "8.8.8.8",
        ("doh" | "doh3", "dns.quad9.net") => "9.9.9.9",
        ("doh" | "doh3", "dns.adguard-dns.com") => "94.140.14.14",
        ("doq", "dns.adguard-dns.com") => "94.140.14.14",
        ("dot", "cloudflare-dns.com") => "1.1.1.1",
        _ => return None,
    };
    let port = default_port(upstream);
    Some(format!("{ip}:{port}"))
}

/// 生成按优先级排列的引导 IP 候选：用户填写值 → 内置预设 → 系统 DNS 解析结果。
/// 用于测试连接和自动修正失效的引导 IP（不保证每个候选可连通）。
pub async fn bootstrap_candidates(
    upstream: &HomeUpstream,
) -> std::result::Result<Vec<String>, String> {
    if matches!(upstream.protocol.as_str(), "udp" | "tcp") {
        return Ok(vec![parse_bootstrap(&upstream.address, 53)?]);
    }
    let port = default_port(upstream);
    let mut out: Vec<String> = Vec::new();
    if !upstream.bootstrap.trim().is_empty() {
        let value = parse_bootstrap(&upstream.bootstrap, port)?;
        out.push(value);
    }
    if let Some(preset) = preset_bootstrap(upstream)
        && !out.contains(&preset)
    {
        out.push(preset);
    }
    if let Ok(host) = host_for_lookup(upstream) {
        if let Ok(ip) = host.parse::<std::net::IpAddr>() {
            let value = format_socket_addr(std::net::SocketAddr::new(ip, port));
            if !out.contains(&value) {
                out.push(value);
            }
        } else if let Ok(Ok(lookup)) = tokio::time::timeout(
            std::time::Duration::from_millis(1500),
            tokio::net::lookup_host((host.as_str(), port)),
        )
        .await
        {
            for addr in lookup.take(4) {
                let value = format_socket_addr(addr);
                if !out.contains(&value) {
                    out.push(value);
                }
            }
        }
    }
    if out.is_empty() {
        out.push(resolve_bootstrap(upstream).await?);
    }
    Ok(out)
}

/// 为新增上游生成唯一 id/name。
pub fn new_id(existing: &[HomeUpstream]) -> String {
    loop {
        let id = format!("u-{:08x}", rand::random::<u32>());
        if !existing.iter().any(|u| u.id == id || u.name == id) {
            return id;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "nsgg-home-settings-{tag}-{}-{}.json",
            std::process::id(),
            rand::random::<u32>()
        ))
    }

    fn sample_upstream(
        group: &str,
        protocol: &str,
        address: &str,
        bootstrap: &str,
    ) -> HomeUpstream {
        HomeUpstream {
            id: format!("{group}-{protocol}"),
            name: format!("{group}-{protocol}"),
            group: group.to_string(),
            protocol: protocol.to_string(),
            address: address.to_string(),
            bootstrap: bootstrap.to_string(),
            ecs: true,
            proxy: String::new(),
        }
    }

    #[test]
    fn preset_bootstrap_matches_builtin_presets() {
        let doh_pub = sample_upstream(
            "domestic",
            "doh",
            "https://doh.pub/dns-query",
            "119.29.29.29:443",
        );
        assert_eq!(preset_bootstrap(&doh_pub).as_deref(), Some("1.12.12.12:443"));
        let alidns = sample_upstream(
            "domestic",
            "doh",
            "https://dns.alidns.com/dns-query",
            "",
        );
        assert_eq!(preset_bootstrap(&alidns).as_deref(), Some("223.5.5.5:443"));
        let adguard_doh = sample_upstream(
            "foreign",
            "doh",
            "https://dns.adguard-dns.com/dns-query",
            "",
        );
        assert_eq!(
            preset_bootstrap(&adguard_doh).as_deref(),
            Some("94.140.14.14:443")
        );
        let doq = sample_upstream("foreign", "doq", "dns.adguard-dns.com", "");
        assert_eq!(
            preset_bootstrap(&doq).as_deref(),
            Some("94.140.14.14:853")
        );
        let custom = sample_upstream("domestic", "dot", "dot.example.com", "");
        assert_eq!(preset_bootstrap(&custom), None);
    }

    #[test]
    fn normalizes_doh_and_dot_addresses() {
        let up = sample_upstream("domestic", "doh", "dns.alidns.com", "");
        let normalized = normalize_upstream(&up).unwrap();
        assert_eq!(normalized.address, "https://dns.alidns.com/dns-query");

        let up = sample_upstream("domestic", "doh", "https://dns.alidns.com", "");
        let normalized = normalize_upstream(&up).unwrap();
        assert_eq!(normalized.address, "https://dns.alidns.com/dns-query");

        let up = sample_upstream("foreign", "dot", "tls://dns.google:853", "");
        let normalized = normalize_upstream(&up).unwrap();
        assert_eq!(normalized.address, "dns.google");

        let up = sample_upstream("foreign", "doq", "quic://dns.adguard-dns.com", "");
        assert_eq!(
            normalize_upstream(&up).unwrap().address,
            "dns.adguard-dns.com"
        );

        let bad = sample_upstream("domestic", "doh", "http://dns.alidns.com/dns-query", "");
        assert!(normalize_upstream(&bad).is_err());
    }

    #[test]
    fn normalizes_plain_udp_tcp_and_upstream_proxy() {
        let udp = sample_upstream("domestic", "udp", "223.5.5.5", "");
        let n = normalize_upstream(&udp).unwrap();
        assert_eq!(n.address, "223.5.5.5:53");
        assert_eq!(n.bootstrap, "223.5.5.5:53");
        let tcp = sample_upstream("domestic", "tcp", "tcp://223.5.5.5:5353", "");
        let n = normalize_upstream(&tcp).unwrap();
        assert_eq!(n.address, "223.5.5.5:5353");
        let v6 = sample_upstream("domestic", "udp", "2400:3200::1", "");
        let n = normalize_upstream(&v6).unwrap();
        assert_eq!(n.address, "[2400:3200::1]:53");
        assert!(normalize_upstream(&sample_upstream("domestic", "udp", "dns.example.com", "")).is_err());

        let mut doh = sample_upstream(
            "foreign",
            "doh",
            "https://cloudflare-dns.com/dns-query",
            "1.1.1.1:443",
        );
        doh.proxy = "socks5h://127.0.0.1:1070".into();
        let n = normalize_upstream(&doh).unwrap();
        assert_eq!(n.proxy, "socks5h://127.0.0.1:1070");
        doh.proxy = "ftp://127.0.0.1:21".into();
        assert!(normalize_upstream(&doh).is_err());
        doh.proxy = "socks5h://127.0.0.1".into();
        assert!(normalize_upstream(&doh).is_err());
        let mut udp_proxy = sample_upstream("domestic", "udp", "223.5.5.5:53", "");
        udp_proxy.proxy = "socks5h://127.0.0.1:1070".into();
        assert!(normalize_upstream(&udp_proxy).is_err());

        let mut settings = HomeSettings::default();
        for u in &mut settings.upstreams {
            if u.group == "foreign" {
                u.proxy = "socks5h://127.0.0.1:1070".into();
            }
        }
        assert!(settings.validate().is_ok());
        let (upstreams, _) = settings.to_config_parts().unwrap();
        assert!(upstreams.iter().any(|u| u.proxy.as_deref() == Some("socks5h://127.0.0.1:1070")));
    }

    #[test]
    fn parses_bootstrap_variants() {
        assert_eq!(parse_bootstrap("223.5.5.5", 443).unwrap(), "223.5.5.5:443");
        assert_eq!(
            parse_bootstrap("223.5.5.5:8443", 443).unwrap(),
            "223.5.5.5:8443"
        );
        assert_eq!(
            parse_bootstrap("2400:3200::1", 443).unwrap(),
            "[2400:3200::1]:443"
        );
        assert_eq!(
            parse_bootstrap("[2400:3200::1]:853", 443).unwrap(),
            "[2400:3200::1]:853"
        );
        assert!(parse_bootstrap("not-an-ip", 443).is_err());
        assert!(parse_bootstrap("1.1.1.1:0", 443).is_err());
    }

    #[test]
    fn default_settings_cover_both_groups() {
        let settings = HomeSettings::default();
        assert!(settings.validate().is_ok());
        let (upstreams, groups) = settings.to_config_parts().unwrap();
        assert_eq!(upstreams.len(), 4);
        assert_eq!(groups.domestic.len(), 2);
        assert_eq!(groups.foreign.len(), 2);
        let config = HomeConfigParts::config();
        let mut cfg = config;
        settings.apply(&mut cfg).unwrap();
        assert_eq!(cfg.groups.domestic, vec!["alidns", "dnspod"]);
        assert_eq!(
            cfg.upstreams[0].url.as_deref(),
            Some("https://dns.alidns.com/dns-query")
        );
        assert_eq!(cfg.upstreams[0].bootstrap, "223.5.5.5:443");
    }

    #[test]
    fn rejects_group_without_upstreams() {
        let mut settings = HomeSettings::default();
        settings.upstreams.retain(|u| u.group == "domestic");
        let err = settings.validate().unwrap_err();
        assert!(err.contains("国外上游"), "unexpected: {err}");
    }

    #[test]
    fn save_and_load_roundtrip_and_config_merge() {
        let path = temp_path("roundtrip");
        let mut settings = HomeSettings::default();
        settings.upstreams.push(HomeUpstream {
            id: "doq-1".into(),
            name: "doq-1".into(),
            group: "foreign".into(),
            protocol: "doq".into(),
            address: "dns.adguard-dns.com".into(),
            bootstrap: "94.140.14.14:853".into(),
            ecs: false,
            proxy: String::new(),
        });
        settings.update = Some(HomeUpdateSettings {
            enabled: true,
            manifest_url: "https://example.com/home/latest.json".into(),
            auto_install: false,
        });
        settings.save(&path).unwrap();
        let loaded = HomeSettings::load(&path).unwrap().unwrap();
        assert_eq!(loaded.upstreams.len(), 5);
        assert!(!loaded.update.as_ref().unwrap().auto_install);
        std::fs::remove_file(&path).ok();
    }

    // 构造一个只带最小字段的 Config 用于单测（不依赖旧版示例配置）。
    struct HomeConfigParts;
    impl HomeConfigParts {
        fn config() -> Config {
            toml::from_str(
                r#"
                [home]
                dns_port = 5353
                panel_port = 3000
                "#,
            )
            .unwrap()
        }
    }
}
