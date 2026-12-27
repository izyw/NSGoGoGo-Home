//! 网络体检：对当前配置做只读审计，给出状态、可一键修复的动作与手动调整步骤所需的结构化数据。
//! 本模块不发起网络请求（网关/系统代理由调用方注入），便于单元测试与前端做中英本地化。

use serde_json::{json, Value};

/// 有国内 CDN、走国外 DoH 会拿到海外慢 IP 的国外域名。
/// 2026-12-26 办公室 Windows 11 真机实测：
/// - 直连 Headless Chrome A/B：www.apple.com 3.7s→1.2s、support.apple.com 5.9s→1.5s、
///   www.icloud.com 5.2s→3.0s、www.bing.com 1.5s→0.4s。
/// - Apple 其它子域与静态 CDN（2026-12-27 追加）：主文档 TLS/TTFB（curl --resolve 3 轮中位）
///   apps.apple.com 1310→337ms、itunes.apple.com 1852→310ms、music.apple.com 1922→338ms、
///   books.apple.com 1830→616ms、podcasts.apple.com 1651→977ms、maps.apple.com 1089→79ms；
///   Headless Chrome（清 DNS 缓存、--no-proxy-server）整页 load 波动较大：apps 2.0–11.2s→1.25–4.1s、
///   maps 9.1–11.3s→1.6s、books 2.9–7.7s→2.5–6.6s、podcasts 2.9–6.3s→2.4–10.5s、maps 一轮 14.4s（波动大，仅覆盖主域时慢，加 mzstatic 后一轮 1.6s，不承诺整页）；
///   mzstatic.com（is1–5-ssl.mzstatic.com）与 amp-api.* 国内返回 125.39.194.x，作为子资源 CDN 一并覆盖。
/// - download.microsoft.com 1471→348ms（TLS 1110→91ms），加入下载/文档主域。
///
/// 注意：tv.apple.com 国内根路径实测 404，不加入；Apple 其它个别服务（developer/appstoreconnect 等）不覆盖。
pub const CN_CDN_PRESET: &[&str] = &[
    "www.apple.com",
    "support.apple.com",
    "www.icloud.com",
    "www.bing.com",
    "apps.apple.com",
    "itunes.apple.com",
    "music.apple.com",
    "books.apple.com",
    "podcasts.apple.com",
    "maps.apple.com",
    "xp.apple.com",
    "mzstatic.com",
    "download.microsoft.com",
];

#[derive(Debug, Clone, Default)]
pub struct BrowserDohReport {
    pub browser: String,
    pub profile: String,
    pub template: String,
}

#[derive(Debug, Clone)]
pub struct UpstreamView {
    pub id: String,
    pub name: String,
    pub group: String,
    pub protocol: String,
    pub address: String,
    pub proxy: String,
    pub successes: u64,
    pub failures: u64,
    pub breaker_open: bool,
    pub throttled: bool,
    pub p50_ms: Option<f64>,
    pub latency_count: u64,
    pub ewma_rtt_ms: f64,
}

impl UpstreamView {
    pub fn has_samples(&self) -> bool {
        self.latency_count > 0 || self.successes > 0 || self.failures > 0
    }
}

