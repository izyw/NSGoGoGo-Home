//! NSGoGoGo Home 可视化管理面板：账号会话登录、中英文界面、上游管理、统计与查询日志、自动更新。
//!
//! 使用轻量 HTTP/1.1 服务（与 NSGoGoGo 面板同样零框架依赖），默认监听 0.0.0.0:8080。

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use hickory_server::proto::op::{Message, MessageType, OpCode, Query, ResponseCode};
use hickory_server::proto::rr::{Name, RData, RecordType};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Mutex as AsyncMutex, Notify};
use tracing::{debug, info, warn};

use crate::auth::{AdminStore, random_token, validate_new_password};
use crate::cache::{CacheKey, CacheListEntry};
use crate::config::Config;
use crate::ecs::{EcsKey, EcsSettings};
use crate::home_settings::{
    HomeSettings, HomeUpdateSettings, HomeUpstream, bootstrap_candidates, default_upstreams,
    normalize_upstream, preset_bootstrap, resolve_bootstrap,
};
use crate::querylog::{QueryEntry, QueryLog};
use crate::resolver::Resolver;
use crate::update::{UpdateManager, UpdateStatus, current_arch};
use crate::util::unix_ms;

const HOME_HTML: &str = include_str!("../assets/home.html");
const HOME_LOGO: &str = include_str!("../assets/logo.svg");
const HOME_ICO: &[u8] = include_bytes!("../windows/nsgogogo-home.ico");
const SESSION_COOKIE: &str = "nsgogogo_home_session";
const SESSION_TTL_MS: u64 = 7 * 24 * 3600 * 1000;
const MAX_BODY_BYTES: usize = 256 * 1024;

const CSP: &str = "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

#[derive(Debug, Clone)]
pub struct HomeInfo {
    pub service: &'static str,
    pub version: &'static str,
    pub listen: String,
    pub dns_port: u16,
    pub panel_listen: String,
    pub panel_port: u16,
    pub data_dir: PathBuf,
    pub language: String,
    pub config_path: PathBuf,
    pub settings_path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct Session {
    username: String,
    expires_ms: u64,
}

/// 内存会话存储（服务重启后需重新登录）。
pub struct SessionStore {
    inner: Mutex<HashMap<String, Session>>,
}

impl Default for SessionStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionStore {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
        }
    }

    pub fn create(&self, username: &str) -> String {
        let token = random_token()
            .unwrap_or_else(|_| format!("{:x}{:x}", rand::random::<u64>(), rand::random::<u64>()));
        let now = unix_ms();
        let mut map = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        map.retain(|_, session| session.expires_ms > now);
        map.insert(
            token.clone(),
            Session {
                username: username.to_string(),
                expires_ms: now + SESSION_TTL_MS,
            },
        );
        token
    }

    pub fn validate(&self, token: &str) -> Option<Session> {
        let now = unix_ms();
        let mut map = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let session = map.get(token)?.clone();
        if session.expires_ms <= now {
            map.remove(token);
            return None;
        }
        // 滑动续期：剩余不足一半时延长。
        if session.expires_ms - now < SESSION_TTL_MS / 2
            && let Some(entry) = map.get_mut(token)
        {
            entry.expires_ms = now + SESSION_TTL_MS;
        }
        Some(session)
    }

    pub fn remove(&self, token: &str) {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(token);
    }

    pub fn remove_others(&self, keep: &str) {
        let mut map = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        map.retain(|token, _| token == keep);
    }
}

#[derive(Default)]
struct Attempt {
    fails: u32,
    window_start_ms: u64,
    locked_until_ms: u64,
}

/// 登录失败节流：同一 IP 10 分钟内失败 5 次锁定 60 秒。
pub struct LoginGuard {
    attempts: Mutex<HashMap<IpAddr, Attempt>>,
}

impl Default for LoginGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl LoginGuard {
    pub fn new() -> Self {
        Self {
            attempts: Mutex::new(HashMap::new()),
        }
    }

    pub fn locked_secs(&self, ip: IpAddr) -> Option<u64> {
        let now = unix_ms();
        let map = self
            .attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        map.get(&ip).and_then(|attempt| {
            (attempt.locked_until_ms > now).then(|| (attempt.locked_until_ms - now).div_ceil(1000))
        })
    }

    pub fn record_failure(&self, ip: IpAddr) -> u64 {
        const WINDOW_MS: u64 = 10 * 60 * 1000;
        const MAX_FAILS: u32 = 5;
        const LOCK_MS: u64 = 60 * 1000;
        let now = unix_ms();
        let mut map = self
            .attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let attempt = map.entry(ip).or_default();
        if attempt.locked_until_ms > now {
            return (attempt.locked_until_ms - now).div_ceil(1000);
        }
        if attempt.window_start_ms == 0 || now.saturating_sub(attempt.window_start_ms) > WINDOW_MS {
            attempt.fails = 0;
            attempt.window_start_ms = now;
        }
        attempt.fails = attempt.fails.saturating_add(1);
        if attempt.fails >= MAX_FAILS {
            attempt.fails = 0;
            attempt.window_start_ms = now;
            attempt.locked_until_ms = now + LOCK_MS;
            return LOCK_MS / 1000;
        }
        0
    }

    pub fn record_success(&self, ip: IpAddr) {
        self.attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&ip);
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct HistorySample {
    pub ts_ms: u64,
    pub queries_total: u64,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub qps: f64,
    pub hit_rate: f64,
    pub servfail: u64,
}

const HISTORY_INTERVAL_SECS: u64 = 15;
const HISTORY_MAX_POINTS: usize = 5_760;

pub struct StatsCollector {
    samples: Mutex<VecDeque<HistorySample>>,
}

impl StatsCollector {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            samples: Mutex::new(VecDeque::with_capacity(HISTORY_MAX_POINTS)),
        })
    }

    fn push(&self, sample: HistorySample) {
        let mut samples = self
            .samples
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while samples.len() >= HISTORY_MAX_POINTS {
            samples.pop_front();
        }
        samples.push_back(sample);
    }

    pub fn samples_for(&self, minutes: u64, max_points: usize) -> Vec<HistorySample> {
        let cutoff = unix_ms().saturating_sub(minutes.max(1) * 60_000);
        let samples = self
            .samples
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let recent: Vec<HistorySample> = samples
            .iter()
            .filter(|sample| sample.ts_ms >= cutoff)
            .cloned()
            .collect();
        if recent.len() <= max_points || max_points == 0 {
            return recent;
        }
        // 等宽分桶取平均，控制前端渲染点数。
        let bucket_ms = (minutes.max(1) * 60_000) / max_points as u64;
        if bucket_ms == 0 {
            return recent;
        }
        let mut out: Vec<HistorySample> = Vec::with_capacity(max_points);
        let mut bucket_start = recent[0].ts_ms;
        let mut acc: Vec<HistorySample> = Vec::new();
        for sample in recent {
            if sample.ts_ms >= bucket_start + bucket_ms && !acc.is_empty() {
                out.push(avg_samples(&acc));
                acc.clear();
                bucket_start = sample.ts_ms;
            }
            acc.push(sample);
        }
        if !acc.is_empty() {
            out.push(avg_samples(&acc));
        }
        out
    }
}

fn avg_samples(samples: &[HistorySample]) -> HistorySample {
    let n = samples.len() as f64;
    let last = samples.last().unwrap();
    HistorySample {
        ts_ms: last.ts_ms,
        queries_total: last.queries_total,
        cache_hits: last.cache_hits,
        cache_misses: last.cache_misses,
        qps: samples.iter().map(|s| s.qps).sum::<f64>() / n,
        hit_rate: samples.iter().map(|s| s.hit_rate).sum::<f64>() / n,
        servfail: last.servfail,
    }
}

#[derive(Clone)]
pub struct HomePanelState {
    pub resolver: Arc<Resolver>,
    pub query_log: Option<Arc<QueryLog>>,
    pub admin: Arc<AdminStore>,
    pub sessions: Arc<SessionStore>,
    pub login_guard: Arc<LoginGuard>,
    pub settings_guard: Arc<AsyncMutex<()>>,
    pub update: Arc<UpdateManager>,
    pub base_config: Arc<Config>,
    pub info: Arc<HomeInfo>,
    pub stats: Arc<StatsCollector>,
    pub started: Instant,
    pub reload_notify: Arc<Notify>,
}

impl HomePanelState {
    pub fn spawn_stats_collector(&self) {
        let state = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(HISTORY_INTERVAL_SECS));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut last = state.resolver.metrics.snapshot();
            let mut last_at = Instant::now();
            loop {
                ticker.tick().await;
                let now = state.resolver.metrics.snapshot();
                let elapsed = last_at.elapsed().as_secs_f64().max(0.1);
                let delta_queries = now.queries_total.saturating_sub(last.queries_total);
                let delta_hits = (now.cache_hits + now.cache_stale_hits)
                    .saturating_sub(last.cache_hits + last.cache_stale_hits);
                let delta_lookups = (now.cache_hits + now.cache_misses + now.cache_stale_hits)
                    .saturating_sub(last.cache_hits + last.cache_misses + last.cache_stale_hits);
                let sample = HistorySample {
                    ts_ms: unix_ms(),
                    queries_total: now.queries_total,
                    cache_hits: now.cache_hits + now.cache_stale_hits,
                    cache_misses: now.cache_misses,
                    qps: delta_queries as f64 / elapsed,
                    hit_rate: if delta_lookups > 0 {
                        delta_hits as f64 / delta_lookups as f64
                    } else {
                        0.0
                    },
                    servfail: now.servfail,
                };
                state.stats.push(sample);
                last = now;
                last_at = Instant::now();
            }
        });
    }
}

// ---------------------------------------------------------------------------
// HTTP 解析与响应
// ---------------------------------------------------------------------------

struct Req {
    method: String,
    path: String,
    query: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
    close: bool,
}

impl Req {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    fn cookie(&self, name: &str) -> Option<String> {
        let header = self.header("cookie")?;
        for part in header.split(';') {
            let Some((key, value)) = part.trim().split_once('=') else {
                continue;
            };
            if key.trim() == name {
                return Some(value.trim().to_string());
            }
        }
        None
    }

    fn query_param(&self, key: &str) -> Option<String> {
        for pair in self.query.split('&') {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            if name == key {
                return Some(percent_decode(value));
            }
        }
        None
    }

