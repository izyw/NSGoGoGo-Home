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

use crate::config::{GroupsConfig, PerformanceConfig, UpstreamConfig, UpstreamSelection};
use crate::ecs::EcsSettings;
use crate::metrics::{LatencyHistogram, LatencySnapshot};
use crate::querytrace::UpstreamDecision;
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
    selection: UpstreamSelection,
    selection_wait: Duration,
    consensus_votes: usize,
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
    /// 明文 UDP DNS（国内运营商/公共 DNS 直连，最快路径；TC 时自动回退 TCP）。
    Udp { addr: SocketAddr },
    /// 明文 TCP DNS（DNS over TCP 直连）。
    Tcp { addr: SocketAddr },
    #[cfg(test)]
    Mock {
        delay: Duration,
        code: ResponseCode,
        answers: Vec<hickory_server::proto::rr::RData>,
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
            // 国内分组（且不在国外分组）的 DoH 上游留空代理时始终直连，避免 Windows 系统代理把国内 DoH 也带进代理链路。
            let domestic_only = groups.domestic.iter().any(|name| name == &cfg.name)
                && !groups.foreign.iter().any(|name| name == &cfg.name);
            let up = Arc::new(Upstream::with_performance_policy(cfg, performance, domestic_only)?);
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
            selection: performance.upstream_selection,
            selection_wait: Duration::from_millis(performance.upstream_selection_wait_ms.min(3_000)),
            consensus_votes: usize::from(performance.upstream_consensus_votes.clamp(1, 4)),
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

    /// 诊断工具：按配置顺序返回指定分组的上游列表。
    pub(crate) fn group_upstreams(&self, group: &str) -> Option<Vec<Arc<Upstream>>> {
        self.groups.get(group).cloned()
    }

    /// 诊断工具：按名称取单个上游。
    pub(crate) fn upstream_by_name(&self, name: &str) -> Option<Arc<Upstream>> {
        self.upstreams.get(name).cloned()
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

    /// 并发询问同一组可用上游，按配置的并发响应选择策略返回获胜应答。
    #[allow(dead_code)]
    pub async fn query_group(
        &self,
        group: &str,
        original: &Message,
        src: IpAddr,
    ) -> Result<Message> {
        self.query_group_inner(group, original, src, false, None)
            .await
            .0
    }

    /// 按指定 ECS 设置（View 覆盖）查询分组；None 时使用启动时全局 ECS。
    pub async fn query_group_with_ecs(
        &self,
        group: &str,
        original: &Message,
        src: IpAddr,
        ecs: &EcsSettings,
    ) -> Result<Message> {
        self.query_group_with_ecs_traced(group, original, src, ecs).await.0
    }

    /// 带决策追踪的分组查询：返回选择结果的同时返回获胜分组/上游/选择模式。
    pub async fn query_group_with_ecs_traced(
        &self,
        group: &str,
        original: &Message,
        src: IpAddr,
        ecs: &EcsSettings,
    ) -> (Result<Message>, UpstreamDecision) {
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
            .0
    }

    async fn query_group_inner(
        &self,
        group: &str,
        original: &Message,
        src: IpAddr,
        preserve_ecs: bool,
        ecs_override: Option<&EcsSettings>,
    ) -> (Result<Message>, UpstreamDecision) {
        let mode = self.selection;
        let err_decision = |sel: String| UpstreamDecision {
            group: Some(group.to_string()),
            upstream: None,
            selection: sel,
            hedge: false,
            fallback: false,
        };
        let list = match self.groups.get(group).filter(|g| !g.is_empty()) {
            Some(list) => list,
            None => {
                return (
                    Err(anyhow!("上游分组 {group} 为空")),
                    err_decision(format!("{}:error", mode.as_str())),
                );
            }
        };
        let mut available: Vec<_> = list
            .iter()
            .filter(|upstream| upstream.is_available())
            .cloned()
            .collect();
        if available.is_empty() {
            return (
                Err(anyhow!("上游分组 {group} 全部处于熔断状态")),
                err_decision(format!("{}:error", mode.as_str())),
            );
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
            let batch_len = batch.len();
            let mut set = tokio::task::JoinSet::new();
            for upstream in batch {
                let query = original.clone();
                let ecs = ecs_override.cloned().unwrap_or_else(|| self.ecs.clone());
                let name = upstream.name.clone();
                set.spawn(async move {
                    let result = if preserve_ecs {
                        upstream.query_preserving_ecs(&query, src, &ecs).await
                    } else {
                        upstream.query(&query, src, &ecs).await
                    };
                    (name, result)
                });
            }
            let mut first_negative: Option<(String, Message)> = None;
            let mut class_candidates: HashMap<ResponseClass, (usize, String, Message)> =
                HashMap::new();
            let mut deadline: Option<tokio::time::Instant> = None;
            let quorum = self.consensus_votes.min(batch_len.max(1)).max(1);
            while !set.is_empty() {
                let sleep = async {
                    match deadline {
                        Some(at) => tokio::time::sleep_until(at).await,
                        None => std::future::pending::<()>().await,
                    }
                };
                tokio::select! {
                    joined = set.join_next() => {
                        match joined {
                            Some(Ok((name, Ok(message)))) => {
                                let class = classify_response(original, &message);
                                if class == ResponseClass::Positive || mode == UpstreamSelection::Fastest {
                                    set.abort_all();
                                    let selection = match mode {
                                        UpstreamSelection::Fastest => "fastest".to_string(),
                                        UpstreamSelection::Balanced => "balanced:positive".to_string(),
                                        UpstreamSelection::PreferPositive => "prefer_positive:positive".to_string(),
                                        UpstreamSelection::Consensus => "consensus:positive".to_string(),
                                    };
                                    return (
                                        Ok(message),
                                        UpstreamDecision {
                                            group: Some(group.to_string()),
                                            upstream: Some(name),
                                            selection,
                                            hedge: false,
                                            fallback: false,
                                        },
                                    );
                                }
                                if first_negative.is_none() {
                                    first_negative = Some((name.clone(), message.clone()));
                                }
                                if mode == UpstreamSelection::Consensus {
                                    let entry = class_candidates
                                        .entry(class)
                                        .or_insert((0, name.clone(), message.clone()));
                                    entry.0 += 1;
                                    if entry.0 >= quorum {
                                        let picked = entry.2.clone();
                                        set.abort_all();
                                        return (
                                            Ok(picked),
                                            UpstreamDecision {
                                                group: Some(group.to_string()),
                                                upstream: Some(entry.1.clone()),
                                                selection: "consensus:negative_quorum".to_string(),
                                                hedge: false,
                                                fallback: false,
                                            },
                                        );
                                    }
                                }
                                if deadline.is_none() && mode != UpstreamSelection::Fastest {
                                    deadline = Some(tokio::time::Instant::now() + self.selection_wait);
                                }
                            }
                            Some(Ok((_name, Err(err)))) => last_err = Some(err),
                            Some(Err(err)) => last_err = Some(anyhow!("上游任务异常: {err}")),
                            None => break,
                        }
                    }
                    _ = sleep, if deadline.is_some() => {
                        if let Some((name, message)) = first_negative.take() {
                            set.abort_all();
                            let selection = match mode {
                                UpstreamSelection::Balanced => "balanced:negative_wait",
                                UpstreamSelection::PreferPositive => "prefer_positive:negative_wait",
                                UpstreamSelection::Consensus => "consensus:negative_fallback",
                                UpstreamSelection::Fastest => "fastest",
                            }.to_string();
                            return (
                                Ok(message),
                                UpstreamDecision {
                                    group: Some(group.to_string()),
                                    upstream: Some(name),
                                    selection,
                                    hedge: false,
                                    fallback: false,
                                },
                            );
                        }
                        deadline = None;
                    }
                }
            }
            if let Some((name, message)) = first_negative {
                let selection = match mode {
                    UpstreamSelection::Balanced => "balanced:negative",
                    UpstreamSelection::PreferPositive => "prefer_positive:negative",
                    UpstreamSelection::Consensus => "consensus:negative_fallback",
                    UpstreamSelection::Fastest => "fastest",
                }
                .to_string();
                return (
                    Ok(message),
                    UpstreamDecision {
                        group: Some(group.to_string()),
                        upstream: Some(name),
                        selection,
                        hedge: false,
                        fallback: false,
                    },
                );
            }
        }
        (
            Err(last_err.unwrap_or_else(|| anyhow!("上游分组 {group} 没有可用节点"))),
            err_decision(format!("{}:error", mode.as_str())),
        )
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

enum ProxyPolicy<'a> {
    Direct,
    System,
    Explicit(&'a str),
}

/// 决定 DoH 客户端如何处理系统代理。空值：国内单组上游直连，其它保持系统代理（兼容旧行为）；
/// `direct`/`none` 强制直连；`system` 跟随系统代理；其它按显式代理 URL 处理。
fn proxy_policy<'a>(proxy: Option<&'a str>, direct_default: bool) -> ProxyPolicy<'a> {
    let Some(proxy) = proxy.map(str::trim).filter(|value| !value.is_empty()) else {
        return if direct_default {
            ProxyPolicy::Direct
        } else {
            ProxyPolicy::System
        };
    };
    if proxy.eq_ignore_ascii_case("direct") || proxy.eq_ignore_ascii_case("none") {
        ProxyPolicy::Direct
    } else if proxy.eq_ignore_ascii_case("system") {
        ProxyPolicy::System
    } else {
        ProxyPolicy::Explicit(proxy)
    }
}

impl Upstream {
    #[cfg(test)]
    pub fn new(cfg: &UpstreamConfig) -> Result<Self> {
        Self::with_performance(cfg, &PerformanceConfig::default())
    }

    pub fn with_performance(cfg: &UpstreamConfig, performance: &PerformanceConfig) -> Result<Self> {
        Self::with_performance_policy(cfg, performance, false)
    }

    /// `direct_default`：未填写代理时是否默认直连（true 时调用 `.no_proxy()`，忽略系统代理）。
    pub(crate) fn with_performance_policy(
        cfg: &UpstreamConfig,
        performance: &PerformanceConfig,
        direct_default: bool,
    ) -> Result<Self> {
        if cfg.protocol != "doh"
            && cfg
                .proxy
                .as_deref()
                .is_some_and(|proxy| !proxy.trim().is_empty())
        {
            bail!("上游 {} 的代理目前仅支持 DoH 协议", cfg.name);
        }
        let plain_target = if matches!(cfg.protocol.as_str(), "udp" | "tcp") {
            let host = cfg
                .host
                .as_deref()
                .filter(|h| !h.trim().is_empty())
                .unwrap_or(&cfg.bootstrap);
            let addr: SocketAddr = host
                .trim()
                .parse()
                .with_context(|| format!("明文上游 {} 的地址必须是 IP:端口", cfg.name))?;
            if addr.port() == 0 {
                bail!("明文上游 {} 端口不能为 0", cfg.name);
            }
            Some(addr)
        } else {
            None
        };
        let bootstrap_text = match plain_target {
            Some(addr) => addr.to_string(),
            None => cfg.bootstrap.trim().to_string(),
        };
        let bootstrap: SocketAddr = match plain_target {
            Some(addr) => addr,
            None => bootstrap_text
                .parse()
                .with_context(|| format!("上游 {} bootstrap 不合法", cfg.name))?,
        };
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
                let mut builder = reqwest::Client::builder()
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
                    .http2_keep_alive_while_idle(true);
                match proxy_policy(cfg.proxy.as_deref(), direct_default) {
                    ProxyPolicy::Direct => {
                        // 直连：明确关闭 reqwest 的系统/环境代理读取。
                        builder = builder.no_proxy();
                    }
                    ProxyPolicy::System => {
                        // 跟随系统代理：保持 reqwest 默认行为。
                    }
                    ProxyPolicy::Explicit(proxy) => {
                        let proxy_url = reqwest::Proxy::all(proxy)
                            .with_context(|| format!("上游 {} 代理地址无效", cfg.name))?;
                        // 显式代理时关闭自动系统代理，确保只走用户指定的代理，不会回退直连/系统代理。
                        builder = builder.no_proxy().proxy(proxy_url);
                    }
                }
                let client = builder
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
            "udp" => Transport::Udp {
                addr: plain_target.expect("plain target"),
            },
            "tcp" => Transport::Tcp {
                addr: plain_target.expect("plain target"),
            },
            other => bail!("不支持的协议 {other}（支持 doh/doh3/dot/doq/udp/tcp）"),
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

    pub(crate) fn protocol_name(&self) -> &str {
        &self.protocol
    }

    pub(crate) fn display_name(&self) -> &str {
        &self.name
    }

    /// 诊断用只读查询：走真实上游传输（含代理/ECS/超时/响应校验），
    /// 但不更新 successes/failures、EWMA、熔断器或延迟直方图。
    pub(crate) async fn diagnose(
        &self,
        original: &Message,
        src: IpAddr,
        ecs: &EcsSettings,
    ) -> Result<Message> {
        self.query_inner(original, src, ecs, false).await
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
            Transport::Udp { addr } => self
                .query_udp(*addr, &query)
                .await
                .with_context(|| format!("上游 {} UDP 查询失败", self.name))?,
            Transport::Tcp { addr } => self
                .query_tcp(*addr, &query)
                .await
                .with_context(|| format!("上游 {} TCP 查询失败", self.name))?,
            #[cfg(test)]
            Transport::Mock {
                delay,
                code,
                answers,
            } => {
                tokio::time::sleep(*delay).await;
                let mut response = query.clone();
                response.metadata.message_type = MessageType::Response;
                response.metadata.response_code = *code;
                response.answers.clear();
                if let Some(q) = query.queries.first() {
                    for data in answers {
                        response.add_answer(hickory_server::proto::rr::Record::from_rdata(
                            q.name().clone(),
                            60,
                            data.clone(),
                        ));
                    }
                }
                response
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

    /// 明文 UDP 上游：单次超时内完成发送/接收；收到 TC 截断响应时自动改用 TCP 重试。
    async fn query_udp(&self, addr: SocketAddr, query: &Message) -> Result<Message> {
        let bytes = query.to_vec().context("编码 UDP DNS 查询失败")?;
        let bind_addr = if addr.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        };
        let exchange = async {
            let socket = tokio::net::UdpSocket::bind(bind_addr)
                .await
                .context("创建 UDP socket 失败")?;
            socket.connect(addr).await.context("连接 UDP DNS 上游失败")?;
            socket.send(&bytes).await.context("发送 UDP DNS 查询失败")?;
            let mut buf = vec![0u8; 4096];
            let n = socket
                .recv(&mut buf)
                .await
                .context("接收 UDP DNS 响应失败")?;
            buf.truncate(n);
            let response = Message::from_vec(&buf).context("解析 UDP DNS 响应失败")?;
            if response.metadata.truncation {
                return self.query_tcp(addr, query).await;
            }
            Ok(response)
        };
        tokio::time::timeout(self.timeout, exchange)
            .await
            .map_err(|_| anyhow!("UDP DNS 查询超时"))?
    }

    /// 明文 TCP 上游：2 字节长度前缀 + DNS 报文。
    async fn query_tcp(&self, addr: SocketAddr, query: &Message) -> Result<Message> {
        let bytes = query.to_vec().context("编码 TCP DNS 查询失败")?;
        let len = u16::try_from(bytes.len()).context("TCP DNS 查询报文过长")?;
        tokio::time::timeout(self.timeout, async {
            let mut stream = TcpStream::connect(addr)
                .await
                .context("连接 TCP DNS 上游失败")?;
            stream.set_nodelay(true).ok();
            stream
                .write_all(&len.to_be_bytes())
                .await
                .context("发送 TCP DNS 长度失败")?;
            stream
                .write_all(&bytes)
                .await
                .context("发送 TCP DNS 查询失败")?;
            let mut len_buf = [0u8; 2];
            stream
                .read_exact(&mut len_buf)
                .await
                .context("读取 TCP DNS 响应长度失败")?;
            let resp_len = usize::from(u16::from_be_bytes(len_buf));
            if resp_len < 12 {
                bail!("TCP DNS 响应过短");
            }
            let mut buf = vec![0u8; resp_len];
            stream
                .read_exact(&mut buf)
                .await
                .context("读取 TCP DNS 响应失败")?;
            Message::from_vec(&buf).context("解析 TCP DNS 响应失败")
        })
        .await
        .map_err(|_| anyhow!("TCP DNS 查询超时"))?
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ResponseClass {
    Positive,
    NxDomain,
    NoData,
    Incomplete,
    Other,
}

/// 区分正向应答、NXDOMAIN、NODATA、只有 CNAME 的不完整应答和其它响应码。
fn classify_response(original: &Message, response: &Message) -> ResponseClass {
    match response.metadata.response_code {
        ResponseCode::NoError => {}
        ResponseCode::NXDomain => return ResponseClass::NxDomain,
        _ => return ResponseClass::Other,
    }
    if response.answers.is_empty() {
        return ResponseClass::NoData;
    }
    let qtype = original.queries.first().map(|q| q.query_type());
    if qtype == Some(RecordType::CNAME) {
        return ResponseClass::Positive;
    }
    if response
        .answers
        .iter()
        .any(|record| record.record_type() != RecordType::CNAME)
    {
        ResponseClass::Positive
    } else {
        ResponseClass::Incomplete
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
    use hickory_server::proto::rr::{RData, Record, Name, RecordType};
    use hickory_server::proto::rr::rdata::{A, CNAME};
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
            proxy: None,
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
            proxy: None,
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
    fn proxy_policy_domestic_defaults_direct_and_overrides_work() {
        assert!(matches!(proxy_policy(None, true), ProxyPolicy::Direct));
        assert!(matches!(proxy_policy(Some("  "), true), ProxyPolicy::Direct));
        assert!(matches!(proxy_policy(None, false), ProxyPolicy::System));
        assert!(matches!(proxy_policy(Some("direct"), false), ProxyPolicy::Direct));
        assert!(matches!(proxy_policy(Some("SYSTEM"), true), ProxyPolicy::System));
        assert!(matches!(
            proxy_policy(Some("socks5h://127.0.0.1:10808"), true),
            ProxyPolicy::Explicit("socks5h://127.0.0.1:10808")
        ));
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
            proxy: None,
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
    #[test]
    fn response_classification_distinguishes_positive_negative_and_incomplete() {
        let mut query = Message::new(7, MessageType::Query, OpCode::Query);
        query.queries.push(Query::query(
            Name::from_str("example.com.").unwrap(),
            RecordType::A,
        ));
        let mut positive = Message::new(7, MessageType::Response, OpCode::Query);
        positive.metadata.response_code = ResponseCode::NoError;
        positive.add_answer(Record::from_rdata(
            Name::from_str("example.com.").unwrap(),
            60,
            RData::A(A("192.0.2.1".parse().unwrap())),
        ));
        assert_eq!(classify_response(&query, &positive), ResponseClass::Positive);

        let mut cname_only = Message::new(7, MessageType::Response, OpCode::Query);
        cname_only.metadata.response_code = ResponseCode::NoError;
        cname_only.add_answer(Record::from_rdata(
            Name::from_str("example.com.").unwrap(),
            60,
            RData::CNAME(CNAME(Name::from_str("target.example.").unwrap())),
        ));
        assert_eq!(classify_response(&query, &cname_only), ResponseClass::Incomplete);

        let mut nx = Message::new(7, MessageType::Response, OpCode::Query);
        nx.metadata.response_code = ResponseCode::NXDomain;
        assert_eq!(classify_response(&query, &nx), ResponseClass::NxDomain);

        let mut nodata = Message::new(7, MessageType::Response, OpCode::Query);
        nodata.metadata.response_code = ResponseCode::NoError;
        assert_eq!(classify_response(&query, &nodata), ResponseClass::NoData);
    }

    #[test]
    fn selection_config_is_clamped_in_pool() {
        let perf = PerformanceConfig {
            upstream_selection: UpstreamSelection::Consensus,
            upstream_selection_wait_ms: 9999,
            upstream_consensus_votes: 9,
            ..PerformanceConfig::default()
        };
        let ecs = EcsSettings::from_config(&crate::config::EcsConfig::default()).unwrap();
        let pool = UpstreamPool::new(&[], &GroupsConfig::default(), ecs, &perf).unwrap();
        assert_eq!(pool.selection, UpstreamSelection::Consensus);
        assert_eq!(pool.selection_wait, Duration::from_millis(3000));
        assert_eq!(pool.consensus_votes, 4);
    }

    fn mock_upstream(
        name: &str,
        delay_ms: u64,
        code: ResponseCode,
        answers: Vec<hickory_server::proto::rr::RData>,
    ) -> Arc<Upstream> {
        Arc::new(Upstream {
            name: name.to_string(),
            protocol: "mock".into(),
            url: None,
            host: None,
            bootstrap_text: "127.0.0.1:53".into(),
            transport: Transport::Mock {
                delay: Duration::from_millis(delay_ms),
                code,
                answers,
            },
            bootstrap: "127.0.0.1:53".parse().unwrap(),
            timeout: Duration::from_secs(2),
            ecs: false,
            latency: LatencyHistogram::default(),
            successes: AtomicU64::new(0),
            failures: AtomicU64::new(0),
            hedge_losses: AtomicU64::new(0),
            breaker: Mutex::new(Breaker::default()),
            breaker_failures: 3,
            breaker_cooldown: Duration::from_secs(30),
            ewma_rtt_us: AtomicU64::new(0),
            ewma_health: AtomicU64::new(1_000_000),
            padding_block: 0,
        })
    }

    fn mock_pool(
        selection: UpstreamSelection,
        wait_ms: u64,
        votes: u8,
        ups: Vec<Arc<Upstream>>,
    ) -> UpstreamPool {
        let ecs = EcsSettings::from_config(&crate::config::EcsConfig::default()).unwrap();
        let mut upstreams = HashMap::new();
        let mut group = Vec::new();
        for up in ups {
            upstreams.insert(up.name.clone(), up.clone());
            group.push(up);
        }
        let groups = HashMap::from([("domestic".to_string(), group)]);
        UpstreamPool {
            upstreams,
            groups,
            all_groups_use_ecs: false,
            ecs,
            max_parallel: 2,
            selection,
            selection_wait: Duration::from_millis(wait_ms),
            consensus_votes: usize::from(votes),
        }
    }

    fn query_a() -> Message {
        let mut q = Message::new(9, MessageType::Query, OpCode::Query);
        q.queries.push(Query::query(
            Name::from_str("example.com.").unwrap(),
            RecordType::A,
        ));
        q
    }

    fn a_answer(ip: &str) -> Vec<hickory_server::proto::rr::RData> {
        vec![RData::A(A(ip.parse().unwrap()))]
    }

    #[tokio::test]
    async fn balanced_prefers_positive_and_bounds_negative_wait() {
        let q = query_a();
        let src: IpAddr = "127.0.0.1".parse().unwrap();
        let ecs = EcsSettings::from_config(&crate::config::EcsConfig::default()).unwrap();

        let pool = mock_pool(
            UpstreamSelection::Balanced,
            200,
            2,
            vec![
                mock_upstream("neg-fast", 5, ResponseCode::NXDomain, vec![]),
                mock_upstream(
                    "pos-slow",
                    40,
                    ResponseCode::NoError,
                    a_answer("192.0.2.10"),
                ),
            ],
        );
        let (res, dec) = pool
            .query_group_with_ecs_traced("domestic", &q, src, &ecs)
            .await;
        assert!(res.is_ok());
        assert_eq!(dec.upstream.as_deref(), Some("pos-slow"));
        assert_eq!(dec.selection, "balanced:positive");

        let pool = mock_pool(
            UpstreamSelection::Balanced,
            30,
            2,
            vec![
                mock_upstream("neg-fast", 5, ResponseCode::NXDomain, vec![]),
                mock_upstream("pos-late", 120, ResponseCode::NoError, a_answer("192.0.2.11")),
            ],
        );
        let started = Instant::now();
        let (res, dec) = pool
            .query_group_with_ecs_traced("domestic", &q, src, &ecs)
            .await;
        assert_eq!(res.unwrap().metadata.response_code, ResponseCode::NXDomain);
        assert_eq!(dec.upstream.as_deref(), Some("neg-fast"));
        assert_eq!(dec.selection, "balanced:negative_wait");
        assert!(started.elapsed() < Duration::from_millis(100));
    }

    #[tokio::test]
    async fn prefer_positive_and_fastest_differ_on_negative_race() {
        let q = query_a();
        let src: IpAddr = "127.0.0.1".parse().unwrap();
        let ecs = EcsSettings::from_config(&crate::config::EcsConfig::default()).unwrap();
        let ups = || {
            vec![
                mock_upstream("neg", 5, ResponseCode::NXDomain, vec![]),
                mock_upstream("pos", 60, ResponseCode::NoError, a_answer("192.0.2.20")),
            ]
        };
        let pool = mock_pool(UpstreamSelection::PreferPositive, 150, 2, ups());
        let (res, dec) = pool
            .query_group_with_ecs_traced("domestic", &q, src, &ecs)
            .await;
        assert_eq!(res.unwrap().metadata.response_code, ResponseCode::NoError);
        assert_eq!(dec.upstream.as_deref(), Some("pos"));
        assert_eq!(dec.selection, "prefer_positive:positive");

        let pool = mock_pool(UpstreamSelection::Fastest, 150, 2, ups());
        let (res, dec) = pool
            .query_group_with_ecs_traced("domestic", &q, src, &ecs)
            .await;
        assert_eq!(res.unwrap().metadata.response_code, ResponseCode::NXDomain);
        assert_eq!(dec.upstream.as_deref(), Some("neg"));
        assert_eq!(dec.selection, "fastest");
    }

    #[tokio::test]
    async fn consensus_requires_same_negative_class_quorum() {
        let q = query_a();
        let src: IpAddr = "127.0.0.1".parse().unwrap();
        let ecs = EcsSettings::from_config(&crate::config::EcsConfig::default()).unwrap();

        let pool = mock_pool(
            UpstreamSelection::Consensus,
            150,
            2,
            vec![
                mock_upstream("n1", 5, ResponseCode::NXDomain, vec![]),
                mock_upstream("n2", 20, ResponseCode::NXDomain, vec![]),
            ],
        );
        let (res, dec) = pool
            .query_group_with_ecs_traced("domestic", &q, src, &ecs)
            .await;
        assert_eq!(res.unwrap().metadata.response_code, ResponseCode::NXDomain);
        assert_eq!(dec.selection, "consensus:negative_quorum");

        let pool = mock_pool(
            UpstreamSelection::Consensus,
            150,
            2,
            vec![
                mock_upstream("nx", 5, ResponseCode::NXDomain, vec![]),
                mock_upstream(
                    "positive",
                    80,
                    ResponseCode::NoError,
                    a_answer("192.0.2.30"),
                ),
            ],
        );
        let (res, dec) = pool
            .query_group_with_ecs_traced("domestic", &q, src, &ecs)
            .await;
        assert_eq!(res.unwrap().metadata.response_code, ResponseCode::NoError);
        assert_eq!(dec.upstream.as_deref(), Some("positive"));
        assert_eq!(dec.selection, "consensus:positive");

        let pool = mock_pool(
            UpstreamSelection::Consensus,
            30,
            2,
            vec![
                mock_upstream("nx", 5, ResponseCode::NXDomain, vec![]),
                mock_upstream("nodata", 100, ResponseCode::NoError, vec![]),
            ],
        );
        let (res, dec) = pool
            .query_group_with_ecs_traced("domestic", &q, src, &ecs)
            .await;
        assert_eq!(res.unwrap().metadata.response_code, ResponseCode::NXDomain);
        assert_eq!(dec.selection, "consensus:negative_fallback");
    }

    fn plain_upstream(protocol: &str, addr: SocketAddr) -> UpstreamConfig {
        UpstreamConfig {
            name: format!("plain-{protocol}"),
            protocol: protocol.to_string(),
            url: None,
            host: Some(addr.to_string()),
            bootstrap: String::new(),
            ecs: false,
            timeout_ms: 1500,
            proxy: None,
        }
    }

    fn plain_answer(q: &Message, truncated: bool) -> Message {
        let mut r = q.clone();
        r.metadata.message_type = MessageType::Response;
        r.metadata.truncation = truncated;
        if !truncated {
            let qq = q.queries.first().unwrap();
            r.add_answer(Record::from_rdata(
                qq.name().clone(),
                60,
                RData::A(A::new(192, 0, 2, 7)),
            ));
        }
        r
    }

    #[tokio::test]
    async fn plain_udp_and_tcp_upstreams_query_and_tc_falls_back_to_tcp() {
        let src: IpAddr = "127.0.0.1".parse().unwrap();
        let ecs = EcsSettings::from_config(&crate::config::EcsConfig::default()).unwrap();
        let q = query_a();

        // TCP 上游直连
        let tcp_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tcp_addr = tcp_listener.local_addr().unwrap();
        let tcp_task = tokio::spawn(async move {
            let (mut stream, _) = tcp_listener.accept().await.unwrap();
            let mut len_buf = [0u8; 2];
            tokio::io::AsyncReadExt::read_exact(&mut stream, &mut len_buf)
                .await
                .unwrap();
            let n = usize::from(u16::from_be_bytes(len_buf));
            let mut buf = vec![0u8; n];
            tokio::io::AsyncReadExt::read_exact(&mut stream, &mut buf)
                .await
                .unwrap();
            let query = Message::from_vec(&buf).unwrap();
            let bytes = plain_answer(&query, false).to_vec().unwrap();
            tokio::io::AsyncWriteExt::write_all(&mut stream, &(bytes.len() as u16).to_be_bytes())
                .await
                .unwrap();
            tokio::io::AsyncWriteExt::write_all(&mut stream, &bytes)
                .await
                .unwrap();
        });
        let up_tcp = Upstream::new(&plain_upstream("tcp", tcp_addr)).unwrap();
        let resp = up_tcp.query(&q, src, &ecs).await.unwrap();
        assert_eq!(resp.answers.len(), 1);
        tcp_task.await.unwrap();

        // UDP 与 TCP 同端口：UDP 回 TC，验证自动切换 TCP 重试。
        let udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = udp.local_addr().unwrap();
        let tcp_listener = tokio::net::TcpListener::bind(addr).await.unwrap();
        let tcp_used = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let tcp_used_bg = tcp_used.clone();
        let udp_task = tokio::spawn(async move {
            let mut buf = vec![0u8; 2048];
            let (n, peer) = udp.recv_from(&mut buf).await.unwrap();
            let query = Message::from_vec(&buf[..n]).unwrap();
            let bytes = plain_answer(&query, true).to_vec().unwrap();
            udp.send_to(&bytes, peer).await.unwrap();
        });
        let tcp_task = tokio::spawn(async move {
            let (mut stream, _) = tcp_listener.accept().await.unwrap();
            tcp_used_bg.store(true, std::sync::atomic::Ordering::SeqCst);
            let mut len_buf = [0u8; 2];
            tokio::io::AsyncReadExt::read_exact(&mut stream, &mut len_buf)
                .await
                .unwrap();
            let n = usize::from(u16::from_be_bytes(len_buf));
            let mut buf = vec![0u8; n];
            tokio::io::AsyncReadExt::read_exact(&mut stream, &mut buf)
                .await
                .unwrap();
            let query = Message::from_vec(&buf).unwrap();
            let bytes = plain_answer(&query, false).to_vec().unwrap();
            tokio::io::AsyncWriteExt::write_all(&mut stream, &(bytes.len() as u16).to_be_bytes())
                .await
                .unwrap();
            tokio::io::AsyncWriteExt::write_all(&mut stream, &bytes)
                .await
                .unwrap();
        });
        let up_udp = Upstream::new(&plain_upstream("udp", addr)).unwrap();
        let resp = up_udp.query(&q, src, &ecs).await.unwrap();
        assert_eq!(resp.answers.len(), 1);
        assert!(tcp_used.load(std::sync::atomic::Ordering::SeqCst));
        udp_task.await.unwrap();
        tcp_task.await.unwrap();
    }

    #[test]
    fn proxy_is_rejected_for_non_doh_upstream() {
        let mut cfg = plain_upstream("udp", "127.0.0.1:53".parse().unwrap());
        cfg.proxy = Some("socks5h://127.0.0.1:1070".into());
        assert!(Upstream::new(&cfg).is_err());
        let mut cfg = plain_upstream("doh", "127.0.0.1:443".parse().unwrap());
        cfg.url = Some("https://example.com/dns-query".into());
        cfg.host = None;
        cfg.bootstrap = "1.1.1.1:443".into();
        cfg.proxy = Some("socks5h://127.0.0.1:1070".into());
        assert!(Upstream::new(&cfg).is_ok());
    }

    #[tokio::test]
    async fn diagnose_queries_without_touching_health_counters() {
        let up = mock_upstream("diag", 0, ResponseCode::NoError, a_answer("192.0.2.9"));
        let q = query_a();
        let src: IpAddr = "127.0.0.1".parse().unwrap();
        let ecs = EcsSettings::from_config(&crate::config::EcsConfig::default()).unwrap();
        let before = up.stat();
        let resp = up.diagnose(&q, src, &ecs).await.expect("diagnose query");
        assert_eq!(resp.metadata.response_code, ResponseCode::NoError);
        assert_eq!(resp.answers.len(), 1);
        let after = up.stat();
        assert_eq!(after.successes, before.successes);
        assert_eq!(after.failures, before.failures);
        assert_eq!(after.consecutive_failures, before.consecutive_failures);
        assert_eq!(after.ewma_rtt_ms, before.ewma_rtt_ms);
        assert_eq!(after.successes, before.successes);
    }
}
