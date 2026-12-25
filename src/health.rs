use std::fmt::Write as _;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use arc_swap::ArcSwap;
use hickory_server::proto::rr::Name;
use ipnet::IpNet;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;

use crate::cache::DnsCache;
use crate::cert::CertStore;
use crate::config::{StalePolicy, UsageProfile};
use crate::metrics::Metrics;
use crate::tunnel::TunnelStatus;
use crate::upstream::UpstreamPool;

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 运行时动态状态：热重载会更新，健康接口/面板实时读取。
#[derive(Clone, Debug)]
pub struct RuntimeStatus {
    domestic_domains: Arc<AtomicUsize>,
    router_overrides: Arc<AtomicUsize>,
    local_hosts: Arc<AtomicUsize>,
    last_reload_unix: Arc<AtomicU64>,
    last_reload_ok: Arc<AtomicBool>,
    reload_failures: Arc<AtomicU64>,
}

impl RuntimeStatus {
    pub fn new(domestic_domains: usize, router_overrides: usize, local_hosts: usize) -> Self {
        Self {
            domestic_domains: Arc::new(AtomicUsize::new(domestic_domains)),
            router_overrides: Arc::new(AtomicUsize::new(router_overrides)),
            local_hosts: Arc::new(AtomicUsize::new(local_hosts)),
            last_reload_unix: Arc::new(AtomicU64::new(0)),
            last_reload_ok: Arc::new(AtomicBool::new(true)),
            reload_failures: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn update_counts(
        &self,
        domestic_domains: usize,
        router_overrides: usize,
        local_hosts: usize,
    ) {
        self.domestic_domains
            .store(domestic_domains, Ordering::Relaxed);
        self.router_overrides
            .store(router_overrides, Ordering::Relaxed);
        self.local_hosts.store(local_hosts, Ordering::Relaxed);
    }

    pub fn counts(&self) -> (usize, usize, usize) {
        (
            self.domestic_domains(),
            self.router_overrides(),
            self.local_hosts(),
        )
    }

    pub fn mark_reload_success(
        &self,
        domestic_domains: usize,
        router_overrides: usize,
        local_hosts: usize,
    ) {
        self.update_counts(domestic_domains, router_overrides, local_hosts);
        self.last_reload_unix.store(unix_now(), Ordering::Relaxed);
        self.last_reload_ok.store(true, Ordering::Relaxed);
    }

    pub fn mark_reload_failure(&self) {
        self.last_reload_unix.store(unix_now(), Ordering::Relaxed);
        self.last_reload_ok.store(false, Ordering::Relaxed);
        self.reload_failures.fetch_add(1, Ordering::Relaxed);
    }

    fn domestic_domains(&self) -> usize {
        self.domestic_domains.load(Ordering::Relaxed)
    }
    fn router_overrides(&self) -> usize {
        self.router_overrides.load(Ordering::Relaxed)
    }
    fn local_hosts(&self) -> usize {
        self.local_hosts.load(Ordering::Relaxed)
    }
    fn last_reload_unix(&self) -> u64 {
        self.last_reload_unix.load(Ordering::Relaxed)
    }
    fn last_reload_ok(&self) -> bool {
        self.last_reload_ok.load(Ordering::Relaxed)
    }
    fn reload_failures(&self) -> u64 {
        self.reload_failures.load(Ordering::Relaxed)
    }
}

#[derive(Clone)]
pub struct HealthState {
    pub metrics: Arc<Metrics>,
    pub cert_store: Arc<CertStore>,
    pub runtime: RuntimeStatus,
    pub started: Instant,
    pub cache: DnsCache,
    pub pool: Arc<ArcSwap<UpstreamPool>>,
    pub listen_ip: String,
    pub doh_port: u16,
    pub dot_port: u16,
    pub doq_port: u16,
    pub doh_path: String,
    pub usage_profile: UsageProfile,
    pub stale_policy: StalePolicy,
    pub tunnel_enabled: bool,
    pub tunnel_role: String,
    pub tunnel_node_id: String,
    pub tunnel_peer_id: String,
    pub tunnel_status: Arc<TunnelStatus>,
    pub admin_enabled: bool,
    pub admin_token: Option<Arc<str>>,
    /// 可选 /admin/* 来源白名单；空=不额外限制
    pub admin_allow: Vec<IpNet>,
    pub reload_notify: Arc<Notify>,
}

/// 生成 `/healthz` 的完整状态 JSON；健康接口与 Web 面板共用，保证字段一致。
pub fn build_health_json(state: &HealthState) -> serde_json::Value {
    let snap = state.metrics.snapshot();
    let latency = state.metrics.request_latency.snapshot();
    let hit_latency = state.metrics.cache_hit_latency.snapshot();
    let miss_latency = state.metrics.cache_miss_latency.snapshot();
    let hosts_latency = state.metrics.local_hosts_latency.snapshot();
    let tunnel_snap = state.tunnel_status.snapshot();
    let upstream_stats = state.pool.load().stats();
    let upstreams: Vec<&str> = upstream_stats.iter().map(|s| s.name.as_str()).collect();
    let expires = state.cert_store.remaining_secs();
    let cache_stats = state.cache.detailed_stats();
    let total_cache_lookups = snap.cache_hits + snap.cache_misses + snap.cache_stale_hits;
    let (hit_rate, fresh_hit_rate, stale_hit_rate) = if total_cache_lookups > 0 {
        let total = total_cache_lookups as f64;
        (
            (snap.cache_hits + snap.cache_stale_hits) as f64 / total,
            snap.cache_hits as f64 / total,
            snap.cache_stale_hits as f64 / total,
        )
    } else {
        (0.0, 0.0, 0.0)
    };
    json!({
        "status": "ok",
        "service": "NSGoGoGo",
        "version": env!("CARGO_PKG_VERSION"),
        "usage_profile": state.usage_profile.as_str(),
        "tunnel_enabled": state.tunnel_enabled,
        "stale_policy": state.stale_policy.as_str(),
        "uptime_seconds": state.started.elapsed().as_secs(),
        "listeners": {
            "listen_ip": state.listen_ip,
            "doh_port": state.doh_port,
            "dot_port": state.dot_port,
            "doq_port": state.doq_port,
            "doh_path": state.doh_path,
        },
        "queries_total": snap.queries_total,
        "cache_hits": snap.cache_hits,
        "cache_misses": snap.cache_misses,
        "cache_stale_hits": snap.cache_stale_hits,
        "cache_hit_rate": hit_rate,
        "fresh_hit_rate": fresh_hit_rate,
        "stale_hit_rate": stale_hit_rate,
        "cache_entries": state.cache.entry_count(),
        "cache_capacity": state.cache.capacity(),
        "cache_capacity_unit": if state.cache.capacity_is_bytes() { "bytes" } else { "entries" },
        "cache_detailed_metrics": state.cache.detailed_metrics_enabled(),
        "cache_weighted_size": state.cache.weighted_size(),
        "cache_size_evictions": cache_stats.size_evictions,
        "cache_expired_evictions": cache_stats.expired_evictions,
        "cache_replaced_evictions": cache_stats.replaced_evictions,
        "negative_cache_inserts": cache_stats.negative_inserts,
        "negative_cache_hits": cache_stats.negative_hits,
        "singleflight_coalesced": snap.singleflight_coalesced,
        "prefetch_total": snap.prefetch_total,
        "prefetch_completed": snap.prefetch_completed,
        "prefetch_failed": snap.prefetch_failed,
        "prefetch_ttl_extended": snap.prefetch_ttl_extended,
        "prefetch_no_gain": snap.prefetch_no_gain,
        "stale_fallback_hits": snap.stale_fallback_hits,
        "stale_verify_revalidated": snap.stale_verify_revalidated,
        "stale_verify_timeouts": snap.stale_verify_timeouts,
        "ede_generated": snap.ede_generated,
        "servfail_cache_hits": snap.servfail_cache_hits,
        "local_hosts_hits": snap.local_hosts_hits,
        "local_hosts_latency": {
            "count": hosts_latency.count,
            "p50_ms": hosts_latency.p50_ms,
            "p95_ms": hosts_latency.p95_ms,
            "p99_ms": hosts_latency.p99_ms,
            "avg_ms": hosts_latency.avg_ms,
        },
        "request_latency": {
            "count": latency.count,
            "p50_ms": latency.p50_ms,
            "p95_ms": latency.p95_ms,
            "p99_ms": latency.p99_ms,
            "avg_ms": latency.avg_ms,
        },
        "cache_hit_latency": {
            "count": hit_latency.count,
            "p50_ms": hit_latency.p50_ms,
            "p95_ms": hit_latency.p95_ms,
            "p99_ms": hit_latency.p99_ms,
            "avg_ms": hit_latency.avg_ms,
        },
        "cache_miss_latency": {
            "count": miss_latency.count,
            "p50_ms": miss_latency.p50_ms,
            "p95_ms": miss_latency.p95_ms,
            "p99_ms": miss_latency.p99_ms,
            "avg_ms": miss_latency.avg_ms,
        },
        "upstream_failures": snap.upstream_failures,
        "refused": snap.refused,
        "acl_refused": snap.acl_refused,
        "rate_limited": snap.rate_limited,
        "prefix_limited": snap.prefix_limited,
        "dynamically_blocked": snap.dynamically_blocked,
        "peer_refused": snap.peer_refused,
        "servfail": snap.servfail,
        "cert_expires_in_seconds": expires,
        "domestic_domains_loaded": state.runtime.domestic_domains(),
        "router_overrides": state.runtime.router_overrides(),
        "local_hosts": state.runtime.local_hosts(),
        "last_reload_unix": state.runtime.last_reload_unix(),
        "last_reload_ok": state.runtime.last_reload_ok(),
        "reload_failures": state.runtime.reload_failures(),
        "tunnel": {
            "enabled": state.tunnel_enabled,
            "role": state.tunnel_role,
            "node_id": state.tunnel_node_id,
            "peer_id": state.tunnel_peer_id,
            "last_success_unix": tunnel_snap.last_success_unix,
            "last_failure_unix": tunnel_snap.last_failure_unix,
            "successes": tunnel_snap.successes,
            "failures": tunnel_snap.failures,
            "frame_successes": tunnel_snap.frame_successes,
            "frame_failures": tunnel_snap.frame_failures,
            "h3_successes": tunnel_snap.h3_successes,
            "h2_successes": tunnel_snap.h2_successes,
            "h3_failures": tunnel_snap.h3_failures,
        },
        "upstreams": upstreams,
        "upstream_stats": upstream_stats,
    })
}

pub async fn serve(listen: SocketAddr, state: HealthState) -> Result<()> {
    let listener = TcpListener::bind(listen)
        .await
        .with_context(|| format!("绑定健康检查端口失败: {listen}"))?;
    tracing::info!(%listen, "health/metrics endpoint started");
    loop {
        let (stream, peer) = listener.accept().await?;
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(err) = handle(stream, state).await {
                tracing::debug!(%peer, %err, "health request failed");
            }
        });
    }
}

