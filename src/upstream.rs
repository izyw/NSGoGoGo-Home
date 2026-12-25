use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use hickory_server::proto::op::{Edns, Message, MessageType, OpCode, Query, ResponseCode};
use hickory_server::proto::rr::rdata::opt::{ClientSubnet, EdnsCode, EdnsOption};
use hickory_server::proto::rr::{Name, RecordType};
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Mutex as TokioMutex;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use crate::config::{GroupsConfig, PerformanceConfig, UpstreamConfig};
use crate::ecs::EcsSettings;
use crate::metrics::{LatencyHistogram, LatencySnapshot};
use crate::quic::QuicTransport;
use crate::tunnel::TUNNEL_EDNS_CODE;

type DotStream = TlsStream<TcpStream>;

struct H3Session {
    send: h3::client::SendRequest<h3_quinn::OpenStreams, bytes::Bytes>,
}

#[derive(Clone)]
pub struct UpstreamPool {
    upstreams: HashMap<String, Arc<Upstream>>,
    groups: HashMap<String, Vec<Arc<Upstream>>>,
    /// 所有已配置分组都至少有一个启用 ECS 的上游（无 View/隧道时用于缓存键快速路径）
    all_groups_use_ecs: bool,
    ecs: EcsSettings,
    max_parallel: usize,
}

pub struct Upstream {
    name: String,
    protocol: String,
    url: Option<String>,
    host: Option<String>,
    bootstrap_text: String,
    transport: Transport,
    bootstrap: SocketAddr,
    timeout: Duration,
    ecs: bool,
    latency: LatencyHistogram,
    successes: AtomicU64,
    failures: AtomicU64,
    /// 备用组先返回导致主组“对冲失败”的次数；单独统计，避免与真实查询失败混淆。
    hedge_losses: AtomicU64,
    breaker: Mutex<Breaker>,
    breaker_failures: u32,
    breaker_cooldown: Duration,
    /// 成功查询的 EWMA RTT（微秒；0=尚无样本）
    ewma_rtt_us: AtomicU64,
    /// EWMA 成功率（0..=1_000_000；初始 1.0）
    ewma_health: AtomicU64,
    /// 出站查询 EDNS Padding 块大小（0=关闭）。
    padding_block: usize,
}

#[derive(Debug, Default)]
struct Breaker {
    consecutive_failures: u32,
    opened_until: Option<Instant>,
    /// 失败后的短时降权窗口（不禁止单独使用，只在与健康上游竞争时排后）。
    throttled_until: Option<Instant>,
}

const EWMA_ALPHA: f64 = 0.2;
const HEALTH_SCALE: f64 = 1_000_000.0;

