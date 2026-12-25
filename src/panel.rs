use std::collections::{HashMap, VecDeque};
use std::fs;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use ipnet::IpNet;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tracing::{debug, info, warn};

use crate::acl::parse_allow_entry;
use crate::config::{PanelConfig, UpstreamOverride};
use crate::health::{HealthState, build_health_json, unix_now};
use crate::querylog::QueryLog;

const PANEL_HTML: &str = include_str!("../assets/legacy-panel.html");

#[derive(Debug, Clone)]
pub struct PanelRuntime {
    pub listen: SocketAddr,
    /// 当前生效 token；支持轮换/文件变更后热更新。
    pub token: Arc<RwLock<Option<Arc<str>>>>,
    pub token_file: Option<PathBuf>,
    pub allow: Vec<IpNet>,
    pub sample_interval_secs: u64,
    pub history_points: usize,
    pub history_file: Option<PathBuf>,
    pub upstream_override_file: Option<PathBuf>,
    pub tls: bool,
}

impl PanelRuntime {
    pub fn from_config(cfg: &PanelConfig, token: Option<String>) -> Result<Option<Self>> {
        if !cfg.enabled {
            return Ok(None);
        }
        let listen_ip: IpAddr = cfg
            .listen
            .parse()
            .with_context(|| format!("panel.listen 不合法: {}", cfg.listen))?;
        let listen = SocketAddr::new(listen_ip, cfg.port);
        let token = token
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .map(Arc::<str>::from);
        if !listen_ip.is_loopback() && token.is_none() {
            bail!("panel.listen 绑定非回环地址时必须配置 panel.token 或 panel.token_file");
        }
        let mut allow = Vec::with_capacity(cfg.allow.len());
        for entry in &cfg.allow {
            allow.push(
                parse_allow_entry(entry)
                    .with_context(|| format!("panel.allow 网段不合法: {entry}"))?,
            );
        }
        Ok(Some(Self {
            listen,
            token: Arc::new(RwLock::new(token)),
            token_file: cfg.token_file.clone(),
            allow,
            sample_interval_secs: cfg.sample_interval_secs.max(1),
            history_points: cfg.history_points.max(60),
            history_file: cfg.history_file.clone(),
            upstream_override_file: cfg.upstream_override_file.clone(),
            tls: cfg.tls,
        }))
    }