#[derive(Debug, Clone, Default)]
pub struct SystemDnsReport {
    pub servers: Vec<String>,
    pub targets: Vec<String>,
    pub using_home: bool,
    pub non_home_ipv6: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Ipv6Probe {
    pub domain: String,
    pub dns_ok: bool,
    pub aaaa_answers: usize,
    pub ipv6_ok: Option<bool>,
    pub ipv6_connect_ms: Option<f64>,
    pub ipv6_timed_out: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct NetcheckInput {
    pub platform: String,
    pub version: String,
    pub listen: String,
    pub dns_port: u16,
    pub optimistic: bool,
    pub stale_secs: u64,
    pub stale_reply_ttl_secs: u64,
    pub openwrt_mode: Option<String>,
    /// 本机默认 IPv4 网关（如 192.168.1.1）；无则 None。
    pub gateway: Option<String>,
    /// Windows 系统代理地址（仅当系统代理开启时 Some）；其它平台 None。
    pub system_proxy: Option<String>,
    pub upstreams: Vec<UpstreamView>,
    /// 自本次启动以来实际客户端 DNS 查询数（启动预热不计入）。
    pub queries_total: u64,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub uptime_secs: u64,
    /// 仅 Windows 填充：当前活动网卡的系统 DNS 与 Home 地址对比。
    pub system_dns: Option<SystemDnsReport>,
    /// 仅 Windows 填充：Chrome/Edge 中启用了强制安全 DNS（mode=secure）的配置。
    pub browser_doh: Vec<BrowserDohReport>,
    /// 当前 `[router_overrides].domestic` 列表。
    pub router_overrides_domestic: Vec<String>,
    /// Windows 活动 TUN/TAP/VPN 虚拟网卡描述（无则空）。
    pub tun_adapters: Vec<String>,
    /// 当前 `[performance].filter_aaaa`（读取当前配置，热重载后为准）。
    pub filter_aaaa: bool,
    /// IPv6 健康探测：对若干双栈站点查 AAAA 并尝试 TCP 443 连接。
    pub ipv6_probes: Vec<Ipv6Probe>,
}

#[derive(Debug, Clone)]
pub struct PruneItem {
    pub id: String,
    pub name: String,
    pub protocol: String,
    pub address: String,
    pub p50_ms: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct PrunePlan {
    pub keep: Vec<PruneItem>,
    pub remove: Vec<PruneItem>,
    pub fastest_ms: f64,
    pub slowest_ms: f64,
}

fn prune_item(u: &UpstreamView) -> PruneItem {
    PruneItem {
        id: u.id.clone(),
        name: u.name.clone(),
        protocol: u.protocol.clone(),
        address: u.address.clone(),
        p50_ms: u.p50_ms,
    }
}

fn is_router_dns(u: &UpstreamView, gateway: &str) -> bool {
    if u.group != "domestic" || !matches!(u.protocol.as_str(), "udp" | "tcp") {
        return false;
    }
    let address = u.address.trim();
    let Some((host, port)) = address.rsplit_once(':') else {
        return false;
    };
    port == "53" && host.trim_matches(['[', ']']) == gateway
}

/// 国内上游超过 2 个、且每个都有延迟样本时，如果第 3 个及各后续上游的 P50 高于
/// `max(2×最快, 最快+60ms)`，则建议保留最快的 2 个、清掉其余慢上游。
pub fn plan_domestic_prune(upstreams: &[UpstreamView]) -> Option<PrunePlan> {
    let mut dom: Vec<&UpstreamView> = upstreams
        .iter()
        .filter(|u| u.group == "domestic")
        .collect();
    if dom.len() <= 2 || dom.iter().any(|u| u.p50_ms.is_none()) {
        return None;
    }
    dom.sort_by(|a, b| {
        a.p50_ms
            .unwrap_or(f64::INFINITY)
            .partial_cmp(&b.p50_ms.unwrap_or(f64::INFINITY))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.name.cmp(&b.name))
    });
    let fastest = dom[0].p50_ms.unwrap_or(0.0);
    let threshold = (fastest * 2.0).max(fastest + 60.0);
    if dom[2].p50_ms.unwrap_or(0.0) <= threshold {
        return None;
    }
    let keep: Vec<PruneItem> = dom[..2].iter().map(|u| prune_item(u)).collect();
    let remove: Vec<PruneItem> = dom[2..].iter().map(|u| prune_item(u)).collect();
    Some(PrunePlan {
        keep,
        remove,
        fastest_ms: fastest,
        slowest_ms: dom.last().and_then(|u| u.p50_ms).unwrap_or(fastest),
    })
}

fn upstream_json(u: &UpstreamView) -> Value {
    json!({
        "id": u.id,
        "name": u.name,
        "protocol": u.protocol,
        "address": u.address,
        "proxy": u.proxy,
        "successes": u.successes,
        "failures": u.failures,
        "breaker_open": u.breaker_open,
        "throttled": u.throttled,
        "p50_ms": u.p50_ms,
        "latency_count": u.latency_count,
    })
}

fn prune_item_json(u: &PruneItem) -> Value {
    json!({
        "id": u.id,
        "name": u.name,
        "protocol": u.protocol,
        "address": u.address,
        "p50_ms": u.p50_ms,
    })
}

fn check(id: &str, status: &str, category: &str, fix: Option<&str>, data: Value) -> Value {
    json!({
        "id": id,
        "status": status,
        "category": category,
        "fix": fix,
        "data": data,
    })
}

fn push_count(summary: &mut (u32, u32, u32), status: &str) {
    match status {
        "ok" => summary.0 += 1,
        "warn" => summary.1 += 1,
        "issue" => summary.2 += 1,
        _ => {}
    }
}

fn override_covers(overrides: &[String], domain: &str) -> bool {
    let domain = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    overrides.iter().any(|entry| {
        let entry = entry.trim().trim_end_matches('.').to_ascii_lowercase();
        !entry.is_empty() && (domain == entry || domain.ends_with(&format!(".{entry}")))
    })
}

fn failed_upstream(u: &UpstreamView) -> bool {
    let total = u.successes.saturating_add(u.failures);
    u.breaker_open
        || u.throttled
        || (u.failures > 0 && u.successes == 0)
        || (total >= 4 && u.failures * 2 >= total)
}

pub fn build_report(input: &NetcheckInput) -> Value {
    let mut checks: Vec<Value> = Vec::new();
    let mut summary = (0u32, 0u32, 0u32);

    // 0. 是否真的有客户端在用 Home 解析；否则后续上游/缓存优化都不会影响实际上网。
    let usage_item = if input.queries_total == 0 {
        check(
            "clients_using",
            "warn",
            "usage",
            None,
            json!({ "queries": 0, "uptime_secs": input.uptime_secs }),
        )
    } else {
        check(
            "clients_using",
            "ok",
            "usage",
            None,
            json!({
                "queries": input.queries_total,
                "cache_hits": input.cache_hits,
                "cache_misses": input.cache_misses,
                "uptime_secs": input.uptime_secs,
            }),
        )
    };
    push_count(&mut summary, usage_item["status"].as_str().unwrap_or(""));
    checks.push(usage_item);

    // 0b. Windows 系统 DNS 是否指向 Home。
    if let Some(dns) = &input.system_dns
        && !dns.servers.is_empty()
    {
        let item = if dns.using_home {
                check(
                    "system_dns",
                    "ok",
                    "usage",
                    None,
                    json!({ "servers": dns.servers, "targets": dns.targets, "non_home_ipv6": dns.non_home_ipv6 }),
                )
            } else {
                check(
                    "system_dns",
                    "warn",
                    "usage",
                    None,
                    json!({ "servers": dns.servers, "targets": dns.targets, "non_home_ipv6": dns.non_home_ipv6 }),
                )
            };
        push_count(&mut summary, item["status"].as_str().unwrap_or(""));
        checks.push(item);
    }

    // 0b2. IPv6 连通性：AAAA 存在但 IPv6 TCP 超时会让浏览器等待/回退，页面变慢。
    let dns_ok_probes: Vec<&Ipv6Probe> = input.ipv6_probes.iter().filter(|p| p.dns_ok).collect();
    if input.filter_aaaa || !dns_ok_probes.is_empty() {
        let probes_json: Vec<Value> = input
            .ipv6_probes
            .iter()
            .map(|p| {
                json!({
                    "domain": p.domain,
                    "dns_ok": p.dns_ok,
                    "aaaa_answers": p.aaaa_answers,
                    "ipv6_ok": p.ipv6_ok,
                    "ipv6_connect_ms": p.ipv6_connect_ms,
                    "ipv6_timed_out": p.ipv6_timed_out,
                    "error": p.error,
                })
            })
            .collect();
        let with_aaaa: Vec<&Ipv6Probe> = dns_ok_probes
            .iter()
            .copied()
            .filter(|p| p.aaaa_answers > 0)
            .collect();
        let any_ok = dns_ok_probes.iter().any(|p| p.ipv6_ok == Some(true));
        let timeout_domains: Vec<String> = with_aaaa
            .iter()
            .filter(|p| p.ipv6_ok == Some(false) && p.ipv6_timed_out)
            .map(|p| p.domain.clone())
            .collect();
        let broken = !with_aaaa.is_empty() && !any_ok && !timeout_domains.is_empty();
        let item = if input.filter_aaaa {
            check(
                "ipv6_optimization",
                "ok",
                "dns",
                None,
                json!({ "filter_aaaa": true, "probes": probes_json }),
            )
        } else if broken {
            check(
                "ipv6_optimization",
                "warn",
                "dns",
                Some("enable_filter_aaaa"),
                json!({
                    "filter_aaaa": false,
                    "timeout_domains": timeout_domains,
                    "probes": probes_json,
                }),
            )
        } else {
            check(
                "ipv6_optimization",
                "ok",
                "dns",
                None,
                json!({ "filter_aaaa": false, "ipv6_ok": any_ok, "probes": probes_json }),
            )
        };
        push_count(&mut summary, item["status"].as_str().unwrap_or(""));
        checks.push(item);
    }

    // 0c. 浏览器内置安全 DNS（Chrome/Edge mode=secure）会绕过系统 DNS 与 Home。
    if !input.browser_doh.is_empty() {
        let item = check(
            "browser_doh",
            "warn",
            "browser",
            None,
            json!({
                "browsers": input.browser_doh.iter().map(|b| json!({
                    "browser": b.browser, "profile": b.profile, "template": b.template
                })).collect::<Vec<_>>()
            }),
        );
        push_count(&mut summary, item["status"].as_str().unwrap_or(""));
        checks.push(item);
    }

    // 0d. TUN 模式提示：TUN 接管系统 DNS 时需确认代理软件 DNS 指向 Home。
    if !input.tun_adapters.is_empty() {
        let item = check(
            "tun_mode",
            "warn",
            "access",
            None,
            json!({ "adapters": input.tun_adapters }),
        );
        push_count(&mut summary, item["status"].as_str().unwrap_or(""));
        checks.push(item);
    }

    // 1. 路由器 DNS（本地网关）是否已作为国内 UDP 上游。
    if let Some(gateway) = input.gateway.as_deref().filter(|g| !g.trim().is_empty()) {
        let configured = input.upstreams.iter().find(|u| is_router_dns(u, gateway));
        let item = if let Some(u) = configured {
            check(
                "router_dns",
                "ok",
                "dns",
                None,
                json!({ "gateway": gateway, "address": u.address, "name": u.name }),
            )
        } else {
            check(
                "router_dns",
                "warn",
                "dns",
                Some("add_router_dns"),
                json!({ "gateway": gateway, "address": format!("{gateway}:53") }),
            )
        };
        push_count(&mut summary, item["status"].as_str().unwrap_or(""));
        checks.push(item);
    }

    // 2. 国内上游精简（>2 个且存在明显更慢的上游）。
    let domestic: Vec<&UpstreamView> = input
        .upstreams
        .iter()
        .filter(|u| u.group == "domestic")
        .collect();
    let domestic_item = if let Some(plan) = plan_domestic_prune(&input.upstreams) {
        check(
            "domestic_upstreams",
            "warn",
            "dns",
            Some("prune_domestic"),
            json!({
                "count": domestic.len(),
                "keep": plan.keep.iter().map(prune_item_json).collect::<Vec<_>>(),
                "remove": plan.remove.iter().map(prune_item_json).collect::<Vec<_>>(),
                "fastest_ms": plan.fastest_ms,
                "slowest_ms": plan.slowest_ms,
            }),
        )
    } else if domestic.len() > 2 && domestic.iter().any(|u| u.p50_ms.is_none()) {
        // 刚添加新上游时样本尚未积累，不作为告警；持续使用后样本齐全再判断是否精简。
        check(
            "domestic_upstreams",
            "ok",
            "dns",
            None,
            json!({ "count": domestic.len(), "need_samples": true }),
        )
    } else {
        check(
            "domestic_upstreams",
            "ok",
            "dns",
            None,
            json!({ "count": domestic.len() }),
        )
    };
    push_count(
        &mut summary,
        domestic_item["status"].as_str().unwrap_or(""),
    );
    checks.push(domestic_item);

    // 3. 上游故障（熔断/限流/高失败率）。
    let failed: Vec<&UpstreamView> = input.upstreams.iter().filter(|u| failed_upstream(u)).collect();
    let failure_item = if failed.is_empty() {
        check(
            "upstream_failures",
            "ok",
            "dns",
            None,
            json!({ "count": input.upstreams.len() }),
        )
    } else {
        check(
            "upstream_failures",
            "issue",
            "dns",
            None,
            json!({ "items": failed.iter().map(|u| upstream_json(u)).collect::<Vec<_>>() }),
        )
    };
    push_count(
        &mut summary,
        failure_item["status"].as_str().unwrap_or(""),
    );
    checks.push(failure_item);

    // 4. 国外 DoH 未配置代理。
    let foreign: Vec<&UpstreamView> = input
        .upstreams
        .iter()
        .filter(|u| u.group == "foreign")
        .collect();
    let empty_proxy: Vec<&UpstreamView> = foreign
        .iter()
        .copied()
        .filter(|u| u.proxy.trim().is_empty())
        .collect();
    if !foreign.is_empty() && !empty_proxy.is_empty() {
        let windows_system_proxy = input.platform == "windows" && input.system_proxy.is_some();
        let item = if windows_system_proxy {
            check(
                "foreign_proxy",
                "ok",
                "dns",
                None,
                json!({
                    "mode": "system_proxy",
                    "proxy": input.system_proxy,
                    "empty": empty_proxy.iter().map(|u| u.name.clone()).collect::<Vec<_>>(),
                }),
            )
        } else {
            check(
                "foreign_proxy",
                "warn",
                "dns",
                None,
                json!({
                    "mode": "none",
                    "platform": input.platform,
                    "empty": empty_proxy.iter().map(|u| u.name.clone()).collect::<Vec<_>>(),
                }),
            )
        };
        push_count(&mut summary, item["status"].as_str().unwrap_or(""));
        checks.push(item);
    }

    // 4b. 国内 CDN 友好的国外域名是否已走国内上游。
    let missing_cn: Vec<&str> = CN_CDN_PRESET
        .iter()
        .copied()
        .filter(|domain| !override_covers(&input.router_overrides_domestic, domain))
        .collect();
    let cdn_item = if missing_cn.is_empty() {
        check(
            "china_cdn",
            "ok",
            "dns",
            None,
            json!({ "domains": CN_CDN_PRESET }),
        )
    } else {
        check(
            "china_cdn",
            "warn",
            "dns",
            Some("apply_cn_cdn"),
            json!({ "domains": CN_CDN_PRESET, "missing": missing_cn }),
        )
    };
    push_count(&mut summary, cdn_item["status"].as_str().unwrap_or(""));
    checks.push(cdn_item);

    // 5. 乐观缓存。
    let optimistic_item = if input.optimistic {
        check(
            "optimistic_cache",
            "ok",
            "cache",
            None,
            json!({ "stale_secs": input.stale_secs, "reply_ttl_secs": input.stale_reply_ttl_secs }),
        )
    } else {
        check(
            "optimistic_cache",
            "warn",
            "cache",
            Some("enable_optimistic"),
            json!({ "stale_secs": input.stale_secs, "reply_ttl_secs": input.stale_reply_ttl_secs }),
        )
    };
    push_count(
        &mut summary,
        optimistic_item["status"].as_str().unwrap_or(""),
    );
    checks.push(optimistic_item);

    // 6. Windows 系统代理：只要 Home 已经收到真实查询，就视为已接通（ok）；
    //    若 Home 还没收到查询，由 clients_using 告警与步骤统一提示，不再永久挂一条无法消除的"可优化"。
    if input.platform == "windows"
        && let Some(proxy) = input.system_proxy.as_deref().filter(|p| !p.is_empty())
        && input.queries_total > 0
    {
        let item = check(
            "browser_proxy",
            "ok",
            "browser",
            None,
            json!({ "proxy": proxy, "queries": input.queries_total }),
        );
        push_count(&mut summary, item["status"].as_str().unwrap_or(""));
        checks.push(item);
    }

    // 7. 监听地址（仅本机 vs 局域网）。
    if input.platform != "openwrt" {
        let listen = input.listen.trim();
        let loopback = matches!(listen, "127.0.0.1" | "::1" | "localhost");
        // 只在当前电脑使用时，回环监听是安全且预期的；不再作为“可优化”告警（真需要手机/其它设备时再改监听地址）。
        let item = if loopback {
            check(
                "lan_listen",
                "ok",
                "access",
                None,
                json!({ "listen": listen, "dns_port": input.dns_port, "local_only": true }),
            )
        } else {
            check(
                "lan_listen",
                "ok",
                "access",
                None,
                json!({ "listen": listen, "dns_port": input.dns_port }),
            )
        };
        push_count(&mut summary, item["status"].as_str().unwrap_or(""));
        checks.push(item);

        // 8. DNS 端口非 53。
        let item = if input.dns_port != 53 {
            check(
                "dns_port",
                "warn",
                "access",
                None,
                json!({ "port": input.dns_port }),
            )
        } else {
            check(
                "dns_port",
                "ok",
                "access",
                None,
                json!({ "port": input.dns_port }),
            )
        };
        push_count(&mut summary, item["status"].as_str().unwrap_or(""));
        checks.push(item);
    }

    // 9. OpenWrt 与 dnsmasq 接入方式。
    if input.platform == "openwrt" {
        let mode = input.openwrt_mode.as_deref().unwrap_or("unknown");
        let item = if mode == "unknown" {
            check("openwrt_setup", "warn", "platform", None, json!({ "mode": mode }))
        } else {
            check("openwrt_setup", "ok", "platform", None, json!({ "mode": mode }))
        };
        push_count(&mut summary, item["status"].as_str().unwrap_or(""));
        checks.push(item);
    }

    let fixable = checks.iter().filter(|c| !c["fix"].is_null()).count();
    json!({
        "generated_at_ms": now_ms(),
        "platform": input.platform,
        "version": input.version,
        "gateway": input.gateway,
        "system_proxy": input.system_proxy,
        "summary": {
            "total": checks.len(),
            "ok": summary.0,
            "warn": summary.1,
            "issue": summary.2,
            "fixable": fixable,
        },
        "checks": checks,
    })
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn up(id: &str, group: &str, protocol: &str, address: &str, p50: Option<f64>) -> UpstreamView {
        UpstreamView {
            id: id.to_string(),
            name: id.to_string(),
            group: group.to_string(),
            protocol: protocol.to_string(),
            address: address.to_string(),
            proxy: String::new(),
            successes: if p50.is_some() { 3 } else { 0 },
            failures: 0,
            breaker_open: false,
            throttled: false,
            p50_ms: p50,
            latency_count: if p50.is_some() { 3 } else { 0 },
            ewma_rtt_ms: p50.unwrap_or(0.0),
        }
    }

    fn input() -> NetcheckInput {
        NetcheckInput {
            platform: "windows".into(),
            version: "0.4.2".into(),
            listen: "0.0.0.0".into(),
            dns_port: 53,
            optimistic: true,
            stale_secs: 43200,
            stale_reply_ttl_secs: 10,
            openwrt_mode: None,
            gateway: Some("192.168.1.1".into()),
            system_proxy: None,
            queries_total: 42,
            cache_hits: 30,
            cache_misses: 12,
            uptime_secs: 600,
            system_dns: None,
            browser_doh: Vec::new(),
            router_overrides_domestic: CN_CDN_PRESET.iter().map(|s| s.to_string()).collect(),
            tun_adapters: Vec::new(),
            filter_aaaa: false,
            ipv6_probes: Vec::new(),
            upstreams: vec![
                up("router", "domestic", "udp", "192.168.1.1:53", Some(8.0)),
                up("ali", "domestic", "doh", "https://dns.alidns.com/dns-query", Some(20.0)),
                up("cf", "foreign", "doh", "https://cloudflare-dns.com/dns-query", Some(60.0)),
            ],
        }
    }

    #[test]
    fn flags_missing_router_dns_and_offers_fix() {
        let mut i = input();
        i.upstreams.retain(|u| u.id != "router");
        let r = build_report(&i);
        let router = r["checks"].as_array().unwrap().iter().find(|c| c["id"] == "router_dns").unwrap();
        assert_eq!(router["status"], "warn");
        assert_eq!(router["fix"], "add_router_dns");
        assert_eq!(router["data"]["address"], "192.168.1.1:53");
        let mut ok = input();
        ok.upstreams[0].address = "192.168.1.1:53".into();
        let r2 = build_report(&ok);
        let router2 = r2["checks"].as_array().unwrap().iter().find(|c| c["id"] == "router_dns").unwrap();
        assert_eq!(router2["status"], "ok");
    }

    fn v6_probe(domain: &str, aaaa: usize, ok: Option<bool>, timed_out: bool) -> Ipv6Probe {
        Ipv6Probe {
            domain: domain.into(),
            dns_ok: true,
            aaaa_answers: aaaa,
            ipv6_ok: ok,
            ipv6_connect_ms: ok.map(|_| 20.0),
            ipv6_timed_out: timed_out,
            error: None,
        }
    }

    #[test]
    fn warns_broken_ipv6_and_offers_aaaa_filter() {
        let mut i = input();
        i.ipv6_probes = vec![
            v6_probe("www.baidu.com", 2, Some(false), true),
            v6_probe("www.qq.com", 2, Some(false), true),
        ];
        let r = build_report(&i);
        let v6 = r["checks"].as_array().unwrap().iter().find(|c| c["id"] == "ipv6_optimization").unwrap();
        assert_eq!(v6["status"], "warn");
        assert_eq!(v6["fix"], "enable_filter_aaaa");
        assert_eq!(v6["data"]["timeout_domains"][0], "www.baidu.com");

        let mut healthy = input();
        healthy.ipv6_probes = vec![v6_probe("www.baidu.com", 2, Some(true), false)];
        let r2 = build_report(&healthy);
        let ok = r2["checks"].as_array().unwrap().iter().find(|c| c["id"] == "ipv6_optimization").unwrap();
        assert_eq!(ok["status"], "ok");
        assert!(ok["fix"].is_null());

        let mut filtered = input();
        filtered.filter_aaaa = true;
        let r3 = build_report(&filtered);
        let on = r3["checks"].as_array().unwrap().iter().find(|c| c["id"] == "ipv6_optimization").unwrap();
        assert_eq!(on["status"], "ok");
        assert_eq!(on["data"]["filter_aaaa"], true);

        let mut unreachable = input();
        unreachable.ipv6_probes = vec![v6_probe("www.baidu.com", 2, Some(false), false)];
        let r4 = build_report(&unreachable);
        let u = r4["checks"].as_array().unwrap().iter().find(|c| c["id"] == "ipv6_optimization").unwrap();
        assert_eq!(u["status"], "ok");
    }

    #[test]
    fn prunes_only_clearly_slow_domestic_extras() {
        let mut i = input();
        i.upstreams.push(up("dnspod", "domestic", "doh", "https://doh.pub/dns-query", Some(170.0)));
        i.upstreams.push(up("dns360", "domestic", "doh", "https://doh.360.cn/dns-query", Some(200.0)));
        let plan = plan_domestic_prune(&i.upstreams).unwrap();
        assert_eq!(plan.keep.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), vec!["router", "ali"]);
        assert_eq!(plan.remove.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), vec!["dnspod", "dns360"]);
        let r = build_report(&i);
        let dom = r["checks"].as_array().unwrap().iter().find(|c| c["id"] == "domestic_upstreams").unwrap();
        assert_eq!(dom["status"], "warn");
        assert_eq!(dom["fix"], "prune_domestic");

        let close = vec![
            up("a", "domestic", "udp", "192.168.1.1:53", Some(10.0)),
            up("b", "domestic", "doh", "https://a.example/dns-query", Some(12.0)),
            up("c", "domestic", "doh", "https://b.example/dns-query", Some(15.0)),
        ];
        assert!(plan_domestic_prune(&close).is_none());
    }