enum Transport {
    Doh {
        client: reqwest::Client,
        url: reqwest::Url,
    },
    Doh3 {
        quic: QuicTransport,
        url: reqwest::Url,
        pool: TokioMutex<Option<H3Session>>,
    },
    Dot {
        connector: TlsConnector,
        server_name: ServerName<'static>,
        pool: TokioMutex<Vec<DotStream>>,
    },
    Doq {
        quic: QuicTransport,
        pool: TokioMutex<Option<quinn::Connection>>,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct UpstreamStat {
    pub name: String,
    pub protocol: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    pub bootstrap: String,
    pub successes: u64,
    pub failures: u64,
    pub hedge_losses: u64,
    pub breaker_open: bool,
    pub consecutive_failures: u32,
    pub throttled: bool,
    pub ewma_rtt_ms: f64,
    pub health_score: f64,
    pub latency: LatencySnapshot,
}

impl UpstreamPool {
    pub fn new(
        configs: &[UpstreamConfig],
        groups: &GroupsConfig,
        ecs: EcsSettings,
        performance: &PerformanceConfig,
    ) -> Result<Self> {
        let mut upstreams = HashMap::new();
        for cfg in configs {
            let up = Arc::new(Upstream::with_performance(cfg, performance)?);
            upstreams.insert(cfg.name.clone(), up);
        }
        let mut group_map = HashMap::new();
        group_map.insert(
            "domestic".to_string(),
            build_group(&upstreams, &groups.domestic, "domestic")?,
        );
        group_map.insert(
            "foreign".to_string(),
            build_group(&upstreams, &groups.foreign, "foreign")?,
        );
        for (label, names) in &groups.custom {
            if names.is_empty() {
                continue;
            }
            group_map.insert(
                label.clone(),
                build_group(&upstreams, names, &format!("custom.{label}"))?,
            );
        }
        let all_groups_use_ecs = group_map
            .values()
            .all(|list| list.iter().any(|upstream| upstream.ecs));
        Ok(Self {
            upstreams,
            groups: group_map,
            all_groups_use_ecs,
            ecs,
            max_parallel: performance.upstream_max_parallel.clamp(1, 8),
        })
    }

    /// 所有分组都至少有一个 ECS 上游；供请求缓存键快速路径判断，避免缓存命中时解析路由。
    pub fn all_groups_use_ecs(&self) -> bool {
        self.all_groups_use_ecs
    }

    /// 根据主组健康上游的 EWMA RTT 给出 hedge 延迟：有样本时 2×EWMA+50ms，
    /// 夹在 [100ms, 配置值] 内；无样本时回退到配置值。配置为 0 则禁用。
    pub fn adaptive_hedge_delay(&self, group: &str, configured_ms: u64) -> u64 {
        if configured_ms == 0 {
            return 0;
        }
        let Some(list) = self.groups.get(group) else {
            return configured_ms;
        };
        let mut min_rtt_us = u64::MAX;
        for up in list.iter().filter(|up| up.is_available()) {
            let rtt = up.ewma_rtt_us.load(Ordering::Relaxed);
            if rtt > 0 && rtt < min_rtt_us {
                min_rtt_us = rtt;
            }
        }
        if min_rtt_us == u64::MAX {
            return configured_ms;
        }
        let ewma_ms = min_rtt_us as f64 / 1000.0;
        let adaptive = (ewma_ms * 2.0 + 50.0).clamp(100.0, configured_ms as f64);
        adaptive.round().max(1.0) as u64
    }

    pub fn group_exists(&self, group: &str) -> bool {
        self.groups
            .get(group)
            .map(|g| !g.is_empty())
            .unwrap_or(false)
    }

    pub fn has_foreign(&self) -> bool {
        self.group_exists("foreign")
    }

    /// 该组是否至少有一个上游实际启用 ECS 注入；用于判断是否按来源 ECS 分区缓存。
    pub fn group_uses_ecs(&self, group: &str) -> bool {
        self.groups
            .get(group)
            .is_some_and(|list| list.iter().any(|upstream| upstream.ecs))
    }

    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.upstreams.keys().cloned().collect();
        names.sort();
        names
    }

    pub fn stats(&self) -> Vec<UpstreamStat> {
        let mut stats: Vec<UpstreamStat> = self.upstreams.values().map(|u| u.stat()).collect();
        stats.sort_by(|a, b| a.name.cmp(&b.name));
        stats
    }

    /// hedge 中备用组先返回时，记主组一次对冲失败并计入熔断，避免每次都等 hedge 延迟。
    /// 只在备用组先返回时调用；真实查询失败仍由 `query_with_policy` 的 Err 分支统计。
    pub(crate) fn penalize_group_on_hedge_loss(&self, group: &str) {
        if let Some(list) = self.groups.get(group) {
            for upstream in list {
                upstream.record_hedge_loss();
            }
        }
    }

    /// 启动时并发发送一个无状态查询，预热 DoH/DoT 连接和各上游的 TLS 会话。
    pub async fn prewarm(&self) {
        let ups: Vec<_> = self.upstreams.values().cloned().collect();
        for up in ups {
            let ecs = self.ecs.clone();
            tokio::spawn(async move {
                up.prewarm(&ecs).await;
            });
        }
    }

    /// 并发询问同一组可用上游，第一个可用的响应获胜；全部熔断时立即失败以便快速回退。
    #[allow(dead_code)]
    pub async fn query_group(
        &self,
        group: &str,
        original: &Message,
        src: IpAddr,
    ) -> Result<Message> {
        self.query_group_inner(group, original, src, false, None)
            .await
    }

    /// 按指定 ECS 设置（View 覆盖）查询分组；None 时使用启动时全局 ECS。
    pub async fn query_group_with_ecs(
        &self,
        group: &str,
        original: &Message,
        src: IpAddr,
        ecs: &EcsSettings,
    ) -> Result<Message> {
        self.query_group_inner(group, original, src, false, Some(ecs))
            .await
    }

    /// 对端隧道转发过来的查询：不再按客户端重新注入 ECS，保留入口节点已经选好的 ECS。
    pub async fn query_group_preserve_ecs(
        &self,
        group: &str,
        original: &Message,
        src: IpAddr,
    ) -> Result<Message> {
        self.query_group_inner(group, original, src, true, None)
            .await
    }

    async fn query_group_inner(
        &self,
        group: &str,
        original: &Message,
        src: IpAddr,
        preserve_ecs: bool,
        ecs_override: Option<&EcsSettings>,
    ) -> Result<Message> {
        let list = self
            .groups
            .get(group)
            .filter(|g| !g.is_empty())
            .ok_or_else(|| anyhow!("上游分组 {group} 为空"))?;
        let mut available: Vec<_> = list
            .iter()
            .filter(|upstream| upstream.is_available())
            .cloned()
            .collect();
        if available.is_empty() {
            bail!("上游分组 {group} 全部处于熔断状态");
        }
        available.sort_by_key(|upstream| upstream.selection_rank());
        // 先询问健康且未节流的候选；仅当这一批全部失败时才尝试节流中的候选。
        // 每批最多 max_parallel 个，避免公开多上游时一次扇出过大。
        let (unthrottled, throttled): (Vec<_>, Vec<_>) = available
            .into_iter()
            .partition(|upstream| !upstream.is_throttled());
        let mut batches: Vec<Vec<_>> = Vec::new();
        for candidates in [unthrottled, throttled] {
            for chunk in candidates.chunks(self.max_parallel.max(1)) {
                batches.push(chunk.to_vec());
            }
        }

        let mut last_err: Option<anyhow::Error> = None;
        for batch in batches {
            let mut set = tokio::task::JoinSet::new();
            for upstream in batch {
                let query = original.clone();
                let ecs = ecs_override.cloned().unwrap_or_else(|| self.ecs.clone());
                set.spawn(async move {
                    if preserve_ecs {
                        upstream.query_preserving_ecs(&query, src, &ecs).await
                    } else {
                        upstream.query(&query, src, &ecs).await
                    }
                });
            }
            while let Some(result) = set.join_next().await {
                match result {
                    Ok(Ok(message)) => return Ok(message),
                    Ok(Err(err)) => {
                        last_err = Some(err);
                    }
                    Err(err) => {
                        last_err = Some(anyhow!("上游任务异常: {err}"));
                    }
                }
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow!("上游分组 {group} 没有可用节点")))
    }

    /// 后台刷新用的“单上游优先”：按延迟/成功情况排序后顺序尝试，避免每次刷新整组并发。
    #[allow(dead_code)]
    pub async fn query_group_preferred(
        &self,
        group: &str,
        original: &Message,
        src: IpAddr,
    ) -> Result<Message> {
        self.query_group_preferred_inner(group, original, src, None)
            .await
    }

    pub async fn query_group_preferred_with_ecs(
        &self,
        group: &str,
        original: &Message,
        src: IpAddr,
        ecs: &EcsSettings,
    ) -> Result<Message> {
        self.query_group_preferred_inner(group, original, src, Some(ecs))
            .await
    }

    async fn query_group_preferred_inner(
        &self,
        group: &str,
        original: &Message,
        src: IpAddr,
        ecs_override: Option<&EcsSettings>,
    ) -> Result<Message> {
        let list = self
            .groups
            .get(group)
            .filter(|g| !g.is_empty())
            .ok_or_else(|| anyhow!("上游分组 {group} 为空"))?;
        let mut candidates: Vec<_> = list
            .iter()
            .filter(|upstream| upstream.is_available())
            .cloned()
            .collect();
        if candidates.is_empty() {
            bail!("上游分组 {group} 全部处于熔断状态");
        }
        candidates.sort_by_key(|upstream| upstream.selection_rank());
        let ecs = ecs_override.cloned().unwrap_or_else(|| self.ecs.clone());
        let mut last_err: Option<anyhow::Error> = None;
        for upstream in candidates {
            match upstream.query(original, src, &ecs).await {
                Ok(message) => return Ok(message),
                Err(err) => last_err = Some(err),
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow!("上游分组 {group} 没有可用节点")))
    }
}

fn build_group(
    upstreams: &HashMap<String, Arc<Upstream>>,
    names: &[String],
    label: &str,
) -> Result<Vec<Arc<Upstream>>> {
    let mut out = Vec::new();
    for name in names {
        let up = upstreams
            .get(name)
            .with_context(|| format!("groups.{label} 引用了不存在的上游 {name}"))?;
        out.push(up.clone());
    }
    Ok(out)
}

impl Upstream {
    #[cfg(test)]
    pub fn new(cfg: &UpstreamConfig) -> Result<Self> {
        Self::with_performance(cfg, &PerformanceConfig::default())
    }