    pub fn current_token(&self) -> Option<Arc<str>> {
        self.token
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn has_token(&self) -> bool {
        self.current_token().is_some()
    }

    pub fn set_token(&self, token: Arc<str>) {
        *self
            .token
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(token);
    }

    fn authorized(&self, provided: Option<&str>, peer: IpAddr) -> bool {
        if !self.allow.is_empty() && !self.allow.iter().any(|net| net.contains(&peer)) {
            return false;
        }
        match self.current_token() {
            Some(expected) => provided
                .is_some_and(|token| constant_time_eq(token.as_bytes(), expected.as_bytes())),
            None => peer.is_loopback(),
        }
    }
}

/// 读取 panel token：token_file 优先于内联 token；文件缺失/为空/权限过宽直接报错。
pub fn load_token(cfg: &PanelConfig) -> Result<Option<String>> {
    if !cfg.enabled {
        return Ok(None);
    }
    if let Some(path) = &cfg.token_file {
        let token = crate::secure::read_secret_trimmed(path, "panel.token_file")
            .with_context(|| format!("读取 panel.token_file 失败: {}", path.display()))?;
        return Ok(Some(token));
    }
    if let Some(token) = cfg.token.as_deref() {
        let token = token.trim();
        if !token.is_empty() {
            return Ok(Some(token.to_string()));
        }
    }
    Ok(None)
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

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PanelSample {
    pub ts: u64,
    pub qps: f64,
    pub queries_total: u64,
    pub queries_delta: u64,
    pub interval_hit_rate: f64,
    pub cache_hit_rate: f64,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub cache_stale_hits: u64,
    pub cache_entries: u64,
    pub refused_total: u64,
    pub refused_delta: u64,
    pub acl_refused: u64,
    pub rate_limited: u64,
    pub prefix_limited: u64,
    pub dynamically_blocked: u64,
    pub peer_refused: u64,
    pub servfail: u64,
    pub upstream_failures: u64,
    pub req_p50_ms: f64,
    pub req_p95_ms: f64,
    pub req_p99_ms: f64,
    pub req_avg_ms: f64,
    pub hit_p50_ms: f64,
    pub miss_p95_ms: f64,
    pub cpu_pct: f64,
    pub rss_kb: u64,
    pub threads: u64,
    pub fds: u64,
    pub load1: f64,
    pub mem_used_pct: f64,
    pub cert_expires_in_seconds: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SystemSnapshot {
    pub cpu_pct: f64,
    pub rss_kb: u64,
    pub threads: u64,
    pub fds: u64,
    pub load1: f64,
    pub mem_used_pct: f64,
}

impl SystemSnapshot {
    fn read_basic() -> Self {
        let (rss_kb, threads) = read_proc_self();
        Self {
            cpu_pct: 0.0,
            rss_kb,
            threads,
            fds: count_fds(),
            load1: read_load1(),
            mem_used_pct: read_mem_used_pct(),
        }
    }
}

#[derive(Debug, Clone)]
struct PanelHistory {
    samples: VecDeque<PanelSample>,
    max_points: usize,
    path: Option<PathBuf>,
}

impl PanelHistory {
    fn load(max_points: usize, path: Option<PathBuf>) -> Self {
        let mut history = Self {
            samples: VecDeque::new(),
            max_points: max_points.max(1),
            path,
        };
        if let Some(path) = history.path.as_ref()
            && let Ok(bytes) = fs::read(path)
        {
            let _ = crate::secure::harden_permissions_best_effort(path, 0o600);
            match serde_json::from_slice::<Vec<PanelSample>>(&bytes) {
                Ok(samples) => {
                    let skip = samples.len().saturating_sub(history.max_points);
                    history.samples.extend(samples.into_iter().skip(skip));
                    info!(
                        path = %path.display(),
                        samples = history.samples.len(),
                        "panel history loaded"
                    );
                }
                Err(err) => {
                    warn!(path = %path.display(), %err, "panel history file invalid; starting empty");
                }
            }
        }
        history
    }

    fn push(&mut self, sample: PanelSample) {
        if self.samples.len() >= self.max_points {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
    }

    fn window(&self, minutes: u64, max_points: usize) -> Vec<PanelSample> {
        let cutoff = if minutes == 0 {
            u64::MIN
        } else {
            unix_now().saturating_sub(minutes.saturating_mul(60))
        };
        let filtered: Vec<PanelSample> = self
            .samples
            .iter()
            .filter(|sample| sample.ts >= cutoff)
            .cloned()
            .collect();
        if filtered.len() <= max_points || max_points == 0 {
            return filtered;
        }
        let mut out = Vec::with_capacity(max_points);
        let len = filtered.len();
        for i in 0..max_points {
            let idx = i * (len - 1) / (max_points - 1).max(1);
            out.push(filtered[idx].clone());
        }
        if out.last().map(|s| s.ts) != filtered.last().map(|s| s.ts)
            && let Some(last) = filtered.last()
        {
            if out.len() == max_points {
                out.pop();
            }
            out.push(last.clone());
        }
        out
    }

    fn persist_snapshot(&self) -> Result<()> {
        let Some(path) = self.path.as_ref() else {
            return Ok(());
        };
        let samples: Vec<&PanelSample> = self.samples.iter().collect();
        let data = serde_json::to_vec(&samples).context("序列化面板历史失败")?;
        crate::secure::write_atomic(path, &data, 0o600)
    }
}

#[derive(Clone)]
pub struct PanelState {
    pub health: HealthState,
    pub runtime: Arc<PanelRuntime>,
    history: Arc<Mutex<PanelHistory>>,
    last_system: Arc<Mutex<SystemSnapshot>>,
    query_log: Option<Arc<QueryLog>>,
}

impl PanelState {
    pub fn new(
        health: HealthState,
        runtime: PanelRuntime,
        query_log: Option<Arc<QueryLog>>,
    ) -> Self {
        let runtime = Arc::new(runtime);
        let history = Arc::new(Mutex::new(PanelHistory::load(
            runtime.history_points,
            runtime.history_file.clone(),
        )));
        let last_system = Arc::new(Mutex::new(SystemSnapshot::read_basic()));
        Self {
            health,
            runtime,
            history,
            last_system,
            query_log,
        }
    }

    fn status_json(&self) -> Value {
        let live = build_health_json(&self.health);
        let system = self
            .last_system
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let history = self
            .history
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let first_ts = history.samples.front().map(|sample| sample.ts);
        let last_ts = history.samples.back().map(|sample| sample.ts);
        json!({
            "ok": true,
            "service": "NSGoGoGo",
            "version": env!("CARGO_PKG_VERSION"),
            "server_time": unix_now(),
            "live": live,
            "system": system,
            "panel": {
                "sample_interval_secs": self.runtime.sample_interval_secs,
                "history_points": self.runtime.history_points,
                "history_total": history.samples.len(),
                "history_first_ts": first_ts,
                "history_last_ts": last_ts,
            }
        })
    }

    fn history_json(&self, minutes: u64, max_points: usize) -> Value {
        let history = self
            .history
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let total = history.samples.len();
        let samples = history.window(minutes, max_points);
        json!({
            "ok": true,
            "server_time": unix_now(),
            "minutes": minutes,
            "sample_interval_secs": self.runtime.sample_interval_secs,
            "history_points": self.runtime.history_points,
            "total": total,
            "samples": samples,
        })
    }

    fn queries_json(&self, limit: usize, since_id: Option<u64>) -> Value {
        match &self.query_log {
            Some(query_log) => query_log.entries_json_since(limit, since_id),
            None => json!({
                "ok": true,
                "enabled": false,
                "geo_enabled": false,
                "max_entries": 0,
                "total": 0,
                "newest_id": 0,
                "since_id": since_id,
                "server_time": unix_now(),
                "entries": [],
                "message": "query_log 未启用：在 config.toml 配置 [query_log] enabled = true 并重启服务",
            }),
        }
    }

    /// 面板修改上游地址：校验协议/地址/引导 IP → 原子写入覆盖 JSON → 触发热重载。
    fn update_upstream(&self, body: &[u8]) -> std::result::Result<Value, String> {
        if body.is_empty() || body.len() > 8 * 1024 {
            return Err("请求体为空或过大".to_string());
        }
        #[derive(Deserialize)]
        struct UpdateReq {
            #[serde(default)]
            name: String,
            #[serde(default)]
            address: String,
            #[serde(default)]
            bootstrap: String,
        }
        let req: UpdateReq =
            serde_json::from_slice(body).map_err(|err| format!("请求 JSON 无效: {err}"))?;
        let name = req.name.trim();
        let address = req.address.trim();
        let bootstrap = req.bootstrap.trim();
        if name.is_empty() {
            return Err("缺少上游名称".to_string());
        }
        if address.is_empty() {
            return Err("上游地址不能为空".to_string());
        }
        let bootstrap_addr: SocketAddr = bootstrap
            .parse()
            .map_err(|_| "引导地址必须是 IP:端口（例如 223.5.5.5:443）".to_string())?;
        if bootstrap_addr.port() == 0 {
            return Err("引导地址端口不能为 0".to_string());
        }
        let stats = self.health.pool.load().stats();
        let Some(upstream) = stats.iter().find(|upstream| upstream.name == name) else {
            return Err(format!("未找到上游: {name}"));
        };
        let (url, host) = match upstream.protocol.as_str() {
            "doh" | "doh3" => {
                if address.len() > 2048 || !address.starts_with("https://") {
                    return Err("DoH/DoH3 地址必须以 https:// 开头且长度不超过 2048".to_string());
                }
                let parsed: reqwest::Url = address
                    .parse()
                    .map_err(|_| "上游 URL 格式无效".to_string())?;
                if parsed.scheme() != "https" || parsed.host_str().is_none() {
                    return Err("上游 URL 必须是合法的 https:// 地址".to_string());
                }
                if !parsed.username().is_empty() || parsed.password().is_some() {
                    return Err("上游 URL 不允许包含用户名/密码".to_string());
                }
                (Some(address.to_string()), None)
            }
            "dot" | "doq" => {
                if address.len() > 253
                    || address.contains("://")
                    || address.contains('/')
                    || address.chars().any(char::is_whitespace)
                {
                    return Err("DoT/DoQ 地址填主机名（不带 https://、端口或路径）".to_string());
                }
                rustls::pki_types::ServerName::try_from(address.to_string())
                    .map_err(|_| "DoT/DoQ 主机名格式无效".to_string())?;
                (None, Some(address.to_string()))
            }
            other => return Err(format!("不支持修改该协议上游: {other}")),
        };
        let Some(path) = self.runtime.upstream_override_file.as_ref() else {
            return Err("面板未配置上游地址覆盖文件路径".to_string());
        };
        let mut overrides: HashMap<String, UpstreamOverride> = match fs::read_to_string(path) {
            Ok(text) if !text.trim().is_empty() => serde_json::from_str(&text)
                .map_err(|err| format!("现有上游覆盖文件无效，拒绝覆盖: {err}"))?,
            Ok(_) => HashMap::new(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
            Err(err) => return Err(format!("读取上游覆盖文件失败: {err}")),
        };
        overrides.insert(
            name.to_string(),
            UpstreamOverride {
                url,
                host,
                bootstrap: Some(bootstrap.to_string()),
            },
        );
        let data = serde_json::to_vec_pretty(&overrides)
            .map_err(|err| format!("编码覆盖文件失败: {err}"))?;
        crate::secure::write_atomic(path, &data, 0o640)
            .map_err(|err| format!("写入上游覆盖文件失败: {err}"))?;
        self.health.reload_notify.notify_one();
        Ok(json!({
            "ok": true,
            "name": name,
            "protocol": upstream.protocol,
            "address": address,
            "bootstrap": bootstrap,
            "message": "已提交，正在热重载上游地址"
        }))
    }
}

#[derive(Default)]
struct CollectorPrev {
    at: Option<Instant>,
    queries: u64,
    hits: u64,
    stale_hits: u64,
    refused: u64,
    cpu_times: Option<(u64, u64)>,
}

fn collect_sample(
    state: &PanelState,
    prev: &mut CollectorPrev,
    last_system: &mut SystemSnapshot,
) -> PanelSample {
    let snap = state.health.metrics.snapshot();
    let latency = state.health.metrics.request_latency.snapshot();
    let hit_latency = state.health.metrics.cache_hit_latency.snapshot();
    let miss_latency = state.health.metrics.cache_miss_latency.snapshot();
    let total_lookups = snap.cache_hits + snap.cache_misses + snap.cache_stale_hits;
    let cache_hit_rate = if total_lookups > 0 {
        (snap.cache_hits + snap.cache_stale_hits) as f64 / total_lookups as f64
    } else {
        0.0
    };

    let now = Instant::now();
    let (queries_delta, refused_delta, qps, interval_hit_rate) = if let Some(prev_at) = prev.at {
        let elapsed = now.duration_since(prev_at).as_secs_f64().max(0.001);
        let qd = snap.queries_total.saturating_sub(prev.queries);
        let rd = snap.refused.saturating_sub(prev.refused);
        let cache_served = snap
            .cache_hits
            .saturating_sub(prev.hits)
            .saturating_add(snap.cache_stale_hits.saturating_sub(prev.stale_hits));
        (
            qd,
            rd,
            qd as f64 / elapsed,
            if qd > 0 {
                cache_served as f64 / qd as f64
            } else {
                0.0
            },
        )
    } else {
        (0, 0, 0.0, 0.0)
    };
    prev.at = Some(now);
    prev.queries = snap.queries_total;
    prev.hits = snap.cache_hits;
    prev.stale_hits = snap.cache_stale_hits;
    prev.refused = snap.refused;

    let cpu_now = read_cpu_times();
    let cpu_pct = match (prev.cpu_times, cpu_now) {
        (Some((prev_total, prev_idle)), Some((total, idle))) => {
            let dtotal = total.saturating_sub(prev_total);
            let didle = idle.saturating_sub(prev_idle);
            if dtotal > 0 {
                100.0 * (dtotal.saturating_sub(didle)) as f64 / dtotal as f64
            } else {
                0.0
            }
        }
        _ => 0.0,
    };
    prev.cpu_times = cpu_now;

    let (rss_kb, threads) = read_proc_self();
    let system = SystemSnapshot {
        cpu_pct,
        rss_kb,
        threads,
        fds: count_fds(),
        load1: read_load1(),
        mem_used_pct: read_mem_used_pct(),
    };
    *last_system = system.clone();

    PanelSample {
        ts: unix_now(),
        qps,
        queries_total: snap.queries_total,
        queries_delta,
        interval_hit_rate,
        cache_hit_rate,
        cache_hits: snap.cache_hits,
        cache_misses: snap.cache_misses,
        cache_stale_hits: snap.cache_stale_hits,
        cache_entries: state.health.cache.entry_count(),
        refused_total: snap.refused,
        refused_delta,
        acl_refused: snap.acl_refused,
        rate_limited: snap.rate_limited,
        prefix_limited: snap.prefix_limited,
        dynamically_blocked: snap.dynamically_blocked,
        peer_refused: snap.peer_refused,
        servfail: snap.servfail,
        upstream_failures: snap.upstream_failures,
        req_p50_ms: latency.p50_ms,
        req_p95_ms: latency.p95_ms,
        req_p99_ms: latency.p99_ms,
        req_avg_ms: latency.avg_ms,
        hit_p50_ms: hit_latency.p50_ms,
        miss_p95_ms: miss_latency.p95_ms,
        cpu_pct,
        rss_kb,
        threads,
        fds: system.fds,
        load1: system.load1,
        mem_used_pct: system.mem_used_pct,
        cert_expires_in_seconds: state.health.cert_store.remaining_secs(),
    }
}

pub async fn run_collector(state: PanelState) {
    let interval = Duration::from_secs(state.runtime.sample_interval_secs.max(1));
    let persist_every = (60 / interval.as_secs().max(1)).max(1);
    let mut prev = CollectorPrev::default();
    let mut tick: u64 = 0;
    loop {
        let sample = {
            let mut last_system = state
                .last_system
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            collect_sample(&state, &mut prev, &mut last_system)
        };
        {
            let mut history = state
                .history
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            history.push(sample);
        }
        if tick.is_multiple_of(persist_every)
            && let Some(path) = state.runtime.history_file.clone()
        {
            let snapshot = {
                let history = state
                    .history
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                PanelHistory {
                    samples: history.samples.clone(),
                    max_points: history.max_points,
                    path: Some(path),
                }
            };
            let result = tokio::task::spawn_blocking(move || snapshot.persist_snapshot()).await;
            match result {
                Ok(Ok(())) => {}
                Ok(Err(err)) => warn!(%err, "保存面板历史失败"),
                Err(err) => warn!(%err, "面板历史保存任务异常"),
            }
        }
        tick = tick.wrapping_add(1);
        tokio::time::sleep(interval).await;
    }
}

fn read_proc_self() -> (u64, u64) {
    let Ok(status) = fs::read_to_string("/proc/self/status") else {
        return (0, 0);
    };
    let mut rss_kb = 0;
    let mut threads = 0;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            rss_kb = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("Threads:") {
            threads = rest.trim().parse().unwrap_or(0);
        }
    }
    (rss_kb, threads)
}

fn count_fds() -> u64 {
    fs::read_dir("/proc/self/fd")
        .map(|entries| entries.count() as u64)
        .unwrap_or(0)
}

fn read_load1() -> f64 {
    fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|text| text.split_whitespace().next().and_then(|v| v.parse().ok()))
        .unwrap_or(0.0)
}

fn read_mem_used_pct() -> f64 {
    let Ok(text) = fs::read_to_string("/proc/meminfo") else {
        return 0.0;
    };
    let mut total = 0u64;
    let mut available = 0u64;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            available = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
        }
    }
    if total > 0 {
        100.0 * total.saturating_sub(available) as f64 / total as f64
    } else {
        0.0
    }
}

fn read_cpu_times() -> Option<(u64, u64)> {
    let text = fs::read_to_string("/proc/stat").ok()?;
    let line = text.lines().next()?;
    let values: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .take(8)
        .filter_map(|v| v.parse().ok())
        .collect();
    if values.len() < 4 {
        return None;
    }
    let idle = values[3] + values.get(4).copied().unwrap_or(0);
    let total: u64 = values.iter().sum();
    Some((total, idle))
}

struct PanelRequest {
    method: String,
    path: String,
    query: String,
    token: Option<String>,
    origin: Option<String>,
    close: bool,
    body: Vec<u8>,
}

async fn read_request<S: AsyncRead + Unpin>(stream: &mut S) -> Result<Option<PanelRequest>> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 1024];
    let header_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > 16 * 1024 {
            bail!("请求头过大");
        }
        let n = tokio::time::timeout(Duration::from_secs(30), stream.read(&mut chunk))
            .await
            .context("读取面板请求超时")??;
        if n == 0 {
            if buf.is_empty() {
                return Ok(None);
            }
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
    let version = parts.next().unwrap_or("HTTP/1.1");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut token = None;
    let mut origin = None;
    let mut content_length: Option<usize> = None;
    let mut close = version.eq_ignore_ascii_case("HTTP/1.0");
    for line in lines {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        if key.eq_ignore_ascii_case("origin") {
            origin = Some(value.to_string());
        } else if key.eq_ignore_ascii_case("connection") {
            let lower = value.to_ascii_lowercase();
            if lower.split(',').any(|part| part.trim() == "close") {
                close = true;
            } else if lower.split(',').any(|part| part.trim() == "keep-alive") {
                close = false;
            }
        } else if key.eq_ignore_ascii_case("content-length") {
            content_length = Some(
                value
                    .parse::<usize>()
                    .map_err(|_| anyhow::anyhow!("Content-Length 不合法"))?,
            );
        } else if key.eq_ignore_ascii_case("x-admin-token") && !value.is_empty() {
            token = Some(value.to_string());
        } else if key.eq_ignore_ascii_case("authorization")
            && let Some((scheme, value)) = value.split_once(' ')
            && scheme.eq_ignore_ascii_case("bearer")
            && !value.trim().is_empty()
        {
            token = Some(value.trim().to_string());
        }
    }
    let header_bytes = header_end + 4;
    let mut body = Vec::new();
    if method == "POST" {
        let len = content_length.unwrap_or(0);
        if len > 16 * 1024 {
            bail!("请求体过大");
        }
        let already = buf.len().saturating_sub(header_bytes);
        if already > len {
            bail!("请求体长度与 Content-Length 不一致");
        }
        body.extend_from_slice(&buf[header_bytes..header_bytes + already]);
        while body.len() < len {
            let n = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut chunk))
                .await
                .context("读取面板请求体超时")??;
            if n == 0 {
                bail!("请求体不完整");
            }
            body.extend_from_slice(&chunk[..n]);
            if body.len() > len {
                bail!("请求体超过 Content-Length");
            }
        }
        // POST 响应后关闭连接（面板只在保存上游地址时偶尔使用）。
        close = true;
    } else {
        if !matches!(method.as_str(), "GET" | "OPTIONS") {
            close = true;
        }
        if buf.len() > header_bytes {
            close = true;
        }
    }
    Ok(Some(PanelRequest {
        method,
        path: path.to_string(),
        query: query.to_string(),
        token,
        origin,
        close,
        body,
    }))
}

fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        if name == key {
            return Some(value.to_string());
        }
    }
    None
}

const PANEL_CSP: &str = "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
const PANEL_PERMISSIONS_POLICY: &str =
    "camera=(), microphone=(), geolocation=(), payment=(), usb=(), interest-cohort=()";

fn response(
    status: u16,
    content_type: &str,
    body: &str,
    extra_headers: &str,
    origin: Option<&str>,
    hsts: bool,
) -> String {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        500 => "Internal Server Error",
        _ => "Error",
    };
    // CORS 只允许本地 file:// 离线页（Origin: null）；同源页面无需 CORS 头；
    // 其它第三方 Origin 不返回 ACAO，浏览器会阻止其读取响应。
    let cors = if matches!(origin, Some("null")) {
        "Access-Control-Allow-Origin: null\r\n\
         Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n\
         Access-Control-Allow-Headers: Authorization, Content-Type, X-Admin-Token\r\n\
         Access-Control-Max-Age: 600\r\n\
         Access-Control-Allow-Private-Network: true\r\n"
    } else {
        ""
    };
    let hsts_header = if hsts {
        "Strict-Transport-Security: max-age=31536000\r\n"
    } else {
        ""
    };
    format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n\
         X-Frame-Options: DENY\r\nContent-Security-Policy: {PANEL_CSP}\r\n\
         Permissions-Policy: {PANEL_PERMISSIONS_POLICY}\r\n\
         Cross-Origin-Resource-Policy: same-origin\r\n\
         Vary: Origin\r\n{cors}{hsts_header}\
         {extra_headers}\r\n{body}",
        body.len()
    )
}