struct HttpRequest {
    method: String,
    path: String,
    query: String,
    admin_token: Option<String>,
}

async fn read_http_request(stream: &mut TcpStream) -> Result<HttpRequest> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 1024];
    let header_end = loop {
        if let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > 16 * 1024 {
            bail!("请求头过大");
        }
        let n = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut chunk))
            .await
            .context("读取健康检查请求超时")??;
        if n == 0 {
            bail!("连接在请求头完成前关闭");
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    if method.is_empty() {
        bail!("请求行缺少方法");
    }
    let target = parts.next().unwrap_or("/");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut admin_token = None;
    for line in lines {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        if key.eq_ignore_ascii_case("x-admin-token") {
            if !value.is_empty() {
                admin_token = Some(value.to_string());
            }
        } else if key.eq_ignore_ascii_case("authorization")
            && let Some((scheme, token)) = value.split_once(' ')
            && scheme.eq_ignore_ascii_case("bearer")
            && !token.trim().is_empty()
        {
            admin_token = Some(token.trim().to_string());
        }
    }
    Ok(HttpRequest {
        method,
        path: path.to_string(),
        query: query.to_string(),
        admin_token,
    })
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

fn admin_authorized(req: &HttpRequest, state: &HealthState, peer: IpAddr) -> bool {
    if !state.admin_allow.is_empty() && !state.admin_allow.iter().any(|net| net.contains(&peer)) {
        return false;
    }
    match &state.admin_token {
        Some(expected) => req
            .admin_token
            .as_deref()
            .is_some_and(|provided| constant_time_eq(provided.as_bytes(), expected.as_bytes())),
        // 未配置 token 时一律拒绝：不再隐式信任“来自 127.0.0.1”的本机进程/容器。
        None => false,
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let high = (bytes[i + 1] as char).to_digit(16);
                let low = (bytes[i + 2] as char).to_digit(16);
                if let (Some(high), Some(low)) = (high, low) {
                    out.push(((high << 4) | low) as u8);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        if percent_decode(name) == key {
            return Some(percent_decode(value));
        }
    }
    None
}

fn json_response(status: u16, body: serde_json::Value) -> (u16, &'static str, String) {
    (status, "application/json", body.to_string())
}

fn admin_response(
    req: &HttpRequest,
    state: &HealthState,
    peer: IpAddr,
) -> (u16, &'static str, String) {
    if !state.admin_enabled {
        return (404, "text/plain; charset=utf-8", "not found\n".to_string());
    }
    if state.admin_token.is_none() {
        return json_response(
            403,
            json!({"ok": false, "error": "admin token not configured; set [health] admin_token_file"}),
        );
    }
    if !admin_authorized(req, state, peer) {
        return json_response(
            401,
            json!({"ok": false, "error": "unauthorized (use Authorization: Bearer or X-Admin-Token)"}),
        );
    }
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/admin/status") => {
            let snap = state.metrics.snapshot();
            let latency = state.metrics.request_latency.snapshot();
            let cache_stats = state.cache.detailed_stats();
            let pool_stats = state.pool.load_full().stats();
            json_response(
                200,
                json!({
                    "ok": true,
                    "service": "NSGoGoGo",
                    "version": env!("CARGO_PKG_VERSION"),
                    "usage_profile": state.usage_profile.as_str(),
                    "stale_policy": state.stale_policy.as_str(),
                    "cache": {
                        "entries": state.cache.entry_count(),
                        "capacity": state.cache.capacity(),
                        "capacity_unit": if state.cache.capacity_is_bytes() { "bytes" } else { "entries" },
                        "weighted_size": state.cache.weighted_size(),
                        "size_evictions": cache_stats.size_evictions,
                        "expired_evictions": cache_stats.expired_evictions,
                        "replaced_evictions": cache_stats.replaced_evictions,
                        "negative_inserts": cache_stats.negative_inserts,
                        "negative_hits": cache_stats.negative_hits,
                    },
                    "metrics": {
                        "queries_total": snap.queries_total,
                        "cache_hits": snap.cache_hits,
                        "cache_misses": snap.cache_misses,
                        "cache_stale_hits": snap.cache_stale_hits,
                        "stale_verify_revalidated": snap.stale_verify_revalidated,
                        "stale_verify_timeouts": snap.stale_verify_timeouts,
                        "ede_generated": snap.ede_generated,
                        "upstream_failures": snap.upstream_failures,
                        "servfail": snap.servfail,
                        "refused": snap.refused,
                        "request_latency": latency,
                    },
                    "runtime": {
                        "last_reload_unix": state.runtime.last_reload_unix(),
                        "last_reload_ok": state.runtime.last_reload_ok(),
                        "reload_failures": state.runtime.reload_failures(),
                        "domestic_domains": state.runtime.domestic_domains(),
                        "router_overrides": state.runtime.router_overrides(),
                        "local_hosts": state.runtime.local_hosts(),
                    },
                    "upstreams": pool_stats,
                }),
            )
        }
        ("POST", "/admin/cache/clear") => {
            if let Some(raw_name) = query_param(&req.query, "name") {
                let trimmed = raw_name.trim().trim_end_matches('.');
                let name = if trimmed.is_empty() {
                    None
                } else {
                    Name::from_ascii(format!("{}.", trimmed.to_ascii_lowercase())).ok()
                };
                let Some(name) = name else {
                    return json_response(
                        400,
                        json!({"ok": false, "error": "invalid domain name"}),
                    );
                };
                let cleared = state.cache.clear_domain(&name);
                return json_response(
                    200,
                    json!({"ok": true, "domain": name.to_ascii(), "cleared": cleared}),
                );
            }
            let clear_all = query_param(&req.query, "all")
                .is_some_and(|value| matches!(value.as_str(), "1" | "true" | "yes" | "on"));
            if clear_all {
                let cleared = state.cache.clear_all();
                return json_response(200, json!({"ok": true, "cleared": cleared}));
            }
            json_response(
                400,
                json!({"ok": false, "error": "use ?name=example.com or ?all=1"}),
            )
        }
        ("POST", "/admin/reload") => {
            state.reload_notify.notify_one();
            json_response(202, json!({"ok": true, "reload": "queued"}))
        }
        (_, "/admin/status" | "/admin/cache/clear" | "/admin/reload") => (
            405,
            "application/json",
            json!({"ok": false, "error": "method not allowed"}).to_string(),
        ),
        _ => (404, "text/plain; charset=utf-8", "not found\n".to_string()),
    }
}