    pub fn with_performance(cfg: &UpstreamConfig, performance: &PerformanceConfig) -> Result<Self> {
        let bootstrap_text = cfg.bootstrap.trim().to_string();
        let bootstrap: SocketAddr = bootstrap_text
            .parse()
            .with_context(|| format!("上游 {} bootstrap 不合法", cfg.name))?;
        let timeout = Duration::from_millis(cfg.timeout_ms.max(200));
        let keepalive = Duration::from_secs(performance.upstream_keepalive_secs.max(5));
        let transport = match cfg.protocol.as_str() {
            "doh" => {
                let url: reqwest::Url = cfg
                    .url
                    .as_deref()
                    .ok_or_else(|| anyhow!("DoH 上游 {} 缺少 url", cfg.name))?
                    .parse()
                    .with_context(|| format!("上游 {} 的 url 不合法", cfg.name))?;
                let host = url
                    .host_str()
                    .ok_or_else(|| anyhow!("上游 {} 的 url 缺少 host", cfg.name))?
                    .to_string();
                let client = reqwest::Client::builder()
                    .https_only(true)
                    .timeout(timeout)
                    .connect_timeout(timeout.min(Duration::from_secs(3)))
                    .redirect(reqwest::redirect::Policy::none())
                    .resolve(&host, bootstrap)
                    .tcp_nodelay(true)
                    .tcp_keepalive(keepalive)
                    .pool_idle_timeout(Duration::from_secs(1800))
                    .http2_adaptive_window(true)
                    .http2_keep_alive_interval(keepalive)
                    .http2_keep_alive_timeout(Duration::from_secs(10))
                    .http2_keep_alive_while_idle(true)
                    .build()
                    .with_context(|| format!("创建 DoH 客户端失败: {}", cfg.name))?;
                Transport::Doh { client, url }
            }
            "doh3" => {
                let url: reqwest::Url = cfg
                    .url
                    .as_deref()
                    .ok_or_else(|| anyhow!("DoH3 上游 {} 缺少 url", cfg.name))?
                    .parse()
                    .with_context(|| format!("上游 {} 的 url 不合法", cfg.name))?;
                if url.scheme() != "https" {
                    bail!("DoH3 上游 {} 的 url 必须使用 https://", cfg.name);
                }
                let host = url
                    .host_str()
                    .ok_or_else(|| anyhow!("上游 {} 的 url 缺少 host", cfg.name))?
                    .to_string();
                let quic = QuicTransport::new(bootstrap, &host, b"h3", timeout)
                    .with_context(|| format!("初始化 DoH3 上游 {} 失败", cfg.name))?;
                Transport::Doh3 {
                    quic,
                    url,
                    pool: TokioMutex::new(None),
                }
            }
            "dot" => {
                let host = cfg
                    .host
                    .clone()
                    .filter(|h| !h.is_empty())
                    .ok_or_else(|| anyhow!("DoT 上游 {} 缺少 host", cfg.name))?;
                let server_name = ServerName::try_from(host.clone())
                    .map_err(|e| anyhow!("DoT 主机名不合法 {host}: {e}"))?;
                let mut roots = RootCertStore::empty();
                roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
                #[allow(deprecated)]
                let config = ClientConfig::builder()
                    .with_root_certificates(roots)
                    .with_no_client_auth();
                let connector = TlsConnector::from(Arc::new(config));
                Transport::Dot {
                    connector,
                    server_name,
                    pool: TokioMutex::new(Vec::new()),
                }
            }
            "doq" => {
                let host = cfg.host.clone().filter(|h| !h.is_empty()).ok_or_else(|| {
                    anyhow!("DoQ 上游 {} 缺少 host（用于证书校验/SNI）", cfg.name)
                })?;
                let quic = QuicTransport::new(bootstrap, &host, b"doq", timeout)
                    .with_context(|| format!("初始化 DoQ 上游 {} 失败", cfg.name))?;
                Transport::Doq {
                    quic,
                    pool: TokioMutex::new(None),
                }
            }
            other => bail!("不支持的协议 {other}（支持 doh/doh3/dot/doq）"),
        };
        Ok(Self {
            name: cfg.name.clone(),
            protocol: cfg.protocol.clone(),
            url: cfg.url.clone(),
            host: cfg.host.clone(),
            bootstrap_text,
            transport,
            bootstrap,
            timeout,
            ecs: cfg.ecs,
            latency: LatencyHistogram::default(),
            successes: AtomicU64::new(0),
            failures: AtomicU64::new(0),
            hedge_losses: AtomicU64::new(0),
            breaker: Mutex::new(Breaker::default()),
            breaker_failures: performance.circuit_breaker_failures.max(1),
            breaker_cooldown: Duration::from_secs(performance.circuit_breaker_cooldown_secs.max(1)),
            ewma_rtt_us: AtomicU64::new(0),
            ewma_health: AtomicU64::new(HEALTH_SCALE as u64),
            padding_block: if performance.edns_padding {
                performance.edns_padding_block_size
            } else {
                0
            },
        })
    }