    #[test]
    fn flags_failed_upstreams_and_foreign_proxy_rules() {
        let mut i = input();
        i.platform = "openwrt".into();
        i.upstreams[1].failures = 5;
        i.upstreams[1].successes = 0;
        let r = build_report(&i);
        let checks = r["checks"].as_array().unwrap();
        let fail = checks.iter().find(|c| c["id"] == "upstream_failures").unwrap();
        assert_eq!(fail["status"], "issue");
        assert_eq!(fail["data"]["items"].as_array().unwrap().len(), 1);
        let foreign = checks.iter().find(|c| c["id"] == "foreign_proxy").unwrap();
        assert_eq!(foreign["status"], "warn");
        assert_eq!(foreign["data"]["mode"], "none");

        // Windows 系统代理开启时，国外 DoH 留空属兼容路径，不算告警。
        let mut w = input();
        w.system_proxy = Some("127.0.0.1:10808".into());
        w.upstreams[2].proxy = String::new();
        let r2 = build_report(&w);
        let checks2 = r2["checks"].as_array().unwrap();
        let fp = checks2.iter().find(|c| c["id"] == "foreign_proxy").unwrap();
        assert_eq!(fp["status"], "ok");
        assert_eq!(fp["data"]["mode"], "system_proxy");
        let bp = checks2.iter().find(|c| c["id"] == "browser_proxy").unwrap();
        assert_eq!(bp["status"], "ok");
    }

