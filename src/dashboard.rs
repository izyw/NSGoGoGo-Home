use std::fmt::Write as _;
use std::io::{IsTerminal, Write};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde_json::Value;

/// 读取本机健康检查接口并显示终端控制面板。
pub async fn run(url: String, once: bool, admin_token: Option<String>) -> Result<()> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .context("创建健康检查客户端失败")?;

    if once {
        let value = fetch(&client, &url, admin_token.as_deref()).await?;
        print!("{}", render(&value, None, false));
        return Ok(());
    }

    let interactive = std::io::stdout().is_terminal();
    if interactive {
        print!("\x1b[?25l");
        let _ = std::io::stdout().flush();
    }

    let mut previous: Option<(u64, Instant)> = None;
    let result = loop {
        let fetched = fetch(&client, &url, admin_token.as_deref()).await;
        if interactive {
            print!("\x1b[2J\x1b[H");
        }
        match fetched {
            Ok(value) => {
                let now = Instant::now();
                let qps = previous.map(|(prev_total, prev_at)| {
                    let elapsed = now.duration_since(prev_at).as_secs_f64().max(0.001);
                    let current = value
                        .get("queries_total")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    current.saturating_sub(prev_total) as f64 / elapsed
                });
                let current_total = value
                    .get("queries_total")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                previous = Some((current_total, now));
                print!("{}", render(&value, qps, interactive));
                if let Err(err) = std::io::stdout().flush() {
                    break Err(anyhow::anyhow!("写入终端失败: {err}"));
                }
            }
            Err(err) => {
                if interactive {
                    print!(
                        "\x1b[1;31mNSGoGoGo 控制面板\x1b[0m\n\n无法连接健康检查接口：{url}\n原因：{err}\n\n请在服务器上确认 NSGoGoGo 服务正在运行，或检查 --health-url；\n若返回 401/403，请用 --admin-token-file 指向 /etc/nsgogogo/admin.token。\n按 Ctrl-C 退出。\n"
                    );
                } else {
                    eprintln!(
                        "无法连接健康检查接口：{url}：{err}（401/403 时检查 --admin-token-file）"
                    );
                }
                if let Err(err) = std::io::stdout().flush() {
                    break Err(anyhow::anyhow!("写入终端失败: {err}"));
                }
            }
        }

        tokio::select! {
            _ = tokio::signal::ctrl_c() => break Ok(()),
            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
    };

    if interactive {
        println!("\x1b[?25h");
        let _ = std::io::stdout().flush();
    }
    result
}

async fn fetch(client: &reqwest::Client, url: &str, admin_token: Option<&str>) -> Result<Value> {
    let mut request = client.get(url);
    if let Some(token) = admin_token.filter(|t| !t.trim().is_empty()) {
        request = request.bearer_auth(token.trim());
    }
    let response = request
        .send()
        .await
        .with_context(|| format!("请求 {url} 失败"))?;
    if !response.status().is_success() {
        bail!("健康检查接口返回 HTTP {}", response.status());
    }
    let text = response.text().await.context("读取健康检查响应失败")?;
    serde_json::from_str(&text).context("解析健康检查响应失败")
}