    fn is_available(&self) -> bool {
        let now = Instant::now();
        let mut breaker = self
            .breaker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(until) = breaker.opened_until {
            if now < until {
                return false;
            }
            breaker.opened_until = None;
        }
        true
    }

    fn is_throttled(&self) -> bool {
        let now = Instant::now();
        let mut breaker = self
            .breaker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if breaker.throttled_until.is_some_and(|until| until <= now) {
            breaker.throttled_until = None;
        }
        breaker.throttled_until.is_some()
    }

    /// 选择排序键：未节流优先，其次按 EWMA RTT / 成功率估算期望延迟。
    fn selection_rank(&self) -> (bool, u64) {
        let now = Instant::now();
        let throttled = {
            let mut breaker = self
                .breaker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if breaker.throttled_until.is_some_and(|until| until <= now) {
                breaker.throttled_until = None;
            }
            breaker.throttled_until.is_some()
        };
        let ewma = self.ewma_rtt_us.load(Ordering::Relaxed);
        let health =
            (self.ewma_health.load(Ordering::Relaxed) as f64 / HEALTH_SCALE).clamp(0.05, 1.0);
        let base = if ewma == 0 { u64::MAX / 4 } else { ewma };
        let expected = (base as f64 / health).min(u64::MAX as f64) as u64;
        (throttled, expected)
    }

    fn update_health(&self, success: bool) {
        let target = if success { HEALTH_SCALE } else { 0.0 };
        let mut prev = self.ewma_health.load(Ordering::Relaxed);
        loop {
            let next = (prev as f64 + EWMA_ALPHA * (target - prev as f64))
                .clamp(0.0, HEALTH_SCALE)
                .round() as u64;
            match self.ewma_health.compare_exchange_weak(
                prev,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => prev = actual,
            }
        }
    }

    fn update_ewma_rtt(&self, rtt: Duration) {
        let sample = rtt.as_micros().clamp(1, u64::MAX as u128) as u64;
        let mut prev = self.ewma_rtt_us.load(Ordering::Relaxed);
        loop {
            let next = if prev == 0 {
                sample
            } else {
                (prev as f64 + EWMA_ALPHA * (sample as f64 - prev as f64))
                    .round()
                    .clamp(1.0, u64::MAX as f64) as u64
            };
            match self.ewma_rtt_us.compare_exchange_weak(
                prev,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => prev = actual,
            }
        }
    }

    fn record_success(&self, rtt: Duration) {
        self.update_health(true);
        self.update_ewma_rtt(rtt);
        let mut breaker = self
            .breaker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        breaker.consecutive_failures = 0;
        breaker.opened_until = None;
        breaker.throttled_until = None;
    }

    fn record_failure(&self) {
        self.update_health(false);
        let now = Instant::now();
        let mut breaker = self
            .breaker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        breaker.consecutive_failures = breaker.consecutive_failures.saturating_add(1);
        // 单次失败先短时降权 1s，连续失败按 1s/2s/4s 递增，上限不超过熔断冷却。
        let exp = breaker.consecutive_failures.saturating_sub(1).min(3);
        let throttle =
            Duration::from_secs(1u64 << exp).min(self.breaker_cooldown.max(Duration::from_secs(1)));
        breaker.throttled_until = Some(now + throttle);
        if breaker.consecutive_failures >= self.breaker_failures {
            breaker.opened_until = Some(now + self.breaker_cooldown);
        }
    }