    fn json<T: for<'de> Deserialize<'de>>(&self) -> std::result::Result<T, HttpResponse> {
        if self.body.is_empty() {
            return Err(api_error(400, "bad_request", "请求体为空"));
        }
        serde_json::from_slice(&self.body)
            .map_err(|err| api_error(400, "bad_json", &format!("请求 JSON 无效: {err}")))
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hi = hex_val(bytes[i + 1]);
                let lo = hex_val(bytes[i + 2]);
                if let (Some(hi), Some(lo)) = (hi, lo) {
                    out.push((hi << 4) | lo);
                    i += 3;
                    continue;
                }
                out.push(bytes[i]);
                i += 1;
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

fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

struct HttpResponse {
    status: u16,
    content_type: String,
    body: Vec<u8>,
    extra_headers: Vec<(String, String)>,
}

impl HttpResponse {
    fn new(status: u16, content_type: &str, body: Vec<u8>) -> Self {
        Self {
            status,
            content_type: content_type.to_string(),
            body,
            extra_headers: Vec::new(),
        }
    }

    fn header(mut self, name: &str, value: &str) -> Self {
        self.extra_headers
            .push((name.to_string(), value.to_string()));
        self
    }
}

fn json_resp(status: u16, value: &Value) -> HttpResponse {
    HttpResponse::new(
        status,
        "application/json; charset=utf-8",
        value.to_string().into_bytes(),
    )
}

fn api_error(status: u16, code: &str, message: &str) -> HttpResponse {
    json_resp(
        status,
        &json!({"ok": false, "code": code, "error": message}),
    )
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

async fn read_request<S: AsyncRead + Unpin>(
    stream: &mut S,
    buf: &mut Vec<u8>,
) -> Result<Option<Req>> {
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > 16 * 1024 {
            anyhow::bail!("请求头过大");
        }
        let n = tokio::time::timeout(Duration::from_secs(15), stream.read(&mut chunk))
            .await
            .context("读取请求头超时")??;
        if n == 0 {
            if buf.is_empty() {
                return Ok(None);
            }
            anyhow::bail!("连接在请求头完成前关闭");
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head_end = header_end + 4;
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    buf.drain(..head_end);

    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    if method.is_empty() {
        anyhow::bail!("请求行缺少方法");
    }
    let target = parts.next().unwrap_or("/");
    let version = parts.next().unwrap_or("HTTP/1.1");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut headers = HashMap::new();
    for line in lines {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        headers.insert(key.trim().to_ascii_lowercase(), value.trim().to_string());
    }
    let mut close = version.eq_ignore_ascii_case("HTTP/1.0");
    if let Some(connection) = headers.get("connection") {
        let lower = connection.to_ascii_lowercase();
        if lower.split(',').any(|part| part.trim() == "close") {
            close = true;
        } else if lower.split(',').any(|part| part.trim() == "keep-alive") {
            close = false;
        }
    }
    let content_length = match headers.get("content-length") {
        Some(value) => value
            .parse::<usize>()
            .map_err(|_| anyhow::anyhow!("Content-Length 不合法"))?,
        None => 0,
    };
    if content_length > MAX_BODY_BYTES {
        anyhow::bail!("请求体过大");
    }
    let mut body = Vec::with_capacity(content_length);
    if !buf.is_empty() {
        let take = content_length.min(buf.len());
        body.extend_from_slice(&buf[..take]);
        buf.drain(..take);
    }
    while body.len() < content_length {
        let n = tokio::time::timeout(Duration::from_secs(15), stream.read(&mut chunk))
            .await
            .context("读取请求体超时")??;
        if n == 0 {
            anyhow::bail!("请求体不完整");
        }
        body.extend_from_slice(&chunk[..n]);
        if body.len() > content_length {
            let extra = body.split_off(content_length);
            buf.extend_from_slice(&extra);
        }
    }
    Ok(Some(Req {
        method,
        path: percent_decode(path),
        query: query.to_string(),
        headers,
        body,
        close,
    }))
}

fn render_response(resp: &HttpResponse, close: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(resp.body.len() + 512);
    out.extend_from_slice(
        format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store, no-cache, must-revalidate, max-age=0\r\nPragma: no-cache\r\nExpires: 0\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: {}\r\nConnection: {}\r\n",
            resp.status,
            reason(resp.status),
            resp.content_type,
            resp.body.len(),
            CSP,
            if close { "close" } else { "keep-alive" }
        )
        .as_bytes(),
    );
    for (name, value) in &resp.extra_headers {
        out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
    }
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(&resp.body);
    out
}

// ---------------------------------------------------------------------------
// 服务与路由
// ---------------------------------------------------------------------------

pub async fn serve(listen: SocketAddr, state: HomePanelState) -> Result<()> {
    let std_listener = crate::util::bind_tcp_listener_reuse(listen)
        .with_context(|| format!("绑定 Web 管理面板失败: {listen}"))?;
    std_listener
        .set_nonblocking(true)
        .context("设置 Web 管理面板非阻塞失败")?;
    let listener = TcpListener::from_std(std_listener).context("接管 Web 管理面板监听失败")?;
    info!(%listen, "NSGoGoGo Home web panel listening (HTTP)");
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(pair) => pair,
            Err(err) => {
                warn!(%err, "面板 accept 失败");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let state = state.clone();
        tokio::spawn(async move {
            handle_connection(stream, peer.ip(), state).await;
        });
    }
}

async fn handle_connection<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    peer: IpAddr,
    state: HomePanelState,
) {
    let mut buf = Vec::with_capacity(4096);
    loop {
        let req = match read_request(&mut stream, &mut buf).await {
            Ok(Some(req)) => req,
            Ok(None) => return,
            Err(err) => {
                debug!(%peer, %err, "面板请求解析失败");
                let resp = api_error(400, "bad_request", &err.to_string());
                let _ = stream.write_all(&render_response(&resp, true)).await;
                return;
            }
        };
        let close = req.close;
        let resp = route(&req, &state, peer).await;
        if stream
            .write_all(&render_response(&resp, close))
            .await
            .is_err()
        {
            return;
        }
        let _ = stream.flush().await;
        if close {
            return;
        }
    }
}

fn session_token(req: &Req) -> Option<String> {
    req.cookie(SESSION_COOKIE)
}

async fn route(req: &Req, state: &HomePanelState, peer: IpAddr) -> HttpResponse {
    if req.method == "OPTIONS" {
        return HttpResponse::new(204, "text/plain", Vec::new());
    }
    // 所有写操作要求自定义头（跨站表单无法携带，配合 SameSite=Lax 防 CSRF）。
    if req.method == "POST" && req.header("x-requested-with") != Some("nsgogogo-home") {
        return api_error(403, "forbidden", "缺少 X-Requested-With 请求头");
    }
    let path = req.path.as_str();
    // Windows 启动器在接管“开机前置后台服务”时通过本机回环接口请求重启；
    // 仅 Windows + 回环来源 + 启动器自定义头生效，不暴露给正常网页会话（仍要求 X-Requested-With 头）。
    if req.method == "POST" && path == "/api/system/restart-local" {
        if cfg!(windows) && peer.is_loopback() && req.header("x-nsgg-launcher") == Some("1") {
            return handle_restart();
        }
        return api_error(403, "forbidden", "该接口仅允许本机启动器调用");
    }
    match (req.method.as_str(), path) {
        ("GET", "/") | ("GET", "/index.html") => {
            // 注入当前版本，配合前端版本轮询在服务升级重启后自动刷新页面（无需 Ctrl+F5）。
            let html = HOME_HTML.replace("__NSGG_VERSION__", state.info.version);
            return HttpResponse::new(
                200,
                "text/html; charset=utf-8",
                html.into_bytes(),
            );
        }
        ("GET", "/logo.svg") => {
            return HttpResponse::new(200, "image/svg+xml", HOME_LOGO.as_bytes().to_vec());
        }
        ("GET", "/favicon.ico") => {
            return HttpResponse::new(200, "image/x-icon", HOME_ICO.to_vec());
        }
        ("GET", "/api/health") => {
            return json_resp(
                200,
                &json!({
                    "ok": true,
                    "status": "ok",
                    "service": "NSGoGoGo Home",
                    "version": state.info.version,
                }),
            );
        }
        ("GET", "/api/session") => {
            let session = session_token(req).and_then(|token| state.sessions.validate(&token));
            let account = state.admin.snapshot();
            return json_resp(
                200,
                &json!({
                    "ok": true,
                    "service": "NSGoGoGo Home",
                    "version": state.info.version,
                    "authenticated": session.is_some(),
                    "username": session.as_ref().map(|s| s.username.clone()),
                    "must_change_password": account.must_change,
                    "default_language": state.info.language,
                }),
            );
        }
        ("POST", "/api/login") => return handle_login(req, state, peer).await,
        ("POST", "/api/logout") => {
            if let Some(token) = session_token(req) {
                state.sessions.remove(&token);
            }
            return json_resp(200, &json!({"ok": true}))
                .header("Set-Cookie", &clear_session_cookie());
        }
        _ => {}
    }

    // 以下接口全部要求已登录。
    let token = session_token(req);
    let session = token
        .as_deref()
        .and_then(|token| state.sessions.validate(token));
    let Some(session) = session else {
        return api_error(401, "unauthorized", "请先登录");
    };
    // 首次使用默认密码时只允许改密；其他接口一律拒绝，前端显示不可关闭的改密弹窗。
    if state.admin.snapshot().must_change && path != "/api/password" {
        return api_error(
            403,
            "password_change_required",
            "请先修改默认管理员密码后再继续",
        );
    }

    match (req.method.as_str(), path) {
        ("POST", "/api/password") => {
            handle_change_password(req, state, &session, token.as_deref()).await
        }
        ("GET", "/api/overview") => handle_overview(state),
        ("GET", "/api/history") => handle_history(req, state),
        ("GET", "/api/queries") => handle_queries(req, state),
        ("GET", "/api/queries/export") => handle_queries_export(req, state),
        ("GET", "/api/cache") => handle_cache_get(req, state),
        ("POST", "/api/cache/clear") => handle_cache_clear(state),
        ("POST", "/api/cache/delete") => handle_cache_delete(req, state).await,
        ("POST", "/api/dns/test") => handle_dns_test(req, state).await,
        ("POST", "/api/dns/diagnose") => handle_dns_diagnose(req, state).await,
        ("POST", "/api/experience/check") => handle_experience_check(req, state).await,
        ("GET", "/api/network/checkup") => handle_network_checkup(state).await,
        ("POST", "/api/network/fix") => handle_network_fix(req, state).await,
        ("GET", "/api/system/gateway") => handle_system_gateway().await,
        ("GET", "/api/system/upstream-candidates") => handle_upstream_candidates().await,
        ("GET", "/api/upstreams") => handle_upstreams(state),
        ("POST", "/api/upstreams") => handle_upstream_save(req, state).await,
        ("POST", "/api/upstreams/delete") => handle_upstream_delete(req, state).await,
        ("POST", "/api/upstreams/reset") => handle_upstream_reset(state).await,
        ("POST", "/api/upstreams/test") => handle_upstream_test(req, state).await,
        ("GET", "/api/update") => json_resp(
            200,
            &json!({
                "ok": true,
                "arch": current_arch(),
                "platform": crate::autostart::platform(),
                "status": state.update.snapshot(),
                "rules": rules_info_json(state),
            }),
        ),
        ("POST", "/api/rules/update") => handle_rules_update(req, state).await,
        ("POST", "/api/update/check") => handle_update_check(state).await,
        ("POST", "/api/update/apply") => handle_update_apply(state).await,
        ("POST", "/api/update/settings") => handle_update_settings(req, state).await,
        ("GET", "/api/system") => handle_system(state),
        ("GET", "/api/system/autostart") => handle_autostart_get(state),
        ("POST", "/api/system/autostart") => handle_autostart_set(req, state),
        ("POST", "/api/system/restart") => handle_restart(),
        ("POST", "/api/system/panel-port") => handle_panel_port_set(req, state),
        ("GET", "/api/config") => handle_config_get(state),
        ("POST", "/api/config") => handle_config_save(req, state),
        ("GET", "/api/logs") => handle_logs(req),
        _ => {
            if path.starts_with("/api/") {
                api_error(404, "not_found", "接口不存在")
            } else {
                HttpResponse::new(404, "text/plain; charset=utf-8", b"not found\n".to_vec())
            }
        }
    }
}

fn session_cookie(token: &str) -> String {
    format!(
        "{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}",
        SESSION_TTL_MS / 1000
    )
}

fn clear_session_cookie() -> String {
    format!("{SESSION_COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0")
}

async fn handle_login(req: &Req, state: &HomePanelState, peer: IpAddr) -> HttpResponse {
    if let Some(secs) = state.login_guard.locked_secs(peer) {
        return api_error(
            429,
            "too_many_attempts",
            &format!("尝试次数过多，请在 {secs} 秒后重试"),
        )
        .header("Retry-After", &secs.to_string());
    }
    #[derive(Deserialize)]
    struct LoginReq {
        username: String,
        password: String,
    }
    let body: LoginReq = match req.json() {
        Ok(body) => body,
        Err(resp) => return resp,
    };
    let username = body.username.trim();
    if !state.admin.verify(username, &body.password) {
        let locked = state.login_guard.record_failure(peer);
        // 轻微延迟降低暴力尝试速度（不阻塞其他连接）。
        tokio::time::sleep(Duration::from_millis(120)).await;
        if locked > 0 {
            return api_error(
                429,
                "too_many_attempts",
                &format!("尝试次数过多，请在 {locked} 秒后重试"),
            )
            .header("Retry-After", &locked.to_string());
        }
        return api_error(401, "invalid_credentials", "用户名或密码错误");
    }
    state.login_guard.record_success(peer);
    let token = state.sessions.create(username);
    let account = state.admin.snapshot();
    info!(%peer, username = %account.username, "管理面板登录成功");
    json_resp(
        200,
        &json!({
            "ok": true,
            "authenticated": true,
            "username": account.username,
            "must_change_password": account.must_change,
            "version": state.info.version,
        }),
    )
    .header("Set-Cookie", &session_cookie(&token))
}

async fn handle_change_password(
    req: &Req,
    state: &HomePanelState,
    session: &Session,
    token: Option<&str>,
) -> HttpResponse {
    #[derive(Deserialize)]
    struct PasswordReq {
        current_password: String,
        new_password: String,
    }
    let body: PasswordReq = match req.json() {
        Ok(body) => body,
        Err(resp) => return resp,
    };
    if !state
        .admin
        .verify(&session.username, &body.current_password)
    {
        return api_error(400, "current_password_invalid", "当前密码不正确");
    }
    if let Err(err) = validate_new_password(&body.new_password) {
        return api_error(400, "invalid_new_password", &err.to_string());
    }
    if body.new_password == body.current_password {
        return api_error(400, "same_password", "新密码不能与当前密码相同");
    }
    match state
        .admin
        .change_password(&body.current_password, &body.new_password)
    {
        Ok(()) => {
            if let Some(token) = token {
                state.sessions.remove_others(token);
            }
            info!(username = %session.username, "管理员密码已修改");
            json_resp(
                200,
                &json!({
                    "ok": true,
                    "must_change_password": false,
                    "message": "密码已更新",
                }),
            )
        }
        Err(err) => api_error(500, "password_change_failed", &err.to_string()),
    }
}

fn handle_overview(state: &HomePanelState) -> HttpResponse {
    let metrics = state.resolver.metrics.snapshot();
    let lan_addresses = local_addresses();
    let (local_clients, lan_clients) = split_client_dns_addresses(
        &state.info.listen,
        crate::autostart::platform(),
        lan_addresses.clone(),
    );
    let latency = state.resolver.metrics.request_latency.snapshot();
    let upstream_stats = state.resolver.pool.load_full().stats();
    let settings =
        match HomeSettings::load_or_from_config(&state.info.settings_path, &state.base_config) {
            Ok(settings) => settings,
            Err(err) => return api_error(500, "settings_invalid", &err.to_string()),
        };
    let (buffer_total, newest_id, entries) = state
        .query_log
        .as_ref()
        .map(|log| log.entries_owned(2000))
        .unwrap_or((0, 0, Vec::<QueryEntry>::new()));
    let analytics = compute_analytics(&entries);
    let cache_lookups = metrics.cache_hits + metrics.cache_misses + metrics.cache_stale_hits;
    let cache_hit_rate = if cache_lookups > 0 {
        (metrics.cache_hits + metrics.cache_stale_hits) as f64 / cache_lookups as f64
    } else {
        0.0
    };
    let upstream_rows: Vec<Value> = settings
        .upstreams
        .iter()
        .map(|up| {
            let live = upstream_stats.iter().find(|stat| stat.name == up.name);
            json!({
                "id": up.id,
                "name": up.name,
                "group": up.group,
                "protocol": up.protocol,
                "address": up.address,
                "bootstrap": up.bootstrap,
                "ecs": up.ecs,
                "stats": live,
            })
        })
        .collect();
    let samples = state.stats.samples_for(60, 120);
    let update = state.update.snapshot();
    let account = state.admin.snapshot();
    json_resp(
        200,
        &json!({
            "ok": true,
            "service": "NSGoGoGo Home",
            "version": state.info.version,
            "server_time_ms": unix_ms(),
            "uptime_secs": state.started.elapsed().as_secs(),
            "totals": {
                "queries": metrics.queries_total,
                "cache_hits": metrics.cache_hits + metrics.cache_stale_hits,
                "cache_misses": metrics.cache_misses,
                "cache_hit_rate": cache_hit_rate,
                "refused": metrics.refused + metrics.acl_refused + metrics.rate_limited + metrics.prefix_limited + metrics.dynamically_blocked,
                "servfail": metrics.servfail,
                "upstream_failures": metrics.upstream_failures,
                "local_hosts_hits": metrics.local_hosts_hits,
            },
            "latency": latency,
            "analytics": analytics,
            "rules": {
                "domestic": state.resolver.router.load().len(),
                "overrides": state.resolver.router.load().override_count(),
            },
            "query_log": {
                "enabled": state.query_log.is_some(),
                "buffer_total": buffer_total,
                "newest_id": newest_id,
                "max_entries": state.query_log.as_ref().map(|log| log.max_entries()).unwrap_or(0),
                "geo_enabled": state.query_log.as_ref().map(|log| log.geo_enabled()).unwrap_or(false),
            },
            "upstreams": upstream_rows,
            "history": samples,
            "history_interval_secs": HISTORY_INTERVAL_SECS,
            "update": update,
            "account": {
                "username": account.username,
                "must_change_password": account.must_change,
            },
            "dns": {
                "listen": state.info.listen,
                "port": state.info.dns_port,
                "addresses": lan_addresses,
                "client_addresses": {
                    "local": local_clients,
                    "lan": lan_clients,
                },
            },
        }),
    )
}

fn compute_analytics(entries: &[QueryEntry]) -> Value {
    let mut domains: HashMap<&str, u64> = HashMap::new();
    let mut clients: HashMap<&str, u64> = HashMap::new();
    let mut qtypes: HashMap<&str, u64> = HashMap::new();
    let mut rcodes: HashMap<&str, u64> = HashMap::new();
    let mut sources: HashMap<&str, u64> = HashMap::new();
    for entry in entries {
        *domains.entry(entry.qname.as_str()).or_default() += 1;
        *clients.entry(entry.client_ip.as_str()).or_default() += 1;
        *qtypes.entry(entry.qtype.as_str()).or_default() += 1;
        *rcodes.entry(entry.rcode.as_str()).or_default() += 1;
        *sources.entry(entry.source).or_default() += 1;
    }
    let top = |map: HashMap<&str, u64>, n: usize| -> Vec<Value> {
        let mut vec: Vec<(&str, u64)> = map.into_iter().collect();
        vec.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        vec.into_iter()
            .take(n)
            .map(|(name, count)| json!({"name": name, "count": count}))
            .collect()
    };
    json!({
        "sample_size": entries.len(),
        "top_domains": top(domains, 10),
        "top_clients": top(clients, 10),
        "qtypes": top(qtypes, 8),
        "rcodes": top(rcodes, 8),
        "sources": top(sources, 8),
    })
}

fn handle_history(req: &Req, state: &HomePanelState) -> HttpResponse {
    let minutes = req
        .query_param("minutes")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(60)
        .clamp(1, 24 * 60);
    let max_points = req
        .query_param("max_points")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(240)
        .clamp(10, 2000);
    let samples = state.stats.samples_for(minutes, max_points);
    json_resp(
        200,
        &json!({
            "ok": true,
            "minutes": minutes,
            "sample_interval_secs": HISTORY_INTERVAL_SECS,
            "samples": samples,
        }),
    )
}

fn handle_queries(req: &Req, state: &HomePanelState) -> HttpResponse {
    let Some(log) = &state.query_log else {
        return json_resp(
            200,
            &json!({
                "ok": true,
                "enabled": false,
                "geo_enabled": false,
                "max_entries": 0,
                "buffer_total": 0,
                "newest_id": 0,
                "total": 0,
                "entries": [],
                "message": "查询日志未启用",
            }),
        );
    };
    let limit = req
        .query_param("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(200)
        .clamp(1, 2000);
    let filter = query_filter_from_req(req);
    let (buffer_total, newest_id, entries) = log.entries_owned(log.max_entries());
    let filtered: Vec<QueryEntry> = entries
        .into_iter()
        .filter(|entry| query_entry_matches(entry, &filter))
        .collect();
    let total = filtered.len();
    let entries: Vec<QueryEntry> = filtered.into_iter().take(limit).collect();
    json_resp(
        200,
        &json!({
            "ok": true,
            "enabled": true,
            "geo_enabled": log.geo_enabled(),
            "max_entries": log.max_entries(),
            "buffer_total": buffer_total,
            "newest_id": newest_id,
            "total": total,
            "entries": entries,
        }),
    )
}

fn csv_escape(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

type QueryFilter = (String, String, String, String, String);

fn query_filter_from_req(req: &Req) -> QueryFilter {
    let get = |name: &str| req.query_param(name).map(|v| v.trim().to_string()).unwrap_or_default();
    (
        get("search").to_ascii_lowercase(),
        get("client"),
        get("type").to_ascii_uppercase(),
        get("rcode").to_ascii_uppercase(),
        get("source"),
    )
}

fn query_entry_matches(entry: &QueryEntry, f: &QueryFilter) -> bool {
    (f.0.is_empty() || entry.qname.to_ascii_lowercase().contains(&f.0))
        && (f.1.is_empty() || entry.client_ip.contains(&f.1))
        && (f.2.is_empty() || entry.qtype.eq_ignore_ascii_case(&f.2))
        && (f.3.is_empty() || entry.rcode.eq_ignore_ascii_case(&f.3))
        && (f.4.is_empty() || entry.source.eq_ignore_ascii_case(&f.4))
}

fn cache_key_json(key: &CacheKey) -> Value {
    let (kind, addr, prefix) = match key.ecs {
        EcsKey::None => ("none", String::new(), 0u8),
        EcsKey::V4(addr, prefix) => ("v4", Ipv4Addr::from(addr).to_string(), prefix),
        EcsKey::V6(addr, prefix) => ("v6", Ipv6Addr::from(addr).to_string(), prefix),
    };
    json!({
        "name": key.name.to_ascii(),
        "qtype": key.qtype,
        "qclass": key.qclass,
        "dnssec_ok": key.dnssec_ok,
        "ecs_kind": kind,
        "ecs_addr": addr,
        "ecs_prefix": prefix,
        "view_id": key.view_id,
    })
}

fn cache_entry_row_json(row: &CacheListEntry) -> Value {
    let key = &row.key;
    let ecs_text = match key.ecs {
        EcsKey::None => String::new(),
        EcsKey::V4(addr, prefix) => format!("{}/{prefix}", Ipv4Addr::from(addr)),
        EcsKey::V6(addr, prefix) => format!("{}/{prefix}", Ipv6Addr::from(addr)),
    };
    json!({
        "key": cache_key_json(key),
        "domain": key.name.to_ascii().trim_end_matches('.').to_ascii_lowercase(),
        "type": RecordType::from(key.qtype).to_string(),
        "qtype": key.qtype,
        "class": if key.qclass == 1 { "IN".to_string() } else { key.qclass.to_string() },
        "qclass": key.qclass,
        "dnssec_ok": key.dnssec_ok,
        "view_id": key.view_id,
        "ecs": ecs_text,
        "fresh": row.fresh,
        "remaining_ttl": row.remaining_ttl,
        "original_ttl": row.original_ttl,
        "keep_secs": row.keep_secs,
        "age_secs": row.age_secs,
        "hits": row.hits,
        "negative": row.negative,
        "bytes": row.bytes,
    })
}

fn handle_cache_get(req: &Req, state: &HomePanelState) -> HttpResponse {
    let cache = &state.resolver.cache;
    let cfg = &state.base_config.cache;
    let mut body = json!({
        "ok": true,
        "entries": cache.entry_count(),
        "bytes": cache.approx_bytes(),
        "max_entries": cfg.max_entries,
        "max_bytes": cfg.max_bytes,
        "min_ttl_secs": cfg.min_ttl_secs,
        "max_ttl_secs": cfg.max_ttl_secs,
        "optimistic": cfg.optimistic,
        "stale_secs": cfg.stale_secs,
        "stale_reply_ttl_secs": cfg.stale_reply_ttl_secs,
    });
    if req.query_param("list").as_deref() == Some("1") {
        let search = req
            .query_param("search")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if search.chars().count() > 128 {
            return api_error(400, "invalid_search", "搜索内容不能超过 128 个字符");
        }
        let type_filter = match req.query_param("type") {
            None => None,
            Some(raw) if raw.trim().is_empty() || raw.eq_ignore_ascii_case("all") => None,
            Some(raw) => match parse_panel_record_type(&raw) {
                Some(qtype) => Some(u16::from(qtype)),
                None => return api_error(400, "invalid_type", "不支持的记录类型"),
            },
        };
        let limit = req
            .query_param("limit")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(50)
            .clamp(1, 200);
        let offset = req
            .query_param("offset")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(0)
            .min(1_000_000);
        let (matched, rows) = cache.list_entries(&search, type_filter, limit, offset);
        let items: Vec<Value> = rows.iter().map(cache_entry_row_json).collect();
        let has_more = offset.saturating_add(items.len()) < matched;
        body["items"] = json!(items);
        body["matched"] = json!(matched);
        body["limit"] = json!(limit);
        body["offset"] = json!(offset);
        body["has_more"] = json!(has_more);
    }
    json_resp(200, &body)
}

async fn handle_cache_delete(req: &Req, state: &HomePanelState) -> HttpResponse {
    #[derive(Deserialize)]
    struct KeyReq {
        name: String,
        qtype: u16,
        qclass: u16,
        #[serde(default)]
        dnssec_ok: bool,
        #[serde(default)]
        ecs_kind: String,
        #[serde(default)]
        ecs_addr: String,
        #[serde(default)]
        ecs_prefix: u8,
        #[serde(default)]
        view_id: u32,
    }
    #[derive(Deserialize)]
    struct DeleteReq {
        key: KeyReq,
    }
    let body: DeleteReq = match req.json() {
        Ok(body) => body,
        Err(resp) => return resp,
    };
    let key = &body.key;
    let Ok(name) = Name::from_ascii(key.name.trim()) else {
        return api_error(400, "invalid_cache_key", "缓存键域名无效");
    };
    let name = name.to_lowercase();
    let ecs = match key.ecs_kind.as_str() {
        "" | "none" => EcsKey::None,
        "v4" => {
            if key.ecs_prefix > 32 {
                return api_error(400, "invalid_cache_key", "缓存键 ECS 前缀无效");
            }
            match Ipv4Addr::from_str(key.ecs_addr.trim()) {
                Ok(addr) => EcsKey::V4(u32::from(addr), key.ecs_prefix),
                Err(_) => return api_error(400, "invalid_cache_key", "缓存键 ECS 地址无效"),
            }
        }
        "v6" => {
            if key.ecs_prefix > 128 {
                return api_error(400, "invalid_cache_key", "缓存键 ECS 前缀无效");
            }
            match Ipv6Addr::from_str(key.ecs_addr.trim()) {
                Ok(addr) => EcsKey::V6(u128::from(addr), key.ecs_prefix),
                Err(_) => return api_error(400, "invalid_cache_key", "缓存键 ECS 地址无效"),
            }
        }
        _ => return api_error(400, "invalid_cache_key", "缓存键 ECS 类型无效"),
    };
    let key = CacheKey {
        name,
        qtype: key.qtype,
        qclass: key.qclass,
        dnssec_ok: key.dnssec_ok,
        ecs,
        view_id: key.view_id,
    };
    let removed = state.resolver.cache.remove_key(&key);
    if removed {
        info!(domain = %key.name, qtype = key.qtype, "panel deleted one DNS cache entry");
    }
    json_resp(200, &json!({ "ok": true, "removed": removed }))
}

fn handle_cache_clear(state: &HomePanelState) -> HttpResponse {
    let cleared = state.resolver.cache.clear_all();
    info!(cleared, "panel cleared DNS cache");
    json_resp(200, &json!({ "ok": true, "cleared": cleared }))
}

async fn handle_dns_test(req: &Req, state: &HomePanelState) -> HttpResponse {
    #[derive(Deserialize)]
    struct TestReq {
        name: String,
    }
    let body: TestReq = match req.json() {
        Ok(body) => body,
        Err(resp) => return resp,
    };
    let raw = body
        .name
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if raw.is_empty()
        || raw.len() > 253
        || !raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_')
        || raw.split('.').any(|label| label.is_empty() || label.len() > 63)
    {
        return api_error(400, "invalid_domain", "请输入有效的域名，例如 example.com");
    }
    let Ok(qname) = hickory_server::proto::rr::Name::from_ascii(format!("{raw}.")) else {
        return api_error(400, "invalid_domain", "请输入有效的域名，例如 example.com");
    };
    let mut msg = hickory_server::proto::op::Message::new(
        rand::random::<u16>(),
        hickory_server::proto::op::MessageType::Query,
        hickory_server::proto::op::OpCode::Query,
    );
    msg.add_query(hickory_server::proto::op::Query::query(
        qname,
        hickory_server::proto::rr::RecordType::A,
    ));
    msg.metadata.recursion_desired = true;
    let started = Instant::now();
    let (result, cache_hit, trace) = state
        .resolver
        .resolve_panel_test(&msg, IpAddr::V4(Ipv4Addr::LOCALHOST))
        .await;
    let latency_ms = (started.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
    match result {
        Ok(response) => {
            let rcode = format!("{:?}", response.metadata.response_code).to_ascii_uppercase();
            let answers: Vec<Value> = response
                .answers
                .iter()
                .filter(|record| record.record_type() != hickory_server::proto::rr::RecordType::OPT)
                .map(|record| {
                    json!({
                        "name": record.name.to_string(),
                        "type": record.record_type().to_string(),
                        "ttl": record.ttl,
                        "value": record.data.to_string(),
                    })
                })
                .collect();
            json_resp(
                200,
                &json!({
                    "ok": true,
                    "name": raw,
                    "rcode": rcode,
                    "answers": answers,
                    "cache_hit": cache_hit,
                    "latency_ms": latency_ms,
                    "trace": trace,
                }),
            )
        }
        Err(err) => json_resp(
            200,
            &json!({
                "ok": false,
                "name": raw,
                "rcode": "ERROR",
                "error": format!("{err:#}"),
                "latency_ms": latency_ms,
                "trace": trace,
            }),
        ),
    }
}

fn parse_panel_record_type(input: &str) -> Option<RecordType> {
    match input.trim().to_ascii_uppercase().as_str() {
        "A" => Some(RecordType::A),
        "AAAA" => Some(RecordType::AAAA),
        "CAA" => Some(RecordType::CAA),
        "CNAME" => Some(RecordType::CNAME),
        "HTTPS" => Some(RecordType::HTTPS),
        "MX" => Some(RecordType::MX),
        "NS" => Some(RecordType::NS),
        "PTR" => Some(RecordType::PTR),
        "SOA" => Some(RecordType::SOA),
        "SRV" => Some(RecordType::SRV),
        "SVCB" => Some(RecordType::SVCB),
        "TXT" => Some(RecordType::TXT),
        _ => None,
    }
}

fn reverse_dns_name(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            format!("{}.{}.{}.{}.in-addr.arpa.", o[3], o[2], o[1], o[0])
        }
        IpAddr::V6(v6) => {
            let mut labels = Vec::with_capacity(32);
            for byte in v6.octets().iter().rev() {
                labels.push(format!("{:x}", byte & 0x0f));
                labels.push(format!("{:x}", byte >> 4));
            }
            format!("{}.ip6.arpa.", labels.join("."))
        }
    }
}

fn normalize_panel_query_name(input: &str, qtype: RecordType) -> Option<Name> {
    let trimmed = input.trim();
    if qtype == RecordType::PTR
        && let Ok(ip) = IpAddr::from_str(trimmed)
    {
        return Name::from_ascii(reverse_dns_name(ip)).ok();
    }
    let raw = trimmed.trim_end_matches('.').to_ascii_lowercase();
    if raw.is_empty()
        || raw.len() > 253
        || !raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_')
        || raw.split('.').any(|label| label.is_empty() || label.len() > 63)
    {
        return None;
    }
    Name::from_ascii(format!("{raw}.")).ok()
}

async fn handle_dns_diagnose(req: &Req, state: &HomePanelState) -> HttpResponse {
    #[derive(Deserialize)]
    struct DiagReq {
        name: String,
        #[serde(rename = "type", default)]
        qtype: Option<String>,
        #[serde(default)]
        mode: Option<String>,
        #[serde(default)]
        upstream: Option<String>,
    }
    let body: DiagReq = match req.json() {
        Ok(body) => body,
        Err(resp) => return resp,
    };
    let type_name = body
        .qtype
        .unwrap_or_else(|| "A".to_string())
        .trim()
        .to_ascii_uppercase();
    let Some(qtype) = parse_panel_record_type(&type_name) else {
        return api_error(400, "invalid_type", "不支持的记录类型");
    };
    let Some(qname) = normalize_panel_query_name(&body.name, qtype) else {
        return api_error(400, "invalid_domain", "请输入有效的域名（PTR 可直接填 IP）");
    };
    let mode = body
        .mode
        .unwrap_or_else(|| "auto".to_string())
        .trim()
        .to_ascii_lowercase();
    if !matches!(mode.as_str(), "auto" | "compare" | "upstream") {
        return api_error(400, "invalid_mode", "不支持的诊断方式");
    }
    let upstream = body
        .upstream
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    if mode == "upstream" {
        let Some(name) = upstream.as_deref() else {
            return api_error(400, "invalid_upstream", "请选择一个上游");
        };
        let pool = state.resolver.pool.load_full();
        if pool.upstream_by_name(name).is_none() {
            return api_error(400, "invalid_upstream", &format!("未知的上游: {name}"));
        }
    }
    let mut msg = Message::new(rand::random::<u16>(), MessageType::Query, OpCode::Query);
    msg.add_query(Query::query(qname.clone(), qtype));
    msg.metadata.recursion_desired = true;
    let started = Instant::now();
    match state
        .resolver
        .diagnose(
            &msg,
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            &mode,
            upstream.as_deref(),
        )
        .await
    {
        Ok(report) => json_resp(
            200,
            &json!({
                "ok": true,
                "name": body.name.trim(),
                "query": qname.to_ascii(),
                "type": type_name,
                "mode": mode,
                "elapsed_ms": (started.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0,
                "report": report,
            }),
        ),
        Err(err) => api_error(400, "diagnose_unavailable", &format!("{err:#}")),
    }
}

async fn handle_system_gateway() -> HttpResponse {
    let gateway = tokio::task::spawn_blocking(crate::gateway::detect_default_gateway_v4)
        .await
        .ok()
        .flatten();
    let system_proxy = tokio::task::spawn_blocking(crate::gateway::detect_system_proxy)
        .await
        .ok()
        .flatten();
    json_resp(
        200,
        &json!({ "ok": true, "gateway": gateway, "system_proxy": system_proxy }),
    )
}

/// 运营商/ISP DNS 候选：仅在当前网络直连可用时才显示为「一键添加」候选。
/// 202.99.216.113 / 202.97.131.178 是常见的中国联通运营商 DNS（山西/北方节点）。
const OPERATOR_DNS_CANDIDATES: &[(&str, &str, &str)] = &[
    (
        "202.99.216.113",
        "运营商 DNS（联通）· 202.99.216.113:53",
        "Operator DNS (Unicom) · 202.99.216.113:53",
    ),
    (
        "202.97.131.178",
        "运营商 DNS（联通）· 202.97.131.178:53",
        "Operator DNS (Unicom) · 202.97.131.178:53",
    ),
];
const CANDIDATE_CACHE_TTL: Duration = Duration::from_secs(120);

type CandidateCache = std::sync::Mutex<Option<(Instant, Value)>>;

fn candidate_cache() -> &'static CandidateCache {
    static CACHE: std::sync::OnceLock<CandidateCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(None))
}

/// 直接向 `server_ip:53` 发送一次 UDP DNS 查询（用于探测路由器出口 DNS 与运营商 DNS 是否可直连）。
async fn udp_probe_query(
    server_ip: &str,
    qname: &str,
    rtype: RecordType,
    timeout_ms: u64,
) -> Result<(Message, u64), String> {
    let started = Instant::now();
    let qname = Name::from_ascii(format!("{qname}.")).map_err(|err| err.to_string())?;
    let mut msg = Message::new(rand::random::<u16>(), MessageType::Query, OpCode::Query);
    msg.add_query(Query::query(qname, rtype));
    msg.metadata.recursion_desired = true;
    let bytes = msg.to_vec().map_err(|err| err.to_string())?;
    let socket = tokio::net::UdpSocket::bind("0.0.0.0:0")
        .await
        .map_err(|err| err.to_string())?;
    socket
        .connect(format!("{server_ip}:53"))
        .await
        .map_err(|err| err.to_string())?;
    let query = async {
        socket.send(&bytes).await.map_err(|err| err.to_string())?;
        let mut buf = [0u8; 4096];
        let n = socket.recv(&mut buf).await.map_err(|err| err.to_string())?;
        Message::from_vec(&buf[..n]).map_err(|err| err.to_string())
    };
    let response = tokio::time::timeout(Duration::from_millis(timeout_ms), query)
        .await
        .map_err(|_| "timeout".to_string())??;
    let rtt_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    Ok((response, rtt_ms))
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || o[0] == 0
        || (o[0] == 100 && (o[1] & 0xc0) == 64)
        || (o[0] == 192 && o[1] == 0 && o[2] == 0)
        || (o[0] == 198 && (o[1] & 0xfe) == 18))
}

fn extract_ipv4_tokens(text: &str) -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    for token in text.split_whitespace() {
        let cleaned = token.trim_matches(|c: char| !c.is_ascii_digit() && c != '.');
        if let Ok(ip) = cleaned.parse::<Ipv4Addr>() {
            out.push(ip);
        }
    }
    out
}

