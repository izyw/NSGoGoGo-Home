use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use arc_swap::ArcSwap;
use hickory_server::proto::op::{Edns, Message, MessageType, ResponseCode};
use hickory_server::proto::rr::RData;
use hickory_server::proto::rr::rdata::opt::EdnsCode;
use hickory_server::proto::rr::rdata::svcb::SvcParamKey;
use hickory_server::proto::rr::{Record, RecordType};
use tokio::sync::{Mutex as TokioMutex, Semaphore};
use tokio::task::JoinSet;

use crate::acl::{AccessControl, RateDecision};
use crate::cache::{CacheKey, DnsCache};
use crate::config::{FastestIpConfig, PerformanceConfig, StalePolicy};
use crate::diagnostics::{
    DiagnoseAnswer, DiagnoseAttempt, DiagnoseReport, MAX_DIAGNOSE_ANSWERS, MAX_DIAGNOSE_UPSTREAMS,
};
use crate::ecs::{EcsKey, EcsSettings};
use crate::fastpath::{build_fast_reply_into, build_fast_reply_into_limit, parse_fast_query};
use crate::hosts::LocalHosts;
use crate::local_forward::LocalForward;
use crate::metrics::Metrics;
use crate::querylog::{QueryLog, now_ms};
use crate::querytrace::{QueryTrace, UpstreamDecision};
use crate::router::{Route, Router};
use crate::tunnel::{TUNNEL_EDNS_CODE, Tunnel};
use crate::upstream::UpstreamPool;
use crate::views::{ViewDef, ViewsRuntime};

#[derive(Debug, Clone, Copy)]
enum RefreshReason {
    Prefetch { previous_remaining: u32 },
    KeepHot,
    Stale,
    StaleVerify,
}

/// 单次请求的解析计划快照：View、路由组、ECS 生效状态。请求内及后台刷新保持一致。
#[derive(Debug, Clone)]
struct QueryPlan {
    view: Option<ViewDef>,
    route: Route,
    /// 命中的分流规则（用于查询决策追踪）
    rule: String,
    primary_group: String,
    secondary_group: String,
    fallback: bool,
    primary_forwarded: bool,
    secondary_available: bool,
    /// 本地上游使用的 ECS 设置（含 View 覆盖）
    effective_ecs: EcsSettings,
    /// 缓存分区使用的 ECS 设置（隧道转发时以隧道入口全局 ECS 为准）
    cache_ecs: EcsSettings,
    uses_ecs: bool,
}

impl QueryPlan {
    fn view_id(&self) -> u32 {
        self.view.as_ref().map(|v| v.cache_tag).unwrap_or(0)
    }
}


fn keep_hot_lead(original_ttl: u32) -> u32 {
    (original_ttl / 20).clamp(2, 10).min(original_ttl.max(1))
}

fn elapsed_ms(d: Duration) -> f64 {
    (d.as_secs_f64() * 1000.0 * 100.0).round() / 100.0
}

fn diagnose_rcode(response: &Message) -> String {
    format!("{:?}", response.metadata.response_code).to_ascii_uppercase()
}

fn attempt_from_result(
    upstream: &str,
    protocol: &str,
    latency_ms: f64,
    result: Result<Message>,
) -> DiagnoseAttempt {
    match result {
        Ok(response) => {
            let mut answers = Vec::new();
            let mut answers_total = 0usize;
            for record in &response.answers {
                if record.record_type() == RecordType::OPT {
                    continue;
                }
                answers_total += 1;
                if answers.len() < MAX_DIAGNOSE_ANSWERS {
                    answers.push(DiagnoseAnswer {
                        name: record.name.to_string(),
                        record_type: record.record_type().to_string(),
                        ttl: record.ttl,
                        value: record.data.to_string(),
                    });
                }
            }
            DiagnoseAttempt {
                upstream: upstream.to_string(),
                protocol: protocol.to_string(),
                ok: true,
                rcode: diagnose_rcode(&response),
                error: None,
                latency_ms,
                answers,
                answers_total,
            }
        }
        Err(err) => DiagnoseAttempt {
            upstream: upstream.to_string(),
            protocol: protocol.to_string(),
            ok: false,
            rcode: "ERROR".to_string(),
            error: Some(format!("{err:#}")),
            latency_ms,
            answers: Vec::new(),
            answers_total: 0,
        },
    }
}

fn local_trace(rule: &str, selection: &str, elapsed: Duration) -> QueryTrace {
    QueryTrace {
        rule: Some(rule.to_string()),
        selection: Some(selection.to_string()),
        cache_ms: Some(elapsed_ms(elapsed)),
        total_ms: Some(elapsed_ms(elapsed)),
        ..Default::default()
    }
}

fn cache_trace(plan: Option<&QueryPlan>, selection: &str, elapsed: Duration) -> QueryTrace {
    QueryTrace {
        rule: Some(
            plan.map(|p| p.rule.clone())
                .unwrap_or_else(|| "cache".to_string()),
        ),
        group: plan.map(|p| p.primary_group.clone()),
        selection: Some(selection.to_string()),
        cache_ms: Some(elapsed_ms(elapsed)),
        total_ms: Some(elapsed_ms(elapsed)),
        ..Default::default()
    }
}

#[derive(Debug, Clone)]
struct HotEntry {
    hits: u32,
    window_started: Instant,
    last_seen: Instant,
    plan: QueryPlan,
    request: Message,
    src: IpAddr,
}

#[derive(Debug, Default)]
struct KeepHotState {
    entries: HashMap<CacheKey, HotEntry>,
}

pub struct Resolver {
    /// 支持热重载的动态部分：路由规则/覆盖、ACL/allow_file、本地 hosts、上游池、ECS、性能参数。
    pub router: ArcSwap<Router>,
    pub pool: Arc<ArcSwap<UpstreamPool>>,
    pub cache: DnsCache,
    pub access: ArcSwap<AccessControl>,
    hosts: ArcSwap<LocalHosts>,
    local_forward: ArcSwap<LocalForward>,
    pub views: ArcSwap<ViewsRuntime>,
    pub ecs: ArcSwap<EcsSettings>,
    pub metrics: Arc<Metrics>,
    stale_policy: StalePolicy,
    stale_verify_timeout: Duration,
    tunnel: Option<Arc<Tunnel>>,
    performance: ArcSwap<PerformanceConfig>,
    fastest_ip: ArcSwap<FastestIpConfig>,
    /// 记录每个 cache key 最近一次后台刷新时间，防止上游故障时被查询风暴放大。
    refresh_attempts: Mutex<HashMap<CacheKey, Instant>>,
    /// 热点站点保持热缓存（[performance].keep_hot，默认关闭）：仅记录最近命中的少量热 key。
    keep_hot: Mutex<KeepHotState>,
    /// 同一个 cache key 的并发未命中请求合并为一次上游查询。
    inflight: Mutex<HashMap<CacheKey, Arc<TokioMutex<()>>>>,
    refresh_limiter: Arc<Semaphore>,
    /// 可选面板解析记录（仅 `[query_log] enabled=true` 且面板启用时存在）。
    query_log: Option<Arc<QueryLog>>,
}