    fn record_hedge_loss(&self) {
        self.hedge_losses.fetch_add(1, Ordering::Relaxed);
        self.record_failure();
    }

    fn stat(&self) -> UpstreamStat {
        let now = Instant::now();
        let (open, consecutive_failures, throttled) = {
            let mut breaker = self
                .breaker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if breaker.throttled_until.is_some_and(|until| until <= now) {
                breaker.throttled_until = None;
            }
            (
                breaker
                    .opened_until
                    .map(|until| until > now)
                    .unwrap_or(false),
                breaker.consecutive_failures,
                breaker.throttled_until.is_some(),
            )
        };
        UpstreamStat {
            name: self.name.clone(),
            protocol: self.protocol.clone(),
            url: self.url.clone(),
            host: self.host.clone(),
            bootstrap: self.bootstrap_text.clone(),
            successes: self.successes.load(Ordering::Relaxed),
            failures: self.failures.load(Ordering::Relaxed),
            hedge_losses: self.hedge_losses.load(Ordering::Relaxed),
            breaker_open: open,
            consecutive_failures,
            throttled,
            ewma_rtt_ms: self.ewma_rtt_us.load(Ordering::Relaxed) as f64 / 1000.0,
            health_score: self.ewma_health.load(Ordering::Relaxed) as f64 / HEALTH_SCALE,
            latency: self.latency.snapshot(),
        }
    }

    pub async fn prewarm(&self, ecs: &EcsSettings) {
        let Ok(name) = Name::from_ascii("example.com.") else {
            return;
        };
        let mut query = Message::new(0, MessageType::Query, OpCode::Query);
        query.add_query(Query::query(name, RecordType::A));
        query.metadata.recursion_desired = true;
        query.edns = Some(Edns::new());
        let _ = self
            .query(&query, "127.0.0.1".parse().expect("loopback"), ecs)
            .await;
    }

    pub async fn query(
        &self,
        original: &Message,
        src: IpAddr,
        ecs: &EcsSettings,
    ) -> Result<Message> {
        self.query_with_policy(original, src, ecs, false).await
    }

    pub async fn query_preserving_ecs(
        &self,
        original: &Message,
        src: IpAddr,
        ecs: &EcsSettings,
    ) -> Result<Message> {
        self.query_with_policy(original, src, ecs, true).await
    }

    async fn query_with_policy(
        &self,
        original: &Message,
        src: IpAddr,
        ecs: &EcsSettings,
        preserve_ecs: bool,
    ) -> Result<Message> {
        let started = Instant::now();
        let result = self.query_inner(original, src, ecs, preserve_ecs).await;
        let elapsed = started.elapsed();
        self.latency.observe(elapsed);
        match &result {
            Ok(_) => {
                self.successes.fetch_add(1, Ordering::Relaxed);
                self.record_success(elapsed);
            }
            Err(_) => {
                self.failures.fetch_add(1, Ordering::Relaxed);
                self.record_failure();
            }
        }
        result
    }

    async fn query_inner(
        &self,
        original: &Message,
        src: IpAddr,
        ecs: &EcsSettings,
        preserve_ecs: bool,
    ) -> Result<Message> {
        let mut query = self.prepare_query_with_policy(original, src, ecs, preserve_ecs);
        let response = match &self.transport {
            Transport::Doh { client, url } => self
                .query_doh(client, url, &query)
                .await
                .with_context(|| format!("上游 {} 查询失败", self.name))?,
            Transport::Doh3 { quic, url, pool } => {
                self.query_doh3(quic, url, pool, &query)
                    .await
                    .with_context(|| format!("上游 {} DoH3 查询失败", self.name))?
            }
            Transport::Dot {
                connector,
                server_name,
                pool,
            } => self
                .query_dot(connector, server_name, pool, &query)
                .await
                .with_context(|| format!("上游 {} 查询失败", self.name))?,
            Transport::Doq { quic, pool } => {
                // RFC 9250：DoQ 的 DNS Message ID 必须为 0（流本身负责关联请求/响应）。
                query.metadata.id = 0;
                self.query_doq(quic, pool, &query)
                    .await
                    .with_context(|| format!("上游 {} DoQ 查询失败", self.name))?
            }
        };
        validate_response(&query, &response)
            .with_context(|| format!("上游 {} 返回了不可用响应", self.name))?;
        Ok(response)
    }

    #[cfg(test)]
    fn prepare_query(&self, original: &Message, src: IpAddr, ecs: &EcsSettings) -> Message {
        self.prepare_query_with_policy(original, src, ecs, false)
    }