/// 从 whoami 类响应中提取「解析器出口 IP」：A 记录直接是 IP；TXT 记录（Google/Akamai）从文本里提取 IPv4。
fn router_upstream_ips_from_message(msg: &Message) -> Vec<Ipv4Addr> {
    if msg.metadata.response_code != ResponseCode::NoError {
        return Vec::new();
    }
    let mut out = Vec::new();
    for record in &msg.answers {
        match &record.data {
            RData::A(a) => {
                let ip = a.0;
                if is_public_ipv4(ip) && !out.contains(&ip) {
                    out.push(ip);
                }
            }
            RData::TXT(txt) => {
                let text = txt
                    .txt_data
                    .iter()
                    .map(|part| String::from_utf8_lossy(part))
                    .collect::<Vec<_>>()
                    .join(" ");
                for ip in extract_ipv4_tokens(&text) {
                    if is_public_ipv4(ip) && !out.contains(&ip) {
                        out.push(ip);
                    }
                }
            }
            _ => {}
        }
    }
    out
}

async fn probe_udp_answer(server_ip: &str, qname: &str, timeout_ms: u64) -> Option<u64> {
    let (msg, rtt) = udp_probe_query(server_ip, qname, RecordType::A, timeout_ms)
        .await
        .ok()?;
    if msg.metadata.response_code != ResponseCode::NoError {
        return None;
    }
    let has_a = msg
        .answers
        .iter()
        .any(|record| matches!(record.data, RData::A(_)));
    has_a.then_some(rtt)
}