impl Resolver {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        router: Router,
        pool: Arc<ArcSwap<UpstreamPool>>,
        cache: DnsCache,
        access: AccessControl,
        hosts: LocalHosts,
        local_forward: LocalForward,
        views: ViewsRuntime,
        ecs: EcsSettings,
        metrics: Arc<Metrics>,
        stale_policy: StalePolicy,
        stale_verify_timeout: Duration,
        tunnel: Option<Arc<Tunnel>>,
        performance: PerformanceConfig,
        fastest_ip: FastestIpConfig,
        query_log: Option<Arc<QueryLog>>,
    ) -> Self {
        Self {
            router: ArcSwap::from_pointee(router),
            pool,
            cache,
            access: ArcSwap::from_pointee(access),
            hosts: ArcSwap::from_pointee(hosts),
            local_forward: ArcSwap::from_pointee(local_forward),
            views: ArcSwap::from_pointee(views),
            ecs: ArcSwap::from_pointee(ecs),
            metrics,
            stale_policy,
            stale_verify_timeout,
            tunnel,
            performance: ArcSwap::from_pointee(performance),
            fastest_ip: ArcSwap::from_pointee(fastest_ip),
            refresh_attempts: Mutex::new(HashMap::new()),
            keep_hot: Mutex::new(KeepHotState::default()),
            inflight: Mutex::new(HashMap::new()),
            refresh_limiter: Arc::new(Semaphore::new(32)),
            query_log,
        }
    }

    /// 配置热重载：在全部组件校验/构建成功后替换上游池、ECS、性能参数及动态路由。
    #[allow(clippy::too_many_arguments)]
    pub fn apply_runtime(
        &self,
        pool: UpstreamPool,
        ecs: EcsSettings,
        performance: PerformanceConfig,
        fastest_ip: FastestIpConfig,
        router: Router,
        access: AccessControl,
        hosts: LocalHosts,
        local_forward: LocalForward,
        views: ViewsRuntime,
    ) {
        self.pool.store(Arc::new(pool));
        self.ecs.store(Arc::new(ecs));
        let keep_hot_enabled = performance.keep_hot;
        self.performance.store(Arc::new(performance));
        if !keep_hot_enabled {
            self.keep_hot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .entries
                .clear();
        }
        self.fastest_ip.store(Arc::new(fastest_ip));
        self.router.store(Arc::new(router));
        self.access.store(Arc::new(access));
        self.hosts.store(Arc::new(hosts));
        self.local_forward.store(Arc::new(local_forward));
        self.views.store(Arc::new(views));
    }

    /// 按来源 IP 取匹配的客户端 View（无匹配返回 None）；服务端用于 View 级限速覆盖。
    pub fn view_for(&self, src: IpAddr) -> Option<ViewDef> {
        self.views.load().find(src).cloned()
    }

    /// 响应 EDNS Padding 块大小（0=关闭，热重载性能配置后立即生效）。
    pub fn edns_padding_block(&self) -> usize {
        let perf = self.performance.load_full();
        if perf.edns_padding {
            perf.edns_padding_block_size
        } else {
            0
        }
    }

    /// 从请求生成 QueryPlan（仅在需要真实路由/刷新/未命中时调用，避免缓存命中热路径开销）。
    fn plan_for_request(&self, request: &Message, view: Option<&ViewDef>) -> QueryPlan {
        let qname = request
            .queries
            .first()
            .map(|q| q.name().to_string())
            .unwrap_or_default();
        self.plan_for(&qname, view)
    }

    /// 计算单次请求的 View 路由组与 ECS 生效策略。
    fn plan_for(&self, qname: &str, view: Option<&ViewDef>) -> QueryPlan {
        let (route, rule, fallback) = {
            let router = self.router.load();
            let (route, rule) = router.route_with_rule(qname);
            (route, rule, router.fallback())
        };
        let global_ecs = (*self.ecs.load_full()).clone();
        let effective_ecs = match view.and_then(|v| v.ecs) {
            Some(enabled) => global_ecs.with_enabled(enabled),
            None => global_ecs.clone(),
        };
        let domestic_group = view
            .map(|v| v.domestic_group().to_string())
            .unwrap_or_else(|| "domestic".to_string());
        let foreign_group = view
            .map(|v| v.foreign_group().to_string())
            .unwrap_or_else(|| "foreign".to_string());
        let (primary_group, secondary_group) = match route {
            Route::Domestic => (domestic_group, foreign_group),
            Route::Foreign => (foreign_group, domestic_group),
        };
        let pool = self.pool.load_full();
        let primary_forwarded = self
            .tunnel
            .as_ref()
            .is_some_and(|tunnel| tunnel.forwards_group(&primary_group));
        let secondary_available =
            fallback && secondary_group != primary_group && pool.group_exists(&secondary_group);
        let (uses_ecs, cache_ecs) = if primary_forwarded {
            // 隧道使用入口节点启动时的全局 ECS 设置，不受本地 View 覆盖影响。
            (global_ecs.enabled, global_ecs)
        } else {
            let primary_uses = effective_ecs.enabled && pool.group_uses_ecs(&primary_group);
            let secondary_uses = secondary_available
                && effective_ecs.enabled
                && pool.group_uses_ecs(&secondary_group);
            (primary_uses || secondary_uses, effective_ecs.clone())
        };
        QueryPlan {
            view: view.cloned(),
            route,
            rule: match view {
                Some(_) => format!("view:{rule}"),
                None => rule.to_string(),
            },
            primary_group,
            secondary_group,
            fallback,
            primary_forwarded,
            secondary_available,
            effective_ecs,
            cache_ecs,
            uses_ecs,
        }
    }

    pub fn check_peer_request(&self, message: &Message) -> Option<Result<String, String>> {
        self.tunnel.as_ref()?.check_peer_request(message)
    }

    /// 二进制帧隧道鉴权：由 tunnel_quic 服务端调用，复用同一 Token/时间窗/nonce/分组校验。
    pub fn check_peer_frame_auth(
        &self,
        group: &str,
        sender: &str,
        timestamp: u64,
        nonce: &str,
        token: &[u8],
    ) -> Result<(), String> {
        let Some(tunnel) = self.tunnel.as_ref() else {
            return Err("隧道未启用".to_string());
        };
        tunnel.check_peer_auth(group, sender, timestamp, nonce, token)
    }

    /// 由对端节点转发过来的查询：直接按对端指定的分组、保留入口生成的 ECS 本地上游解析。
    pub async fn resolve_from_peer(
        &self,
        group: &str,
        request: &Message,
        src: IpAddr,
    ) -> Result<Message> {
        let mut query = request.clone();
        if let Some(edns) = query.edns.as_mut() {
            edns.options_mut()
                .remove(EdnsCode::Unknown(TUNNEL_EDNS_CODE));
        }
        self.pool
            .load_full()
            .query_group_preserve_ecs(group, &query, src)
            .await
    }

    /// 解析并返回 `(结果, cache_hit)`；`cache_hit=false` 表示经历了上游查询/刷新，
    /// 供公开档动态封禁统计缓存未命中比例。外层在不影响解析路径的前提下把结果
    /// 写入可选的面板内存解析记录。
    /// UDP 缓存命中快路径：同步解析最小查询集、ACL/限速校验、查 wire 模板并直接返回
    /// 编码好的 DNS 响应；任何不满足条件的情况返回 None，由原 hickory/Resolver 路径处理。
    pub fn fast_udp_reply(
        &self,
        raw: &[u8],
        peer: IpAddr,
        trust_ecs_client: bool,
    ) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(512);
        if self.fast_udp_reply_into(raw, peer, trust_ecs_client, &mut out) {
            Some(out)
        } else {
            None
        }
    }

    /// 与 `fast_udp_reply` 相同，但把响应写入调用方复用的缓冲区（阻塞 UDP 线程零分配热路径）。
    pub fn fast_udp_reply_into(
        &self,
        raw: &[u8],
        peer: IpAddr,
        trust_ecs_client: bool,
        out: &mut Vec<u8>,
    ) -> bool {
        self.try_fast_reply_into(raw, peer, trust_ecs_client, out, false)
            .is_some()
    }

    /// TCP 缓存命中快路径（无 512 字节限制，按 65535 上限检验模板）。
    pub fn fast_tcp_reply(
        &self,
        raw: &[u8],
        peer: IpAddr,
        trust_ecs_client: bool,
    ) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(1024);
        if self.fast_tcp_reply_into(raw, peer, trust_ecs_client, &mut out) {
            Some(out)
        } else {
            None
        }
    }

    pub fn fast_tcp_reply_into(
        &self,
        raw: &[u8],
        peer: IpAddr,
        trust_ecs_client: bool,
        out: &mut Vec<u8>,
    ) -> bool {
        self.try_fast_reply_into(raw, peer, trust_ecs_client, out, true)
            .is_some()
    }

    fn try_fast_reply_into(
        &self,
        raw: &[u8],
        peer: IpAddr,
        trust_ecs_client: bool,
        out: &mut Vec<u8>,
        tcp: bool,
    ) -> Option<()> {
        // 有 View / 本地 hosts / 隧道时，缓存分区或响应语义更复杂：全部走原路径。
        if self.views.load().len() > 0 || self.hosts.load().len() > 0 || self.tunnel.is_some() {
            return None;
        }
        let parsed = parse_fast_query(raw, peer, trust_ecs_client)?;
        let perf = self.performance.load_full();
        // 开启 AAAA 过滤时 AAAA 必须走慢路径生成空应答，避免命中过滤前缓存的旧 AAAA。
        if perf.filter_aaaa && parsed.qtype == RecordType::AAAA {
            return None;
        }
        // 本地域名（.lan/DHCP/私有 PTR）交给本地 dnsmasq，不进入快路径缓存。
        if self.local_forward.load().matches_name(&parsed.name) {
            return None;
        }
        let has_edns = parsed.has_edns;
        let effective_src = parsed.effective_src;
        let reply_meta = parsed.reply_meta();
        if has_edns && self.edns_padding_block() >= 2 {
            return None;
        }
        let access = self.access.load_full();
        if !access.allowed(effective_src) {
            return None;
        }
        let ecs_cfg = self.ecs.load_full();
        if ecs_cfg.enabled && !self.pool.load().all_groups_use_ecs() {
            return None;
        }
        let ecs_key = if ecs_cfg.enabled {
            ecs_cfg.cache_key(effective_src)
        } else {
            EcsKey::None
        };
        let key = CacheKey {
            name: parsed.name,
            qtype: u16::from(parsed.qtype),
            qclass: 1,
            dnssec_ok: parsed.dnssec_ok,
            ecs: ecs_key,
            view_id: 0,
        };
        let started = Instant::now();
        let hit = self
            .cache
            .fast_lookup_fresh(&key, perf.prefetch_window_secs, has_edns)?;
        if perf.prefetch
            && self.should_prefetch(
                &perf,
                hit.remaining,
                hit.original_ttl,
                hit.hits,
                hit.window_hits,
            )
        {
            // 进入 TTL 尾段需要后台刷新：交回原路径处理（含预取调度/指标）。
            return None;
        }
        if perf.keep_hot {
            self.touch_keep_hot(&key, &perf);
        }
        if tcp {
            build_fast_reply_into_limit(&hit.template, raw, reply_meta, hit.elapsed, 65_535, out)?;
        } else {
            build_fast_reply_into(&hit.template, raw, reply_meta, hit.elapsed, out)?;
        }
        if !access.rate_limit_effectively_unlimited()
            && !matches!(access.check_rate(effective_src, None), RateDecision::Allow)
        {
            return None;
        }
        self.metrics.inc_queries();
        self.metrics.inc_cache_hits();
        let latency = started.elapsed();
        self.metrics.observe_cache_hit_latency(latency);
        self.metrics.observe_request_latency(latency);
        if let Some(query_log) = &self.query_log {
            query_log.record_fast_hit(hit.template, hit.elapsed, effective_src, latency);
        }
        Some(())
    }

    /// 面板“测试解析”使用：走正常 Resolver 路由/缓存/上游路径，但不写入查询日志、也不走 ACL。
    pub async fn resolve_panel_test(
        self: &Arc<Self>,
        request: &Message,
        src: IpAddr,
    ) -> (Result<Message>, bool, QueryTrace) {
        let view = self.view_for(src);
        let (mut result, cache_hit, trace) =
            self.resolve_tracked_inner(request, src, view).await;
        if self.performance.load().filter_aaaa
            && let Ok(response) = result.as_mut()
        {
            strip_ipv6_hints(response);
        }
        (result, cache_hit, trace)
    }

    /// 面板高级 DNS 诊断：不读取/写入缓存、不写查询日志。
    ///
    /// - `mode = "auto"`：按当前分流规则测一次（含 hosts / 本地条件转发 / 隧道 / fallback），
    ///   不读缓存；
    /// - `mode = "compare"`：按当前路由分组的全部上游并发查询，逐个返回 RCODE/耗时/应答；
    ///   每个上游走只读诊断通道，不改变 successes/failures、EWMA 或熔断状态；
    /// - `mode = "upstream"`：只查询 `upstream_name` 指定的上游（同样走只读诊断通道）。
    pub async fn diagnose(
        &self,
        request: &Message,
        src: IpAddr,
        mode: &str,
        upstream_name: Option<&str>,
    ) -> Result<DiagnoseReport> {
        let started = Instant::now();
        let Some(query) = request.queries.first() else {
            return Err(anyhow!("请求缺少问题段"));
        };
        let pool = self.pool.load_full();
        let view = self.view_for(src);
        let plan = self.plan_for_request(request, view.as_ref());
        let mode_norm = mode.trim().to_ascii_lowercase();
        let (rule, group, selection, hedge, fallback, attempts) = match mode_norm.as_str() {
            "auto" => {
                if let Some(response) = self.hosts.load().resolve(request) {
                    (
                        "hosts".to_string(),
                        "local".to_string(),
                        Some("hosts".to_string()),
                        false,
                        false,
                        vec![attempt_from_result(
                            "hosts",
                            "local",
                            elapsed_ms(started.elapsed()),
                            Ok(response),
                        )],
                    )
                } else {
                    let local_forward = self.local_forward.load_full();
                    if local_forward.matches_name(query.name()) {
                        let local_started = Instant::now();
                        let result = local_forward.query(request).await.map(|mut response| {
                            finalize_response(&mut response, request);
                            response
                        });
                        (
                            "local_forward".to_string(),
                            "local".to_string(),
                            Some("local_forward".to_string()),
                            false,
                            false,
                            vec![attempt_from_result(
                                &local_forward.address().to_string(),
                                "local",
                                elapsed_ms(local_started.elapsed()),
                                result,
                            )],
                        )
                    } else {
                        let query_started = Instant::now();
                        let (result, decision) =
                            self.query_upstreams_traced(&plan, request, src).await;
                        let latency_ms = elapsed_ms(query_started.elapsed());
                        let upstream = decision
                            .upstream
                            .clone()
                            .unwrap_or_else(|| "上游".to_string());
                        let protocol = pool
                            .upstream_by_name(&upstream)
                            .map(|up| up.protocol_name().to_string())
                            .unwrap_or_default();
                        let group = decision
                            .group
                            .clone()
                            .unwrap_or_else(|| plan.primary_group.clone());
                        (
                            plan.rule.clone(),
                            group,
                            Some(decision.selection.clone()),
                            decision.hedge,
                            decision.fallback,
                            vec![attempt_from_result(&upstream, &protocol, latency_ms, result)],
                        )
                    }
                }
            }
            "compare" => {
                if plan.primary_forwarded {
                    return Err(anyhow!(
                        "该域名分组由双机隧道转发，本机无法逐个上游对比；请改用“按当前分流”诊断"
                    ));
                }
                let members = pool
                    .group_upstreams(&plan.primary_group)
                    .filter(|members| !members.is_empty())
                    .ok_or_else(|| anyhow!("分组 {} 没有可用上游", plan.primary_group))?;
                if members.len() > MAX_DIAGNOSE_UPSTREAMS {
                    return Err(anyhow!(
                        "该分组上游超过 {} 个，请改用“指定一个上游”诊断",
                        MAX_DIAGNOSE_UPSTREAMS
                    ));
                }
                let ecs = plan.effective_ecs.clone();
                let mut set = JoinSet::new();
                for (index, upstream) in members.into_iter().enumerate() {
                    let request = request.clone();
                    let ecs = ecs.clone();
                    set.spawn(async move {
                        let query_started = Instant::now();
                        let result = upstream.diagnose(&request, src, &ecs).await;
                        let attempt = attempt_from_result(
                            upstream.display_name(),
                            upstream.protocol_name(),
                            elapsed_ms(query_started.elapsed()),
                            result,
                        );
                        (index, attempt)
                    });
                }
                let mut collected: Vec<(usize, DiagnoseAttempt)> = Vec::new();
                while let Some(joined) = set.join_next().await {
                    match joined {
                        Ok(item) => collected.push(item),
                        Err(err) => tracing::warn!(%err, "diagnostic upstream task failed"),
                    }
                }
                collected.sort_by_key(|(index, _)| *index);
                let attempts = collected.into_iter().map(|(_, attempt)| attempt).collect();
                (
                    plan.rule.clone(),
                    plan.primary_group.clone(),
                    Some("compare_all".to_string()),
                    false,
                    false,
                    attempts,
                )
            }
            "upstream" => {
                let name = upstream_name
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .ok_or_else(|| anyhow!("未指定上游"))?;
                let upstream = pool
                    .upstream_by_name(name)
                    .ok_or_else(|| anyhow!("未知的上游: {name}"))?;
                let query_started = Instant::now();
                let result = upstream.diagnose(request, src, &plan.effective_ecs).await;
                let attempt = attempt_from_result(
                    upstream.display_name(),
                    upstream.protocol_name(),
                    elapsed_ms(query_started.elapsed()),
                    result,
                );
                (
                    plan.rule.clone(),
                    plan.primary_group.clone(),
                    Some("specific".to_string()),
                    false,
                    false,
                    vec![attempt],
                )
            }
            _ => return Err(anyhow!("不支持的诊断方式: {mode}")),
        };
        Ok(DiagnoseReport {
            mode: mode_norm,
            rule,
            group,
            selection,
            hedge,
            fallback,
            attempts,
            total_ms: elapsed_ms(started.elapsed()),
        })
    }

    pub async fn resolve_tracked(
        self: &Arc<Self>,
        request: &Message,
        src: IpAddr,
        view: Option<ViewDef>,
    ) -> (Result<Message>, bool) {
        let ts_ms = if self.query_log.is_some() {
            now_ms()
        } else {
            0
        };
        let started = Instant::now();
        let (mut result, cache_hit, trace) =
            self.resolve_tracked_inner(request, src, view).await;
        if self.performance.load().filter_aaaa
            && let Ok(response) = result.as_mut()
        {
            strip_ipv6_hints(response);
        }
        if let Some(query_log) = &self.query_log {
            query_log.record_traced(
                request,
                &result,
                cache_hit,
                src,
                ts_ms,
                started.elapsed(),
                trace,
            );
        }
        (result, cache_hit)
    }

    /// 记录在到达 Resolver 前被 ACL/限速/格式校验拒绝的请求（面板解析记录完整性）。
    pub fn log_refused(&self, request: &Message, src: IpAddr, rcode: &str, reason: &str) {
        if let Some(query_log) = &self.query_log {
            query_log.record_refused(request, src, rcode, reason, Duration::from_millis(0));
        }
    }

    async fn resolve_tracked_inner(
        self: &Arc<Self>,
        request: &Message,
        src: IpAddr,
        view: Option<ViewDef>,
    ) -> (Result<Message>, bool, QueryTrace) {
        let started = Instant::now();
        let Some(query) = request.queries.first() else {
            return (
                Err(anyhow!("请求缺少问题段")),
                false,
                local_trace("invalid", "error", started.elapsed()),
            );
        };
        if query.query_type() == RecordType::ANY {
            return (
                Err(anyhow!("ANY 查询已禁用")),
                false,
                local_trace("invalid", "error", started.elapsed()),
            );
        }
        if query.query_type() == RecordType::AAAA && self.performance.load().filter_aaaa {
            return (
                Ok(filtered_aaaa_nodata(request)),
                false,
                local_trace("filter_aaaa", "local_filter", started.elapsed()),
            );
        }

        // 0. 本地 hosts 静态记录：直接返回，不查缓存/上游。
        if let Some(response) = self.hosts.load().resolve(request) {
            self.metrics.inc_local_hosts_hits();
            self.metrics.observe_local_hosts_latency(started.elapsed());
            return (
                Ok(response),
                true,
                local_trace("hosts", "local_hosts", started.elapsed()),
            );
        }

        // 0.5 本地域名条件转发（.lan / home.arpa / 私有 PTR → 本机 dnsmasq）：
        // 不进入 DNS 缓存，避免本地记录或上游答案混淆；公网域名仍走正常缓存/上游快路径。
        let local_forward = self.local_forward.load_full();
        if local_forward.matches_name(query.name()) {
            let local_started = Instant::now();
            self.metrics.inc_cache_misses();
            let result = local_forward.query(request).await;
            self.metrics.observe_cache_miss_latency(started.elapsed());
            let mut trace = QueryTrace {
                rule: Some("local_forward".to_string()),
                group: Some("local".to_string()),
                upstream: Some(local_forward.address().to_string()),
                selection: Some("local_forward".to_string()),
                upstream_ms: Some(elapsed_ms(local_started.elapsed())),
                total_ms: Some(elapsed_ms(started.elapsed())),
                ..Default::default()
            };
            return match result {
                Ok(mut response) => {
                    finalize_response(&mut response, request);
                    (Ok(response), false, trace)
                }
                Err(err) => {
                    trace.selection = Some("local_forward_error".to_string());
                    (Err(err), false, trace)
                }
            };
        }

        // 缓存键快速路径：无 View、无隧道，且全局 ECS 关闭或所有分组都实际发送 ECS 时，
        // 无需解析域名路由即可确定缓存键；命中时零额外分配/路由查找。
        let global_ecs = self.ecs.load_full();
        let fast_ecs_key = view.is_none()
            && self.tunnel.is_none()
            && (!global_ecs.enabled || self.pool.load().all_groups_use_ecs());
        let mut lazy_plan: Option<QueryPlan> = None;
        let key_opt = if fast_ecs_key {
            let ecs_key = if global_ecs.enabled {
                global_ecs.cache_key(src)
            } else {
                EcsKey::None
            };
            DnsCache::make_key_with_view(request, ecs_key, 0)
        } else {
            let plan = self.plan_for_request(request, view.as_ref());
            let ecs_key = if plan.uses_ecs {
                plan.cache_ecs.cache_key(src)
            } else {
                EcsKey::None
            };
            let view_id = plan.view_id();
            lazy_plan = Some(plan);
            DnsCache::make_key_with_view(request, ecs_key, view_id)
        };
        let cache_key = match key_opt {
            Some(key) => key,
            None => {
                return (
                    Err(anyhow!("无法生成缓存键")),
                    false,
                    local_trace("cache_key", "error", started.elapsed()),
                );
            }
        };
        let perf = self.performance.load_full();
        if perf.keep_hot {
            let plan = lazy_plan
                .get_or_insert_with(|| self.plan_for_request(request, view.as_ref()))
                .clone();
            self.record_keep_hot_query(cache_key.clone(), plan, request.clone(), src, &perf);
        }

        // 1. 新鲜缓存（含 ECS scope 共享超网）：直接返回，零上游延迟；
        //    达到热度门槛且进入 TTL 尾段则提前后台刷新。
        if let Some((matched_key, mut cached, remaining, original_ttl, hits, window_hits)) = self
            .cache
            .lookup_fresh_with_meta(&cache_key, perf.prefetch_window_secs)
        {
            self.metrics.inc_cache_hits();
            if self.should_prefetch(&perf, remaining, original_ttl, hits, window_hits) {
                let plan = lazy_plan
                    .get_or_insert_with(|| self.plan_for_request(request, view.as_ref()))
                    .clone();
                self.spawn_refresh(
                    matched_key,
                    cache_key.clone(),
                    plan,
                    request.clone(),
                    src,
                    RefreshReason::Prefetch {
                        previous_remaining: remaining,
                    },
                );
            }
            restore_client_header(&mut cached, request);
            self.metrics.observe_cache_hit_latency(started.elapsed());
            let trace = cache_trace(lazy_plan.as_ref(), "cache_hit", started.elapsed());
            return (Ok(cached), true, trace);
        }

        // 2. 过期但仍在 stale 窗口：
        //    immediate 模式立即回旧值并后台刷新；
        //    verify 模式最多等待 stale_verify_timeout，上游刷新成功回新答案，超时才回旧值；
        //    failure 模式只在已经知道上游失败时直接回旧值，否则先尝试上游。
        let stale_candidate = self.cache.lookup_stale(&cache_key);
        if matches!(self.stale_policy, StalePolicy::Verify)
            && let Some((stale_key, mut stale)) = stale_candidate.clone()
        {
            let plan = lazy_plan
                .get_or_insert_with(|| self.plan_for_request(request, view.as_ref()))
                .clone();
            self.spawn_refresh(
                stale_key,
                cache_key.clone(),
                plan,
                request.clone(),
                src,
                RefreshReason::StaleVerify,
            );
            let deadline = Instant::now() + self.stale_verify_timeout;
            loop {
                if let Some(mut fresh) = self.cache.peek_fresh_scoped(&cache_key) {
                    self.metrics.inc_cache_misses();
                    self.metrics.inc_stale_verify_revalidated();
                    restore_client_header(&mut fresh, request);
                    self.metrics.observe_cache_miss_latency(started.elapsed());
                    let trace = cache_trace(
                        lazy_plan.as_ref(),
                        "stale_verify_refresh",
                        started.elapsed(),
                    );
                    return (Ok(fresh), false, trace);
                }
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                let step = Duration::from_millis(5).min(deadline.saturating_duration_since(now));
                tokio::time::sleep(step).await;
            }
            self.metrics.inc_cache_stale_hits();
            self.metrics.inc_stale_verify_timeouts();
            restore_client_header(&mut stale, request);
            self.metrics.observe_cache_hit_latency(started.elapsed());
            let trace = cache_trace(lazy_plan.as_ref(), "stale_verify_fallback", started.elapsed());
            return (Ok(stale), true, trace);
        }
        if matches!(self.stale_policy, StalePolicy::Immediate)
            && let Some((stale_key, mut stale)) = stale_candidate.clone()
        {
            self.metrics.inc_cache_stale_hits();
            restore_client_header(&mut stale, request);
            let plan = lazy_plan
                .get_or_insert_with(|| self.plan_for_request(request, view.as_ref()))
                .clone();
            self.spawn_refresh(
                stale_key,
                cache_key.clone(),
                plan,
                request.clone(),
                src,
                RefreshReason::Stale,
            );
            self.metrics.observe_cache_hit_latency(started.elapsed());
            let trace = cache_trace(lazy_plan.as_ref(), "stale_immediate", started.elapsed());
            return (Ok(stale), true, trace);
        }
        if matches!(self.stale_policy, StalePolicy::Failure)
            && self.cache.failure_active(&cache_key)
        {
            if let Some((_, mut stale)) = stale_candidate {
                self.metrics.inc_cache_stale_hits();
                self.metrics.inc_stale_fallback_hits();
                restore_client_header(&mut stale, request);
                self.metrics.observe_cache_hit_latency(started.elapsed());
                let trace =
                    cache_trace(lazy_plan.as_ref(), "stale_failure_fallback", started.elapsed());
                return (Ok(stale), true, trace);
            }
            self.metrics.inc_cache_misses();
            self.metrics.inc_servfail_cache_hits();
            self.metrics.observe_cache_miss_latency(started.elapsed());
            let trace = cache_trace(lazy_plan.as_ref(), "servfail_cache", started.elapsed());
            return (
                Err(anyhow!("上游最近失败（短缓存），暂不重试")),
                true,
                trace,
            );
        }

        // 3. 真正未命中：合并同一个 key 的并发请求后询问上游。
        self.metrics.inc_cache_misses();
        let plan = lazy_plan
            .get_or_insert_with(|| self.plan_for_request(request, view.as_ref()))
            .clone();
        let cache_done = Instant::now();
        let (result, mut trace) = self.resolve_miss(cache_key, &plan, request, src).await;
        trace.cache_ms = Some(elapsed_ms(cache_done.duration_since(started)));
        trace.total_ms = Some(elapsed_ms(started.elapsed()));
        self.metrics.observe_cache_miss_latency(started.elapsed());
        (result, false, trace)
    }

    fn record_keep_hot_query(
        &self,
        key: CacheKey,
        plan: QueryPlan,
        request: Message,
        src: IpAddr,
        perf: &PerformanceConfig,
    ) {
        let now = Instant::now();
        let window = Duration::from_secs(perf.keep_hot_window_secs.max(1));
        let max_keys = perf.keep_hot_max_keys.clamp(1, 1024);
        let mut state = self
            .keep_hot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = state.entries.get_mut(&key) {
            if now.duration_since(entry.window_started) >= window {
                entry.hits = 1;
                entry.window_started = now;
            } else {
                entry.hits = entry.hits.saturating_add(1);
            }
            entry.last_seen = now;
            entry.plan = plan;
            entry.request = request;
            entry.src = src;
            return;
        }
        if state.entries.len() >= max_keys
            && let Some(oldest) = state
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_seen)
                .map(|(key, _)| key.clone())
        {
            state.entries.remove(&oldest);
        }
        state.entries.insert(
            key,
            HotEntry {
                hits: 1,
                window_started: now,
                last_seen: now,
                plan,
                request,
                src,
            },
        );
    }

    fn touch_keep_hot(&self, key: &CacheKey, perf: &PerformanceConfig) {
        let now = Instant::now();
        let window = Duration::from_secs(perf.keep_hot_window_secs.max(1));
        let mut state = self
            .keep_hot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(entry) = state.entries.get_mut(key) else {
            return;
        };
        if now.duration_since(entry.window_started) >= window {
            entry.hits = 1;
            entry.window_started = now;
        } else {
            entry.hits = entry.hits.saturating_add(1);
        }
        entry.last_seen = now;
    }

    /// 启动 keep-hot 后台调度任务（默认配置关闭时每秒只做一次原子加载即返回）。
    pub fn spawn_keep_hot_loop(self: &Arc<Self>) {
        let resolver = self.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(1));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            interval.tick().await;
            loop {
                interval.tick().await;
                resolver.run_keep_hot_tick();
            }
        });
    }

    /// 扫描最近热点 key：仅在 TTL 进入最后 5%（2–10 秒）时后台刷新；只写新鲜缓存，不返回旧值。
    fn run_keep_hot_tick(self: &Arc<Self>) {
        let perf = self.performance.load_full();
        if !perf.keep_hot {
            return;
        }
        let now = Instant::now();
        let window = Duration::from_secs(perf.keep_hot_window_secs.max(1));
        let min_hits = perf.keep_hot_min_hits.max(1);
        let min_ttl = perf.keep_hot_min_ttl_secs.max(1);
        let mut due = Vec::new();
        {
            let mut state = self
                .keep_hot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.entries.retain(|_, entry| {
                now.duration_since(entry.last_seen) <= window.saturating_mul(2)
            });
            for (key, entry) in state.entries.iter_mut() {
                if now.duration_since(entry.window_started) >= window {
                    entry.hits = 0;
                    entry.window_started = now;
                }
                if entry.hits < min_hits || now.duration_since(entry.last_seen) > window {
                    continue;
                }
                let Some((matched_key, remaining, original_ttl)) =
                    self.cache.peek_fresh_meta_scoped(key)
                else {
                    continue;
                };
                if original_ttl < min_ttl {
                    continue;
                }
                // 长时间没有回访（超过约 2 个原始 TTL）时停止后台刷新，避免空转浪费上游查询。
                let idle_limit = Duration::from_secs(u64::from(original_ttl).saturating_mul(2).max(1));
                if now.duration_since(entry.last_seen) > idle_limit {
                    continue;
                }
                let lead = keep_hot_lead(original_ttl);
                if remaining > lead {
                    continue;
                }
                due.push((
                    key.clone(),
                    matched_key,
                    entry.plan.clone(),
                    entry.request.clone(),
                    entry.src,
                ));
            }
        }
        for (write_key, refresh_key, plan, request, src) in due {
            self.spawn_refresh(
                refresh_key,
                write_key,
                plan,
                request,
                src,
                RefreshReason::KeepHot,
            );
        }
    }

    fn should_prefetch(
        &self,
        perf: &PerformanceConfig,
        remaining: u32,
        original_ttl: u32,
        hits: u32,
        window_hits: u32,
    ) -> bool {
        if !perf.prefetch || original_ttl < perf.prefetch_min_ttl_secs {
            return false;
        }
        let hot = if perf.prefetch_window_secs > 0 {
            window_hits
        } else {
            hits
        };
        if hot < perf.prefetch_min_hits.max(1) {
            return false;
        }
        let pct = u32::from(perf.prefetch_remaining_percent.min(100));
        remaining.saturating_mul(100) <= original_ttl.saturating_mul(pct)
    }

    async fn resolve_miss(
        self: &Arc<Self>,
        cache_key: CacheKey,
        plan: &QueryPlan,
        request: &Message,
        src: IpAddr,
    ) -> (Result<Message>, QueryTrace) {
        let upstream_started = Instant::now();
        let (lock, is_leader) = {
            let mut inflight = self
                .inflight
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(existing) = inflight.get(&cache_key) {
                (existing.clone(), false)
            } else {
                let lock = Arc::new(TokioMutex::new(()));
                inflight.insert(cache_key.clone(), lock.clone());
                (lock, true)
            }
        };
        if !is_leader {
            self.metrics.inc_singleflight_coalesced();
        }

        let guard = lock.lock().await;
        // 等待 leader 完成后，再检查一次缓存（含 ECS scope 共享条目），避免重复询问上游。
        if !is_leader
            && let Some((_, mut cached, _, _, _, _)) =
                self.cache.lookup_fresh_with_meta(&cache_key, 0)
        {
            restore_client_header(&mut cached, request);
            drop(guard);
            self.remove_inflight(&cache_key, &lock);
            let trace = QueryTrace {
                rule: Some(plan.rule.clone()),
                group: Some(plan.primary_group.clone()),
                selection: Some("singleflight_cache".to_string()),
                upstream_ms: Some(elapsed_ms(upstream_started.elapsed())),
                ..Default::default()
            };
            return (Ok(cached), trace);
        }

        let (query_result, decision) = self.query_upstreams_traced(plan, request, src).await;
        let upstream_ms = elapsed_ms(upstream_started.elapsed());
        let mut trace = QueryTrace {
            rule: Some(plan.rule.clone()),
            group: decision
                .group
                .clone()
                .or_else(|| Some(plan.primary_group.clone())),
            upstream: decision.upstream.clone(),
            selection: Some(decision.selection.clone()),
            hedge: decision.hedge,
            fallback: decision.fallback,
            upstream_ms: Some(upstream_ms),
            ..Default::default()
        };
        let outcome = match query_result {
            Ok(mut response) => {
                finalize_response(&mut response, request);
                self.apply_fastest_ip(&mut response).await;
                // 上限 scope 的异常响应已在 insert_scoped 中钳制到发送前缀并缓存；
                // 其余不可缓存情况（SERVFAIL/REFUSED/TTL 过低等）静默跳过即可。
                let _ = self.cache.insert_scoped(&cache_key, &response);
                Ok(response)
            }
            Err(err) => {
                self.cache.mark_failure(&cache_key);
                // 极小概率在查询期间刚刚进入 stale 窗口，再兜底一次。
                if let Some((_, mut stale)) = self.cache.lookup_stale(&cache_key) {
                    self.metrics.inc_cache_stale_hits();
                    self.metrics.inc_stale_fallback_hits();
                    tracing::warn!(%err, "upstream failed; serving stale cached answer");
                    restore_client_header(&mut stale, request);
                    trace.selection = Some("stale_fallback_after_error".to_string());
                    Ok(stale)
                } else {
                    Err(err)
                }
            }
        };

        drop(guard);
        self.remove_inflight(&cache_key, &lock);
        (outcome, trace)
    }

    fn remove_inflight(&self, cache_key: &CacheKey, lock: &Arc<TokioMutex<()>>) {
        let mut inflight = self
            .inflight
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(current) = inflight.get(cache_key)
            && Arc::ptr_eq(current, lock)
        {
            inflight.remove(cache_key);
        }
    }

    async fn query_upstreams(
        &self,
        plan: &QueryPlan,
        request: &Message,
        src: IpAddr,
    ) -> Result<Message> {
        self.query_upstreams_traced(plan, request, src).await.0
    }

    async fn query_upstreams_traced(
        &self,
        plan: &QueryPlan,
        request: &Message,
        src: IpAddr,
    ) -> (Result<Message>, UpstreamDecision) {
        let pool = self.pool.load_full();
        let perf = self.performance.load_full();
        let qname = request
            .queries
            .first()
            .map(|q| q.name().to_string())
            .unwrap_or_default();
        let primary_group = plan.primary_group.as_str();
        let secondary_group = plan.secondary_group.as_str();
        if plan.primary_forwarded {
            return self.query_tunnel_primary(plan, &qname, request, src).await;
        }
        let secondary_available = plan.secondary_available;
        let hedge_delay_ms = pool.adaptive_hedge_delay(primary_group, perf.hedge_delay_ms);

        if secondary_available && hedge_enabled_for(plan.route, hedge_delay_ms, perf.hedge_domestic) {
            return self
                .query_upstreams_hedged(plan, &qname, request, src, hedge_delay_ms)
                .await;
        }

        let (primary_res, primary_dec) = pool
            .query_group_with_ecs_traced(primary_group, request, src, &plan.effective_ecs)
            .await;
        let primary = match primary_res {
            Ok(message) => return (Ok(message), primary_dec),
            Err(primary_err) => {
                tracing::debug!(
                    qname_hash = %crate::privacy::qname_for_log(&qname),
                    group = primary_group,
                    error = %primary_err,
                    "primary upstream group failed"
                );
                primary_err
            }
        };

        if secondary_available {
            let (secondary_res, mut secondary_dec) = pool
                .query_group_with_ecs_traced(secondary_group, request, src, &plan.effective_ecs)
                .await;
            secondary_dec.fallback = true;
            match secondary_res {
                Ok(msg) => (Ok(msg), secondary_dec),
                Err(secondary_err) => {
                    tracing::warn!(
                        qname_hash = %crate::privacy::qname_for_log(&qname),
                        group = primary_group,
                        fallback_group = secondary_group,
                        error = %secondary_err,
                        "fallback upstream group also failed"
                    );
                    self.metrics.inc_upstream_failures();
                    (
                        Err(anyhow!("所有上游均失败: {secondary_err}")),
                        secondary_dec,
                    )
                }
            }
        } else {
            self.metrics.inc_upstream_failures();
            (Err(anyhow!("主上游失败: {primary}")), primary_dec)
        }
    }

    /// 入口节点把指定分组交给对端；对端失败时，如配置了 fallback 则退回另一组的本地上游。
    async fn query_tunnel_primary(
        &self,
        plan: &QueryPlan,
        qname: &str,
        request: &Message,
        src: IpAddr,
    ) -> (Result<Message>, UpstreamDecision) {
        let primary_group = plan.primary_group.as_str();
        let secondary_group = plan.secondary_group.as_str();
        let Some(tunnel) = self.tunnel.as_ref() else {
            return (
                Err(anyhow!("隧道未初始化")),
                UpstreamDecision {
                    group: Some(primary_group.to_string()),
                    selection: "tunnel:unavailable".to_string(),
                    ..Default::default()
                },
            );
        };
        let pool = self.pool.load_full();
        match tunnel.query(primary_group, request, src).await {
            Ok(message) => (
                Ok(message),
                UpstreamDecision {
                    group: Some(primary_group.to_string()),
                    selection: "tunnel".to_string(),
                    ..Default::default()
                },
            ),
            Err(primary_err) => {
                tracing::warn!(
                    qname_hash = %crate::privacy::qname_for_log(qname),
                    group = primary_group,
                    error = %format!("{primary_err:#}"),
                    "tunnel peer query failed"
                );
                let secondary_forwarded = tunnel.forwards_group(secondary_group);
                if plan.fallback && !secondary_forwarded && pool.group_exists(secondary_group) {
                    let (secondary_res, mut dec) = pool
                        .query_group_with_ecs_traced(
                            secondary_group,
                            request,
                            src,
                            &plan.effective_ecs,
                        )
                        .await;
                    dec.fallback = true;
                    dec.selection = format!("tunnel_fallback:{}", dec.selection);
                    match secondary_res {
                        Ok(msg) => return (Ok(msg), dec),
                        Err(secondary_err) => {
                            self.metrics.inc_upstream_failures();
                            return (
                                Err(anyhow!(
                                    "隧道主路径失败: {primary_err}; 备用分组也失败: {secondary_err}"
                                )),
                                dec,
                            );
                        }
                    }
                }
                self.metrics.inc_upstream_failures();
                (
                    Err(anyhow!("隧道主路径失败: {primary_err}")),
                    UpstreamDecision {
                        group: Some(primary_group.to_string()),
                        selection: "tunnel:error".to_string(),
                        ..Default::default()
                    },
                )
            }
        }
    }

    /// 后台刷新：公开模式按“单上游优先”顺序尝试，单人/默认保持原行为。
    async fn query_upstreams_background(
        &self,
        plan: &QueryPlan,
        request: &Message,
        src: IpAddr,
    ) -> Result<Message> {
        let perf = self.performance.load_full();
        if !perf.background_refresh_preferred {
            return self.query_upstreams(plan, request, src).await;
        }
        let pool = self.pool.load_full();
        let qname = request
            .queries
            .first()
            .map(|q| q.name().to_string())
            .unwrap_or_default();
        if plan.primary_forwarded {
            return self.query_tunnel_primary(plan, &qname, request, src).await.0;
        }
        let primary_group = plan.primary_group.as_str();
        let secondary_group = plan.secondary_group.as_str();
        match pool
            .query_group_preferred_with_ecs(primary_group, request, src, &plan.effective_ecs)
            .await
        {
            Ok(msg) => Ok(msg),
            Err(primary_err) => {
                if plan.fallback
                    && secondary_group != primary_group
                    && pool.group_exists(secondary_group)
                {
                    pool.query_group_preferred_with_ecs(
                        secondary_group,
                        request,
                        src,
                        &plan.effective_ecs,
                    )
                    .await
                    .map_err(|secondary_err| {
                        self.metrics.inc_upstream_failures();
                        anyhow!("主上游组失败: {primary_err}; 备选组失败: {secondary_err}")
                    })
                } else {
                    self.metrics.inc_upstream_failures();
                    Err(primary_err)
                }
            }
        }
    }

    async fn query_upstreams_hedged(
        &self,
        plan: &QueryPlan,
        qname: &str,
        request: &Message,
        src: IpAddr,
        hedge_delay_ms: u64,
    ) -> (Result<Message>, UpstreamDecision) {
        let pool = self.pool.load_full();
        let primary_group = plan.primary_group.as_str();
        let secondary_group = plan.secondary_group.as_str();
        let mut set: tokio::task::JoinSet<(bool, Result<Message>, UpstreamDecision)> =
            tokio::task::JoinSet::new();
        spawn_group_task(
            &mut set,
            pool.as_ref(),
            primary_group,
            request,
            src,
            plan.effective_ecs.clone(),
            true,
        );
        let mut secondary_started = false;
        let mut primary_done = false;
        let mut primary_err: Option<anyhow::Error> = None;
        let mut secondary_err: Option<anyhow::Error> = None;
        let hedge = tokio::time::sleep(Duration::from_millis(hedge_delay_ms));
        tokio::pin!(hedge);

        loop {
            if set.is_empty() {
                break;
            }
            tokio::select! {
                joined = set.join_next(), if !set.is_empty() => {
                    match joined {
                        Some(Ok((true, Ok(message), mut decision))) => {
                            set.abort_all();
                            decision.hedge = secondary_started;
                            decision.fallback = false;
                            decision.selection = if secondary_started {
                                format!("hedge:primary:{}", decision.selection)
                            } else {
                                format!("primary:{}", decision.selection)
                            };
                            return (Ok(message), decision);
                        }
                        Some(Ok((false, Ok(message), mut decision))) => {
                            if !primary_done {
                                pool.penalize_group_on_hedge_loss(primary_group);
                            }
                            set.abort_all();
                            decision.hedge = true;
                            decision.fallback = true;
                            decision.selection = format!("hedge:secondary:{}", decision.selection);
                            return (Ok(message), decision);
                        }
                        Some(Ok((true, Err(err), _))) => {
                            primary_done = true;
                            primary_err = Some(err);
                            if !secondary_started {
                                spawn_group_task(
                                    &mut set,
                                    pool.as_ref(),
                                    secondary_group,
                                    request,
                                    src,
                                    plan.effective_ecs.clone(),
                                    false,
                                );
                                secondary_started = true;
                            }
                        }
                        Some(Ok((false, Err(err), _))) => {
                            secondary_err = Some(err);
                        }
                        Some(Err(join_err)) => {
                            primary_done = true;
                            secondary_err = Some(anyhow!("上游任务异常: {join_err}"));
                        }
                        None => break,
                    }
                }
                _ = &mut hedge, if !secondary_started => {
                    spawn_group_task(
                        &mut set,
                        pool.as_ref(),
                        secondary_group,
                        request,
                        src,
                        plan.effective_ecs.clone(),
                        false,
                    );
                    secondary_started = true;
                }
            }
        }

        let err = secondary_err
            .or(primary_err)
            .unwrap_or_else(|| anyhow!("没有上游返回结果"));
        tracing::warn!(
            qname_hash = %crate::privacy::qname_for_log(qname),
            primary_group = primary_group,
            fallback_group = secondary_group,
            error = %err,
            "hedged upstream groups also failed"
        );
        self.metrics.inc_upstream_failures();
        (
            Err(anyhow!("所有上游均失败: {err}")),
            UpstreamDecision {
                group: Some(primary_group.to_string()),
                selection: "hedge:error".to_string(),
                hedge: true,
                fallback: false,
                ..Default::default()
            },
        )
    }

    /// 最快 IP 测速选路：对上游应答中的多个同类型 A/AAAA 候选并发 TCP 连接探测，
    /// 取最先连通的 IP（等价于最低 TCP 建连延迟）。未在预算内连通任何候选则不改应答。
    async fn apply_fastest_ip(&self, response: &mut Message) {
        let cfg = self.fastest_ip.load_full();
        if !cfg.enabled {
            return;
        }
        let Some(qtype) = response.queries.first().map(|q| q.query_type()) else {
            return;
        };
        if !matches!(qtype, RecordType::A | RecordType::AAAA) {
            return;
        }
        let mut candidates: Vec<IpAddr> = Vec::new();
        for record in &response.answers {
            if record.record_type() != qtype {
                continue;
            }
            if let Some(ip) = record.data.ip_addr()
                && crate::ecs::is_public_ip(ip)
                && !candidates.contains(&ip)
            {
                candidates.push(ip);
                if candidates.len() >= cfg.max_candidates.clamp(2, 16) {
                    break;
                }
            }
        }
        if candidates.len() < 2 {
            return;
        }
        let Some(chosen) = probe_fastest_candidate(&candidates, &cfg).await else {
            return;
        };
        if apply_fastest_to_answers(&mut response.answers, qtype, chosen) {
            tracing::debug!(
                selected = %chosen,
                candidates = candidates.len(),
                "fastest-ip selected (reorder)"
            );
        }
    }

    fn spawn_refresh(
        self: &Arc<Self>,
        refresh_key: CacheKey,
        write_key: CacheKey,
        plan: QueryPlan,
        request: Message,
        src: IpAddr,
        reason: RefreshReason,
    ) {
        let now = Instant::now();
        {
            let mut attempts = self
                .refresh_attempts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(last) = attempts.get(&refresh_key)
                && now.duration_since(*last) < Duration::from_secs(5)
            {
                return;
            }
            attempts.insert(refresh_key.clone(), now);
            if attempts.len() > 4096 {
                attempts.retain(|_, at| now.duration_since(*at) < Duration::from_secs(60));
            }
        }
        let Ok(permit) = self.refresh_limiter.clone().try_acquire_owned() else {
            return;
        };
        // 只有真正拿到刷新许可并启动后台任务时才计入 prefetch_total。
        if matches!(reason, RefreshReason::Prefetch { .. }) {
            self.metrics.inc_prefetch();
        }

        let resolver = self.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let perf = resolver.performance.load_full();
            match resolver
                .query_upstreams_background(&plan, &request, src)
                .await
            {
                Ok(mut response) => {
                    finalize_response(&mut response, &request);
                    resolver.apply_fastest_ip(&mut response).await;
                    let _ = resolver.cache.insert_scoped(&write_key, &response);
                    if let RefreshReason::Prefetch { previous_remaining } = reason
                        && perf.prefetch_track_ttl
                    {
                        resolver.metrics.inc_prefetch_completed();
                        let new_remaining = resolver
                            .cache
                            .current_remaining_ttl_scoped(&write_key)
                            .unwrap_or(0);
                        if new_remaining > previous_remaining {
                            resolver.metrics.inc_prefetch_ttl_extended();
                        } else {
                            resolver.metrics.inc_prefetch_no_gain();
                        }
                    }
                    tracing::debug!(
                        qname_hash = %crate::privacy::qname_for_log(&write_key.name.to_ascii()),
                        "cache refreshed in background"
                    );
                }
                Err(err) => {
                    if matches!(reason, RefreshReason::Prefetch { .. }) && perf.prefetch_track_ttl {
                        resolver.metrics.inc_prefetch_failed();
                    }
                    tracing::warn!(%err, "background cache refresh failed");
                }
            }
        });
    }
}