async fn write_http(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &str,
) -> Result<()> {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Error",
    };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await?;
    Ok(())
}

async fn handle(mut stream: TcpStream, state: HealthState) -> Result<()> {
    let req = match read_http_request(&mut stream).await {
        Ok(req) => req,
        Err(err) => {
            let body = json!({"ok": false, "error": err.to_string()}).to_string();
            write_http(&mut stream, 400, "application/json", &body).await?;
            return Ok(());
        }
    };
    let peer_ip = stream
        .peer_addr()
        .map(|addr| addr.ip())
        .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
    if req.path.starts_with("/admin") {
        let (status, content_type, body) = admin_response(&req, &state, peer_ip);
        write_http(&mut stream, status, content_type, &body).await?;
        return Ok(());
    }
    let path = req.path.as_str();
    // 无鉴权的极简存活探针：只返回服务名/版本，不泄露运行指标或拓扑。
    if path == "/livez" {
        if req.method != "GET" {
            write_http(
                &mut stream,
                405,
                "text/plain; charset=utf-8",
                "method not allowed\n",
            )
            .await?;
            return Ok(());
        }
        let body = json!({"ok": true, "service": "NSGoGoGo", "version": env!("CARGO_PKG_VERSION")});
        write_http(&mut stream, 200, "application/json", &body.to_string()).await?;
        return Ok(());
    }
    let protected = matches!(path, "/healthz" | "/" | "/metrics");
    if !protected {
        write_http(&mut stream, 404, "text/plain; charset=utf-8", "not found\n").await?;
        return Ok(());
    }
    // /healthz、/metrics 与 /admin/* 使用同一管理 Token 鉴权；
    // 未配置 token 时拒绝（而不是回退成“仅本机回环可访问”）。
    if state.admin_token.is_none() {
        let body = json!({
            "ok": false,
            "error": "admin token not configured; set [health] admin_token or admin_token_file"
        });
        write_http(&mut stream, 403, "application/json", &body.to_string()).await?;
        return Ok(());
    }
    if !admin_authorized(&req, &state, peer_ip) {
        let body = json!({"ok": false, "error": "unauthorized (use Authorization: Bearer or X-Admin-Token)"});
        write_http(&mut stream, 401, "application/json", &body.to_string()).await?;
        return Ok(());
    }
    if req.method != "GET" {
        let status = 405;
        let body = "method not allowed\n";
        write_http(&mut stream, status, "text/plain; charset=utf-8", body).await?;
        return Ok(());
    }

    let (content_type, body) = match path {
        "/healthz" | "/" => {
            let body = build_health_json(&state);
            ("application/json", serde_json::to_string_pretty(&body)?)
        }
        "/metrics" => {
            let snap = state.metrics.snapshot();
            let latency = state.metrics.request_latency.snapshot();
            let hit_latency = state.metrics.cache_hit_latency.snapshot();
            let miss_latency = state.metrics.cache_miss_latency.snapshot();
            let hosts_latency = state.metrics.local_hosts_latency.snapshot();
            let cache_stats = state.cache.detailed_stats();
            let expires = state.cert_store.remaining_secs().unwrap_or(0);
            let mut body = String::with_capacity(4096);
            let _ = writeln!(
                body,
                "# HELP nsgogogo_queries_total Total DNS queries received\n\
                 # TYPE nsgogogo_queries_total counter\n\
                 nsgogogo_queries_total {}\n\
                 # TYPE nsgogogo_cache_hits_total counter\n\
                 nsgogogo_cache_hits_total {}\n\
                 # TYPE nsgogogo_cache_misses_total counter\n\
                 nsgogogo_cache_misses_total {}\n\
                 # TYPE nsgogogo_cache_stale_hits_total counter\n\
                 nsgogogo_cache_stale_hits_total {}\n\
                 # TYPE nsgogogo_singleflight_coalesced_total counter\n\
                 nsgogogo_singleflight_coalesced_total {}\n\
                 # TYPE nsgogogo_prefetch_total counter\n\
                 nsgogogo_prefetch_total {}\n\
                 # TYPE nsgogogo_cache_entries gauge\n\
                 nsgogogo_cache_entries {}\n\
                 # TYPE nsgogogo_cache_capacity gauge\n\
                 nsgogogo_cache_capacity {}\n\
                 # TYPE nsgogogo_uptime_seconds gauge\n\
                 nsgogogo_uptime_seconds {}\n\
                 # TYPE nsgogogo_upstream_failures_total counter\n\
                 nsgogogo_upstream_failures_total {}\n\
                 # TYPE nsgogogo_refused_total counter\n\
                 nsgogogo_refused_total {}\n\
                 # TYPE nsgogogo_acl_refused_total counter\n\
                 nsgogogo_acl_refused_total {}\n\
                 # TYPE nsgogogo_rate_limited_total counter\n\
                 nsgogogo_rate_limited_total {}\n\
                 # TYPE nsgogogo_prefix_limited_total counter\n\
                 nsgogogo_prefix_limited_total {}\n\
                 # TYPE nsgogogo_dynamically_blocked_total counter\n\
                 nsgogogo_dynamically_blocked_total {}\n\
                 # TYPE nsgogogo_peer_refused_total counter\n\
                 nsgogogo_peer_refused_total {}\n\
                 # TYPE nsgogogo_servfail_total counter\n\
                 nsgogogo_servfail_total {}\n\
                 # TYPE nsgogogo_cert_expires_in_seconds gauge\n\
                 nsgogogo_cert_expires_in_seconds {}\n\
                 # TYPE nsgogogo_request_latency_p50_ms gauge\n\
                 nsgogogo_request_latency_p50_ms {:.4}\n\
                 # TYPE nsgogogo_request_latency_p95_ms gauge\n\
                 nsgogogo_request_latency_p95_ms {:.4}\n\
                 # TYPE nsgogogo_request_latency_p99_ms gauge\n\
                 nsgogogo_request_latency_p99_ms {:.4}\n\
                 # TYPE nsgogogo_request_latency_avg_ms gauge\n\
                 nsgogogo_request_latency_avg_ms {:.4}\n",
                snap.queries_total,
                snap.cache_hits,
                snap.cache_misses,
                snap.cache_stale_hits,
                snap.singleflight_coalesced,
                snap.prefetch_total,
                state.cache.entry_count(),
                state.cache.capacity(),
                state.started.elapsed().as_secs(),
                snap.upstream_failures,
                snap.refused,
                snap.acl_refused,
                snap.rate_limited,
                snap.prefix_limited,
                snap.dynamically_blocked,
                snap.peer_refused,
                snap.servfail,
                expires,
                latency.p50_ms,
                latency.p95_ms,
                latency.p99_ms,
                latency.avg_ms,
            );
            let extra = [
                ("cache_weighted_size", state.cache.weighted_size()),
                ("cache_size_evictions_total", cache_stats.size_evictions),
                (
                    "cache_expired_evictions_total",
                    cache_stats.expired_evictions,
                ),
                (
                    "cache_replaced_evictions_total",
                    cache_stats.replaced_evictions,
                ),
                ("negative_cache_inserts_total", cache_stats.negative_inserts),
                ("negative_cache_hits_total", cache_stats.negative_hits),
                ("prefetch_completed_total", snap.prefetch_completed),
                ("prefetch_failed_total", snap.prefetch_failed),
                ("prefetch_ttl_extended_total", snap.prefetch_ttl_extended),
                ("prefetch_no_gain_total", snap.prefetch_no_gain),
                ("stale_fallback_hits_total", snap.stale_fallback_hits),
                (
                    "stale_verify_revalidated_total",
                    snap.stale_verify_revalidated,
                ),
                ("stale_verify_timeouts_total", snap.stale_verify_timeouts),
                ("ede_generated_total", snap.ede_generated),
                ("servfail_cache_hits_total", snap.servfail_cache_hits),
                ("local_hosts_hits_total", snap.local_hosts_hits),
                (
                    "domestic_domains_loaded",
                    state.runtime.domestic_domains() as u64,
                ),
                ("router_overrides", state.runtime.router_overrides() as u64),
                ("local_hosts", state.runtime.local_hosts() as u64),
                ("last_reload_unix", state.runtime.last_reload_unix()),
                ("reload_failures_total", state.runtime.reload_failures()),
                (
                    "tunnel_success_total",
                    state.tunnel_status.snapshot().successes,
                ),
                (
                    "tunnel_failure_total",
                    state.tunnel_status.snapshot().failures,
                ),
            ];
            for (name, value) in extra {
                let _ = writeln!(body, "nsgogogo_{name} {value}");
            }
            for (name, value) in [
                ("cache_hit_latency_p50_ms", hit_latency.p50_ms),
                ("cache_hit_latency_p95_ms", hit_latency.p95_ms),
                ("cache_hit_latency_avg_ms", hit_latency.avg_ms),
                ("cache_miss_latency_p50_ms", miss_latency.p50_ms),
                ("cache_miss_latency_p95_ms", miss_latency.p95_ms),
                ("cache_miss_latency_avg_ms", miss_latency.avg_ms),
                ("local_hosts_latency_p50_ms", hosts_latency.p50_ms),
                ("local_hosts_latency_p95_ms", hosts_latency.p95_ms),
                ("local_hosts_latency_avg_ms", hosts_latency.avg_ms),
            ] {
                let _ = writeln!(body, "nsgogogo_{name} {value:.4}");
            }
            for stat in state.pool.load().stats() {
                let _ = writeln!(
                    body,
                    "nsgogogo_upstream_success_total{{upstream=\"{}\"}} {}\n\
                     nsgogogo_upstream_failure_total{{upstream=\"{}\"}} {}\n\
                     nsgogogo_upstream_hedge_losses_total{{upstream=\"{}\"}} {}\n\
                     nsgogogo_upstream_latency_p50_ms{{upstream=\"{}\"}} {:.4}\n\
                     nsgogogo_upstream_latency_p95_ms{{upstream=\"{}\"}} {:.4}\n\
                     nsgogogo_upstream_ewma_rtt_ms{{upstream=\"{}\"}} {:.4}\n\
                     nsgogogo_upstream_health_score{{upstream=\"{}\"}} {:.4}\n\
                     nsgogogo_upstream_throttled{{upstream=\"{}\"}} {}\n\
                     nsgogogo_upstream_breaker_open{{upstream=\"{}\"}} {}",
                    stat.name,
                    stat.successes,
                    stat.name,
                    stat.failures,
                    stat.name,
                    stat.hedge_losses,
                    stat.name,
                    stat.latency.p50_ms,
                    stat.name,
                    stat.latency.p95_ms,
                    stat.name,
                    stat.ewma_rtt_ms,
                    stat.name,
                    stat.health_score,
                    stat.name,
                    u8::from(stat.throttled),
                    stat.name,
                    u8::from(stat.breaker_open),
                );
            }
            ("text/plain; version=0.0.4", body)
        }
        _ => {
            write_http(&mut stream, 404, "text/plain; charset=utf-8", "not found\n").await?;
            return Ok(());
        }
    };

    write_http(&mut stream, 200, content_type, &body).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admin_helpers_parse_query_and_compare_tokens() {
        assert_eq!(percent_decode("example.com"), "example.com");
        assert_eq!(percent_decode("a%2Eb"), "a.b");
        assert_eq!(
            query_param("name=Example.COM&all=0", "name").as_deref(),
            Some("Example.COM")
        );
        assert_eq!(query_param("name=a%2Eb", "all"), None);
        assert!(constant_time_eq(b"secret-token", b"secret-token"));
        assert!(!constant_time_eq(b"secret-token", b"secret-tokeN"));
        assert!(!constant_time_eq(b"short", b"longer"));
        // 非法百分号序列不能 panic。
        assert_eq!(percent_decode("%"), "%");
        assert_eq!(percent_decode("%E4%B8%AD"), "中");
    }
}
