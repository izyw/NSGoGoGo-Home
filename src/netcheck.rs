//! 网络体检：对当前配置做只读审计，给出状态、可一键修复的动作与手动调整步骤所需的结构化数据。
//! 本模块不发起网络请求（网关/系统代理由调用方注入），便于单元测试与前端做中英本地化。

use serde_json::{json, Value};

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
pub struct NetcheckInput {
    pub platform: String,
    pub version: String,
    pub listen: String,
    pub dns_port: u16,
    pub optimistic: bool,
    pub stale_secs: u64,
    pub stale_reply_ttl_secs: u64,
    pub must_change_password: bool,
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

    // 6. Windows 系统代理提示（浏览器经代理访问时由代理解析 DNS）。
    if input.platform == "windows" {
        let item = if let Some(proxy) = input.system_proxy.as_deref().filter(|p| !p.is_empty()) {
            check(
                "browser_proxy",
                "warn",
                "browser",
                None,
                json!({ "proxy": proxy }),
            )
        } else {
            check("browser_proxy", "ok", "browser", None, json!({}))
        };
        push_count(&mut summary, item["status"].as_str().unwrap_or(""));
        checks.push(item);
    }

    // 7. 监听地址（仅本机 vs 局域网）。
    if input.platform != "openwrt" {
        let listen = input.listen.trim();
        let loopback = matches!(listen, "127.0.0.1" | "::1" | "localhost");
        let item = if loopback {
            check(
                "lan_listen",
                "warn",
                "access",
                None,
                json!({ "listen": listen, "dns_port": input.dns_port }),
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

    // 10. 默认管理员密码。
    let pwd_item = if input.must_change_password {
        check("default_password", "issue", "security", None, json!({}))
    } else {
        check("default_password", "ok", "security", None, json!({}))
    };
    push_count(&mut summary, pwd_item["status"].as_str().unwrap_or(""));
    checks.push(pwd_item);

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
            must_change_password: false,
            openwrt_mode: None,
            gateway: Some("192.168.1.1".into()),
            system_proxy: None,
            queries_total: 42,
            cache_hits: 30,
            cache_misses: 12,
            uptime_secs: 600,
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
        assert_eq!(bp["status"], "warn");
    }

    #[test]
    fn flags_loopback_port_optimistic_and_password() {
        let mut i = input();
        i.listen = "127.0.0.1".into();
        i.dns_port = 5353;
        i.optimistic = false;
        i.must_change_password = true;
        i.system_proxy = None;
        let r = build_report(&i);
        let checks = r["checks"].as_array().unwrap();
        let by_id = |id: &str| checks.iter().find(|c| c["id"] == id).unwrap();
        assert_eq!(by_id("lan_listen")["status"], "warn");
        assert_eq!(by_id("dns_port")["status"], "warn");
        assert_eq!(by_id("optimistic_cache")["fix"], "enable_optimistic");
        assert_eq!(by_id("default_password")["status"], "issue");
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

}