fn json_body(status: u16, value: &Value, origin: Option<&str>, hsts: bool) -> String {
    response(
        status,
        "application/json; charset=utf-8",
        &value.to_string(),
        "",
        origin,
        hsts,
    )
}

fn route(
    req: &PanelRequest,
    state: &PanelState,
    peer: IpAddr,
    tls: bool,
) -> (u16, String, &'static str) {
    let origin = req.origin.as_deref();
    if req.method == "OPTIONS" {
        return (
            204,
            response(204, "text/plain", "", "", origin, tls),
            "text/plain",
        );
    }
    let path = req.path.as_str();
    match path {
        "/" | "/panel" | "/panel/" | "/index.html" => {
            if req.method != "GET" {
                return (
                    405,
                    json_body(
                        405,
                        &json!({"ok": false, "error": "method not allowed"}),
                        origin,
                        tls,
                    ),
                    "json",
                );
            }
            (
                200,
                response(200, "text/html; charset=utf-8", PANEL_HTML, "", origin, tls),
                "html",
            )
        }
        "/api/panel/ping" => {
            if req.method != "GET" {
                return (
                    405,
                    json_body(
                        405,
                        &json!({"ok": false, "error": "method not allowed"}),
                        origin,
                        tls,
                    ),
                    "json",
                );
            }
            let body = json!({
                "ok": true,
                "service": "NSGoGoGo",
                "version": env!("CARGO_PKG_VERSION"),
                "auth_required": state.runtime.has_token(),
                "panel": true
            });
            (200, json_body(200, &body, origin, tls), "json")
        }
        "/api/panel/upstream" => {
            let provided = req.token.as_deref();
            if !state.runtime.authorized(provided, peer) {
                return (
                    401,
                    json_body(
                        401,
                        &json!({"ok": false, "error": "unauthorized: 检查面板 Token 或来源 IP 白名单"}),
                        origin,
                        tls,
                    ),
                    "json",
                );
            }
            if req.method != "POST" {
                return (
                    405,
                    json_body(
                        405,
                        &json!({"ok": false, "error": "method not allowed"}),
                        origin,
                        tls,
                    ),
                    "json",
                );
            }
            match state.update_upstream(&req.body) {
                Ok(value) => (202, json_body(202, &value, origin, tls), "json"),
                Err(message) => (
                    400,
                    json_body(400, &json!({"ok": false, "error": message}), origin, tls),
                    "json",
                ),
            }
        }
        "/api/panel/status" | "/api/panel/history" | "/api/panel/queries" => {
            let provided = req.token.as_deref();
            if !state.runtime.authorized(provided, peer) {
                return (
                    401,
                    json_body(
                        401,
                        &json!({"ok": false, "error": "unauthorized: 检查面板 Token 或来源 IP 白名单"}),
                        origin,
                        tls,
                    ),
                    "json",
                );
            }
            if req.method != "GET" {
                return (
                    405,
                    json_body(
                        405,
                        &json!({"ok": false, "error": "method not allowed"}),
                        origin,
                        tls,
                    ),
                    "json",
                );
            }
            if path == "/api/panel/status" {
                (
                    200,
                    json_body(200, &state.status_json(), origin, tls),
                    "json",
                )
            } else if path == "/api/panel/queries" {
                let limit = query_param(&req.query, "limit")
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(500)
                    .clamp(1, 2_000);
                let since_id = query_param(&req.query, "since_id")
                    .and_then(|v| v.parse::<u64>().ok())
                    .filter(|v| *v > 0);
                (
                    200,
                    json_body(200, &state.queries_json(limit, since_id), origin, tls),
                    "json",
                )
            } else {
                let minutes = query_param(&req.query, "minutes")
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(60)
                    .clamp(1, 10_080);
                let max_points = query_param(&req.query, "max_points")
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(360)
                    .clamp(30, 2_000);
                (
                    200,
                    json_body(200, &state.history_json(minutes, max_points), origin, tls),
                    "json",
                )
            }
        }
        _ => {
            if path.starts_with("/api/") {
                (
                    404,
                    json_body(
                        404,
                        &json!({"ok": false, "error": "not found"}),
                        origin,
                        tls,
                    ),
                    "json",
                )
            } else {
                (
                    404,
                    response(
                        404,
                        "text/plain; charset=utf-8",
                        "not found\n",
                        "",
                        origin,
                        tls,
                    ),
                    "text",
                )
            }
        }
    }
}