/// 并发 TCP 探测候选 IP×端口，返回最先成功建连的 IP；超时或全部失败返回 None。
async fn probe_fastest_candidate(candidates: &[IpAddr], cfg: &FastestIpConfig) -> Option<IpAddr> {
    let budget = Duration::from_millis(cfg.timeout_ms);
    let mut probes = tokio::task::JoinSet::new();
    for ip in candidates.iter().copied() {
        for port in cfg.ports.iter().copied() {
            let per_try = budget;
            probes.spawn(async move {
                match tokio::time::timeout(per_try, tokio::net::TcpStream::connect((ip, port)))
                    .await
                {
                    Ok(Ok(_stream)) => Some(ip),
                    _ => None,
                }
            });
        }
    }
    let deadline = tokio::time::Instant::now() + budget;
    let mut chosen = None;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, probes.join_next()).await {
            Ok(Some(Ok(Some(ip)))) => {
                chosen = Some(ip);
                break;
            }
            Ok(Some(_)) => continue,
            Ok(None) | Err(_) => break,
        }
    }
    probes.abort_all();
    chosen
}

/// 将测速选出的最快 IP 移到同类型首条 A/AAAA 记录位置，其余候选按原顺序保留。
/// CNAME 等其它记录保留。返回是否发生修改（快路径固定为 reorder）。
fn apply_fastest_to_answers(answers: &mut Vec<Record>, qtype: RecordType, chosen: IpAddr) -> bool {
    let Some(winner) = answers
        .iter()
        .position(|record| record.record_type() == qtype && record.data.ip_addr() == Some(chosen))
    else {
        return false;
    };
    let record = answers.remove(winner);
    let first_addr = answers
        .iter()
        .position(|r| r.record_type() == qtype && r.data.ip_addr().is_some())
        .unwrap_or(0);
    answers.insert(first_addr, record);
    true
}