fn candidate_json(
    ip: &str,
    source: &str,
    label: &str,
    label_en: &str,
    rtt_ms: u64,
) -> Value {
    json!({
        "group": "domestic",
        "protocol": "udp",
        "address": format!("{ip}:53"),
        "bootstrap": "",
        "source": source,
        "label": label,
        "label_en": label_en,
        "rtt_ms": rtt_ms,
    })
}

/// 尽力探测「路由器 DNS（网关）访问的上游 DNS」：向网关查询 whoami 类域名获取解析器出口 IP，
/// 再逐个测试能否从本机直连 53 端口正常解析。很多路由器/运营商不会给出可用结果（返回 127.0.0.1、
/// 超时或只允许网关访问），此时返回空列表，不影响其它候选。
async fn discover_router_upstream_candidates(gateway: Option<&str>) -> Vec<Value> {
    let Some(gateway) = gateway else {
        return Vec::new();
    };
    let (akamai, akahelp, google) = tokio::join!(
        udp_probe_query(gateway, "whoami.akamai.net", RecordType::A, 1200),
        udp_probe_query(gateway, "whoami.ds.akahelp.net", RecordType::TXT, 1200),
        udp_probe_query(gateway, "o-o.myaddr.l.google.com", RecordType::TXT, 1200),
    );
    let mut ips: Vec<Ipv4Addr> = Vec::new();
    for (msg, _) in [akamai, akahelp, google].into_iter().flatten() {
        for ip in router_upstream_ips_from_message(&msg) {
            if !ips.contains(&ip) {
                ips.push(ip);
            }
        }
    }
    let mut out = Vec::new();
    for ip in ips.into_iter().take(4) {
        let ip_text = ip.to_string();
        if ip_text == gateway {
            continue;
        }
        if let Some(rtt) = probe_udp_answer(&ip_text, "www.baidu.com", 1200).await {
            out.push(candidate_json(
                &ip_text,
                "router_upstream",
                &format!("路由器上游 DNS · {ip_text}:53"),
                &format!("Router upstream DNS · {ip_text}:53"),
                rtt,
            ));
        }
    }
    out
}

async fn probe_operator_candidates() -> Vec<Value> {
    let mut out = Vec::new();
    for (ip, label, label_en) in OPERATOR_DNS_CANDIDATES {
        if let Some(rtt) = probe_udp_answer(ip, "www.baidu.com", 1200).await {
            out.push(candidate_json(ip, "operator", label, label_en, rtt));
        }
    }
    out
}

async fn handle_upstream_candidates() -> HttpResponse {
    if let Some((at, value)) = candidate_cache()
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().cloned())
        && at.elapsed() < CANDIDATE_CACHE_TTL
    {
        return json_resp(200, &value);
    }
    let gateway = tokio::task::spawn_blocking(crate::gateway::detect_default_gateway_v4)
        .await
        .ok()
        .flatten();
    let (mut router, operator) = tokio::join!(
        discover_router_upstream_candidates(gateway.as_deref()),
        probe_operator_candidates()
    );
    router.extend(operator);
    // 去重（同一地址只保留一次，优先路由器上游在前）
    let mut seen = std::collections::HashSet::new();
    router.retain(|item| {
        item.get("address")
            .and_then(Value::as_str)
            .is_some_and(|addr| seen.insert(addr.to_string()))
    });
    let payload = json!({
        "ok": true,
        "gateway": gateway,
        "candidates": router,
    });
    if let Ok(mut guard) = candidate_cache().lock() {
        *guard = Some((Instant::now(), payload.clone()));
    }
    json_resp(200, &payload)
}

fn netcheck_upstream_views(
    state: &HomePanelState,
    settings: &HomeSettings,
) -> Vec<crate::netcheck::UpstreamView> {
    let stats = state.resolver.pool.load_full().stats();
    settings
        .upstreams
        .iter()
        .map(|up| {
            let live = stats.iter().find(|stat| stat.name == up.name);
            crate::netcheck::UpstreamView {
                id: up.id.clone(),
                name: up.name.clone(),
                group: up.group.clone(),
                protocol: up.protocol.clone(),
                address: up.address.clone(),
                proxy: up.proxy.clone(),
                successes: live.map_or(0, |s| s.successes),
                failures: live.map_or(0, |s| s.failures),
                breaker_open: live.is_some_and(|s| s.breaker_open),
                throttled: live.is_some_and(|s| s.throttled),
                p50_ms: live.and_then(|s| (s.latency.count > 0).then_some(s.latency.p50_ms)),
                latency_count: live.map_or(0, |s| s.latency.count),
                ewma_rtt_ms: live.map_or(0.0, |s| s.ewma_rtt_ms),
            }
        })
        .collect()
}

