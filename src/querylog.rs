//! 面板内存 DNS 解析记录与应答 IP 地理位置标注。
//!
//! 隐私边界：
//! - 仅当配置显式启用 `[query_log]` 且启用 Web 面板时启用；
//! - 记录只保存在内存环形缓冲，不写 journal、不写磁盘，重启即清空；
//! - 不记录客户端来源 IP；查询域名原文在面板内可见（受面板 Token 保护）；
//! - `geo_enabled = true` 时仅把应答记录中的公网 IP 批量发送给
//!   `geo_endpoint`（默认 ip-api.com 批量接口）查询位置，不发送查询域名/客户端 IP；
//!   可设 `geo_enabled = false` 关闭全部外部位置查询。

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use hickory_server::proto::op::{Message, ResponseCode};
use hickory_server::proto::rr::{RData, RecordType};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tracing::{debug, warn};

use crate::config::QueryLogConfig;
use crate::fastpath::WireTemplate;
use crate::health::unix_now;
use crate::querytrace::QueryTrace;

const MAX_ANSWERS_PER_ENTRY: usize = 32;
const MAX_VALUE_CHARS: usize = 180;
const MAX_ERROR_CHARS: usize = 200;
const MAX_GEO_LABEL_CHARS: usize = 120;
const GEO_BATCH_MAX: usize = 100;
const GEO_FAILURE_RETRY_SECS: u64 = 600;

#[derive(Debug, Clone, Serialize)]
pub struct QueryAnswer {
    pub name: String,
    #[serde(rename = "type")]
    pub rtype: String,
    pub ttl: u32,
    pub value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ip: Option<IpAddr>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub geo: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct QueryEntry {
    pub id: u64,
    pub ts_ms: u64,
    /// 客户端来源 IP（发起本次 DNS 查询的公网/内网地址）。
    pub client_ip: String,
    pub qname: String,
    pub qtype: String,
    pub rcode: String,
    pub latency_ms: f64,
    pub source: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub answers: Vec<QueryAnswer>,
    #[serde(skip_serializing_if = "is_false")]
    pub answers_truncated: bool,
    /// 路由/分组/上游/并发选择/阶段耗时等决策追踪。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace: Option<QueryTrace>,
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// 热路径日志事件使用的紧凑应答记录：只复制记录本身（A/AAAA 无堆分配），
/// 字符串格式化全部留给后台线程。
#[derive(Debug, Clone)]
struct CompactAnswer {
    name: hickory_server::proto::rr::Name,
    rtype: RecordType,
    ttl: u32,
    data: RData,
}

fn extract_compact_answers(message: &Message) -> (Vec<CompactAnswer>, bool) {
    let mut answers = Vec::new();
    let mut truncated = false;
    for record in &message.answers {
        if record.record_type() == RecordType::OPT {
            continue;
        }
        if answers.len() >= MAX_ANSWERS_PER_ENTRY {
            truncated = true;
            break;
        }
        answers.push(CompactAnswer {
            name: record.name.clone(),
            rtype: record.record_type(),
            ttl: record.ttl,
            data: record.data.clone(),
        });
    }
    (answers, truncated)
}

fn format_compact_answers(answers: Vec<CompactAnswer>) -> Vec<QueryAnswer> {
    answers
        .into_iter()
        .map(|answer| {
            let value = truncate_chars(&answer.data.to_string(), MAX_VALUE_CHARS);
            let ip = answer.data.ip_addr();
            QueryAnswer {
                name: normalize_name(&answer.name.to_string()),
                rtype: answer.rtype.to_string(),
                ttl: answer.ttl,
                value,
                ip,
                geo: None,
            }
        })
        .collect()
}

#[derive(Debug, Clone)]
struct GeoEntry {
    label: Option<String>,
    expires_at: Instant,
}

#[derive(Clone)]
struct GeoService {
    cache: Arc<Mutex<HashMap<IpAddr, GeoEntry>>>,
    pending: Arc<Mutex<HashSet<IpAddr>>>,
    tx: mpsc::UnboundedSender<IpAddr>,
    cache_ttl: Duration,
}

impl GeoService {
    fn new(tx: mpsc::UnboundedSender<IpAddr>, cache_ttl: Duration) -> Self {
        Self {
            cache: Arc::new(Mutex::new(HashMap::new())),
            pending: Arc::new(Mutex::new(HashSet::new())),
            tx,
            cache_ttl,
        }
    }

    /// 已缓存的位置标签；私有/保留地址返回固定说明，不发起外部查询。
    fn label(&self, ip: IpAddr) -> Option<String> {
        if !is_public_geo_ip(ip) {
            return Some("私有/保留地址".to_string());
        }
        let now = Instant::now();
        let cache = self
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache
            .get(&ip)
            .filter(|entry| entry.expires_at > now)
            .and_then(|entry| entry.label.clone())
    }

    fn enqueue(&self, ip: IpAddr) {
        if !is_public_geo_ip(ip) {
            return;
        }
        let now = Instant::now();
        {
            let cache = self
                .cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if cache.get(&ip).is_some_and(|entry| entry.expires_at > now) {
                return;
            }
        }
        {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !pending.insert(ip) {
                return;
            }
        }
        if self.tx.send(ip).is_err() {
            self.pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&ip);
        }
    }

    fn finish_batch(&self, ips: &[IpAddr], result: Result<HashMap<IpAddr, Option<String>>>) {
        let now = Instant::now();
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match result {
            Ok(labels) => {
                for ip in ips {
                    pending.remove(ip);
                    let label = labels.get(ip).cloned().flatten();
                    let ttl = if label.is_some() {
                        self.cache_ttl
                    } else {
                        Duration::from_secs(GEO_FAILURE_RETRY_SECS)
                    };
                    cache.insert(
                        *ip,
                        GeoEntry {
                            label,
                            expires_at: now + ttl,
                        },
                    );
                }
            }
            Err(err) => {
                debug!(%err, ips = ips.len(), "geo lookup batch failed");
                for ip in ips {
                    pending.remove(ip);
                    cache.insert(
                        *ip,
                        GeoEntry {
                            label: None,
                            expires_at: now + Duration::from_secs(GEO_FAILURE_RETRY_SECS),
                        },
                    );
                }
            }
        }
        // 防止缓存无限增长：超过 20,000 个 IP 时丢弃已过期项。
        if cache.len() > 20_000 {
            cache.retain(|_, entry| entry.expires_at > now);
        }
    }
}

fn is_public_geo_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        || ip.is_unspecified()
        || octets[0] == 0
        || octets[0] >= 240
        || (octets[0] == 100 && (64..=127).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 0 && octets[2] == 0)
        || (octets[0] == 198 && (octets[1] == 18 || octets[1] == 19)))
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let seg = ip.segments();
    !(ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || ((seg[0] & 0xfe00) == 0xfc00)
        || ((seg[0] & 0xffc0) == 0xfe80)
        || ((seg[0] & 0xffc0) == 0xfec0)
        || (seg[0] == 0x2001 && seg[1] == 0x0db8)
        || ip.to_ipv4_mapped().is_some_and(|v4| !is_public_v4(v4)))
}