fn spawn_group_task(
    set: &mut tokio::task::JoinSet<(bool, Result<Message>, UpstreamDecision)>,
    pool: &UpstreamPool,
    group: &str,
    request: &Message,
    src: IpAddr,
    ecs: EcsSettings,
    primary: bool,
) {
    let pool = pool.clone();
    let group = group.to_string();
    let request = request.clone();
    set.spawn(async move {
        let (result, decision) = pool
            .query_group_with_ecs_traced(&group, &request, src, &ecs)
            .await;
        (primary, result, decision)
    });
}

/// AAAA 过滤开启时的 NODATA 应答：NOERROR、空应答、不带 AD；保留问题段与客户端 EDNS 基本字段。
fn filtered_aaaa_nodata(request: &Message) -> Message {
    let mut response = request.clone();
    response.metadata.message_type = MessageType::Response;
    response.metadata.response_code = ResponseCode::NoError;
    response.metadata.authoritative = false;
    response.metadata.truncation = false;
    response.metadata.recursion_available = true;
    response.metadata.authentic_data = false;
    response.answers.clear();
    response.authorities.clear();
    response.additionals.clear();
    response.signature = None;
    response.edns = request.edns.as_ref().map(|request_edns| {
        let mut edns = Edns::new();
        edns.set_max_payload(request_edns.max_payload());
        edns.set_version(0);
        edns.set_dnssec_ok(request_edns.flags().dnssec_ok);
        edns
    });
    response
}