async fn handle_network_checkup(state: &HomePanelState) -> HttpResponse {
    let settings = match load_settings(state) {
        Ok(settings) => settings,
        Err(err) => return api_error(500, "settings_invalid", &err),
    };
    let gateway = tokio::task::spawn_blocking(crate::gateway::detect_default_gateway_v4)
        .await
        .ok()
        .flatten();
    let system_proxy = tokio::task::spawn_blocking(crate::gateway::detect_system_proxy)
        .await
        .ok()
        .flatten();
    let platform = crate::autostart::platform().to_string();
    let active_dns = if platform == "windows" {
        tokio::task::spawn_blocking(crate::gateway::detect_active_dns_servers)
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    let tun_adapters = tokio::task::spawn_blocking(crate::gateway::detect_tun_adapters)
        .await
        .unwrap_or_default();
    let browser_doh: Vec<crate::netcheck::BrowserDohReport> =
        tokio::task::spawn_blocking(crate::browser_dns::detect_browser_doh_settings)
            .await
            .ok()
            .unwrap_or_default()
            .into_iter()
            .filter(|b| b.mode.eq_ignore_ascii_case("secure"))
            .map(|b| crate::netcheck::BrowserDohReport {
                browser: b.browser,
                profile: b.profile,
                template: b.template,
            })
            .collect();
    let system_dns = active_dns.map(|servers| {
        let mut targets: Vec<String> = vec!["127.0.0.1".to_string()];
        for addr in local_addresses() {
            if !targets.contains(&addr) {
                targets.push(addr);
            }
        }
        // 主监听为 127.0.0.1 时 Home 会同时监听 [::1]:53，允许把 Windows IPv6 DNS 也指向 Home。
        if state.info.listen.trim() == "127.0.0.1" {
            targets.push("::1".to_string());
        }
        let has_home = servers.iter().any(|s| targets.contains(s));
        let non_home_ipv6: Vec<String> = servers
            .iter()
            .filter(|s| s.contains(':') && !targets.contains(s))
            .cloned()
            .collect();
        let using_home = has_home && non_home_ipv6.is_empty();
        crate::netcheck::SystemDnsReport {
            servers,
            targets,
            using_home,
            non_home_ipv6,
        }
    });
    let openwrt_mode = if platform == "openwrt" {
        openwrt_setup_json(state)
            .get("mode")
            .and_then(Value::as_str)
            .map(str::to_string)
    } else {
        None
    };
    let cfg = &state.base_config;
    // base_config 是进程启动时的快照；router_overrides 支持热重载，体检需要读当前配置文件。
    let router_overrides_domestic = std::fs::read_to_string(&state.info.config_path)
        .ok()
        .and_then(|text| {
            let base = state
                .info
                .config_path
                .parent()
                .unwrap_or_else(|| Path::new("."));
            Config::parse_str(&text, base, false)
                .ok()
                .map(|parsed| parsed.router_overrides.domestic)
        })
        .unwrap_or_else(|| cfg.router_overrides.domestic.clone());
    let metrics = state.resolver.metrics.snapshot();
    let input = crate::netcheck::NetcheckInput {
        platform,
        version: state.info.version.to_string(),
        listen: state.info.listen.clone(),
        dns_port: state.info.dns_port,
        optimistic: cfg.cache.optimistic,
        stale_secs: cfg.cache.stale_secs,
        stale_reply_ttl_secs: u64::from(cfg.cache.stale_reply_ttl_secs),
        openwrt_mode,
        gateway,
        system_proxy,
        upstreams: netcheck_upstream_views(state, &settings),
        queries_total: metrics.queries_total,
        cache_hits: metrics.cache_hits.saturating_add(metrics.cache_stale_hits),
        cache_misses: metrics.cache_misses,
        uptime_secs: state.started.elapsed().as_secs(),
        system_dns,
        browser_doh,
        router_overrides_domestic,
        tun_adapters,
    };
    let report = crate::netcheck::build_report(&input);
    json_resp(200, &json!({ "ok": true, "report": report }))
}

async fn handle_network_fix(req: &Req, state: &HomePanelState) -> HttpResponse {
    #[derive(Deserialize)]
    struct FixReq {
        action: String,
    }
    let body: FixReq = match req.json() {
        Ok(body) => body,
        Err(resp) => return resp,
    };
    match body.action.trim() {
        "add_router_dns" => fix_add_router_dns(state).await,
        "prune_domestic" => fix_prune_domestic(state).await,
        "enable_optimistic" => fix_enable_optimistic(state),
        "apply_cn_cdn" => fix_apply_cn_cdn(state),
        _ => api_error(400, "invalid_action", "不支持的修复动作"),
    }
}

async fn fix_add_router_dns(state: &HomePanelState) -> HttpResponse {
    let Some(gateway) = tokio::task::spawn_blocking(crate::gateway::detect_default_gateway_v4)
        .await
        .ok()
        .flatten()
    else {
        return api_error(
            400,
            "gateway_not_found",
            "未检测到本机默认网关，请先确认网络连接，或在上游 DNS 页手动添加 UDP 上游",
        );
    };
    let address = format!("{gateway}:53");
    let candidate = HomeUpstream {
        id: String::new(),
        name: String::new(),
        group: "domestic".to_string(),
        protocol: "udp".to_string(),
        address,
        bootstrap: String::new(),
        ecs: false,
        proxy: String::new(),
    };
    let mut candidate = match normalize_upstream(&candidate) {
        Ok(up) => up,
        Err(err) => return api_error(500, "invalid_settings", &err),
    };
    candidate.bootstrap = match resolve_bootstrap(&candidate).await {
        Ok(value) => value,
        Err(err) => return api_error(500, "invalid_bootstrap", &err),
    };
    let _guard = state.settings_guard.lock().await;
    let mut settings = match load_settings(state) {
        Ok(settings) => settings,
        Err(err) => return api_error(500, "settings_invalid", &err),
    };
    if let Some(existing) = settings
        .upstreams
        .iter()
        .find(|u| u.group == "domestic" && u.address == candidate.address)
    {
        return json_resp(
            200,
            &json!({
                "ok": true,
                "action": "add_router_dns",
                "changed": false,
                "restart_required": false,
                "upstream": { "id": existing.id, "name": existing.name, "address": existing.address },
            }),
        );
    }
    let id = crate::home_settings::new_id(&settings.upstreams);
    candidate.id = id.clone();
    candidate.name = id;
    settings.upstreams.push(candidate.clone());
    if let Err(resp) = persist_settings(state, &settings).await {
        return resp;
    }
    info!(
        id = %candidate.id,
        address = %candidate.address,
        "网络体检：已添加路由器 DNS 上游"
    );
    json_resp(
        200,
        &json!({
            "ok": true,
            "action": "add_router_dns",
            "changed": true,
            "restart_required": false,
            "upstream": { "id": candidate.id, "name": candidate.name, "address": candidate.address },
        }),
    )
}

async fn fix_prune_domestic(state: &HomePanelState) -> HttpResponse {
    let _guard = state.settings_guard.lock().await;
    let mut settings = match load_settings(state) {
        Ok(settings) => settings,
        Err(err) => return api_error(500, "settings_invalid", &err),
    };
    let views = netcheck_upstream_views(state, &settings);
    let Some(plan) = crate::netcheck::plan_domestic_prune(&views) else {
        return api_error(
            400,
            "nothing_to_prune",
            "当前国内上游无需精简，或延迟样本不足；请先使用一段时间/在上游页测试后再体检",
        );
    };
    let remove_ids: Vec<&str> = plan.remove.iter().map(|item| item.id.as_str()).collect();
    settings
        .upstreams
        .retain(|u| !(u.group == "domestic" && remove_ids.contains(&u.id.as_str())));
    if let Err(resp) = persist_settings(state, &settings).await {
        return resp;
    }
    info!(
        kept = plan.keep.len(),
        removed = plan.remove.len(),
        "网络体检：已精简慢的国内上游"
    );
    json_resp(
        200,
        &json!({
            "ok": true,
            "action": "prune_domestic",
            "changed": true,
            "restart_required": false,
            "kept": plan.keep.iter().map(|u| json!({ "name": u.name, "address": u.address, "p50_ms": u.p50_ms })).collect::<Vec<_>>(),
            "removed": plan.remove.iter().map(|u| json!({ "name": u.name, "address": u.address, "p50_ms": u.p50_ms })).collect::<Vec<_>>(),
        }),
    )
}

fn fix_apply_cn_cdn(state: &HomePanelState) -> HttpResponse {
    let path = &state.info.config_path;
    let base = path.parent().unwrap_or_else(|| Path::new("."));
    let current = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) => {
            return api_error(
                500,
                "config_read_failed",
                &format!("读取配置文件失败（{}）: {err}", path.display()),
            );
        }
    };
    let parsed = match Config::parse_str(&current, base, false) {
        Ok(cfg) => cfg,
        Err(err) => {
            return api_error(
                500,
                "config_invalid",
                &format!("当前配置无法解析：{err:#}"),
            );
        }
    };
    let covers = |entries: &[String], domain: &str| -> bool {
        let domain = domain.trim().trim_end_matches('.').to_ascii_lowercase();
        entries.iter().any(|entry| {
            let entry = entry.trim().trim_end_matches('.').to_ascii_lowercase();
            !entry.is_empty() && (domain == entry || domain.ends_with(&format!(".{entry}")))
        })
    };
    let mut merged = parsed.router_overrides.domestic.clone();
    let mut added: Vec<String> = Vec::new();
    for domain in crate::netcheck::CN_CDN_PRESET {
        if !covers(&merged, domain) {
            merged.push((*domain).to_string());
            added.push((*domain).to_string());
        }
    }
    if added.is_empty() {
        return json_resp(
            200,
            &json!({ "ok": true, "action": "apply_cn_cdn", "changed": false, "restart_required": false }),
        );
    }
    let updated = crate::config::update_router_overrides_domestic_toml(&current, &merged);
    let parsed2 = match Config::parse_str(&updated, base, false) {
        Ok(cfg) => cfg,
        Err(err) => {
            return api_error(
                500,
                "config_invalid",
                &format!("生成的配置无法通过校验（请检查 router_overrides.domestic 是否多行）：{err:#}"),
            );
        }
    };
    if !crate::netcheck::CN_CDN_PRESET
        .iter()
        .all(|domain| covers(&parsed2.router_overrides.domestic, domain))
    {
        return api_error(500, "config_invalid", "国内 CDN 优化域名未能写入配置");
    }
    if let Err(err) = crate::secure::write_atomic(path, updated.as_bytes(), 0o600) {
        return api_error(
            500,
            "config_write_failed",
            &format!("写入配置文件失败（{}）: {err:#}", path.display()),
        );
    }
    state.reload_notify.notify_one();
    let cleared = state.resolver.cache.clear_all();
    info!(?added, cleared, "网络体检：已应用国内 CDN 域名覆盖并清空 DNS 缓存");
    json_resp(
        200,
        &json!({
            "ok": true,
            "action": "apply_cn_cdn",
            "changed": true,
            "restart_required": false,
            "added": added,
            "cleared": cleared,
        }),
    )
}

fn fix_enable_optimistic(state: &HomePanelState) -> HttpResponse {
    let path = &state.info.config_path;
    let base = path.parent().unwrap_or_else(|| Path::new("."));
    let current = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) => {
            return api_error(
                500,
                "config_read_failed",
                &format!("读取配置文件失败（{}）: {err}", path.display()),
            );
        }
    };
    let updated = crate::config::update_cache_optimistic_toml(&current, true);
    if updated == current {
        return json_resp(
            200,
            &json!({ "ok": true, "action": "enable_optimistic", "changed": false, "restart_required": true }),
        );
    }
    let parsed = match Config::parse_str(&updated, base, false) {
        Ok(cfg) => cfg,
        Err(err) => {
            return api_error(
                500,
                "config_invalid",
                &format!("生成的配置无法通过校验：{err:#}"),
            );
        }
    };
    if !parsed.cache.optimistic {
        return api_error(500, "config_invalid", "乐观缓存配置未能写入");
    }
    if let Err(err) = crate::secure::write_atomic(path, updated.as_bytes(), 0o600) {
        return api_error(
            500,
            "config_write_failed",
            &format!("写入配置文件失败（{}）: {err:#}", path.display()),
        );
    }
    state.reload_notify.notify_one();
    info!("网络体检：已写入 cache.optimistic=true（需要重启后生效）");
    json_resp(
        200,
        &json!({
            "ok": true,
            "action": "enable_optimistic",
            "changed": true,
            "restart_required": true,
            "message": "已把乐观缓存写入配置；重启 Home 后生效",
        }),
    )
}

async fn handle_experience_check(req: &Req, state: &HomePanelState) -> HttpResponse {
    #[derive(Deserialize)]
    struct ExperienceReq {
        #[serde(default)]
        domains: Option<Vec<String>>,
        #[serde(default)]
        full_page: bool,
    }
    let body: ExperienceReq = match req.json() {
        Ok(body) => body,
        Err(resp) => return resp,
    };
    let domains = match crate::experience::normalize_domains(body.domains.as_deref()) {
        Ok(domains) => domains,
        Err(message) => return api_error(400, "invalid_domains", &message),
    };
    let report =
        crate::experience::run_experience(state.resolver.clone(), domains, body.full_page).await;
    json_resp(200, &json!({"ok": true, "report": report}))
}

fn openwrt_setup_json(state: &HomePanelState) -> Value {
    if crate::autostart::platform() != "openwrt" {
        return Value::Null;
    }
    let direct = Path::new("/etc/nsgogogo-home/nsgg-dns-preempt.nft").exists();
    let dnsmasq_cfg = std::fs::read_to_string("/etc/config/dhcp").unwrap_or_default();
    let dnsmasq_conf = std::fs::read_to_string("/etc/dnsmasq.conf").unwrap_or_default();
    let needle = format!("127.0.0.1#{}", state.info.dns_port);
    let dnsmasq = dnsmasq_cfg.contains(&needle) || dnsmasq_conf.contains(&needle);
    let mode = if direct {
        "direct"
    } else if dnsmasq {
        "dnsmasq"
    } else {
        "unknown"
    };
    json!({ "mode": mode })
}

fn handle_queries_export(req: &Req, state: &HomePanelState) -> HttpResponse {
    let mut out = String::from(
        "timestamp_ms,client_ip,qname,qtype,rcode,latency_ms,source,answers,error,rule,group,upstream,selection,hedge,fallback,cache_ms,upstream_ms,total_ms\n",
    );
    if let Some(log) = &state.query_log {
        let filter = query_filter_from_req(req);
        let (_, _, entries) = log.entries_owned(log.max_entries());
        for entry in entries {
            if !query_entry_matches(&entry, &filter) {
                continue;
            }
            let answers = entry
                .answers
                .iter()
                .map(|answer| {
                    format!(
                        "{} {} {} {}",
                        answer.name, answer.rtype, answer.ttl, answer.value
                    )
                })
                .collect::<Vec<_>>()
                .join("; ");
            let trace = entry.trace.as_ref();
            let trace_opt = |v: Option<&str>| csv_escape(v.unwrap_or(""));
            out.push_str(&format!(
                "{},{},{},{},{},{:.2},{},{},{},{},{},{},{},{},{},{},{},{}\n",
                entry.ts_ms,
                csv_escape(&entry.client_ip),
                csv_escape(&entry.qname),
                csv_escape(&entry.qtype),
                csv_escape(&entry.rcode),
                entry.latency_ms,
                csv_escape(entry.source),
                csv_escape(&answers),
                csv_escape(entry.error.as_deref().unwrap_or("")),
                trace_opt(trace.and_then(|t| t.rule.as_deref())),
                trace_opt(trace.and_then(|t| t.group.as_deref())),
                trace_opt(trace.and_then(|t| t.upstream.as_deref())),
                trace_opt(trace.and_then(|t| t.selection.as_deref())),
                trace.is_some_and(|t| t.hedge),
                trace.is_some_and(|t| t.fallback),
                trace.and_then(|t| t.cache_ms).map(|v| format!("{v:.2}")).unwrap_or_default(),
                trace.and_then(|t| t.upstream_ms).map(|v| format!("{v:.2}")).unwrap_or_default(),
                trace.and_then(|t| t.total_ms).map(|v| format!("{v:.2}")).unwrap_or_default(),
            ));
        }
    }
    HttpResponse::new(200, "text/csv; charset=utf-8", out.into_bytes()).header(
        "Content-Disposition",
        "attachment; filename=\"nsgogogo-home-queries.csv\"",
    )
}

fn upstreams_json(state: &HomePanelState, settings: &HomeSettings) -> Value {
    let stats = state.resolver.pool.load_full().stats();
    let rows: Vec<Value> = settings
        .upstreams
        .iter()
        .map(|up| {
            let live = stats.iter().find(|stat| stat.name == up.name);
            json!({
                "id": up.id,
                "name": up.name,
                "group": up.group,
                "protocol": up.protocol,
                "address": up.address,
                "bootstrap": up.bootstrap,
                "ecs": up.ecs,
                "proxy": up.proxy,
                "stats": live,
            })
        })
        .collect();
    json!({
        "ok": true,
        "upstreams": rows,
        "presets": upstream_presets(),
    })
}