async fn handle_connection<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    peer: IpAddr,
    state: PanelState,
    tls: bool,
) {
    loop {
        let req = match read_request(&mut stream).await {
            Ok(Some(req)) => req,
            Ok(None) => return,
            Err(err) => {
                let body = json_body(
                    400,
                    &json!({"ok": false, "error": err.to_string()}),
                    None,
                    tls,
                );
                let _ =
                    tokio::time::timeout(Duration::from_secs(3), stream.write_all(body.as_bytes()))
                        .await;
                let _ = stream.flush().await;
                return;
            }
        };
        let close = req.close;
        let (_, raw, _) = route(&req, &state, peer, tls);
        // HTTP/1.1 保持连接（面板 2 秒轮询会复用同一条 TLS 连接，避免跨境每次重握手）；
        // 仅当客户端要求 close 或出现异常时结束。
        match tokio::time::timeout(Duration::from_secs(10), stream.write_all(raw.as_bytes())).await
        {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                debug!(%err, "panel write response failed");
                return;
            }
            Err(_) => return,
        }
        if let Err(err) = stream.flush().await {
            debug!(%err, "panel flush response failed");
            return;
        }
        if close {
            return;
        }
    }
}

pub async fn serve(
    listen: SocketAddr,
    state: PanelState,
    tls_config: Option<Arc<rustls::ServerConfig>>,
) -> Result<()> {
    let acceptor = tls_config.map(TlsAcceptor::from);
    let listener = TcpListener::bind(listen)
        .await
        .with_context(|| format!("绑定 Web 面板端口失败: {listen}"))?;
    info!(
        %listen,
        tls = acceptor.is_some(),
        "visual web panel started"
    );
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(pair) => pair,
            Err(err) => {
                warn!(%err, "panel accept failed");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let state = state.clone();
        let acceptor = acceptor.clone();
        tokio::spawn(async move {
            match acceptor {
                Some(acceptor) => {
                    let tls_stream =
                        match tokio::time::timeout(Duration::from_secs(5), acceptor.accept(stream))
                            .await
                        {
                            Ok(Ok(stream)) => stream,
                            Ok(Err(err)) => {
                                debug!(%err, %peer, "panel TLS handshake failed");
                                return;
                            }
                            Err(_) => {
                                debug!(%peer, "panel TLS handshake timeout");
                                return;
                            }
                        };
                    handle_connection(tls_stream, peer.ip(), state, true).await;
                }
                None => handle_connection(stream, peer.ip(), state, false).await,
            }
        });
    }
}