/// 从 HTTPS/SVCB 记录中移除 ipv6hint 参数；有过修改则清除 AD 位。
fn strip_ipv6_hints(response: &mut Message) {
    let mut changed = false;
    for record in response
        .answers
        .iter_mut()
        .chain(response.additionals.iter_mut())
    {
        match &mut record.data {
            RData::SVCB(svcb) => {
                let before = svcb.svc_params.len();
                svcb.svc_params
                    .retain(|(key, _)| *key != SvcParamKey::Ipv6Hint);
                changed |= svcb.svc_params.len() != before;
            }
            RData::HTTPS(https) => {
                let before = https.0.svc_params.len();
                https
                    .0
                    .svc_params
                    .retain(|(key, _)| *key != SvcParamKey::Ipv6Hint);
                changed |= https.0.svc_params.len() != before;
            }
            _ => {}
        }
    }
    if changed {
        response.metadata.authentic_data = false;
    }
}

fn finalize_response(response: &mut Message, request: &Message) {
    restore_client_header(response, request);
    // 上游返回的 EDNS 里可能带 ECS scope，这是 RFC 7871 允许的；保留。
    // 如果客户端没有发 EDNS，则不应返回 OPT 记录。
    if request.edns.is_none() {
        response.edns = None;
    }
}

/// 跨组 hedge：海外路由始终启用；国内路由默认也启用（`[performance].hedge_domestic = true`），
/// 仅当国内主组超过 hedge 延迟仍未返回时才会并发询问国外备用组，正常国内应答（通常远低于延迟）不受影响。
/// 关闭 `hedge_domestic` 可恢复“国内只用主组结果、失败后才走 fallback”的严格模式。
fn hedge_enabled_for(route: Route, hedge_delay_ms: u64, hedge_domestic: bool) -> bool {
    hedge_delay_ms > 0 && (matches!(route, Route::Foreign) || (matches!(route, Route::Domestic) && hedge_domestic))
}