    fn prepare_query_with_policy(
        &self,
        original: &Message,
        src: IpAddr,
        ecs: &EcsSettings,
        preserve_ecs: bool,
    ) -> Message {
        let mut query = original.clone();
        query.metadata.id = rand::random::<u16>();
        query.metadata.message_type = MessageType::Query;
        query.metadata.recursion_desired = true;
        query.metadata.recursion_available = false;
        query.metadata.authoritative = false;
        query.metadata.truncation = false;
        query.metadata.authentic_data = false;
        query.signature = None;
        query.answers.clear();
        query.authorities.clear();
        query.additionals.clear();

        let mut edns = query.edns.take().unwrap_or_default();
        edns.set_version(0);
        edns.set_max_payload(1232);
        // 内部隧道标记绝不能发给真实上游。
        edns.options_mut()
            .remove(EdnsCode::Unknown(TUNNEL_EDNS_CODE));
        if !preserve_ecs {
            edns.options_mut().remove(EdnsCode::Subnet);
            if self.ecs
                && let Some((address, prefix)) = ecs.for_client(src)
            {
                edns.options_mut()
                    .insert(EdnsOption::Subnet(ClientSubnet::new(address, prefix, 0)));
            }
        }
        query.edns = Some(edns);
        if self.padding_block >= 2 {
            // 发往上游的查询也做 EDNS Padding，避免查询长度泄露。失败不阻塞业务。
            let _ = crate::privacy::pad_edns_message(&mut query, self.padding_block);
        }
        query
    }

    async fn query_doh(
        &self,
        client: &reqwest::Client,
        url: &reqwest::Url,
        query: &Message,
    ) -> Result<Message> {
        let body = query.to_vec().context("编码出站 DNS 查询失败")?;
        let response = client
            .post(url.clone())
            .header(CONTENT_TYPE, "application/dns-message")
            .header(ACCEPT, "application/dns-message")
            .body(body)
            .send()
            .await
            .context("DoH 请求失败")?;
        let status = response.status();
        if !status.is_success() {
            bail!("DoH 返回 HTTP {status}");
        }
        let bytes = response.bytes().await.context("读取 DoH 响应失败")?;
        Message::from_vec(&bytes).context("解析 DoH 响应失败")
    }

    async fn query_doh3(
        &self,
        quic: &QuicTransport,
        url: &reqwest::Url,
        pool: &TokioMutex<Option<H3Session>>,
        query: &Message,
    ) -> Result<Message> {
        let body = query.to_vec().context("编码出站 DoH3 查询失败")?;
        let bytes_body = bytes::Bytes::from(body);
        for attempt in 0..2 {
            let pooled = {
                let guard = pool.lock().await;
                guard.as_ref().map(|session| session.send.clone())
            };
            let mut send = match pooled {
                Some(send) => send,
                None => {
                    let conn = quic
                        .connect(self.timeout)
                        .await
                        .context("DoH3 QUIC 连接失败")?;
                    let (mut driver, send_request) = tokio::time::timeout(
                        self.timeout,
                        h3::client::new(h3_quinn::Connection::new(conn)),
                    )
                    .await
                    .context("DoH3 初始化超时")?
                    .context("DoH3 初始化失败")?;
                    tokio::spawn(async move {
                        let err = std::future::poll_fn(|cx| driver.poll_close(cx)).await;
                        tracing::debug!(%err, "DoH3 连接已关闭");
                    });
                    let mut guard = pool.lock().await;
                    *guard = Some(H3Session {
                        send: send_request.clone(),
                    });
                    send_request
                }
            };
            let exchange = async {
                let request = http::Request::builder()
                    .method(http::Method::POST)
                    .uri(url.as_str())
                    .header(http::header::CONTENT_TYPE, "application/dns-message")
                    .header(http::header::ACCEPT, "application/dns-message")
                    .body(())
                    .context("构造 DoH3 请求失败")?;
                let mut stream = send
                    .send_request(request)
                    .await
                    .context("DoH3 发送请求失败")?;
                stream
                    .send_data(bytes_body.clone())
                    .await
                    .context("DoH3 发送请求体失败")?;
                stream.finish().await.context("DoH3 结束请求失败")?;
                let response = stream
                    .recv_response()
                    .await
                    .context("DoH3 读取响应头失败")?;
                let status = response.status();
                if !status.is_success() {
                    bail!("DoH3 返回 HTTP {status}");
                }
                let mut out = Vec::new();
                while let Some(mut chunk) =
                    stream.recv_data().await.context("DoH3 读取响应体失败")?
                {
                    use bytes::Buf;
                    while chunk.has_remaining() {
                        let slice = chunk.chunk();
                        out.extend_from_slice(slice);
                        let n = slice.len();
                        chunk.advance(n);
                    }
                }
                Ok::<Vec<u8>, anyhow::Error>(out)
            };
            match tokio::time::timeout(self.timeout, exchange).await {
                Ok(Ok(bytes)) => return Message::from_vec(&bytes).context("解析 DoH3 响应失败"),
                Ok(Err(err)) if attempt == 0 => {
                    tracing::debug!(upstream = %self.name, %err, "DoH3 连接失败，重建后重试");
                    *pool.lock().await = None;
                }
                Ok(Err(err)) => return Err(err),
                Err(_) if attempt == 0 => {
                    tracing::debug!(upstream = %self.name, "DoH3 请求超时，重建后重试");
                    *pool.lock().await = None;
                }
                Err(_) => bail!("DoH3 请求超时"),
            }
        }
        bail!("DoH3 查询失败")
    }