/// 每 2 秒检查一次 panel token 文件变化；轮换/手工更新后无需重启即可生效。
/// 读取失败或权限过宽时保留旧 token，避免误操作把管理面板锁死。
pub async fn watch_token_file(state: PanelState) {
    let Some(path) = state.runtime.token_file.clone() else {
        return;
    };
    let mut last_sig = file_sig(&path);
    let mut interval = tokio::time::interval(Duration::from_secs(2));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    interval.tick().await;
    loop {
        interval.tick().await;
        let sig = file_sig(&path);
        if sig == last_sig || sig == (0, 0) {
            continue;
        }
        match crate::secure::read_secret_trimmed(&path, "panel.token_file") {
            Ok(token) => {
                last_sig = sig;
                state.runtime.set_token(Arc::from(token));
                info!(path = %path.display(), "panel token reloaded from file");
            }
            Err(err) => {
                warn!(path = %path.display(), %err, "panel token reload failed; keeping previous token");
            }
        }
    }
}

fn file_sig(path: &Path) -> (u128, u64) {
    std::fs::metadata(path)
        .map(|meta| {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            (mtime, meta.len())
        })
        .unwrap_or((0, 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn runtime(token: Option<&str>, allow: Vec<IpNet>) -> PanelRuntime {
        PanelRuntime {
            listen: "0.0.0.0:18081".parse().unwrap(),
            token: Arc::new(RwLock::new(token.map(Arc::from))),
            token_file: None,
            allow,
            sample_interval_secs: 15,
            history_points: 60,
            history_file: None,
            upstream_override_file: None,
            tls: false,
        }
    }

    #[test]
    fn auth_token_and_allowlist() {
        let rt = runtime(Some("secret"), vec![]);
        assert!(rt.authorized(Some("secret"), "203.0.113.1".parse().unwrap()));
        assert!(!rt.authorized(Some("wrong"), "203.0.113.1".parse().unwrap()));
        assert!(!rt.authorized(None, "127.0.0.1".parse().unwrap()));
        let allow: Vec<IpNet> = vec!["198.51.100.0/24".parse().unwrap()];
        let rt = runtime(Some("secret"), allow);
        assert!(rt.authorized(Some("secret"), "198.51.100.7".parse().unwrap()));
        assert!(!rt.authorized(Some("secret"), "203.0.113.1".parse().unwrap()));
        let rt = runtime(None, vec![]);
        assert!(rt.authorized(None, "127.0.0.1".parse().unwrap()));
        assert!(!rt.authorized(None, "203.0.113.1".parse().unwrap()));
    }

    #[test]
    fn history_window_downsample_and_persistence() {
        let dir = std::env::temp_dir().join(format!("nsgg-panel-test-{}", std::process::id()));
        let path = dir.join("history.json");
        let mut history = PanelHistory::load(50, Some(path.clone()));
        let now = unix_now();
        for i in 0..100u64 {
            history.push(PanelSample {
                ts: now - 100 + i,
                qps: i as f64,
                ..Default::default()
            });
        }
        assert_eq!(history.samples.len(), 50);
        let window = history.window(10, 10);
        assert_eq!(window.len(), 10);
        assert_eq!(window.last().unwrap().qps, 99.0);
        history.persist_snapshot().unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "面板历史应自动收紧到 0600");
        let restored = PanelHistory::load(50, Some(path));
        assert_eq!(restored.samples.len(), 50);
        assert_eq!(restored.samples.back().unwrap().qps, 99.0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn response_headers_harden_cors_and_add_security_headers() {
        let ok = response(200, "text/html", "x", "", Some("null"), true);
        assert!(ok.contains("Content-Security-Policy:"));
        assert!(ok.contains("X-Frame-Options: DENY"));
        assert!(ok.contains("Access-Control-Allow-Origin: null\r\n"));
        assert!(ok.contains("Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n"));
        assert!(ok.contains("Strict-Transport-Security:"));
        assert!(ok.contains("frame-ancestors 'none'"));
        let evil = response(
            200,
            "text/html",
            "x",
            "",
            Some("https://evil.example"),
            false,
        );
        assert!(!evil.contains("Access-Control-Allow-Origin"));
        assert!(!evil.contains("Strict-Transport-Security"));
        let same_origin = response(200, "application/json", "{}", "", None, false);
        assert!(!same_origin.contains("Access-Control-Allow-Origin"));
        assert!(!same_origin.contains("Access-Control-Allow-Origin: *"));
    }

    #[test]
    fn query_param_parses_numbers() {
        assert_eq!(
            query_param("minutes=60&max_points=360", "minutes").as_deref(),
            Some("60")
        );
        assert_eq!(query_param("x=1", "minutes"), None);
    }
}