    #[test]
    fn flags_loopback_port_optimistic_and_password() {
        let mut i = input();
        i.listen = "127.0.0.1".into();
        i.dns_port = 5353;
        i.optimistic = false;
        i.system_proxy = None;
        let r = build_report(&i);
        let checks = r["checks"].as_array().unwrap();
        let by_id = |id: &str| checks.iter().find(|c| c["id"] == id).unwrap();
        assert_eq!(by_id("lan_listen")["status"], "ok"); // 本机使用：回环监听不再告警
        assert_eq!(by_id("lan_listen")["data"]["local_only"], true);
        assert_eq!(by_id("dns_port")["status"], "warn");
        assert_eq!(by_id("optimistic_cache")["fix"], "enable_optimistic");
        assert!(checks.iter().all(|c| c["id"] != "default_password"));
        assert_eq!(r["summary"]["fixable"], 1); // 仅乐观缓存可一键修复
    }

    #[test]
    fn openwrt_skips_loopback_warning_and_reports_setup() {
        let mut i = input();
        i.platform = "openwrt".into();
        i.listen = "127.0.0.1".into();
        i.dns_port = 5335;
        i.openwrt_mode = Some("unknown".into());
        let r = build_report(&i);
        let checks = r["checks"].as_array().unwrap();
        assert!(checks.iter().all(|c| c["id"] != "lan_listen" && c["id"] != "dns_port"));
        let os = checks.iter().find(|c| c["id"] == "openwrt_setup").unwrap();
        assert_eq!(os["status"], "warn");
        i.openwrt_mode = Some("direct".into());
        let r2 = build_report(&i);
        let os2 = r2["checks"].as_array().unwrap().iter().find(|c| c["id"] == "openwrt_setup").unwrap();
        assert_eq!(os2["status"], "ok");
    }
    #[test]
    fn flags_no_client_queries_and_passes_when_queries_exist() {
        let mut i = input();
        i.queries_total = 0;
        let r = build_report(&i);
        let checks = r["checks"].as_array().unwrap();
        let first = &checks[0];
        assert_eq!(first["id"], "clients_using");
        assert_eq!(first["status"], "warn");
        assert_eq!(r["summary"]["fixable"], 0);
        i.queries_total = 7;
        i.cache_hits = 5;
        i.cache_misses = 2;
        let r2 = build_report(&i);
        let first2 = &r2["checks"][0];
        assert_eq!(first2["id"], "clients_using");
        assert_eq!(first2["status"], "ok");
        assert_eq!(first2["data"]["queries"], 7);
    }