    async fn query_doq(
        &self,
        quic: &QuicTransport,
        pool: &TokioMutex<Option<quinn::Connection>>,
        query: &Message,
    ) -> Result<Message> {
        let body = query.to_vec().context("编码出站 DoQ 查询失败")?;
        if body.len() > u16::MAX as usize {
            bail!("DoQ 查询过大");
        }
        let mut framed = Vec::with_capacity(body.len() + 2);
        framed.extend_from_slice(&(body.len() as u16).to_be_bytes());
        framed.extend_from_slice(&body);

        for attempt in 0..2 {
            let pooled = { pool.lock().await.clone() };
            let was_pooled = pooled.is_some();
            let conn = match pooled {
                Some(conn) if conn.close_reason().is_none() => conn,
                _ => {
                    let conn = quic
                        .connect(self.timeout)
                        .await
                        .context("DoQ QUIC 连接失败")?;
                    let mut guard = pool.lock().await;
                    if guard.is_none() {
                        *guard = Some(conn.clone());
                    }
                    conn
                }
            };
            let exchange = async {
                let (mut send, mut recv) = conn.open_bi().await.context("DoQ 打开双向流失败")?;
                send.write_all(&framed).await.context("DoQ 写入查询失败")?;
                send.finish().context("DoQ 结束发送流失败")?;
                let mut len_buf = [0u8; 2];
                recv.read_exact(&mut len_buf)
                    .await
                    .context("DoQ 读取响应长度失败")?;
                let len = u16::from_be_bytes(len_buf) as usize;
                let mut response = vec![0u8; len];
                recv.read_exact(&mut response)
                    .await
                    .context("DoQ 读取响应失败")?;
                Ok::<Vec<u8>, anyhow::Error>(response)
            };
            match tokio::time::timeout(self.timeout, exchange).await {
                Ok(Ok(bytes)) => return Message::from_vec(&bytes).context("解析 DoQ 响应失败"),
                Ok(Err(err)) if attempt == 0 => {
                    tracing::debug!(upstream = %self.name, was_pooled, %err, "DoQ 请求失败，重连后重试");
                    *pool.lock().await = None;
                }
                Ok(Err(err)) => return Err(err),
                Err(_) if attempt == 0 => {
                    tracing::debug!(upstream = %self.name, was_pooled, "DoQ 请求超时，重连后重试");
                    *pool.lock().await = None;
                }
                Err(_) => bail!("DoQ 读写超时"),
            }
        }
        bail!("DoQ 查询失败")
    }

    async fn query_dot(
        &self,
        connector: &TlsConnector,
        server_name: &ServerName<'static>,
        pool: &TokioMutex<Vec<DotStream>>,
        query: &Message,
    ) -> Result<Message> {
        let body = query.to_vec().context("编码出站 DNS 查询失败")?;
        if body.len() > u16::MAX as usize {
            bail!("查询过大");
        }
        let mut framed = Vec::with_capacity(body.len() + 2);
        framed.extend_from_slice(&(body.len() as u16).to_be_bytes());
        framed.extend_from_slice(&body);

        // 最多尝试两次：优先复用池中连接；若池中连接已被上游关闭，则新建连接重试一次。
        for attempt in 0..2 {
            let pooled = { pool.lock().await.pop() };
            let was_pooled = pooled.is_some();
            let mut stream = match pooled {
                Some(stream) => stream,
                None => self.dot_connect(connector, server_name).await?,
            };
            let exchange = async {
                stream.write_all(&framed).await?;
                stream.flush().await?;
                let mut len_buf = [0u8; 2];
                stream.read_exact(&mut len_buf).await?;
                let len = u16::from_be_bytes(len_buf) as usize;
                let mut response = vec![0u8; len];
                stream.read_exact(&mut response).await?;
                Ok::<Vec<u8>, std::io::Error>(response)
            };
            match tokio::time::timeout(self.timeout, exchange).await {
                Ok(Ok(bytes)) => {
                    {
                        let mut guard = pool.lock().await;
                        if guard.len() < 4 {
                            guard.push(stream);
                        }
                    }
                    return Message::from_vec(&bytes).context("解析 DoT 响应失败");
                }
                Ok(Err(err)) if attempt == 0 && was_pooled => {
                    tracing::debug!(upstream = %self.name, %err, "复用 DoT 连接失败，重试新连接");
                }
                Ok(Err(err)) => return Err(err).context("DoT 读写失败"),
                Err(_) if attempt == 0 && was_pooled => {
                    tracing::debug!(upstream = %self.name, "复用 DoT 连接超时，重试新连接");
                }
                Err(_) => bail!("DoT 读写超时"),
            }
        }
        bail!("DoT 查询失败")
    }