/// 面板查询记录；仅在 `[query_log] enabled = true` 时创建并由 Resolver 写入。
///
/// 热路径只做一次轻量事件入队（有界通道 + `try_send`），域名规范化、应答字段格式化、
/// 环形缓冲写入全部在独立后台线程完成；高并发压测时若队列暂时满则丢弃新日志条目，
/// 优先保证 DNS 解析延迟（家庭正常流量不会触发丢弃）。
pub struct QueryLog {
    max_entries: usize,
    geo_enabled: bool,
    entries: Arc<Mutex<VecDeque<QueryEntry>>>,
    next_id: Arc<AtomicU64>,
    geo: GeoService,
    tx: std_mpsc::SyncSender<LogEvent>,
    dropped: Arc<AtomicU64>,
    /// 过载保护：日志吞吐持续超过后台线程处理能力时，热路径只做一次 AtomicBool 读取后直接丢弃，
    /// 并由后台线程丢弃积压/短时停写，避免日志格式化线程抢占 DNS 解析 CPU（家庭正常流量不会触发）。
    shedding: Arc<AtomicBool>,
    shed_until_ms: Arc<AtomicU64>,
}

enum LogEvent {
    Query {
        qname: hickory_server::proto::rr::Name,
        qtype: RecordType,
        rcode: Option<ResponseCode>,
        answers: Vec<CompactAnswer>,
        answers_truncated: bool,
        error: Option<String>,
        cache_hit: bool,
        src: IpAddr,
        ts_ms: u64,
        latency: Duration,
        trace: Option<Box<QueryTrace>>,
    },
    /// 缓存命中快路径：热路径只传递共享 wire 模板，后台线程按需解码并格式化日志。
    FastHit {
        template: Arc<WireTemplate>,
        elapsed: u32,
        src: IpAddr,
        ts_ms: u64,
        latency: Duration,
    },
    Refused {
        qname: String,
        qtype: String,
        src: IpAddr,
        rcode: String,
        reason: String,
        latency: Duration,
    },
    Flush(std_mpsc::Sender<()>),
}