fn upstream_presets() -> Value {
    json!([
        {"id": "alidns_doh", "group": "domestic", "protocol": "doh", "address": "https://dns.alidns.com/dns-query", "bootstrap": "223.5.5.5:443", "label": "AliDNS 阿里 DoH"},
        {"id": "dnspod_doh", "group": "domestic", "protocol": "doh", "address": "https://doh.pub/dns-query", "bootstrap": "1.12.12.12:443", "label": "DNSPod 腾讯 DoH"},
        {"id": "dns360_doh", "group": "domestic", "protocol": "doh", "address": "https://doh.360.cn/dns-query", "bootstrap": "101.226.4.6:443", "label": "360 安全 DNS DoH"},
        {"id": "alidns_dot", "group": "domestic", "protocol": "dot", "address": "dns.alidns.com", "bootstrap": "223.5.5.5:853", "label": "AliDNS 阿里 DoT"},
        {"id": "alidns_udp", "group": "domestic", "protocol": "udp", "address": "223.5.5.5:53", "bootstrap": "223.5.5.5:53", "label": "AliDNS 阿里 UDP（明文直连）"},
        {"id": "dnspod_udp", "group": "domestic", "protocol": "udp", "address": "119.29.29.29:53", "bootstrap": "119.29.29.29:53", "label": "DNSPod 腾讯 UDP（明文直连）"},
        {"id": "cloudflare_doh", "group": "foreign", "protocol": "doh", "address": "https://cloudflare-dns.com/dns-query", "bootstrap": "1.1.1.1:443", "label": "Cloudflare DoH"},
        {"id": "google_doh", "group": "foreign", "protocol": "doh", "address": "https://dns.google/dns-query", "bootstrap": "8.8.8.8:443", "label": "Google DoH"},
        {"id": "quad9_doh", "group": "foreign", "protocol": "doh", "address": "https://dns.quad9.net/dns-query", "bootstrap": "9.9.9.9:443", "label": "Quad9 DoH"},
        {"id": "adguard_doh", "group": "foreign", "protocol": "doh", "address": "https://dns.adguard-dns.com/dns-query", "bootstrap": "94.140.14.14:443", "label": "AdGuard DoH"}
    ])
}

fn load_settings(state: &HomePanelState) -> std::result::Result<HomeSettings, String> {
    HomeSettings::load_or_from_config(&state.info.settings_path, &state.base_config)
        .map_err(|err| err.to_string())
}

fn handle_upstreams(state: &HomePanelState) -> HttpResponse {
    match load_settings(state) {
        Ok(settings) => json_resp(200, &upstreams_json(state, &settings)),
        Err(err) => api_error(500, "settings_invalid", &err),
    }
}

fn settings_error_code(err: &str) -> &'static str {
    if err.contains("国内上游") || err.contains("国外上游") {
        "last_in_group"
    } else if err.contains("重复") {
        "duplicate"
    } else if err.contains("引导") || err.contains("bootstrap") {
        "invalid_bootstrap"
    } else if err.contains("代理") {
        "invalid_proxy"
    } else if err.contains("地址")
        || err.contains("主机名")
        || err.contains("URL")
        || err.contains("https://")
    {
        "invalid_address"
    } else if err.contains("协议") {
        "invalid_protocol"
    } else {
        "invalid_settings"
    }
}

async fn persist_settings(
    state: &HomePanelState,
    settings: &HomeSettings,
) -> std::result::Result<(), HttpResponse> {
    if let Err(err) = settings.validate() {
        return Err(api_error(400, settings_error_code(&err), &err));
    }
    if let Err(err) = settings.save(&state.info.settings_path) {
        return Err(api_error(500, "save_failed", &err.to_string()));
    }
    state.reload_notify.notify_one();
    Ok(())
}

async fn handle_upstream_save(req: &Req, state: &HomePanelState) -> HttpResponse {
    #[derive(Deserialize)]
    struct SaveReq {
        #[serde(default)]
        id: Option<String>,
        group: String,
        protocol: String,
        address: String,
        #[serde(default)]
        bootstrap: Option<String>,
        #[serde(default)]
        ecs: Option<bool>,
        #[serde(default)]
        proxy: Option<String>,
    }
    let body: SaveReq = match req.json() {
        Ok(body) => body,
        Err(resp) => return resp,
    };
    let mut candidate = HomeUpstream {
        id: body.id.clone().unwrap_or_default().trim().to_string(),
        name: String::new(),
        group: body.group.trim().to_ascii_lowercase(),
        protocol: body.protocol.trim().to_ascii_lowercase(),
        address: body.address.trim().to_string(),
        bootstrap: body.bootstrap.unwrap_or_default().trim().to_string(),
        ecs: body.ecs.unwrap_or(true),
        proxy: body.proxy.unwrap_or_default().trim().to_string(),
    };
    if !matches!(candidate.group.as_str(), "domestic" | "foreign") {
        return api_error(
            400,
            "invalid_group",
            "分组只能是国内（domestic）或国外（foreign）",
        );
    }
    let normalized = match normalize_upstream(&candidate) {
        Ok(up) => up,
        Err(err) => {
            let code = settings_error_code(&err);
            return api_error(400, code, &err);
        }
    };
    candidate = normalized;
    let requested_bootstrap = candidate.bootstrap.clone();
    let normalized_bootstrap = match resolve_bootstrap(&candidate).await {
        Ok(value) => value,
        Err(err) => return api_error(400, "invalid_bootstrap", &err),
    };
    let preset = preset_bootstrap(&candidate);
    let custom_for_preset = preset
        .as_deref()
        .is_some_and(|preset| preset != normalized_bootstrap);
    candidate.bootstrap = if custom_for_preset {
        // 内置预设域名（如 doh.pub）常见的解析 IP 未必提供 DoH/DoT：实测当前引导 IP，
        // 不连通就自动尝试推荐节点，避免保存后测试连接必定报“上游 xx 查询失败”。
        match bootstrap_candidates(&candidate).await {
            Ok(candidates) => {
                let mut chosen = normalized_bootstrap.clone();
                for candidate_bs in candidates.iter().take(2) {
                    if probe_upstream_query(&candidate, candidate_bs, state)
                        .await
                        .is_ok()
                    {
                        chosen = candidate_bs.clone();
                        break;
                    }
                }
                chosen
            }
            Err(err) => return api_error(400, "invalid_bootstrap", &err),
        }
    } else {
        normalized_bootstrap
    };
    if !requested_bootstrap.is_empty() && requested_bootstrap != candidate.bootstrap {
        info!(
            address = %candidate.address,
            from = %requested_bootstrap,
            to = %candidate.bootstrap,
            "引导 IP 连接不通，已自动改用可用节点"
        );
    }

    let _guard = state.settings_guard.lock().await;
    let mut settings = match load_settings(state) {
        Ok(settings) => settings,
        Err(err) => return api_error(500, "settings_invalid", &err),
    };
    let existing_index = if candidate.id.is_empty() {
        None
    } else {
        match settings.upstreams.iter().position(|u| u.id == candidate.id) {
            Some(index) => Some(index),
            None => return api_error(404, "not_found", "未找到要修改的上游"),
        }
    };
    match existing_index {
        Some(index) => {
            let preserve = settings.upstreams[index].clone();
            candidate.id = preserve.id;
            candidate.name = preserve.name;
            settings.upstreams[index] = candidate.clone();
        }
        None => {
            let id = crate::home_settings::new_id(&settings.upstreams);
            candidate.id = id.clone();
            candidate.name = id;
            settings.upstreams.push(candidate.clone());
        }
    }
    if let Err(resp) = persist_settings(state, &settings).await {
        return resp;
    }
    info!(
        id = %candidate.id,
        group = %candidate.group,
        protocol = %candidate.protocol,
        address = %candidate.address,
        "上游配置已保存，触发热重载"
    );
    let mut payload = upstreams_json(state, &settings);
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("saved".to_string(), json!(candidate));
        obj.insert("message".to_string(), json!("已保存，正在热重载"));
    }
    json_resp(200, &payload)
}

async fn handle_upstream_delete(req: &Req, state: &HomePanelState) -> HttpResponse {
    #[derive(Deserialize)]
    struct DeleteReq {
        id: String,
    }
    let body: DeleteReq = match req.json() {
        Ok(body) => body,
        Err(resp) => return resp,
    };
    let _guard = state.settings_guard.lock().await;
    let mut settings = match load_settings(state) {
        Ok(settings) => settings,
        Err(err) => return api_error(500, "settings_invalid", &err),
    };
    let Some(index) = settings
        .upstreams
        .iter()
        .position(|u| u.id == body.id.trim())
    else {
        return api_error(404, "not_found", "未找到要删除的上游");
    };
    let group = settings.upstreams[index].group.clone();
    let group_count = settings
        .upstreams
        .iter()
        .filter(|u| u.group == group)
        .count();
    if group_count <= 1 {
        return api_error(400, "last_in_group", "每个分组至少需要保留一个上游");
    }
    let removed = settings.upstreams.remove(index);
    if let Err(resp) = persist_settings(state, &settings).await {
        return resp;
    }
    info!(id = %removed.id, group = %removed.group, "上游已删除，触发热重载");
    let mut payload = upstreams_json(state, &settings);
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("deleted".to_string(), json!(removed.id));
        obj.insert("message".to_string(), json!("已删除，正在热重载"));
    }
    json_resp(200, &payload)
}

async fn handle_upstream_reset(state: &HomePanelState) -> HttpResponse {
    let _guard = state.settings_guard.lock().await;
    let mut settings = match load_settings(state) {
        Ok(settings) => settings,
        Err(err) => return api_error(500, "settings_invalid", &err),
    };
    settings.upstreams = default_upstreams();
    if let Err(resp) = persist_settings(state, &settings).await {
        return resp;
    }
    info!("上游列表已恢复默认预设，触发热重载");
    let mut payload = upstreams_json(state, &settings);
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("message".to_string(), json!("已恢复默认上游，正在热重载"));
    }
    json_resp(200, &payload)
}

async fn probe_upstream_query(
    candidate: &HomeUpstream,
    bootstrap: &str,
    state: &HomePanelState,
) -> Result<(hickory_server::proto::op::Message, f64), String> {
    let name = "home-test-upstream".to_string();
    let (url, host) = match candidate.protocol.as_str() {
        "doh" | "doh3" => (Some(candidate.address.clone()), None),
        _ => (None, Some(candidate.address.clone())),
    };
    let upstream_cfg = crate::config::UpstreamConfig {
        name: name.clone(),
        protocol: candidate.protocol.clone(),
        url,
        host,
        bootstrap: bootstrap.to_string(),
        ecs: candidate.ecs,
        timeout_ms: 2500,
        proxy: if candidate.proxy.trim().is_empty() {
            None
        } else {
            Some(candidate.proxy.trim().to_string())
        },
    };
    let groups = crate::config::GroupsConfig {
        domestic: vec![name.clone()],
        foreign: vec![name.clone()],
        custom: HashMap::new(),
    };
    let ecs = EcsSettings::from_config(&state.base_config.ecs)
        .map_err(|err| err.to_string())?
        .with_enabled(false);
    let pool = crate::upstream::UpstreamPool::new(
        std::slice::from_ref(&upstream_cfg),
        &groups,
        ecs,
        &state.base_config.performance,
    )
    .map_err(|err| err.to_string())?;
    let qname = hickory_server::proto::rr::Name::from_ascii("example.com.")
        .map_err(|err| err.to_string())?;
    let mut msg = hickory_server::proto::op::Message::new(
        rand::random::<u16>(),
        hickory_server::proto::op::MessageType::Query,
        hickory_server::proto::op::OpCode::Query,
    );
    msg.add_query(hickory_server::proto::op::Query::query(
        qname,
        hickory_server::proto::rr::RecordType::A,
    ));
    msg.metadata.recursion_desired = true;
    let started = Instant::now();
    let result = tokio::time::timeout(
        Duration::from_secs(4),
        pool.query_group(
            "domestic",
            &msg,
            "127.0.0.1"
                .parse::<IpAddr>()
                .unwrap_or(IpAddr::from([127, 0, 0, 1])),
        ),
    )
    .await;
    match result {
        Ok(Ok(response)) => {
            let latency_ms = (started.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
            Ok((response, latency_ms))
        }
        Ok(Err(err)) => Err(format!("{err:#}")),
        Err(_) => Err("测试查询超时（4 秒）".to_string()),
    }
}

async fn handle_upstream_test(req: &Req, state: &HomePanelState) -> HttpResponse {
    #[derive(Deserialize)]
    struct TestReq {
        group: String,
        protocol: String,
        address: String,
        #[serde(default)]
        bootstrap: Option<String>,
        #[serde(default)]
        ecs: Option<bool>,
        #[serde(default)]
        proxy: Option<String>,
    }
    let body: TestReq = match req.json() {
        Ok(body) => body,
        Err(resp) => return resp,
    };
    let group = body.group.trim().to_ascii_lowercase();
    let mut candidate = HomeUpstream {
        id: "test".into(),
        name: "test".into(),
        group: if group == "foreign" {
            "foreign".into()
        } else {
            "domestic".into()
        },
        protocol: body.protocol.trim().to_ascii_lowercase(),
        address: body.address.trim().to_string(),
        bootstrap: body.bootstrap.unwrap_or_default().trim().to_string(),
        ecs: body.ecs.unwrap_or(true),
        proxy: body.proxy.unwrap_or_default().trim().to_string(),
    };
    candidate = match normalize_upstream(&candidate) {
        Ok(up) => up,
        Err(err) => {
            let code = settings_error_code(&err);
            return api_error(400, code, &err);
        }
    };
    let candidates = match bootstrap_candidates(&candidate).await {
        Ok(value) => value,
        Err(err) => return api_error(400, "invalid_bootstrap", &err),
    };
    let mut last_error = "没有可用的引导 IP".to_string();
    let mut last_bootstrap = candidates.first().cloned().unwrap_or_default();
    for test_bootstrap in &candidates {
        last_bootstrap = test_bootstrap.clone();
        match probe_upstream_query(&candidate, test_bootstrap, state).await {
            Ok((response, latency_ms)) => {
                let rcode = format!("{:?}", response.metadata.response_code).to_ascii_uppercase();
                let answers: Vec<String> = response
                    .answers
                    .iter()
                    .filter(|record| record.record_type() != hickory_server::proto::rr::RecordType::OPT)
                    .take(3)
                    .map(|record| format!("{} {}", record.record_type(), record.data))
                    .collect();
                let answer_count = response
                    .answers
                    .iter()
                    .filter(|record| record.record_type() != hickory_server::proto::rr::RecordType::OPT)
                    .count();
                let ok = rcode == "NOERROR";
                return json_resp(
                    200,
                    &json!({
                        "ok": true,
                        "reachable": ok,
                        "latency_ms": latency_ms,
                        "rcode": rcode,
                        "answer_count": answer_count,
                        "answers": answers,
                        "bootstrap": test_bootstrap,
                        "address": candidate.address,
                    }),
                );
            }
            Err(err) => {
                last_error = err;
            }
        }
    }
    json_resp(
        200,
        &json!({
            "ok": true,
            "reachable": false,
            "error": last_error,
            "bootstrap": last_bootstrap,
            "address": candidate.address,
        }),
    )
}

fn rules_target_path(cfg: &Config) -> PathBuf {
    cfg.router
        .domestic_files
        .first()
        .map(PathBuf::from)
        .unwrap_or_else(|| cfg.home.data_dir.join("domestic-domains.txt"))
}

/// 当前生效的国内规则下载地址：优先读取磁盘 config.toml（面板修改 rules_url 后无需重启即可看到），
/// 读取/校验失败时回退启动时的配置。
fn effective_rules_url(state: &HomePanelState) -> String {
    let path = &state.info.config_path;
    let base = path.parent().unwrap_or_else(|| Path::new("."));
    if let Ok(text) = std::fs::read_to_string(path)
        && let Ok(cfg) = Config::parse_str(&text, base, false)
        && !cfg.update.rules_url.trim().is_empty()
    {
        return cfg.update.rules_url.trim().to_string();
    }
    state.base_config.update.rules_url.trim().to_string()
}

fn validate_rules_source_url(url: &str) -> std::result::Result<(), String> {
    if url.len() > 2048 {
        return Err("规则地址过长（上限 2048 字符）".to_string());
    }
    let parsed: reqwest::Url = url
        .parse()
        .map_err(|_| "规则地址不是合法 URL".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err("规则地址必须是带主机名的 http:// 或 https:// 地址".to_string());
    }
    Ok(())
}

fn rules_info_json(state: &HomePanelState) -> Value {
    let cfg = &state.base_config;
    let target = rules_target_path(cfg);
    let updated_ms = std::fs::metadata(&target)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let source = if !cfg.router.domestic_files.is_empty() {
        "config"
    } else if target.is_file() {
        "manual"
    } else {
        "embedded"
    };
    json!({
        "count": state.resolver.router.load().len(),
        "url": effective_rules_url(state),
        "path": target.display().to_string(),
        "source": source,
        "updated_ms": updated_ms,
    })
}

async fn handle_rules_update(req: &Req, state: &HomePanelState) -> HttpResponse {
    const MAX_RULES_BYTES: usize = 8 * 1024 * 1024;
    #[derive(Deserialize)]
    struct RulesUpdateReq {
        #[serde(default)]
        url: Option<String>,
    }
    let requested_url = if req.body.iter().all(|byte| byte.is_ascii_whitespace()) {
        None
    } else {
        match req.json::<RulesUpdateReq>() {
            Ok(body) => body.url,
            Err(resp) => return resp,
        }
    };
    let url = requested_url
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| effective_rules_url(state));
    if let Err(err) = validate_rules_source_url(&url) {
        return api_error(400, "invalid_rules_url", &err);
    }
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(45))
        .connect_timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::limited(3))
        .user_agent(concat!("NSGoGoGo-Home/", env!("CARGO_PKG_VERSION")))
        .build()
    {
        Ok(client) => client,
        Err(err) => return api_error(500, "rules_update_failed", &format!("创建下载客户端失败: {err}")),
    };
    let mut resp = match client.get(&url).send().await {
        Ok(resp) => resp,
        Err(err) => return api_error(400, "rules_update_failed", &format!("下载规则失败: {err}")),
    };
    if !resp.status().is_success() {
        return api_error(
            400,
            "rules_update_failed",
            &format!("规则地址返回 HTTP {}", resp.status()),
        );
    }
    if resp.content_length().is_some_and(|len| len > MAX_RULES_BYTES as u64) {
        return api_error(400, "rules_update_failed", "规则文件过大（上限 8 MB）");
    }
    let mut bytes = Vec::new();
    loop {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                if bytes.len() + chunk.len() > MAX_RULES_BYTES {
                    return api_error(400, "rules_update_failed", "规则文件过大（上限 8 MB）");
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(err) => {
                return api_error(400, "rules_update_failed", &format!("下载规则中断: {err}"));
            }
        }
    }
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(_) => return api_error(400, "invalid_rules", "规则文件不是有效的 UTF-8 文本"),
    };
    let count = match crate::router::validate_domestic_rules(&text) {
        Ok(count) => count,
        Err(err) => return api_error(400, "invalid_rules", &format!("规则文件校验失败: {err}")),
    };
    // 下载与格式校验均通过后，把选择的规则来源写回 config.toml（保留注释/其他配置）。
    let config_path = &state.info.config_path;
    let config_base = config_path.parent().unwrap_or_else(|| Path::new("."));
    let current_cfg_text = match std::fs::read_to_string(config_path) {
        Ok(text) => text,
        Err(err) => {
            return api_error(
                500,
                "rules_update_failed",
                &format!("读取配置文件失败（{}）：{err}", config_path.display()),
            );
        }
    };
    if effective_rules_url(state) != url {
        let updated = crate::config::update_rules_url_toml(&current_cfg_text, &url);
        if let Err(err) = Config::parse_str(&updated, config_base, false) {
            return api_error(
                400,
                "invalid_rules_url",
                &format!("保存规则来源后的配置校验失败: {err:#}"),
            );
        }
        if let Err(err) = crate::secure::write_atomic(config_path, updated.as_bytes(), 0o600) {
            return api_error(
                500,
                "rules_update_failed",
                &format!("保存规则来源失败: {err:#}"),
            );
        }
        info!(%url, "国内规则来源已保存到 config.toml");
    }
    let target = rules_target_path(&state.base_config);
    if let Err(err) = crate::secure::write_atomic(&target, text.as_bytes(), 0o640) {
        return api_error(
            500,
            "rules_update_failed",
            &format!("保存规则文件失败: {err}"),
        );
    }
    state.reload_notify.notify_one();
    info!(path = %target.display(), count, %url, "国内域名规则已通过面板手动更新，等待热重载");
    json_resp(
        200,
        &json!({
            "ok": true,
            "count": count,
            "path": target.display().to_string(),
            "url": url,
            "message": "规则已更新，正在热重载",
        }),
    )
}