    #[test]
    fn flags_system_dns_not_pointing_to_home_and_passes_when_pointed() {
        let mut i = input();
        i.system_dns = Some(SystemDnsReport {
            servers: vec!["192.168.1.1".into(), "9.9.0.2".into()],
            targets: vec!["127.0.0.1".into(), "192.168.1.3".into()],
            using_home: false,
            non_home_ipv6: vec!["fe80::1".into()],
        });
        let r = build_report(&i);
        let checks = r["checks"].as_array().unwrap();
        let dns = checks.iter().find(|c| c["id"] == "system_dns").unwrap();
        assert_eq!(dns["status"], "warn");
        assert_eq!(dns["data"]["servers"][0], "192.168.1.1");
        assert_eq!(dns["data"]["non_home_ipv6"][0], "fe80::1");
        i.system_dns = Some(SystemDnsReport {
            servers: vec!["127.0.0.1".into()],
            targets: vec!["127.0.0.1".into(), "::1".into()],
            using_home: true,
            non_home_ipv6: Vec::new(),
        });
        let r2 = build_report(&i);
        let dns2 = r2["checks"].as_array().unwrap().iter().find(|c| c["id"] == "system_dns").unwrap();
        assert_eq!(dns2["status"], "ok");
    }

    #[test]
    fn browser_proxy_is_not_a_permanent_warning_after_home_has_queries() {
        let mut i = input();
        i.system_proxy = Some("127.0.0.1:10808".into());
        i.queries_total = 5;
        let r = build_report(&i);
        let checks = r["checks"].as_array().unwrap();
        let bp = checks.iter().find(|c| c["id"] == "browser_proxy").unwrap();
        assert_eq!(bp["status"], "ok");
        assert_eq!(bp["data"]["queries"], 5);
        i.queries_total = 0;
        let r2 = build_report(&i);
        assert!(r2["checks"].as_array().unwrap().iter().all(|c| c["id"] != "browser_proxy"));
    }