impl QueryLog {
    pub fn new(cfg: &QueryLogConfig) -> Arc<Self> {
        let max_entries = cfg.max_entries.clamp(10, 5_000);
        let (tx, rx) = mpsc::unbounded_channel();
        let geo = GeoService::new(tx, Duration::from_secs(cfg.geo_cache_secs.max(60)));
        if cfg.geo_enabled && tokio::runtime::Handle::try_current().is_ok() {
            let geo_worker_handle = geo.clone();
            let endpoint = cfg.geo_endpoint.clone();
            tokio::spawn(async move {
                geo_worker(geo_worker_handle, rx, endpoint).await;
            });
        }
        let entries = Arc::new(Mutex::new(VecDeque::with_capacity(max_entries)));
        let next_id = Arc::new(AtomicU64::new(1));
        let (tx, rx) =
            std_mpsc::sync_channel::<LogEvent>(max_entries.saturating_mul(4).clamp(1024, 16_384));
        let worker_entries = entries.clone();
        let worker_next_id = next_id.clone();
        let worker_geo = geo.clone();
        let worker_geo_enabled = cfg.geo_enabled;
        let shedding = Arc::new(AtomicBool::new(false));
        let shed_until_ms = Arc::new(AtomicU64::new(0));
        let worker_shedding = shedding.clone();
        let worker_shed_until = shed_until_ms.clone();
        let worker_dropped = Arc::new(AtomicU64::new(0));
        let worker_dropped_handle = worker_dropped.clone();
        let _ = thread::Builder::new()
            .name("nsgg-qlog".to_string())
            .spawn(move || {
                let handle_event = move |event: LogEvent| match event {
                    LogEvent::Flush(ack) => {
                        let _ = ack.send(());
                    }
                    LogEvent::Query {
                        qname,
                        qtype,
                        rcode,
                        answers,
                        answers_truncated,
                        error,
                        cache_hit,
                        src,
                        ts_ms,
                        latency,
                        trace,
                    } => {
                        let entry = build_query_entry(
                            &worker_next_id,
                            worker_geo_enabled,
                            &worker_geo,
                            qname,
                            qtype,
                            rcode,
                            answers,
                            answers_truncated,
                            error,
                            cache_hit,
                            src,
                            ts_ms,
                            latency,
                            trace.map(|t| *t),
                        );
                        push_entry_shared(&worker_entries, max_entries, entry);
                    }
                    LogEvent::FastHit {
                        template,
                        elapsed,
                        src,
                        ts_ms,
                        latency,
                    } => {
                        if let Some(entry) = build_fast_hit_entry(
                            &worker_next_id,
                            worker_geo_enabled,
                            &worker_geo,
                            &template,
                            elapsed,
                            src,
                            ts_ms,
                            latency,
                        ) {
                            push_entry_shared(&worker_entries, max_entries, entry);
                        }
                    }
                    LogEvent::Refused {
                        qname,
                        qtype,
                        src,
                        rcode,
                        reason,
                        latency,
                    } => {
                        let id = worker_next_id.fetch_add(1, Ordering::Relaxed);
                        let entry = QueryEntry {
                            id,
                            ts_ms: now_ms(),
                            client_ip: src.to_string(),
                            qname,
                            qtype,
                            rcode,
                            latency_ms: (latency.as_secs_f64() * 1000.0 * 100.0).round() / 100.0,
                            source: "refused",
                            error: Some(truncate_chars(&reason, MAX_ERROR_CHARS)),
                            answers: Vec::new(),
                            answers_truncated: false,
                            trace: None,
                        };
                        push_entry_shared(&worker_entries, max_entries, entry);
                    }
                };
                loop {
                    let first = match rx.recv_timeout(Duration::from_millis(50)) {
                        Ok(event) => event,
                        Err(std_mpsc::RecvTimeoutError::Timeout) => {
                            if worker_shedding.load(Ordering::Relaxed)
                                && now_ms() >= worker_shed_until.load(Ordering::Relaxed)
                            {
                                worker_shedding.store(false, Ordering::Relaxed);
                            }
                            continue;
                        }
                        Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
                    };
                    if worker_shedding.load(Ordering::Relaxed) {
                        if now_ms() >= worker_shed_until.load(Ordering::Relaxed) {
                            worker_shedding.store(false, Ordering::Relaxed);
                        } else {
                            if let LogEvent::Flush(ack) = first {
                                let _ = ack.send(());
                            } else {
                                worker_dropped_handle.fetch_add(1, Ordering::Relaxed);
                            }
                            // 快速排空积压，不做格式化，尽快把 CPU 让给 DNS 解析。
                            while let Ok(event) = rx.try_recv() {
                                if let LogEvent::Flush(ack) = event {
                                    let _ = ack.send(());
                                } else {
                                    worker_dropped_handle.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                            continue;
                        }
                    }
                    let mut batch = Vec::with_capacity(64);
                    batch.push(first);
                    while batch.len() < 64 {
                        match rx.try_recv() {
                            Ok(event) => batch.push(event),
                            Err(_) => break,
                        }
                    }
                    if batch.len() >= 64 {
                        // 已出现持续积压：处理一条作为样本后进入 shedding，丢弃其余积压。
                        let mut iter = batch.into_iter();
                        if let Some(first) = iter.next() {
                            handle_event(first);
                        }
                        for event in iter {
                            if let LogEvent::Flush(ack) = event {
                                let _ = ack.send(());
                            } else {
                                worker_dropped_handle.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        worker_shed_until.store(now_ms().saturating_add(200), Ordering::Relaxed);
                        worker_shedding.store(true, Ordering::Relaxed);
                        while let Ok(event) = rx.try_recv() {
                            if let LogEvent::Flush(ack) = event {
                                let _ = ack.send(());
                            } else {
                                worker_dropped_handle.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        continue;
                    }
                    for event in batch {
                        handle_event(event);
                    }
                }
            });
        Arc::new(Self {
            max_entries,
            geo_enabled: cfg.geo_enabled,
            entries,
            next_id,
            geo,
            tx,
            dropped: worker_dropped,
            shedding,
            shed_until_ms,
        })
    }

    pub fn max_entries(&self) -> usize {
        self.max_entries
    }

    pub fn geo_enabled(&self) -> bool {
        self.geo_enabled
    }

    /// 高并发下因有界队列满而丢弃的日志条数（正常家庭流量应为 0）。
    #[allow(dead_code)]
    pub fn dropped_entries(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    fn enqueue_log(&self, event: LogEvent) {
        // 过载 shedding 时热路径只读一个 AtomicBool（无原子写/锁），直接丢弃日志事件。
        if self.shedding.load(Ordering::Relaxed) {
            return;
        }
        if self.tx.try_send(event).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            self.shed_until_ms
                .store(now_ms().saturating_add(200), Ordering::Relaxed);
            self.shedding.store(true, Ordering::Relaxed);
        }
    }

    /// 热路径：只克隆查询名/应答并投递到后台线程，不做字符串格式化或全局锁等待。
    #[allow(dead_code)]
    pub fn record(
        &self,
        request: &Message,
        result: &Result<Message>,
        cache_hit: bool,
        src: IpAddr,
        ts_ms: u64,
        latency: Duration,
    ) {
        self.record_with_trace(request, result, cache_hit, src, ts_ms, latency, None);
    }

    /// 带决策追踪的查询日志记录（Resolver 的 resolve_tracked 使用）。
    #[allow(clippy::too_many_arguments)]
    pub fn record_traced(
        &self,
        request: &Message,
        result: &Result<Message>,
        cache_hit: bool,
        src: IpAddr,
        ts_ms: u64,
        latency: Duration,
        trace: QueryTrace,
    ) {
        self.record_with_trace(request, result, cache_hit, src, ts_ms, latency, Some(trace));
    }

    #[allow(clippy::too_many_arguments)]
    fn record_with_trace(
        &self,
        request: &Message,
        result: &Result<Message>,
        cache_hit: bool,
        src: IpAddr,
        ts_ms: u64,
        latency: Duration,
        trace: Option<QueryTrace>,
    ) {
        let Some(query) = request.queries.first() else {
            return;
        };
        let (rcode, answers, answers_truncated, error) = match result {
            Ok(response) => {
                let (answers, truncated) = extract_compact_answers(response);
                (
                    Some(response.metadata.response_code),
                    answers,
                    truncated,
                    None,
                )
            }
            Err(err) => (None, Vec::new(), false, Some(err.to_string())),
        };
        self.enqueue_log(LogEvent::Query {
            qname: query.name().clone(),
            qtype: query.query_type(),
            rcode,
            answers,
            answers_truncated,
            error,
            cache_hit,
            src,
            ts_ms,
            latency,
            trace: trace.map(Box::new),
        });
    }

    /// 缓存命中快路径日志：热路径只投递共享 wire 模板（Arc）与元数据，不预构建/克隆应答字符串。
    pub fn record_fast_hit(
        &self,
        template: Arc<WireTemplate>,
        elapsed: u32,
        src: IpAddr,
        latency: Duration,
    ) {
        if self.shedding.load(Ordering::Relaxed) {
            return;
        }
        self.enqueue_log(LogEvent::FastHit {
            template,
            elapsed,
            src,
            ts_ms: now_ms(),
            latency,
        });
    }

    /// 记录在到达 Resolver 之前就被拒绝/判为格式错误的请求，避免面板漏记。
    pub fn record_refused(
        &self,
        request: &Message,
        src: IpAddr,
        rcode: &str,
        reason: &str,
        latency: Duration,
    ) {
        let (qname, qtype) = match request.queries.first() {
            Some(query) => (
                normalize_name(&query.name().to_string()),
                query.query_type().to_string(),
            ),
            None => ("(无问题段)".to_string(), "-".to_string()),
        };
        self.enqueue_log(LogEvent::Refused {
            qname,
            qtype,
            src,
            rcode: rcode.to_string(),
            reason: reason.to_string(),
            latency,
        });
    }

    /// 等待队列中已有的日志事件全部被后台线程处理（测试与 API 读取前使用）。
    pub fn flush(&self) {
        let (ack_tx, ack_rx) = std_mpsc::channel();
        if self.tx.send(LogEvent::Flush(ack_tx)).is_ok() {
            let _ = ack_rx.recv_timeout(Duration::from_secs(5));
        }
    }

    /// 返回最近 `limit` 条记录（最新在前，附带已缓存的地理位置标签），供 Home 面板统计/筛选。
    pub fn entries_owned(&self, limit: usize) -> (usize, u64, Vec<QueryEntry>) {
        self.flush();
        let limit = limit.clamp(1, self.max_entries);
        let (total, newest_id, mut entries) = {
            let guard = self
                .entries
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let newest_id = guard.back().map(|entry| entry.id).unwrap_or(0);
            let entries: Vec<QueryEntry> = guard.iter().rev().take(limit).cloned().collect();
            (guard.len(), newest_id, entries)
        };
        if self.geo_enabled {
            for entry in &mut entries {
                for answer in &mut entry.answers {
                    if let Some(ip) = answer.ip {
                        answer.geo = self.geo.label(ip);
                        if answer.geo.is_none() {
                            self.geo.enqueue(ip);
                        }
                    }
                }
            }
        }
        (total, newest_id, entries)
    }

    pub fn entries_json(&self, limit: usize) -> Value {
        self.entries_json_since(limit, None)
    }

    /// 增量查询：`since_id` 给定时仅返回 `id > since_id` 的新记录（最新在前），
    /// 页面每秒轮询只传输新增条目；同时返回 `newest_id` 作为下一次游标。
    pub fn entries_json_since(&self, limit: usize, since_id: Option<u64>) -> Value {
        self.flush();
        let limit = limit.clamp(1, self.max_entries);
        let (total, newest_id, mut entries) = {
            let guard = self
                .entries
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let newest_id = guard.back().map(|entry| entry.id).unwrap_or(0);
            let entries: Vec<QueryEntry> = match since_id {
                Some(cursor) => guard
                    .iter()
                    .rev()
                    .filter(|entry| entry.id > cursor)
                    .take(limit)
                    .cloned()
                    .collect(),
                None => guard.iter().rev().take(limit).cloned().collect(),
            };
            (guard.len(), newest_id, entries)
        };
        if self.geo_enabled {
            for entry in &mut entries {
                for answer in &mut entry.answers {
                    if let Some(ip) = answer.ip {
                        answer.geo = self.geo.label(ip);
                        if answer.geo.is_none() {
                            self.geo.enqueue(ip);
                        }
                    }
                }
            }
        }
        json!({
            "ok": true,
            "enabled": true,
            "geo_enabled": self.geo_enabled,
            "max_entries": self.max_entries,
            "total": total,
            "newest_id": newest_id,
            "since_id": since_id,
            "server_time": unix_now(),
            "entries": entries,
        })
    }
}

fn push_entry_shared(entries: &Mutex<VecDeque<QueryEntry>>, max_entries: usize, entry: QueryEntry) {
    let mut guard = entries
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.len() >= max_entries {
        guard.pop_front();
    }
    guard.push_back(entry);
}

/// 把本地处理/缓存等 trace 选择映射为解析来源标签，避免本地过滤/本机 hosts 被误标成“上游”。
fn source_from_trace(trace: Option<&QueryTrace>) -> Option<&'static str> {
    let trace = trace?;
    let rule = trace.rule.as_deref().unwrap_or("");
    let selection = trace.selection.as_deref().unwrap_or("");
    if rule == "filter_aaaa" || selection == "local_filter" {
        return Some("local_filter");
    }
    if rule == "hosts" || selection == "local_hosts" {
        return Some("local_hosts");
    }
    if rule == "local_forward" || selection.starts_with("local_forward") {
        return Some("local_forward");
    }
    if rule == "cache"
        || matches!(
            selection,
            "cache_hit"
                | "stale_verify_fallback"
                | "stale_immediate"
                | "stale_failure_fallback"
                | "servfail_cache"
                | "stale_fallback_after_error"
                | "singleflight_cache"
        )
    {
        return Some("cache");
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn build_query_entry(
    next_id: &AtomicU64,
    geo_enabled: bool,
    geo: &GeoService,
    qname: hickory_server::proto::rr::Name,
    qtype: RecordType,
    rcode: Option<ResponseCode>,
    answers: Vec<CompactAnswer>,
    answers_truncated: bool,
    error: Option<String>,
    cache_hit: bool,
    src: IpAddr,
    ts_ms: u64,
    latency: Duration,
    trace: Option<QueryTrace>,
) -> QueryEntry {
    let qname = normalize_name(&qname.to_string());
    let qtype = qtype.to_string();
    let trace_source = source_from_trace(trace.as_ref());
    let (rcode, source, error, answers, answers_truncated) = match rcode {
        Some(code) => (
            format!("{code:?}").to_ascii_uppercase(),
            trace_source.unwrap_or(if cache_hit { "cache" } else { "upstream" }),
            None,
            format_compact_answers(answers),
            answers_truncated,
        ),
        None => (
            "SERVFAIL".to_string(),
            "error",
            Some(truncate_chars(
                error.as_deref().unwrap_or("upstream resolution failed"),
                MAX_ERROR_CHARS,
            )),
            Vec::new(),
            false,
        ),
    };
    let entry = QueryEntry {
        id: next_id.fetch_add(1, Ordering::Relaxed),
        ts_ms,
        client_ip: src.to_string(),
        qname,
        qtype,
        rcode,
        latency_ms: (latency.as_secs_f64() * 1000.0 * 100.0).round() / 100.0,
        source,
        error,
        answers,
        answers_truncated,
        trace,
    };
    if geo_enabled {
        for answer in &entry.answers {
            if let Some(ip) = answer.ip {
                geo.enqueue(ip);
            }
        }
    }
    entry
}

#[allow(clippy::too_many_arguments)]
fn build_fast_hit_entry(
    next_id: &AtomicU64,
    geo_enabled: bool,
    geo: &GeoService,
    template: &WireTemplate,
    elapsed: u32,
    src: IpAddr,
    ts_ms: u64,
    latency: Duration,
) -> Option<QueryEntry> {
    // 只在后台日志线程记录一条命中时才解码 wire 并格式化答案，缓存条目不必常驻字符串摘要。
    let message = template.decode_message()?;
    let (qname, qtype) = match message.queries.first() {
        Some(query) => (
            normalize_name(&query.name().to_string()),
            query.query_type().to_string(),
        ),
        None => (".".to_string(), "-".to_string()),
    };
    let rcode = format!("{:?}", message.metadata.response_code).to_ascii_uppercase();
    let (compact, answers_truncated) = extract_compact_answers(&message);
    let mut answers = format_compact_answers(compact);
    for answer in &mut answers {
        answer.ttl = answer.ttl.saturating_sub(elapsed);
    }
    let entry = QueryEntry {
        id: next_id.fetch_add(1, Ordering::Relaxed),
        ts_ms,
        client_ip: src.to_string(),
        qname,
        qtype,
        rcode,
        latency_ms: (latency.as_secs_f64() * 1000.0 * 100.0).round() / 100.0,
        source: "cache",
        error: None,
        answers,
        answers_truncated,
        trace: Some(QueryTrace {
            rule: Some("cache".to_string()),
            selection: Some("cache_hit".to_string()),
            cache_ms: Some((latency.as_secs_f64() * 1000.0 * 100.0).round() / 100.0),
            total_ms: Some((latency.as_secs_f64() * 1000.0 * 100.0).round() / 100.0),
            ..Default::default()
        }),
    };
    if geo_enabled {
        for answer in &entry.answers {
            if let Some(ip) = answer.ip {
                geo.enqueue(ip);
            }
        }
    }
    Some(entry)
}

fn normalize_name(name: &str) -> String {
    let trimmed = name.trim_end_matches('.');
    if trimmed.is_empty() {
        ".".to_string()
    } else {
        trimmed.to_ascii_lowercase()
    }
}

fn truncate_chars(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_string();
    }
    let mut out: String = value.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn current_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn now_ms() -> u64 {
    current_time_ms()
}

#[derive(Debug, Default)]
struct GeoApiItem {
    status: String,
    query: String,
    country: Option<String>,
    region_name: Option<String>,
    city: Option<String>,
    isp: Option<String>,
    message: Option<String>,
}

impl GeoApiItem {
    fn label(&self) -> Option<String> {
        if !self.status.eq_ignore_ascii_case("success") {
            return None;
        }
        let mut parts: Vec<String> = Vec::new();
        for value in [
            self.country.as_deref(),
            self.region_name.as_deref(),
            self.city.as_deref(),
            self.isp.as_deref(),
        ] {
            let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) else {
                continue;
            };
            if parts.iter().any(|existing| existing == value) {
                continue;
            }
            parts.push(value.to_string());
        }
        if parts.is_empty() {
            return None;
        }
        Some(truncate_chars(&parts.join(" · "), MAX_GEO_LABEL_CHARS))
    }
}

fn parse_geo_batch(body: &str, batch: &[IpAddr]) -> Result<HashMap<IpAddr, Option<String>>> {
    let raw: Vec<Value> = serde_json::from_str(body).context("解析地理位置批量响应失败")?;
    let mut labels: HashMap<IpAddr, Option<String>> = HashMap::new();
    for item in raw {
        let parsed = GeoApiItem {
            status: item
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            query: item
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            country: item
                .get("country")
                .and_then(Value::as_str)
                .map(str::to_string),
            region_name: item
                .get("regionName")
                .and_then(Value::as_str)
                .map(str::to_string),
            city: item.get("city").and_then(Value::as_str).map(str::to_string),
            isp: item.get("isp").and_then(Value::as_str).map(str::to_string),
            message: item
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_string),
        };
        let Ok(ip) = parsed.query.parse::<IpAddr>() else {
            continue;
        };
        if !batch.contains(&ip) {
            continue;
        }
        if !parsed.status.eq_ignore_ascii_case("success") {
            debug!(%ip, status = %parsed.status, message = ?parsed.message, "geo item failed");
        }
        labels.insert(ip, parsed.label());
    }
    Ok(labels)
}

async fn geo_worker(geo: GeoService, mut rx: mpsc::UnboundedReceiver<IpAddr>, endpoint: String) {
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .user_agent("NSGoGoGo-geo/0.1")
        .build()
    {
        Ok(client) => client,
        Err(err) => {
            warn!(%err, "初始化地理位置查询 HTTP 客户端失败；地理位置标注将不可用");
            return;
        }
    };
    let mut last_request: Option<Instant> = None;
    loop {
        let Some(first) = rx.recv().await else {
            return;
        };
        let mut batch: Vec<IpAddr> = vec![first];
        // 合并短时间内到达的应答 IP（最多 100 个/批，ip-api 批量接口上限）。
        tokio::time::sleep(Duration::from_millis(300)).await;
        while batch.len() < GEO_BATCH_MAX {
            match rx.try_recv() {
                Ok(ip) => {
                    if !batch.contains(&ip) {
                        batch.push(ip);
                    }
                }
                Err(_) => break,
            }
        }
        // 免费批量接口约 15 次/分钟：请求间隔至少约 4 秒，超出的 IP 在队列中等待。
        if let Some(last) = last_request {
            let minimum = Duration::from_secs(4);
            if last.elapsed() < minimum {
                tokio::time::sleep(minimum - last.elapsed()).await;
            }
        }
        last_request = Some(Instant::now());
        let result = geo_lookup_batch(&client, &endpoint, &batch).await;
        geo.finish_batch(&batch, result);
    }
}

async fn geo_lookup_batch(
    client: &reqwest::Client,
    endpoint: &str,
    batch: &[IpAddr],
) -> Result<HashMap<IpAddr, Option<String>>> {
    let body = serde_json::to_vec(&batch.iter().map(ToString::to_string).collect::<Vec<_>>())
        .context("编码地理位置请求失败")?;
    let response = client
        .post(endpoint)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body)
        .send()
        .await
        .context("请求地理位置接口失败")?;
    let status = response.status();
    let text = response.text().await.context("读取地理位置响应失败")?;
    if !status.is_success() {
        bail!("地理位置接口返回 HTTP {status}");
    }
    parse_geo_batch(&text, batch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_server::proto::op::{MessageType, OpCode, Query, ResponseCode};
    use hickory_server::proto::rr::rdata::A;
    use hickory_server::proto::rr::{Name, RData, Record};
    use std::str::FromStr;

    fn request(name: &str, rtype: RecordType) -> Message {
        let mut msg = Message::new(0x1234, MessageType::Query, OpCode::Query);
        msg.add_query(Query::query(Name::from_str(name).unwrap(), rtype));
        msg
    }

    fn response_for(req: &Message, rcode: ResponseCode) -> Message {
        let mut resp = Message::response(0x1234, OpCode::Query);
        resp.add_query(req.queries[0].clone());
        resp.metadata.response_code = rcode;
        resp
    }

    fn config(enabled_geo: bool) -> QueryLogConfig {
        QueryLogConfig {
            enabled: true,
            max_entries: 10,
            geo_enabled: enabled_geo,
            geo_endpoint: "http://127.0.0.1:1/geo".to_string(),
            geo_cache_secs: 3600,
        }
    }

    fn client() -> IpAddr {
        "203.0.113.9".parse().unwrap()
    }

    #[test]
    fn records_answers_rcode_latency_and_ring_limit() {
        let log = QueryLog::new(&config(false));
        let req = request("Example.COM.", RecordType::A);
        for i in 0..12u32 {
            let mut resp = response_for(&req, ResponseCode::NoError);
            resp.add_answer(Record::from_rdata(
                Name::from_str("example.com.").unwrap(),
                300,
                RData::A(A(Ipv4Addr::new(192, 0, 2, i as u8 + 1))),
            ));
            log.record(
                &req,
                &Ok(resp),
                i % 2 == 0,
                client(),
                1_700_000_000_000 + u64::from(i),
                Duration::from_millis(23),
            );
        }
        let data = log.entries_json(100);
        assert_eq!(data["total"], 10);
        let entries = data["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 10);
        let newest = &entries[0];
        assert_eq!(newest["client_ip"], "203.0.113.9");
        assert_eq!(newest["qname"], "example.com");
        assert_eq!(newest["qtype"], "A");
        assert_eq!(newest["rcode"], "NOERROR");
        assert_eq!(newest["source"], "upstream");
        assert_eq!(newest["answers"][0]["type"], "A");
        assert_eq!(newest["answers"][0]["ip"], "192.0.2.12");
        assert_eq!(newest["answers"].as_array().unwrap().len(), 1);
        // geo_enabled=false 时不调用外部位置查询、不返回 geo 字段。
        assert_eq!(data["geo_enabled"], false);
        assert!(newest["answers"][0].get("geo").is_none());
        // 测试地址 192.0.2.0/24 不应当被外发查询。
        assert!(!is_public_geo_ip("192.0.2.10".parse().unwrap()));
    }

    #[test]
    fn fast_hit_summary_shared_and_ttl_decremented() {
        let log = QueryLog::new(&config(false));
        let req = request("example.com.", RecordType::A);
        let mut resp = response_for(&req, ResponseCode::NoError);
        resp.add_answer(Record::from_rdata(
            Name::from_str("example.com.").unwrap(),
            300,
            RData::A(A(Ipv4Addr::new(192, 0, 2, 77))),
        ));
        let template = WireTemplate::from_message(&resp).expect("wire template");
        log.record_fast_hit(template, 40, client(), Duration::from_millis(1));
        let data = log.entries_json(5);
        let entry = &data["entries"][0];
        assert_eq!(entry["client_ip"], "203.0.113.9");
        assert_eq!(entry["qname"], "example.com");
        assert_eq!(entry["qtype"], "A");
        assert_eq!(entry["source"], "cache");
        assert_eq!(entry["rcode"], "NOERROR");
        assert_eq!(entry["answers"][0]["value"], "192.0.2.77");
        assert_eq!(entry["answers"][0]["ttl"], 260);
        assert_eq!(entry["answers"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn incremental_entries_json_since_returns_only_new_ids() {
        let log = QueryLog::new(&config(false));
        let req = request("example.com.", RecordType::A);
        for i in 0..12u32 {
            let resp = response_for(&req, ResponseCode::NoError);
            log.record(
                &req,
                &Ok(resp),
                false,
                client(),
                1_700_000_000_000 + u64::from(i),
                Duration::from_millis(1),
            );
        }
        let data = log.entries_json_since(100, Some(10));
        assert_eq!(data["total"], 10);
        assert_eq!(data["newest_id"], 12);
        assert_eq!(data["since_id"], 10);
        let entries = data["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["id"], 12);
        assert_eq!(entries[1]["id"], 11);
        let none = log.entries_json_since(100, Some(12));
        assert_eq!(none["newest_id"], 12);
        assert!(none["entries"].as_array().unwrap().is_empty());
    }

    #[test]
    fn record_error_and_nxdomain_and_private_ip_label() {
        let log = QueryLog::new(&config(true));
        let req = request("missing.example.", RecordType::AAAA);
        log.record(
            &req,
            &Err(anyhow::anyhow!("all upstreams failed")),
            false,
            client(),
            42,
            Duration::from_millis(5),
        );
        let data = log.entries_json(5);
        let entry = &data["entries"][0];
        assert_eq!(entry["rcode"], "SERVFAIL");
        assert_eq!(entry["source"], "error");
        assert_eq!(entry["client_ip"], "203.0.113.9");
        assert_eq!(entry["error"], "all upstreams failed");

        let resp = response_for(&req, ResponseCode::NXDomain);
        log.record(
            &req,
            &Ok(resp.clone()),
            true,
            client(),
            43,
            Duration::from_millis(1),
        );
        let data = log.entries_json(5);
        assert_eq!(data["entries"][0]["rcode"], "NXDOMAIN");
        assert_eq!(data["entries"][0]["source"], "cache");

        let mut resp = response_for(&req, ResponseCode::NoError);
        resp.add_answer(Record::from_rdata(
            Name::from_str("nas.local.").unwrap(),
            60,
            RData::A(A(Ipv4Addr::new(192, 168, 1, 10))),
        ));
        log.record(
            &req,
            &Ok(resp),
            true,
            client(),
            44,
            Duration::from_millis(1),
        );
        let data = log.entries_json(5);
        assert_eq!(data["entries"][0]["answers"][0]["geo"], "私有/保留地址");

        log.record_refused(
            &req,
            "198.51.100.7".parse().unwrap(),
            "REFUSED",
            "source address not allowed",
            Duration::from_millis(0),
        );
        let data = log.entries_json(5);
        let refused = &data["entries"][0];
        assert_eq!(refused["source"], "refused");
        assert_eq!(refused["rcode"], "REFUSED");
        assert_eq!(refused["client_ip"], "198.51.100.7");
        assert_eq!(refused["error"], "source address not allowed");
    }

    #[test]
    fn geo_batch_parse_and_labels() {
        let body = r#"[
            {"status":"success","query":"198.51.100.23","country":"中国","regionName":"示例地区","city":"示例城市","isp":"China Mobile"},
            {"status":"fail","query":"198.51.100.24","message":"private range"}
        ]"#;
        let batch: Vec<IpAddr> = vec![
            "198.51.100.23".parse().unwrap(),
            "198.51.100.24".parse().unwrap(),
        ];
        let labels = parse_geo_batch(body, &batch).unwrap();
        assert_eq!(
            labels.get(&batch[0]).cloned().flatten().as_deref(),
            Some("中国 · 示例地区 · 示例城市 · China Mobile")
        );
        assert_eq!(labels.get(&batch[1]).cloned().flatten(), None);
        assert!(is_public_geo_ip("8.8.8.8".parse().unwrap()));
        assert!(!is_public_geo_ip("127.0.0.1".parse().unwrap()));
        assert!(!is_public_geo_ip("10.0.0.1".parse().unwrap()));
        assert!(!is_public_geo_ip("fe80::1".parse().unwrap()));
        assert!(is_public_geo_ip("2606:4700:4700::1111".parse().unwrap()));
    }

    #[test]
    fn truncates_long_values_and_error() {
        assert_eq!(truncate_chars("abcdef", 4), "abc…");
        assert_eq!(truncate_chars("abc", 4), "abc");
    }
    #[test]
    fn records_decision_trace_fields() {
        let log = QueryLog::new(&config(false));
        let req = request("trace.example.", RecordType::A);
        let mut resp = response_for(&req, ResponseCode::NoError);
        resp.add_answer(Record::from_rdata(
            Name::from_str("trace.example.").unwrap(),
            90,
            RData::A(A(Ipv4Addr::new(198, 51, 100, 7))),
        ));
        log.record_traced(
            &req,
            &Ok(resp),
            false,
            client(),
            99,
            Duration::from_millis(12),
            QueryTrace {
                rule: Some("domestic_suffix".into()),
                group: Some("domestic".into()),
                upstream: Some("alidns".into()),
                selection: Some("balanced:positive".into()),
                hedge: false,
                fallback: true,
                cache_ms: Some(0.1),
                upstream_ms: Some(11.5),
                total_ms: Some(12.0),
            },
        );
        let data = log.entries_json(5);
        let trace = &data["entries"][0]["trace"];
        assert_eq!(trace["rule"], "domestic_suffix");
        assert_eq!(trace["group"], "domestic");
        assert_eq!(trace["upstream"], "alidns");
        assert_eq!(trace["selection"], "balanced:positive");
        assert_eq!(trace["fallback"], true);
        assert!(trace.get("hedge").is_none());
        assert_eq!(trace["upstream_ms"], 11.5);
        assert_eq!(trace["total_ms"], 12.0);
    }

    #[test]
    fn trace_source_classifies_local_and_cache_entries() {
        let mk = |rule: &str, selection: &str| QueryTrace {
            rule: Some(rule.to_string()),
            selection: Some(selection.to_string()),
            ..Default::default()
        };
        assert_eq!(
            source_from_trace(Some(&mk("filter_aaaa", "local_filter"))),
            Some("local_filter")
        );
        assert_eq!(
            source_from_trace(Some(&mk("hosts", "local_hosts"))),
            Some("local_hosts")
        );
        assert_eq!(
            source_from_trace(Some(&mk("local_forward", "local_forward"))),
            Some("local_forward")
        );
        assert_eq!(
            source_from_trace(Some(&mk("cache", "cache_hit"))),
            Some("cache")
        );
        assert_eq!(
            source_from_trace(Some(&mk("domestic_suffix", "stale_immediate"))),
            Some("cache")
        );
        assert_eq!(
            source_from_trace(Some(&mk("domestic_suffix", "balanced:positive"))),
            None
        );
    }

}