async fn handle_update_check(state: &HomePanelState) -> HttpResponse {
    match state.update.check_now().await {
        Ok(status) => json_resp(200, &json!({"ok": true, "status": status})),
        Err(err) => api_error(400, "update_check_failed", &err),
    }
}

async fn handle_update_apply(state: &HomePanelState) -> HttpResponse {
    match state.update.apply_now().await {
        Ok((status, updated)) => json_resp(
            200,
            &json!({
                "ok": true,
                "updated": updated,
                "status": status,
                "message": if updated { "更新已安装" } else { "当前已是最新版本" },
            }),
        ),
        Err(err) => api_error(400, "update_apply_failed", &err),
    }
}

async fn handle_update_settings(req: &Req, state: &HomePanelState) -> HttpResponse {
    #[derive(Deserialize)]
    struct UpdateSettingsReq {
        enabled: bool,
        #[serde(default)]
        manifest_url: String,
        auto_install: bool,
    }
    let body: UpdateSettingsReq = match req.json() {
        Ok(body) => body,
        Err(resp) => return resp,
    };
    let manifest_url = body.manifest_url.trim().to_string();
    if !manifest_url.is_empty() {
        let Ok(parsed) = manifest_url.parse::<reqwest::Url>() else {
            return api_error(400, "invalid_url", "更新清单地址格式无效");
        };
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return api_error(
                400,
                "invalid_url",
                "更新清单地址必须是 http:// 或 https:// 地址",
            );
        }
    }
    let _guard = state.settings_guard.lock().await;
    let mut settings = match load_settings(state) {
        Ok(settings) => settings,
        Err(err) => return api_error(500, "settings_invalid", &err),
    };
    settings.update = Some(HomeUpdateSettings {
        enabled: body.enabled,
        manifest_url: manifest_url.clone(),
        auto_install: body.auto_install,
    });
    if let Err(resp) = persist_settings(state, &settings).await {
        return resp;
    }
    state
        .update
        .set_config(body.enabled, &manifest_url, body.auto_install);
    json_resp(
        200,
        &json!({
            "ok": true,
            "status": state.update.snapshot(),
            "message": "自动更新设置已保存",
        }),
    )
}

fn handle_system(state: &HomePanelState) -> HttpResponse {
    let _ = crate::autostart::ensure_healthy(&state.info.config_path);
    let cfg = &state.base_config;
    let router = state.resolver.router.load();
    let upstream_count = state.resolver.pool.load_full().names().len();
    json_resp(
        200,
        &json!({
            "ok": true,
            "service": "NSGoGoGo Home",
            "version": state.info.version,
            "arch": current_arch(),
            "started_at_ms": unix_ms().saturating_sub(state.started.elapsed().as_millis() as u64),
            "uptime_secs": state.started.elapsed().as_secs(),
            "home": {
                "listen": state.info.listen,
                "dns_port": state.info.dns_port,
                "panel_listen": state.info.panel_listen,
                "panel_port": state.info.panel_port,
                "data_dir": state.info.data_dir,
                "language": state.info.language,
                "config_path": state.info.config_path,
                "settings_path": state.info.settings_path,
                "addresses": local_addresses(),
            },
            "counts": {
                "domestic_rules": router.len(),
                "router_overrides": router.override_count(),
                "upstreams": upstream_count,
                "hosts": cfg.hosts.len(),
            },
            "query_log": {
                "enabled": state.query_log.is_some(),
                "max_entries": state.query_log.as_ref().map(|log| log.max_entries()).unwrap_or(0),
                "geo_enabled": state.query_log.as_ref().map(|log| log.geo_enabled()).unwrap_or(false),
            },
            "update": state.update.snapshot(),
            "platform": crate::autostart::platform(),
            "autostart": crate::autostart::status(&state.info.config_path),
            "launcher_log": crate::autostart::launcher_log_tail(12),
            "panel_managed_by_launcher": cfg!(windows),
            "config_path": state.info.config_path,
            "openwrt_setup": openwrt_setup_json(state),
        }),
    )
}


fn handle_autostart_get(state: &HomePanelState) -> HttpResponse {
    let _ = crate::autostart::ensure_healthy(&state.info.config_path);
    json_resp(
        200,
        &json!({
            "ok": true,
            "autostart": crate::autostart::status(&state.info.config_path),
            "platform": crate::autostart::platform(),
        }),
    )
}

fn handle_autostart_set(req: &Req, state: &HomePanelState) -> HttpResponse {
    #[derive(Deserialize)]
    struct AutostartReq {
        enabled: bool,
    }
    let body: AutostartReq = match req.json() {
        Ok(body) => body,
        Err(resp) => return resp,
    };
    match crate::autostart::set(body.enabled, &state.info.config_path) {
        Ok(status) => json_resp(200, &json!({"ok": true, "autostart": status})),
        Err(err) => api_error(400, "autostart_failed", &err),
    }
}

fn handle_restart() -> HttpResponse {
    #[cfg(windows)]
    {
        // 先让响应发送给浏览器，再通知主循环优雅收尾；启动器收到退出码 75 后自动重新拉起服务。
        tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_millis(350)).await;
            crate::request_restart();
            crate::request_shutdown();
        });
        json_resp(
            200,
            &json!({"ok": true, "message": "服务正在重启，稍候刷新页面即可"}),
        )
    }
    #[cfg(not(windows))]
    {
        api_error(
            400,
            "unsupported",
            "当前平台不支持在网页内重启服务；请通过 systemd、procd 或系统服务管理器重启 NSGoGoGo Home",
        )
    }
}

/// 网页中修改网页面板端口（所有平台可用；与 Windows 启动小窗口共用 config.toml 的 home.panel_port）。
/// - Windows：写入配置后子进程以退出码 75 结束，启动器重新读取配置、更新小窗口端口并拉起新端口；前端自动跳转。
/// - Linux/OpenWrt：写入配置并提示重启服务生效。
fn handle_panel_port_set(req: &Req, state: &HomePanelState) -> HttpResponse {
    #[derive(Deserialize)]
    struct PanelPortReq {
        port: u32,
    }
    let body: PanelPortReq = match req.json() {
        Ok(body) => body,
        Err(resp) => return resp,
    };
    if body.port == 0 || body.port > u16::MAX as u32 {
        return api_error(400, "invalid_panel_port", "网页端口必须是 1–65535 之间的整数");
    }
    let port = body.port as u16;
    if port == state.base_config.home.dns_port {
        return api_error(
            400,
            "panel_port_conflict_dns",
            &format!("网页端口不能与 DNS 端口 {} 相同", state.base_config.home.dns_port),
        );
    }
    if port == state.info.panel_port {
        return api_error(400, "panel_port_unchanged", "网页端口与当前端口相同，无需修改");
    }
    let listen_raw = state.info.panel_listen.trim();
    let listen_for_bind = listen_raw.trim_start_matches('[').trim_end_matches(']');
    let listen_ip: IpAddr = listen_for_bind
        .parse()
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    let bind_addr = SocketAddr::new(listen_ip, port);
    if let Err(err) = std::net::TcpListener::bind(bind_addr) {
        let (code, msg) = if err.kind() == std::io::ErrorKind::AddrInUse {
            ("panel_port_in_use", format!("端口 {port} 已被其他程序占用，请换一个端口"))
        } else {
            ("panel_port_unavailable", format!("无法使用端口 {port}：{err}"))
        };
        return api_error(400, code, &msg);
    }
    let path = &state.info.config_path;
    let base = path.parent().unwrap_or_else(|| Path::new("."));
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) => {
            return api_error(
                500,
                "config_read_failed",
                &format!("读取配置文件失败（{}）：{err}", path.display()),
            );
        }
    };
    let updated = crate::config::update_home_panel_toml(
        &text,
        &state.base_config.home.panel_listen,
        port,
    );
    if let Err(err) = Config::parse_str(&updated, base, false) {
        return api_error(400, "config_invalid", &format!("更新网页端口后的配置校验失败：{err:#}"));
    }
    if let Err(err) = crate::secure::write_atomic(path, updated.as_bytes(), 0o600) {
        return api_error(
            500,
            "config_write_failed",
            &format!("写入配置文件失败（{}）：{err:#}", path.display()),
        );
    }
    state.reload_notify.notify_one();
    info!(port, current = state.info.panel_port, "面板网页端口已更新到配置");
    #[cfg(windows)]
    {
        // 让响应先发送给浏览器，再通知启动器切换新端口并重启服务进程。
        tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_millis(700)).await;
            crate::request_restart();
            crate::request_shutdown();
        });
    }
    let restarting = cfg!(windows);
    let url = if restarting {
        format!("http://127.0.0.1:{port}")
    } else {
        String::new()
    };
    json_resp(
        200,
        &json!({
            "ok": true,
            "port": port,
            "restarting": restarting,
            "restart_required": !restarting,
            "url": url,
            "message": if restarting {
                "网页端口已修改，正在重启服务并切换端口"
            } else {
                "网页端口已保存，重启服务后生效"
            },
        }),
    )
}

fn handle_config_get(state: &HomePanelState) -> HttpResponse {
    let path = &state.info.config_path;
    match std::fs::read_to_string(path) {
        Ok(content) => json_resp(
            200,
            &json!({
                "ok": true,
                "content": content,
                "config_path": path,
                "platform": crate::autostart::platform(),
                "panel_managed_by_launcher": cfg!(windows),
            }),
        ),
        Err(err) => api_error(
            500,
            "config_read_failed",
            &format!("读取配置文件失败（{}）: {err}", path.display()),
        ),
    }
}