    async fn dot_connect(
        &self,
        connector: &TlsConnector,
        server_name: &ServerName<'static>,
    ) -> Result<DotStream> {
        let tcp = tokio::time::timeout(self.timeout, TcpStream::connect(self.bootstrap))
            .await
            .context("DoT 连接超时")?
            .context("DoT TCP 连接失败")?;
        let _ = tcp.set_nodelay(true);
        let stream =
            tokio::time::timeout(self.timeout, connector.connect(server_name.clone(), tcp))
                .await
                .context("DoT TLS 握手超时")?
                .context("DoT TLS 握手失败")?;
        Ok(stream)
    }
}

pub(crate) fn validate_response(query: &Message, response: &Message) -> Result<()> {
    if response.metadata.message_type != MessageType::Response {
        bail!("响应类型不是 Response");
    }
    if response.metadata.id != query.metadata.id {
        bail!("响应 ID 不匹配");
    }
    let q = query.queries.first().context("查询缺少 Question 区")?;
    let rq = response.queries.first().context("响应缺少 Question 区")?;
    if query.queries.len() != 1
        || response.queries.len() != 1
        || rq.name() != q.name()
        || rq.query_type() != q.query_type()
        || rq.query_class() != q.query_class()
    {
        bail!("响应 Question 与查询不匹配");
    }
    if response.metadata.truncation {
        bail!("响应被截断");
    }
    if matches!(
        response.metadata.response_code,
        ResponseCode::ServFail
            | ResponseCode::Refused
            | ResponseCode::FormErr
            | ResponseCode::NotImp
    ) {
        bail!("上游响应码不可用: {:?}", response.metadata.response_code);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_server::proto::op::{Edns, Message, OpCode, Query};
    use hickory_server::proto::rr::{Name, RecordType};
    use std::str::FromStr;

    #[test]
    fn hedge_loss_is_counted_separately_and_opens_breaker() {
        let cfg = UpstreamConfig {
            name: "test".into(),
            protocol: "doh".into(),
            url: Some("https://example.com/dns-query".into()),
            host: None,
            bootstrap: "127.0.0.1:443".into(),
            ecs: true,
            timeout_ms: 1000,
        };
        let up = Upstream::new(&cfg).unwrap();
        for _ in 0..2 {
            up.record_hedge_loss();
        }
        let stat = up.stat();
        assert_eq!(stat.failures, 0);
        assert_eq!(stat.hedge_losses, 2);
        assert!(!stat.breaker_open);
        up.record_hedge_loss();
        let stat = up.stat();
        assert_eq!(stat.failures, 0);
        assert_eq!(stat.hedge_losses, 3);
        assert!(stat.breaker_open);
    }

    #[test]
    fn upstream_ewma_and_throttle_ranking() {
        let cfg = UpstreamConfig {
            name: "fast".into(),
            protocol: "doh".into(),
            url: Some("https://example.com/dns-query".into()),
            host: None,
            bootstrap: "127.0.0.1:443".into(),
            ecs: true,
            timeout_ms: 1000,
        };
        let fast = Upstream::new(&cfg).unwrap();
        let slow = Upstream::new(&cfg).unwrap();
        fast.record_success(Duration::from_millis(20));
        slow.record_success(Duration::from_millis(200));
        assert!(fast.selection_rank() < slow.selection_rank());
        assert!(fast.stat().ewma_rtt_ms > 0.0);
        assert!(fast.stat().health_score > 0.99);

        // 失败后立即被节流并降低健康分，排序落到健康上游之后。
        slow.record_failure();
        assert!(slow.is_throttled());
        assert!(fast.selection_rank() < slow.selection_rank());
        assert!(slow.stat().health_score < 0.99);
        assert!(slow.stat().consecutive_failures >= 1);
    }

    #[test]
    fn validation_rejects_mismatched_question() {
        let name = Name::from_str("example.com.").unwrap();
        let other = Name::from_str("other.example.").unwrap();
        let mut q = Message::new(7, MessageType::Query, OpCode::Query);
        q.add_query(Query::query(name.clone(), RecordType::A));

        let mut ok = Message::new(7, MessageType::Response, OpCode::Query);
        ok.add_query(Query::query(name, RecordType::A));
        assert!(validate_response(&q, &ok).is_ok());

        let mut wrong_name = Message::new(7, MessageType::Response, OpCode::Query);
        wrong_name.add_query(Query::query(other, RecordType::A));
        assert!(validate_response(&q, &wrong_name).is_err());

        let mut wrong_type = Message::new(7, MessageType::Response, OpCode::Query);
        wrong_type.add_query(Query::query(
            Name::from_str("example.com.").unwrap(),
            RecordType::AAAA,
        ));
        assert!(validate_response(&q, &wrong_type).is_err());

        let missing = Message::new(7, MessageType::Response, OpCode::Query);
        assert!(validate_response(&q, &missing).is_err());
    }

    #[test]
    fn prepare_query_injects_ecs_and_strips_client_ecs() {
        let cfg = UpstreamConfig {
            name: "test".into(),
            protocol: "doh".into(),
            url: Some("https://example.com/dns-query".into()),
            host: None,
            bootstrap: "127.0.0.1:443".into(),
            ecs: true,
            timeout_ms: 1000,
        };
        let up = Upstream::new(&cfg).unwrap();
        let mut msg = Message::new(7, MessageType::Query, OpCode::Query);
        msg.add_query(Query::query(
            Name::from_str("example.com.").unwrap(),
            RecordType::A,
        ));
        let mut edns = Edns::new();
        edns.options_mut()
            .insert(EdnsOption::Subnet(ClientSubnet::new(
                "1.2.3.4".parse().unwrap(),
                24,
                0,
            )));
        msg.edns = Some(edns);
        let ecs = EcsSettings::from_config(&crate::config::EcsConfig {
            enabled: true,
            ipv4_prefix: 24,
            ipv6_prefix: 56,
            fallback_subnet: None,
        })
        .unwrap();
        let out = up.prepare_query(&msg, "1.1.1.2".parse().unwrap(), &ecs);
        assert_ne!(out.metadata.id, 7);
        let option = out
            .edns
            .as_ref()
            .unwrap()
            .options()
            .get(EdnsCode::Subnet)
            .unwrap();
        match option {
            EdnsOption::Subnet(subnet) => {
                assert_eq!(subnet.addr(), "1.1.1.2".parse::<IpAddr>().unwrap());
                assert_eq!(subnet.source_prefix(), 24);
            }
            _ => panic!("expected subnet"),
        }
        assert_eq!(out.edns.as_ref().unwrap().max_payload(), 1232);
    }
}