    #[test]
    fn flags_browser_doh_bypass_and_china_cdn_preset() {
        let mut i = input();
        i.router_overrides_domestic = Vec::new();
        i.browser_doh = vec![BrowserDohReport {
            browser: "Chrome".into(),
            profile: "Default".into(),
            template: "https://dns.alidns.com/dns-query".into(),
        }];
        let r = build_report(&i);
        let checks = r["checks"].as_array().unwrap();
        let doh = checks.iter().find(|c| c["id"] == "browser_doh").unwrap();
        assert_eq!(doh["status"], "warn");
        assert_eq!(doh["data"]["browsers"][0]["template"], "https://dns.alidns.com/dns-query");
        let cdn = checks.iter().find(|c| c["id"] == "china_cdn").unwrap();
        assert_eq!(cdn["status"], "warn");
        assert_eq!(cdn["fix"], "apply_cn_cdn");
        // 预设全部覆盖后应通过；按后缀覆盖的 mzstatic.com 能覆盖 is1-ssl.mzstatic.com。
        i.router_overrides_domestic = CN_CDN_PRESET.iter().map(|s| s.to_string()).collect();
        let r2 = build_report(&i);
        let cdn2 = r2["checks"].as_array().unwrap().iter().find(|c| c["id"] == "china_cdn").unwrap();
        assert_eq!(cdn2["status"], "ok");
        assert!(CN_CDN_PRESET.contains(&"apps.apple.com"));
        assert!(CN_CDN_PRESET.contains(&"mzstatic.com"));
        assert!(CN_CDN_PRESET.contains(&"download.microsoft.com"));
        let covers = |entries: &[String], domain: &str| {
            entries.iter().any(|entry| domain == entry || domain.ends_with(&format!(".{entry}")))
        };
        assert!(covers(&CN_CDN_PRESET.iter().map(|s| s.to_string()).collect::<Vec<_>>(), "is1-ssl.mzstatic.com"));
        assert!(covers(&CN_CDN_PRESET.iter().map(|s| s.to_string()).collect::<Vec<_>>(), "amp-api.apps.apple.com"));
    }

    #[test]
    fn warns_when_tun_adapter_is_active() {
        let mut i = input();
        i.tun_adapters = vec!["Wintun Userspace Tunnel".into()];
        let r = build_report(&i);
        let tun = r["checks"].as_array().unwrap().iter().find(|c| c["id"] == "tun_mode").unwrap();
        assert_eq!(tun["status"], "warn");
        assert_eq!(tun["data"]["adapters"][0], "Wintun Userspace Tunnel");
    }

}