/// 修改后必须重启才生效的配置字段（用于网页提示“重启服务”）。
fn restart_required_fields(old: &Config, new: &Config) -> Vec<&'static str> {
    let mut fields = Vec::new();
    let mut check = |changed: bool, name: &'static str| {
        if changed {
            fields.push(name);
        }
    };
    check(old.home.listen != new.home.listen, "home.listen");
    check(old.home.dns_port != new.home.dns_port, "home.dns_port");
    check(
        old.home.panel_listen != new.home.panel_listen,
        "home.panel_listen",
    );
    check(
        old.home.panel_port != new.home.panel_port,
        "home.panel_port",
    );
    check(old.home.data_dir != new.home.data_dir, "home.data_dir");
    check(
        old.home.trust_ecs_client != new.home.trust_ecs_client,
        "home.trust_ecs_client",
    );
    check(
        old.home.udp_workers != new.home.udp_workers,
        "home.udp_workers",
    );
    check(
        old.home.settings_file != new.home.settings_file,
        "home.settings_file",
    );
    check(
        old.cache.max_entries != new.cache.max_entries
            || old.cache.min_ttl_secs != new.cache.min_ttl_secs
            || old.cache.max_ttl_secs != new.cache.max_ttl_secs
            || old.cache.optimistic != new.cache.optimistic
            || old.cache.stale_secs != new.cache.stale_secs
            || old.cache.stale_policy != new.cache.stale_policy
            || old.cache.stale_verify_timeout_ms != new.cache.stale_verify_timeout_ms
            || old.cache.stale_reply_ttl_secs != new.cache.stale_reply_ttl_secs
            || old.cache.detailed_metrics != new.cache.detailed_metrics
            || old.cache.max_bytes != new.cache.max_bytes
            || old.cache.persist_path != new.cache.persist_path
            || old.cache.persist_interval_secs != new.cache.persist_interval_secs,
        "cache",
    );
    check(
        old.query_log.enabled != new.query_log.enabled
            || old.query_log.max_entries != new.query_log.max_entries
            || old.query_log.geo_enabled != new.query_log.geo_enabled
            || old.query_log.geo_endpoint != new.query_log.geo_endpoint
            || old.query_log.geo_cache_secs != new.query_log.geo_cache_secs,
        "query_log",
    );
    fields
}

fn handle_config_save(req: &Req, state: &HomePanelState) -> HttpResponse {
    #[derive(Deserialize)]
    struct ConfigSaveReq {
        content: String,
    }
    let body: ConfigSaveReq = match req.json() {
        Ok(body) => body,
        Err(resp) => return resp,
    };
    if body.content.len() > 200 * 1024 {
        return api_error(400, "config_too_large", "配置文件过大（上限 200 KiB）");
    }
    if body.content.trim().is_empty() {
        return api_error(400, "config_empty", "配置文件内容不能为空");
    }
    let path = &state.info.config_path;
    let base = path.parent().unwrap_or_else(|| Path::new("."));
    let parsed = match Config::parse_str(&body.content, base, false) {
        Ok(cfg) => cfg,
        Err(err) => {
            return api_error(
                400,
                "config_invalid",
                &format!("配置校验失败：{err:#}"),
            );
        }
    };
    if cfg!(windows)
        && (parsed.home.panel_port != state.base_config.home.panel_port
            || parsed.home.panel_listen != state.base_config.home.panel_listen)
    {
        return api_error(
            400,
            "panel_managed_by_window",
            "Windows 版的网页端口请在「设置 → 启动与访问 → 网页端口」中修改（或使用桌面启动小窗口），完整配置编辑器不能直接改 panel_port / panel_listen。",
        );
    }
    let restart_required = restart_required_fields(&state.base_config, &parsed);
    // 保留原始文本（注释/顺序），原子写入；权限与配置文件一致。
    if let Err(err) = crate::secure::write_atomic(path, body.content.as_bytes(), 0o600) {
        return api_error(
            500,
            "config_write_failed",
            &format!("写入配置文件失败（{}）: {err:#}", path.display()),
        );
    }
    // 触发配置热重载（上游、ACL、ECS、路由、hosts 等立即生效）。
    state.reload_notify.notify_one();
    json_resp(
        200,
        &json!({
            "ok": true,
            "restart_required": !restart_required.is_empty(),
            "restart_required_fields": restart_required,
            "message": if restart_required.is_empty() {
                "配置已保存并热重载"
            } else {
                "配置已保存；监听/缓存/日志等设置需要重启服务后生效"
            },
        }),
    )
}

fn handle_logs(req: &Req) -> HttpResponse {
    let lines = req
        .query_param("lines")
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(200)
        .clamp(1, 1000);
    let entries = crate::logbuf::tail(lines);
    json_resp(
        200,
        &json!({
            "ok": true,
            "lines": entries,
            "count": entries.len(),
            "source": "memory-ring",
        }),
    )
}

/// 面板概览中的 DNS 客户端地址：优先列出本机可用地址（通常 127.0.0.1），
/// 再列出供其他设备使用的局域网地址；OpenWrt 由 dnsmasq 在局域网侧监听 53，
/// 因此保持只列路由器局域网地址。
pub fn split_client_dns_addresses(
    listen: &str,
    platform: &str,
    lan_addresses: Vec<String>,
) -> (Vec<String>, Vec<String>) {
    fn dedup(items: Vec<String>) -> Vec<String> {
        let mut out = Vec::new();
        for item in items {
            if !item.is_empty() && !out.contains(&item) {
                out.push(item);
            }
        }
        out
    }
    let lan_addresses: Vec<String> = lan_addresses
        .into_iter()
        .filter(|addr| addr != "127.0.0.1" && addr != "::1")
        .collect();
    if platform == "openwrt" {
        return (Vec::new(), dedup(lan_addresses));
    }
    let listen = listen.trim();
    let bind = listen.split('%').next().unwrap_or(listen);
    let bind = bind
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(bind)
        .to_ascii_lowercase();
    let mut local = Vec::new();
    let mut others = Vec::new();
    match bind.as_str() {
        "" | "*" | "0.0.0.0" => {
            local.push("127.0.0.1".to_string());
            others = lan_addresses;
        }
        "::" => {
            local.push("::1".to_string());
            others = lan_addresses;
        }
        "localhost" => local.push("127.0.0.1".to_string()),
        _ => match bind.parse::<IpAddr>() {
            Ok(ip) if ip.is_loopback() => local.push(ip.to_string()),
            Ok(ip) if ip.is_unspecified() => {
                local.push(if ip.is_ipv4() { "127.0.0.1" } else { "::1" }.to_string());
                others = lan_addresses;
            }
            Ok(ip) => others.push(ip.to_string()),
            Err(_) => {
                local.push("127.0.0.1".to_string());
                others = lan_addresses;
            }
        },
    }
    let local = dedup(local);
    let others = dedup(others)
        .into_iter()
        .filter(|addr| !local.contains(addr))
        .collect();
    (local, others)
}

/// 列出本机非回环地址，供面板提示局域网设备应填写的 DNS 地址。
///
/// 注意：绝不调用外部命令（旧实现使用 `hostname -I`，在 Windows 上每次调用都会闪出一个
/// cmd/控制台窗口；而概览页每 3 秒刷新一次，导致打开网页期间反复闪窗）。
#[cfg(unix)]
fn interface_addresses() -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut list) != 0 || list.is_null() {
            return out;
        }
        let mut cur = list;
        while !cur.is_null() {
            let ifa = &*cur;
            if !ifa.ifa_addr.is_null() {
                let family = (*ifa.ifa_addr).sa_family as i32;
                let ip: Option<IpAddr> = if family == libc::AF_INET {
                    let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                    Some(IpAddr::V4(Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr))))
                } else if family == libc::AF_INET6 {
                    let sin6 = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
                    Some(IpAddr::V6(std::net::Ipv6Addr::from(sin6.sin6_addr.s6_addr)))
                } else {
                    None
                };
                if let Some(ip) = ip {
                    let usable = if let IpAddr::V6(v6) = ip {
                        let first = v6.segments()[0];
                        !v6.is_loopback()
                            && (first & 0xffc0) != 0xfe80
                            && (first & 0xff00) != 0xff00
                    } else {
                        !ip.is_loopback()
                    };
                    if usable {
                        let text = ip.to_string();
                        if !out.contains(&text) {
                            out.push(text);
                        }
                    }
                }
            }
            cur = ifa.ifa_next;
        }
        libc::freeifaddrs(list);
    }
    out
}

#[cfg(not(unix))]
fn interface_addresses() -> Vec<String> {
    Vec::new()
}

pub fn local_addresses() -> Vec<String> {
    let mut out = interface_addresses();
    if out.is_empty() {
        // 通过 UDP connect 获取默认出口网卡 IP（不会真正发包，纯标准库、无子进程）。
        if let Ok(socket) = std::net::UdpSocket::bind("0.0.0.0:0")
            && socket.connect("8.8.8.8:80").is_ok()
            && let Ok(addr) = socket.local_addr()
            && !addr.ip().is_loopback()
        {
            out.push(addr.ip().to_string());
        }
    }
    out
}

/// 给更新管理器一个持有状态的小工具（供 main 在测试/脚本中直接使用）。
pub fn update_status_json(status: &UpdateStatus) -> Value {
    json!(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_addresses_are_valid_and_non_loopback() {
        for addr in local_addresses() {
            let parsed: IpAddr = addr.parse().expect("valid ip");
            assert!(!parsed.is_loopback());
        }
    }

    #[test]
    fn session_store_lifecycle() {
        let store = SessionStore::new();
        let token = store.create("admin");
        assert_eq!(store.validate(&token).unwrap().username, "admin");
        let other = store.create("admin");
        store.remove_others(&token);
        assert!(store.validate(&token).is_some());
        assert!(store.validate(&other).is_none());
        store.remove(&token);
        assert!(store.validate(&token).is_none());
    }

    #[test]
    fn login_guard_locks_after_failures() {
        let guard = LoginGuard::new();
        let ip: IpAddr = "192.168.1.50".parse().unwrap();
        for _ in 0..4 {
            assert_eq!(guard.record_failure(ip), 0);
            assert!(guard.locked_secs(ip).is_none());
        }
        assert_eq!(guard.record_failure(ip), 60);
        assert!(guard.locked_secs(ip).is_some());
        guard.record_success(ip);
        assert!(guard.locked_secs(ip).is_none());
    }

    #[test]
    fn percent_decode_handles_utf8_and_plus() {
        assert_eq!(percent_decode("baidu.com"), "baidu.com");
        assert_eq!(percent_decode("a%2Bb+c"), "a+b c");
        assert_eq!(percent_decode("%E4%B8%AD%E6%96%87"), "中文");
    }

    #[test]
    fn client_dns_addresses_prefers_local_loopback_then_lan() {
        let lan = vec!["192.168.1.17".to_string(), "fe80::1".to_string()];
        let (local, others) = split_client_dns_addresses("0.0.0.0", "windows", lan.clone());
        assert_eq!(local, vec!["127.0.0.1"]);
        assert_eq!(others, lan);

        let (local, others) = split_client_dns_addresses("::", "linux", lan.clone());
        assert_eq!(local, vec!["::1"]);
        assert_eq!(others, lan);

        let (local, others) = split_client_dns_addresses("127.0.0.1", "windows", lan.clone());
        assert_eq!(local, vec!["127.0.0.1"]);
        assert!(others.is_empty());

        let (local, others) = split_client_dns_addresses("127.0.0.1", "openwrt", lan.clone());
        assert!(local.is_empty());
        assert_eq!(others, lan);

        let (local, others) = split_client_dns_addresses("192.168.1.17", "linux", lan);
        assert!(local.is_empty());
        assert_eq!(others, vec!["192.168.1.17"]);
    }

    #[test]
    fn panel_record_types_and_ptr_names() {
        assert_eq!(
            parse_panel_record_type("https").unwrap().to_string(),
            "HTTPS"
        );
        assert_eq!(parse_panel_record_type(" mx ").unwrap().to_string(), "MX");
        assert!(parse_panel_record_type("ANY").is_none());
        assert!(parse_panel_record_type("bogus").is_none());
        assert_eq!(
            reverse_dns_name("1.2.3.4".parse().unwrap()),
            "4.3.2.1.in-addr.arpa."
        );
        let v6 = reverse_dns_name("2001:db8::1".parse().unwrap());
        assert!(v6.starts_with("1.0.0.0."));
        assert!(v6.ends_with(".ip6.arpa."));
        assert!(Name::from_ascii(&v6).is_ok());
        let ptr = normalize_panel_query_name("9.9.9.9", RecordType::PTR).unwrap();
        assert_eq!(ptr.to_ascii(), "9.9.9.9.in-addr.arpa.");
        let txt = normalize_panel_query_name("_dmarc.example.com.", RecordType::TXT).unwrap();
        assert_eq!(txt.to_ascii(), "_dmarc.example.com.");
        assert!(normalize_panel_query_name("bad domain", RecordType::A).is_none());
        assert!(normalize_panel_query_name("", RecordType::A).is_none());
    }
    #[test]
    fn router_upstream_ips_parse_a_and_txt_and_filter_private() {
        let mut msg = Message::new(1, MessageType::Query, OpCode::Query);
        msg.metadata.response_code = ResponseCode::NoError;
        let name = Name::from_ascii("whoami.akamai.net.").unwrap();
        msg.add_answer(hickory_server::proto::rr::Record::from_rdata(
            name.clone(),
            60,
            RData::A(hickory_server::proto::rr::rdata::A(
                "202.99.216.113".parse().unwrap(),
            )),
        ));
        let txt = hickory_server::proto::rr::rdata::TXT::try_new(
            ["ns 202.97.131.178", "ip 127.0.0.1", "ecs 10.0.0.0/8"]
                .into_iter()
                .map(|part| part.as_bytes().to_vec()),
        )
        .unwrap();
        msg.add_answer(hickory_server::proto::rr::Record::from_rdata(
            name,
            60,
            RData::TXT(txt),
        ));
        let ips = router_upstream_ips_from_message(&msg);
        assert_eq!(
            ips,
            vec![
                "202.99.216.113".parse::<Ipv4Addr>().unwrap(),
                "202.97.131.178".parse::<Ipv4Addr>().unwrap()
            ]
        );
        assert!(!is_public_ipv4("127.0.0.1".parse().unwrap()));
        assert!(!is_public_ipv4("192.168.1.1".parse().unwrap()));
        assert!(!is_public_ipv4("100.64.1.1".parse().unwrap()));
        assert!(is_public_ipv4("202.99.216.113".parse().unwrap()));
    }

}