fn render(value: &Value, qps: Option<f64>, color: bool) -> String {
    let reset = if color { "\x1b[0m" } else { "" };
    let bold = if color { "\x1b[1m" } else { "" };
    let cyan = if color { "\x1b[1;36m" } else { "" };
    let green = if color { "\x1b[1;32m" } else { "" };
    let yellow = if color { "\x1b[1;33m" } else { "" };
    let rose = if color { "\x1b[1;31m" } else { "" };

    let version = value.get("version").and_then(Value::as_str).unwrap_or("?");
    let status = value
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let uptime = value
        .get("uptime_seconds")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let queries = value
        .get("queries_total")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_hits = value.get("cache_hits").and_then(Value::as_u64).unwrap_or(0);
    let cache_misses = value
        .get("cache_misses")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_stale = value
        .get("cache_stale_hits")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_rate = value
        .get("cache_hit_rate")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        * 100.0;
    let fresh_rate = value
        .get("fresh_hit_rate")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        * 100.0;
    let stale_rate = value
        .get("stale_hit_rate")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        * 100.0;
    let singleflight = value
        .get("singleflight_coalesced")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let prefetch = value
        .get("prefetch_total")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let latency = value.get("request_latency");
    let p50 = latency
        .and_then(|v| v.get("p50_ms"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let p95 = latency
        .and_then(|v| v.get("p95_ms"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let upstream_stats = value
        .get("upstream_stats")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let name = item.get("name").and_then(Value::as_str)?;
                    let lat = item.get("latency")?;
                    let p50 = lat.get("p50_ms").and_then(Value::as_f64).unwrap_or(0.0);
                    let p95 = lat.get("p95_ms").and_then(Value::as_f64).unwrap_or(0.0);
                    let open = item
                        .get("breaker_open")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    Some(format!(
                        "{name} {p50:.1}/{p95:.1}ms{}",
                        if open { " [熔断]" } else { "" }
                    ))
                })
                .collect::<Vec<_>>()
                .join(" · ")
        })
        .unwrap_or_else(|| "-".to_string());
    let cache_entries = value
        .get("cache_entries")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_capacity = value
        .get("cache_capacity")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let capacity_unit = value
        .get("cache_capacity_unit")
        .and_then(Value::as_str)
        .unwrap_or("entries");
    let capacity_text = if capacity_unit == "bytes" {
        format_bytes(cache_capacity)
    } else {
        cache_capacity.to_string()
    };
    let upstream_failures = value
        .get("upstream_failures")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let refused = value.get("refused").and_then(Value::as_u64).unwrap_or(0);
    let acl_refused = value
        .get("acl_refused")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let rate_limited = value
        .get("rate_limited")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let peer_refused = value
        .get("peer_refused")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let servfail = value.get("servfail").and_then(Value::as_u64).unwrap_or(0);
    let expires = value.get("cert_expires_in_seconds").and_then(Value::as_i64);
    let domestic = value
        .get("domestic_domains_loaded")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let router_overrides = value
        .get("router_overrides")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let local_hosts = value
        .get("local_hosts")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let local_hosts_hits = value
        .get("local_hosts_hits")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let local_hosts_latency_text = value
        .get("local_hosts_latency")
        .map(|v| {
            let p50 = v.get("p50_ms").and_then(Value::as_f64).unwrap_or(0.0);
            let p95 = v.get("p95_ms").and_then(Value::as_f64).unwrap_or(0.0);
            format!("{p50:.2}/{p95:.2}ms")
        })
        .unwrap_or_else(|| "-".to_string());
    let last_reload_unix = value
        .get("last_reload_unix")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let last_reload_ok = value
        .get("last_reload_ok")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let reload_failures = value
        .get("reload_failures")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let reload_ago = format_ago(last_reload_unix);
    let reload_state = if last_reload_unix == 0 {
        "尚无热重载".to_string()
    } else if last_reload_ok {
        format!("最近 {reload_ago}")
    } else {
        format!("最近 {reload_ago}（失败）")
    };
    let tunnel_value = value.get("tunnel");
    let tunnel_enabled = value
        .get("tunnel_enabled")
        .and_then(Value::as_bool)
        .or_else(|| {
            tunnel_value
                .and_then(|t| t.get("enabled"))
                .and_then(Value::as_bool)
        })
        .unwrap_or(false);
    let tunnel_role = tunnel_value
        .and_then(|t| t.get("role"))
        .and_then(Value::as_str)
        .unwrap_or("disabled");
    let tunnel_role_text = match tunnel_role {
        "entry" => "入口",
        "egress" => "出口",
        "both" => "入口+出口",
        "peer" => "对端",
        _ => "未启用",
    };
    let tunnel_successes = tunnel_value
        .and_then(|t| t.get("successes"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let tunnel_failures = tunnel_value
        .and_then(|t| t.get("failures"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let tunnel_last_success = tunnel_value
        .and_then(|t| t.get("last_success_unix"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let tunnel_last_failure = tunnel_value
        .and_then(|t| t.get("last_failure_unix"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let tunnel_status_text = if tunnel_enabled {
        format!(
            "{tunnel_role_text} · 成功 {tunnel_successes} / 失败 {tunnel_failures} · 最近成功 {} · 最近失败 {}",
            format_ago(tunnel_last_success),
            format_ago(tunnel_last_failure)
        )
    } else {
        "未启用".to_string()
    };
    let upstreams = value
        .get("upstreams")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_else(|| "-".to_string());
    let listeners = value.get("listeners");
    let listen_ip = listeners
        .and_then(|v| v.get("listen_ip"))
        .and_then(Value::as_str)
        .unwrap_or("?");
    let doh_port = listeners
        .and_then(|v| v.get("doh_port"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let dot_port = listeners
        .and_then(|v| v.get("dot_port"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let doq_port = listeners
        .and_then(|v| v.get("doq_port"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let doh_path = listeners
        .and_then(|v| v.get("doh_path"))
        .and_then(Value::as_str)
        .unwrap_or("/dns-query");

    let (expires_text, expires_color) = match expires {
        Some(secs) if secs > 0 => {
            let text = format_duration_short(secs as u64);
            let c = if secs < 6 * 3600 {
                rose
            } else if secs < 24 * 3600 {
                yellow
            } else {
                green
            };
            (text, c)
        }
        _ => ("未知（请检查证书）".to_string(), rose),
    };
    let qps_text = qps
        .map(|q| format!("{q:.1}"))
        .unwrap_or_else(|| "—".to_string());
    let cache_rate_text = format!("{cache_rate:.1}%");
    let fresh_rate_text = format!("{fresh_rate:.1}%");
    let stale_rate_text = format!("{stale_rate:.1}%");
    let latency_text = format!("{p50:.2}/{p95:.2}ms");
    let hit_latency_text = value
        .get("cache_hit_latency")
        .map(|v| {
            let p50 = v.get("p50_ms").and_then(Value::as_f64).unwrap_or(0.0);
            let p95 = v.get("p95_ms").and_then(Value::as_f64).unwrap_or(0.0);
            format!("{p50:.2}/{p95:.2}ms")
        })
        .unwrap_or_else(|| "-".to_string());
    let miss_latency_text = value
        .get("cache_miss_latency")
        .map(|v| {
            let p50 = v.get("p50_ms").and_then(Value::as_f64).unwrap_or(0.0);
            let p95 = v.get("p95_ms").and_then(Value::as_f64).unwrap_or(0.0);
            format!("{p50:.2}/{p95:.2}ms")
        })
        .unwrap_or_else(|| "-".to_string());
    let status_mark = if status == "ok" {
        format!("{green}● 正常{reset}")
    } else {
        format!("{rose}● {status}{reset}")
    };

    let mut out = String::new();
    let line = "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━";
    let thin = "──────────────────────────────────────────────────────────────────";
    let _ = writeln!(out, "{cyan}{line}{reset}");
    let _ = writeln!(
        out,
        " {bold}NSGoGoGo 实时控制面板{reset}   {green}v{version}{reset}   每 1 秒刷新 · Ctrl-C 退出"
    );
    let _ = writeln!(out, "{cyan}{line}{reset}");
    let _ = writeln!(
        out,
        " {bold}服务状态{reset}   {status_mark}      运行时间   {}",
        format_uptime(uptime)
    );
    let _ = writeln!(
        out,
        " 监听地址   {listen_ip}:{doh_port}（DoH/DoH3）· {listen_ip}:{dot_port}（DoT）· {listen_ip}:{doq_port}（DoQ）"
    );
    let _ = writeln!(out, " DoH 路径   {doh_path}");
    let _ = writeln!(out, "{thin}");

    let _ = writeln!(out, " {yellow}{bold}查询{reset}");
    let _ = writeln!(out, "   总查询量   {queries:<12} 当前 QPS       {qps_text}");
    let _ = writeln!(out, "   拒绝       {refused:<12} SERVFAIL      {servfail}");
    let _ = writeln!(
        out,
        "   拒绝明细   ACL {acl_refused:<10} 限速 {rate_limited:<10} 对端 {peer_refused}"
    );
    let _ = writeln!(out, "   上游失败   {upstream_failures}");
    let _ = writeln!(
        out,
        "   本地 hosts  命中 {local_hosts_hits:<9} 延迟 P50/P95 {local_hosts_latency_text}（规则 {local_hosts} 条）"
    );
    let _ = writeln!(
        out,
        "   单飞合并   {singleflight:<12} 预刷新        {prefetch}"
    );
    let _ = writeln!(out, "   请求延迟   P50/P95    {latency_text}");
    let _ = writeln!(out, "{thin}");

    let _ = writeln!(out, " {cyan}{bold}缓存{reset}");
    let _ = writeln!(
        out,
        "   命中率     {cache_rate_text:<12} 缓存容量       {cache_entries} / {capacity_text}"
    );
    let _ = writeln!(
        out,
        "   新鲜/过期  {fresh_rate_text} / {stale_rate_text:<8} 过期命中       {cache_stale}"
    );
    let _ = writeln!(
        out,
        "   新鲜命中   {cache_hits:<12} 未命中         {cache_misses}"
    );
    let _ = writeln!(
        out,
        "   缓存命中延迟 P50/P95 {hit_latency_text}   未命中延迟 {miss_latency_text}"
    );
    let _ = writeln!(out, "{thin}");

    let _ = writeln!(out, " {yellow}{bold}证书与规则{reset}");
    let _ = writeln!(out, "   证书剩余   {expires_color}{expires_text}{reset}");
    let _ = writeln!(
        out,
        "   国内规则   {domestic} 条 · 路由覆盖 {router_overrides} 条 · 本地 hosts {local_hosts} 条"
    );
    let _ = writeln!(
        out,
        "   动态重载   {reload_state} · 累计失败 {reload_failures} 次"
    );
    let _ = writeln!(out, "   隧道状态   {tunnel_status_text}");
    let _ = writeln!(out, "   上游       {upstreams}");
    let _ = writeln!(out, "   上游延迟   {upstream_stats}");
    let _ = writeln!(out, "{cyan}{line}{reset}");
    let _ = writeln!(
        out,
        " 提示：P50/P95 是服务器内部解析延迟；上游延迟单位为 p50/p95 毫秒。"
    );
    out
}

fn format_ago(ts: u64) -> String {
    if ts == 0 {
        return "-".to_string();
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if now <= ts {
        return "刚刚".to_string();
    }
    let secs = now - ts;
    if secs < 60 {
        format!("{secs}秒前")
    } else {
        format!("{}前", format_duration_short(secs))
    }
}

fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let rest = secs % 86_400;
    let hours = rest / 3_600;
    let minutes = (rest % 3_600) / 60;
    let seconds = rest % 60;
    format!("{days}d {hours:02}:{minutes:02}:{seconds:02}")
}

fn format_duration_short(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let minutes = (secs % 3_600) / 60;
    if days > 0 {
        format!("{days}d {hours}h {minutes}m")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else {
        format!("{minutes}m")
    }
}

fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    let b = bytes as f64;
    if b >= KIB * KIB {
        format!("{:.1}MB", b / (KIB * KIB))
    } else if b >= KIB {
        format!("{:.1}KB", b / KIB)
    } else {
        format!("{bytes}B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_uptime_and_duration() {
        assert_eq!(format_uptime(0), "0d 00:00:00");
        assert_eq!(format_uptime(90_061), "1d 01:01:01");
        assert_eq!(format_duration_short(160 * 3600), "6d 16h 0m");
        assert_eq!(format_duration_short(3_600), "1h 0m");
    }

    #[test]
    fn renders_health_json() {
        let value = serde_json::json!({
            "status": "ok",
            "version": "0.1.0",
            "uptime_seconds": 3661,
            "listeners": {
                "listen_ip": "0.0.0.0",
                "doh_port": 27461,
                "dot_port": 39217,
                "doq_port": 39217,
                "doh_path": "/dns-query"
            },
            "queries_total": 123,
            "cache_hits": 100,
            "cache_misses": 20,
            "cache_stale_hits": 3,
            "cache_hit_rate": 0.837,
            "cache_entries": 42,
            "cache_capacity": 20000,
            "upstream_failures": 0,
            "refused": 3,
            "acl_refused": 1,
            "rate_limited": 2,
            "peer_refused": 0,
            "servfail": 0,
            "cert_expires_in_seconds": 518398,
            "domestic_domains_loaded": 107721,
            "upstreams": ["alidns", "dnspod"]
        });
        let text = render(&value, Some(1.5), false);
        assert!(text.contains("NSGoGoGo 实时控制面板"));
        assert!(text.contains("0.0.0.0:27461"));
        assert!(text.contains("83.7"));
        assert!(text.contains("5d 23h 59m"));
        assert!(text.contains("1.5"));
        assert!(text.contains("拒绝明细"));
        assert!(text.contains("ACL 1"));
        assert!(text.contains("限速 2"));
    }
}