fn restore_client_header(response: &mut Message, request: &Message) {
    response.metadata.id = request.metadata.id;
    response.metadata.message_type = MessageType::Response;
    response.metadata.op_code = request.metadata.op_code;
    response.metadata.recursion_desired = request.metadata.recursion_desired;
    response.metadata.recursion_available = true;
    response.metadata.checking_disabled = request.metadata.checking_disabled;
    if matches!(
        response.metadata.response_code,
        ResponseCode::NoError | ResponseCode::NXDomain
    ) {
        response.metadata.truncation = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_server::proto::op::{Edns, MessageType, OpCode, Query};
    use hickory_server::proto::rr::{Name, RData, Record};
    use std::str::FromStr;

    #[test]
    fn domestic_hedge_defaults_on_and_can_be_disabled() {
        assert!(hedge_enabled_for(Route::Foreign, 300, true));
        assert!(hedge_enabled_for(Route::Foreign, 300, false));
        assert!(!hedge_enabled_for(Route::Foreign, 0, true));
        assert!(hedge_enabled_for(Route::Domestic, 300, true));
        assert!(!hedge_enabled_for(Route::Domestic, 300, false));
        assert!(!hedge_enabled_for(Route::Domestic, 0, true));
    }

    #[test]
    fn keep_hot_lead_is_5_percent_between_2_and_10_seconds() {
        assert_eq!(keep_hot_lead(1), 1);
        assert_eq!(keep_hot_lead(20), 2);
        assert_eq!(keep_hot_lead(30), 2);
        assert_eq!(keep_hot_lead(60), 3);
        assert_eq!(keep_hot_lead(120), 6);
        assert_eq!(keep_hot_lead(600), 10);
    }

    #[test]
    fn restore_header_keeps_client_id_and_flags() {
        let mut req = Message::new(0x1234, MessageType::Query, OpCode::Query);
        req.metadata.recursion_desired = true;
        req.metadata.checking_disabled = true;
        req.add_query(Query::query(
            Name::from_str("example.com.").unwrap(),
            RecordType::A,
        ));
        let mut resp = Message::new(0, MessageType::Response, OpCode::Query);
        resp.add_answer(Record::from_rdata(
            Name::from_str("example.com.").unwrap(),
            60,
            RData::A("1.2.3.4".parse().unwrap()),
        ));
        restore_client_header(&mut resp, &req);
        assert_eq!(resp.metadata.id, 0x1234);
        assert!(resp.metadata.recursion_desired);
        assert!(resp.metadata.recursion_available);
        assert!(resp.metadata.checking_disabled);
        assert!(resp.edns.is_none());
    }

    #[test]
    fn edns_is_stripped_when_request_has_none() {
        let req = Message::new(1, MessageType::Query, OpCode::Query);
        let mut resp = Message::new(1, MessageType::Response, OpCode::Query);
        resp.edns = Some(Edns::new());
        finalize_response(&mut resp, &req);
        assert!(resp.edns.is_none());
    }

    fn a_record(name: &str, ip: &str) -> Record {
        Record::from_rdata(
            Name::from_str(name).unwrap(),
            60,
            RData::A(ip.parse().unwrap()),
        )
    }

    #[test]
    fn fastest_ip_reorders_winner_to_first_address_position() {
        let mut answers = vec![
            Record::from_rdata(
                Name::from_str("alias.example.").unwrap(),
                60,
                RData::CNAME(hickory_server::proto::rr::rdata::CNAME(
                    Name::from_str("example.com.").unwrap(),
                )),
            ),
            a_record("example.com.", "192.0.2.1"),
            a_record("example.com.", "192.0.2.2"),
            a_record("example.com.", "192.0.2.3"),
        ];
        let changed =
            apply_fastest_to_answers(&mut answers, RecordType::A, "192.0.2.3".parse().unwrap());
        assert!(changed);
        assert_eq!(answers[0].record_type(), RecordType::CNAME);
        assert_eq!(
            answers[1].data.ip_addr(),
            Some("192.0.2.3".parse().unwrap())
        );
        assert_eq!(
            answers
                .iter()
                .filter(|r| r.record_type() == RecordType::A)
                .count(),
            3
        );
    }

    #[test]
    fn filtered_aaaa_returns_nodata_and_keeps_client_edns() {
        let mut req = Message::new(0xBEEF, MessageType::Query, OpCode::Query);
        req.metadata.recursion_desired = true;
        req.metadata.checking_disabled = true;
        req.add_query(Query::query(
            Name::from_str("example.com.").unwrap(),
            RecordType::AAAA,
        ));
        let mut edns = Edns::new();
        edns.set_max_payload(1232);
        edns.set_dnssec_ok(true);
        req.edns = Some(edns);
        let response = filtered_aaaa_nodata(&req);
        assert_eq!(response.metadata.id, 0xBEEF);
        assert_eq!(response.metadata.message_type, MessageType::Response);
        assert_eq!(response.metadata.response_code, ResponseCode::NoError);
        assert!(response.metadata.recursion_desired);
        assert!(response.metadata.recursion_available);
        assert!(response.metadata.checking_disabled);
        assert!(!response.metadata.authentic_data);
        assert!(response.answers.is_empty());
        assert!(response.authorities.is_empty());
        assert_eq!(response.queries.len(), 1);
        let response_edns = response.edns.as_ref().expect("EDNS kept");
        assert_eq!(response_edns.max_payload(), 1232);
        assert!(response_edns.flags().dnssec_ok);
    }

    #[test]
    fn strip_ipv6_hints_removes_https_and_svcb_hints() {
        use hickory_server::proto::rr::rdata::svcb::{IpHint, SvcParamValue};
        use hickory_server::proto::rr::rdata::{A, AAAA, HTTPS, SVCB};
        let https_svcb = SVCB::new(
            1,
            Name::from_str(".").unwrap(),
            vec![
                (SvcParamKey::Port, SvcParamValue::Port(443)),
                (
                    SvcParamKey::Ipv4Hint,
                    SvcParamValue::Ipv4Hint(IpHint(vec![A("1.2.3.4".parse().unwrap())])),
                ),
                (
                    SvcParamKey::Ipv6Hint,
                    SvcParamValue::Ipv6Hint(IpHint(vec![AAAA("2001:db8::1".parse().unwrap())])),
                ),
            ],
        );
        let https = Record::from_rdata(
            Name::from_str("example.com.").unwrap(),
            60,
            RData::HTTPS(HTTPS(https_svcb)),
        );
        let svc_svcb = SVCB::new(
            1,
            Name::from_str("svc2.example.com.").unwrap(),
            vec![
                (SvcParamKey::Port, SvcParamValue::Port(8443)),
                (
                    SvcParamKey::Ipv6Hint,
                    SvcParamValue::Ipv6Hint(IpHint(vec![AAAA("2001:db8::2".parse().unwrap())])),
                ),
            ],
        );
        let svcb = Record::from_rdata(
            Name::from_str("svc.example.com.").unwrap(),
            60,
            RData::SVCB(svc_svcb),
        );
        let mut response = Message::new(0, MessageType::Response, OpCode::Query);
        response.metadata.authentic_data = true;
        response.add_answer(https);
        response.add_answer(svcb);
        strip_ipv6_hints(&mut response);
        assert!(!response.metadata.authentic_data);
        match &response.answers[0].data {
            RData::HTTPS(https) => {
                assert_eq!(https.0.svc_params.len(), 2, "alpn + ipv4hint remain");
                assert!(https
                    .0
                    .svc_params
                    .iter()
                    .all(|(key, _)| *key != SvcParamKey::Ipv6Hint));
            }
            other => panic!("expected HTTPS, got {other:?}"),
        }
        match &response.answers[1].data {
            RData::SVCB(svcb) => {
                assert_eq!(svcb.svc_params.len(), 1, "port remains");
                assert!(svcb.svc_params.iter().any(|(key, _)| *key == SvcParamKey::Port));
            }
            other => panic!("expected SVCB, got {other:?}"),
        }
    }

    #[test]
    fn fastest_ip_ignores_unknown_winner() {
        let mut answers = vec![
            a_record("example.com.", "192.0.2.1"),
            a_record("example.com.", "192.0.2.2"),
        ];
        assert!(!apply_fastest_to_answers(
            &mut answers,
            RecordType::A,
            "192.0.2.9".parse().unwrap(),
        ));
        assert_eq!(answers.len(), 2);
    }
}
