use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use hickory_server::proto::op::{Message, ResponseCode};
use hickory_server::proto::rr::rdata::opt::{EdnsCode, EdnsOption};
use hickory_server::proto::rr::{Name, RData, RecordType};
use moka::Expiry;
use moka::notification::RemovalCause;
use moka::sync::Cache;

use crate::ecs::EcsKey;
use crate::fastpath::WireTemplate;

const PERSIST_MAGIC: &[u8; 8] = b"NSGGOC03";
const PREV_PERSIST_MAGIC: &[u8; 8] = b"NSGGOC02";
const OLD_PERSIST_MAGIC: &[u8; 8] = b"NSGGOC01";
const MAX_PERSIST_ENTRIES: u32 = 500_000;
static PERSIST_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 规范化后的缓存键：域名用 hickory `Name`（小域名内联存储，不堆分配），
/// `Name` 的 Hash/PartialEq 本身大小写不敏感；ECS 用掩码后的网络地址。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CacheKey {
    pub name: Name,
    pub qtype: u16,
    pub qclass: u16,
    pub dnssec_ok: bool,
    pub ecs: EcsKey,
    /// 0=默认全局策略；>0=匹配到的客户端 View 缓存分区标签（隔离不同视图的上游/ECS 答案）
    pub view_id: u32,
}

impl fmt::Display for CacheKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}|{}|{}|{}|{:?}|view={}",
            self.name, self.qtype, self.qclass, self.dnssec_ok, self.ecs, self.view_id
        )
    }
}

#[derive(Debug)]
enum StoredWire {
    /// 可由快路径直接使用的小模板（同时保留完整 wire 字节）。
    Template(Arc<WireTemplate>),
    /// 极少数无法解析出单问题布局的响应：只存原始 wire，慢路径仍可解码使用。
    Raw(Box<[u8]>),
}

impl StoredWire {
    fn from_message(message: &Message) -> Option<Self> {
        let wire = message.to_vec().ok()?;
        if wire.len() > u16::MAX as usize {
            return None;
        }
        match WireTemplate::from_wire_boxed(wire.into_boxed_slice()) {
            Ok(template) => Some(Self::Template(template)),
            Err(bytes) => Some(Self::Raw(bytes)),
        }
    }

    fn bytes(&self) -> &[u8] {
        match self {
            Self::Template(template) => template.bytes(),
            Self::Raw(bytes) => bytes,
        }
    }

    fn template(&self) -> Option<Arc<WireTemplate>> {
        match self {
            Self::Template(template) => Some(template.clone()),
            Self::Raw(_) => None,
        }
    }

    fn decode_message(&self) -> Option<Message> {
        match self {
            Self::Template(template) => template.decode_message(),
            Self::Raw(bytes) => Message::from_vec(bytes).ok(),
        }
    }
}

/// 缓存条目以 wire 为唯一真实来源：不再常驻解析后的 `Message` 与日志字符串。
/// 快路径直接复制模板；慢路径/持久化读取时按需从 wire 解码，日志在后台按需生成。
#[derive(Debug)]
struct CachedEntry {
    wire: StoredWire,
    /// 无 EDNS 客户端使用的派生模板；原响应无 EDNS 时直接复用 canonical 模板，
    /// 有 EDNS 时首次遇到无 EDNS 客户端再惰性派生，避免常驻第二份完整模板。
    wire_no_edns: OnceLock<Option<Arc<WireTemplate>>>,
    inserted: Instant,
    ttl: u32,
    /// 新鲜命中次数（用于个人档/兼容预取热度门槛）
    hits: AtomicU32,
    /// 当前固定时间窗的 bucket id（epoch 秒 / window_secs）；0 表示尚未使用窗口计数
    window_id: AtomicU64,
    /// 当前固定时间窗内的命中次数（用于公开档热门度窗口预取）
    window_hits: AtomicU32,
    negative: bool,
}

impl CachedEntry {
    fn no_edns_template(&self) -> Option<Arc<WireTemplate>> {
        self.wire_no_edns
            .get_or_init(|| self.wire.template()?.without_edns())
            .clone()
    }

    fn decode_message(&self) -> Option<Message> {
        self.wire.decode_message()
    }
}

/// 缓存命中快路径返回的数据（不含 `Message`，不克隆任何应答记录）。
pub struct FastCacheHit {
    pub template: Arc<WireTemplate>,
    pub elapsed: u32,
    pub remaining: u32,
    pub original_ttl: u32,
    pub hits: u32,
    pub window_hits: u32,
}

enum FastHitState {
    Hit(FastCacheHit),
    Unsupported,
    Miss,
}

fn make_cached_entry(message: &Message, ttl: u32, negative: bool) -> Option<CachedEntry> {
    make_cached_entry_at(message, ttl, negative, Instant::now())
}

fn make_cached_entry_at(
    message: &Message,
    ttl: u32,
    negative: bool,
    inserted: Instant,
) -> Option<CachedEntry> {
    let wire = StoredWire::from_message(message)?;
    let wire_no_edns = OnceLock::new();
    if message.edns.is_none() {
        let _ = wire_no_edns.set(wire.template());
    }
    Some(CachedEntry {
        wire,
        wire_no_edns,
        inserted,
        ttl,
        hits: AtomicU32::new(0),
        window_id: AtomicU64::new(0),
        window_hits: AtomicU32::new(0),
        negative,
    })
}

fn record_entry_hit(entry: &CachedEntry, window_secs: u64) -> (u32, u32) {
    let hits = entry.hits.fetch_add(1, Ordering::Relaxed).saturating_add(1);
    let window_hits = if window_secs == 0 {
        hits
    } else {
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let bucket = now_secs / window_secs.max(1);
        let mut id = entry.window_id.load(Ordering::Relaxed);
        loop {
            if id == bucket {
                break entry
                    .window_hits
                    .fetch_add(1, Ordering::Relaxed)
                    .saturating_add(1);
            }
            match entry
                .window_id
                .compare_exchange(id, bucket, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => {
                    entry.window_hits.store(1, Ordering::Relaxed);
                    break 1;
                }
                Err(actual) => id = actual,
            }
        }
    };
    (hits, window_hits)
}

#[derive(Debug, Default)]
pub struct CacheStats {
    pub size_evictions: AtomicU64,
    pub expired_evictions: AtomicU64,
    pub replaced_evictions: AtomicU64,
    pub negative_inserts: AtomicU64,
    pub negative_hits: AtomicU64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CacheStatsSnapshot {
    pub size_evictions: u64,
    pub expired_evictions: u64,
    pub replaced_evictions: u64,
    pub negative_inserts: u64,
    pub negative_hits: u64,
}

/// Moka 没有内置“按条目 TTL 过期”，这里让条目在 ttl + stale_secs 后自动清除，
/// 避免过期条目继续占用缓存容量。
#[derive(Debug, Clone, Copy)]
struct EntryExpiry {
    stale_secs: u64,
}

impl Expiry<CacheKey, Arc<CachedEntry>> for EntryExpiry {
    fn expire_after_create(
        &self,
        _key: &CacheKey,
        value: &Arc<CachedEntry>,
        _created_at: Instant,
    ) -> Option<Duration> {
        Some(self.remaining(value))
    }

    fn expire_after_update(
        &self,
        _key: &CacheKey,
        value: &Arc<CachedEntry>,
        _updated_at: Instant,
        _duration_until_expiry: Option<Duration>,
    ) -> Option<Duration> {
        Some(self.remaining(value))
    }
}

impl EntryExpiry {
    /// 条目可在内存中停留的总时长 = TTL + 乐观缓存窗口；从快照恢复的旧条目
    /// `inserted` 在过去，因此要扣掉已经过去的年龄，避免过期条目长期占用容量。
    fn remaining(&self, value: &CachedEntry) -> Duration {
        let total = value.ttl as u64 + self.stale_secs;
        let elapsed = value.inserted.elapsed().as_secs();
        Duration::from_secs(total.saturating_sub(elapsed))
    }
}

/// 缓存管理页的一行条目（只读快照；不含解析后的应答，避免面板遍历时逐条解码）。
#[derive(Debug, Clone)]
pub struct CacheListEntry {
    pub key: CacheKey,
    pub fresh: bool,
    pub remaining_ttl: u32,
    /// 距离 Moka 自动清除还剩的秒数（= 原始 TTL + 乐观缓存窗口 - 年龄）。
    pub keep_secs: u64,
    pub original_ttl: u32,
    pub age_secs: u64,
    pub hits: u32,
    pub negative: bool,
    pub bytes: u32,
}

#[derive(Debug, Clone)]
pub struct DnsCache {
    inner: Cache<CacheKey, Arc<CachedEntry>>,
    capacity: u64,
    capacity_bytes: bool,
    min_ttl: u32,
    max_ttl: u32,
    stale_secs: u64,
    stale_reply_ttl: u32,
    detailed_metrics: bool,
    stats: Arc<CacheStats>,
    persist_path: Option<PathBuf>,
    failure_cache_secs: u64,
    failures: Arc<Mutex<HashMap<CacheKey, Instant>>>,
}

impl DnsCache {
    pub fn new(max_entries: u64, min_ttl: u32, max_ttl: u32, stale_secs: u64) -> Self {
        let capacity = max_entries.max(16);
        let stats = Arc::new(CacheStats::default());
        let inner = build_inner(capacity, false, stale_secs, false, Arc::clone(&stats));
        Self {
            inner,
            capacity,
            capacity_bytes: false,
            min_ttl: min_ttl.max(1),
            max_ttl: max_ttl.max(min_ttl.max(1)),
            stale_secs,
            stale_reply_ttl: 10,
            detailed_metrics: false,
            stats,
            persist_path: None,
            failure_cache_secs: 0,
            failures: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// 启用/关闭精细指标（eviction listener、负缓存统计）；需要在插入前调用。
    pub fn with_detailed_metrics(mut self, enabled: bool) -> Self {
        self.detailed_metrics = enabled;
        self.inner = build_inner(
            self.capacity,
            self.capacity_bytes,
            self.stale_secs,
            self.detailed_metrics,
            Arc::clone(&self.stats),
        );
        self
    }

    /// stale 响应使用的 TTL（秒），默认 10（与 AdGuard Home 乐观缓存一致）。
    pub fn with_stale_reply_ttl(mut self, secs: u32) -> Self {
        self.stale_reply_ttl = secs.max(1);
        self
    }

    /// 上游失败短缓存时间（秒）；0 关闭。
    pub fn with_servfail_cache(mut self, secs: u64) -> Self {
        self.failure_cache_secs = secs;
        self
    }

    /// 启用按字节容量限制（Moka weigher）。需要在插入任何条目之前调用。
    pub fn with_max_bytes(mut self, max_bytes: u64) -> Self {
        if max_bytes > 0 {
            self.capacity = max_bytes;
            self.capacity_bytes = true;
            self.inner = build_inner(
                self.capacity,
                self.capacity_bytes,
                self.stale_secs,
                self.detailed_metrics,
                Arc::clone(&self.stats),
            );
        }
        self
    }

    pub fn detailed_stats(&self) -> CacheStatsSnapshot {
        CacheStatsSnapshot {
            size_evictions: self.stats.size_evictions.load(Ordering::Relaxed),
            expired_evictions: self.stats.expired_evictions.load(Ordering::Relaxed),
            replaced_evictions: self.stats.replaced_evictions.load(Ordering::Relaxed),
            negative_inserts: self.stats.negative_inserts.load(Ordering::Relaxed),
            negative_hits: self.stats.negative_hits.load(Ordering::Relaxed),
        }
    }

    pub fn detailed_metrics_enabled(&self) -> bool {
        self.detailed_metrics
    }

    pub fn weighted_size(&self) -> u64 {
        self.inner.run_pending_tasks();
        self.inner.weighted_size()
    }

    /// 面板展示用：按字节容量模式直接取 Moka 权重；按条目容量模式时权重恒为条目数，
    /// 改为遍历估算（仅面板低频调用）。
    pub fn approx_bytes(&self) -> u64 {
        self.inner.run_pending_tasks();
        if self.capacity_bytes {
            self.inner.weighted_size()
        } else {
            self.inner
                .iter()
                .map(|(key, entry)| entry_weight(&key, &entry) as u64)
                .sum()
        }
    }

    pub fn failure_active(&self, key: &CacheKey) -> bool {
        if self.failure_cache_secs == 0 {
            return false;
        }
        let now = Instant::now();
        let mut failures = self.failures.lock().expect("failure cache lock");
        failures.retain(|_, expires| *expires > now);
        failures.get(key).is_some_and(|expires| *expires > now)
    }

    pub fn mark_failure(&self, key: &CacheKey) {
        if self.failure_cache_secs == 0 {
            return;
        }
        let now = Instant::now();
        let expires = now + Duration::from_secs(self.failure_cache_secs);
        let mut failures = self.failures.lock().expect("failure cache lock");
        failures.retain(|_, exp| *exp > now);
        if failures.len() >= 4096
            && !failures.contains_key(key)
            && let Some((oldest_key, _)) = failures
                .iter()
                .min_by_key(|(_, exp)| **exp)
                .map(|(k, v)| (k.clone(), *v))
        {
            failures.remove(&oldest_key);
        }
        failures.insert(key.clone(), expires);
    }

    pub fn capacity_is_bytes(&self) -> bool {
        self.capacity_bytes
    }

    pub fn with_persist(mut self, path: Option<PathBuf>) -> Self {
        self.persist_path = path;
        self
    }

    pub fn persist_path(&self) -> Option<&Path> {
        self.persist_path.as_deref()
    }

    pub fn entry_count(&self) -> u64 {
        self.inner.run_pending_tasks();
        self.inner.entry_count()
    }

    pub fn capacity(&self) -> u64 {
        self.capacity
    }

    #[allow(dead_code)]
    pub fn make_key(message: &Message, ecs: EcsKey) -> Option<CacheKey> {
        Self::make_key_with_view(message, ecs, 0)
    }

    pub fn make_key_with_view(message: &Message, ecs: EcsKey, view_id: u32) -> Option<CacheKey> {
        let q = message.queries.first()?;
        let name = q.name().to_lowercase();
        let dnssec_ok = message
            .edns
            .as_ref()
            .map(|e| e.flags().dnssec_ok)
            .unwrap_or(false);
        Some(CacheKey {
            name,
            qtype: u16::from(q.query_type()),
            qclass: u16::from(q.query_class()),
            dnssec_ok,
            ecs,
            view_id,
        })
    }

    #[allow(dead_code)]
    pub fn get_fresh(&self, key: &CacheKey) -> Option<Message> {
        self.get_fresh_with_meta(key).map(|(msg, _, _, _)| msg)
    }

    /// 兼容旧调用：返回 (消息, 剩余 TTL, 原始 TTL, 总命中次数)。
    #[allow(dead_code)]
    pub fn get_fresh_with_meta(&self, key: &CacheKey) -> Option<(Message, u32, u32, u32)> {
        self.get_fresh_for_key(key, 0)
            .map(|(msg, remaining, original, hits, _)| (msg, remaining, original, hits))
    }

    /// 返回 (消息, 剩余 TTL, 原始 TTL, 总命中次数, 当前时间窗命中次数)。
    /// `window_secs == 0` 时 window_hits 等于总命中次数（兼容 personal）。
    pub fn get_fresh_for_key(
        &self,
        key: &CacheKey,
        window_secs: u64,
    ) -> Option<(Message, u32, u32, u32, u32)> {
        let entry = self.inner.get(key)?;
        let elapsed = entry.inserted.elapsed().as_secs() as u32;
        if elapsed < entry.ttl {
            let remaining = entry.ttl - elapsed;
            if self.detailed_metrics && entry.negative {
                self.stats.negative_hits.fetch_add(1, Ordering::Relaxed);
            }
            let (hits, window_hits) = record_entry_hit(&entry, window_secs);
            let mut msg = entry.decode_message()?;
            subtract_ttl(&mut msg, elapsed);
            Some((msg, remaining, entry.ttl, hits, window_hits))
        } else {
            None
        }
    }

    /// 先查精确 ECS 键，再逐级查更大的 ECS 超网；用于 RFC 7871 scope 共享缓存。
    #[allow(clippy::type_complexity)]
    pub fn lookup_fresh_with_meta(
        &self,
        base_key: &CacheKey,
        window_secs: u64,
    ) -> Option<(CacheKey, Message, u32, u32, u32, u32)> {
        if let Some((msg, remaining, original, hits, window_hits)) =
            self.get_fresh_for_key(base_key, window_secs)
        {
            return Some((
                base_key.clone(),
                msg,
                remaining,
                original,
                hits,
                window_hits,
            ));
        }
        let prefix = base_key.ecs.prefix_len()?;
        for scope in (0..prefix).rev() {
            let Some(ecs) = base_key.ecs.broadened(scope) else {
                continue;
            };
            let key = CacheKey {
                ecs,
                ..base_key.clone()
            };
            if let Some((msg, remaining, original, hits, window_hits)) =
                self.get_fresh_for_key(&key, window_secs)
            {
                return Some((key, msg, remaining, original, hits, window_hits));
            }
        }
        None
    }

    fn fast_get_one(&self, key: &CacheKey, window_secs: u64, has_edns: bool) -> FastHitState {
        let Some(entry) = self.inner.get(key) else {
            return FastHitState::Miss;
        };
        let elapsed = entry.inserted.elapsed().as_secs() as u32;
        if elapsed >= entry.ttl {
            return FastHitState::Miss;
        }
        let template = if has_edns {
            entry.wire.template()
        } else {
            entry.no_edns_template()
        };
        let Some(template) = template else {
            return FastHitState::Unsupported;
        };
        let (hits, window_hits) = record_entry_hit(&entry, window_secs);
        FastHitState::Hit(FastCacheHit {
            template,
            elapsed,
            remaining: entry.ttl - elapsed,
            original_ttl: entry.ttl,
            hits,
            window_hits,
        })
    }

    /// 缓存命中快路径：按精确 ECS 键再逐级超网查新鲜条目，返回 wire 模板/日志摘要，
    /// 不克隆 `Message`、不做 TTL 全量遍历。模板缺失时 `None` 回退原路径。
    pub fn fast_lookup_fresh(
        &self,
        base_key: &CacheKey,
        window_secs: u64,
        has_edns: bool,
    ) -> Option<FastCacheHit> {
        match self.fast_get_one(base_key, window_secs, has_edns) {
            FastHitState::Hit(hit) => return Some(hit),
            FastHitState::Unsupported => return None,
            FastHitState::Miss => {}
        }
        let prefix = base_key.ecs.prefix_len()?;
        for scope in (0..prefix).rev() {
            let ecs = base_key.ecs.broadened(scope)?;
            let key = CacheKey {
                ecs,
                ..base_key.clone()
            };
            match self.fast_get_one(&key, window_secs, has_edns) {
                FastHitState::Hit(hit) => return Some(hit),
                FastHitState::Unsupported => return None,
                FastHitState::Miss => {}
            }
        }
        None
    }

    /// 读取当前新鲜条目，不增加命中次数、不扣 TTL；供 stale=verify 等待刷新时检查新缓存。
    pub fn peek_fresh(&self, key: &CacheKey) -> Option<Message> {
        let entry = self.inner.get(key)?;
        let elapsed = entry.inserted.elapsed().as_secs() as u32;
        if elapsed < entry.ttl {
            let mut msg = entry.decode_message()?;
            subtract_ttl(&mut msg, elapsed);
            Some(msg)
        } else {
            None
        }
    }

    /// 按 ECS scope 顺序查新鲜条目（不增加命中计数），供 stale=verify 轮询。
    pub fn peek_fresh_scoped(&self, base_key: &CacheKey) -> Option<Message> {
        if let Some(msg) = self.peek_fresh(base_key) {
            return Some(msg);
        }
        let prefix = base_key.ecs.prefix_len()?;
        for scope in (0..prefix).rev() {
            let ecs = base_key.ecs.broadened(scope)?;
            let key = CacheKey {
                ecs,
                ..base_key.clone()
            };
            if let Some(msg) = self.peek_fresh(&key) {
                return Some(msg);
            }
        }
        None
    }

    /// 读取新鲜条目的匹配 key、剩余 TTL 与原始 TTL（不计命中、不解码 Message）；供 keep-hot 调度使用。
    pub fn peek_fresh_meta(&self, key: &CacheKey) -> Option<(CacheKey, u32, u32)> {
        let entry = self.inner.get(key)?;
        let elapsed = entry.inserted.elapsed().as_secs() as u32;
        if elapsed < entry.ttl {
            Some((key.clone(), entry.ttl - elapsed, entry.ttl))
        } else {
            None
        }
    }

    /// 按 ECS scope 查新鲜条目元数据（优先精确 key，再逐级超网；不计命中）。
    pub fn peek_fresh_meta_scoped(&self, base_key: &CacheKey) -> Option<(CacheKey, u32, u32)> {
        if let Some(meta) = self.peek_fresh_meta(base_key) {
            return Some(meta);
        }
        let prefix = base_key.ecs.prefix_len()?;
        for scope in (0..prefix).rev() {
            let ecs = base_key.ecs.broadened(scope)?;
            let key = CacheKey {
                ecs,
                ..base_key.clone()
            };
            if let Some(meta) = self.peek_fresh_meta(&key) {
                return Some(meta);
            }
        }
        None
    }

    /// 读取当前新鲜条目的剩余 TTL，不增加命中次数（后台刷新统计用）。
    pub fn current_remaining_ttl(&self, key: &CacheKey) -> Option<u32> {
        let entry = self.inner.get(key)?;
        let elapsed = entry.inserted.elapsed().as_secs() as u32;
        if elapsed < entry.ttl {
            Some(entry.ttl - elapsed)
        } else {
            None
        }
    }

    /// 按 ECS scope 查最长剩余 TTL（用于共享条目的预取 TTL 增益统计）。
    pub fn current_remaining_ttl_scoped(&self, base_key: &CacheKey) -> Option<u32> {
        if let Some(ttl) = self.current_remaining_ttl(base_key) {
            return Some(ttl);
        }
        let prefix = base_key.ecs.prefix_len()?;
        for scope in (0..prefix).rev() {
            let ecs = base_key.ecs.broadened(scope)?;
            let key = CacheKey {
                ecs,
                ..base_key.clone()
            };
            if let Some(ttl) = self.current_remaining_ttl(&key) {
                return Some(ttl);
            }
        }
        None
    }

    /// 仅在刚过期但仍在 stale 窗口内时返回，用于 stale-while-revalidate。
    pub fn get_stale(&self, key: &CacheKey) -> Option<Message> {
        let entry = self.inner.get(key)?;
        let elapsed = entry.inserted.elapsed().as_secs();
        if elapsed >= entry.ttl as u64 && elapsed < entry.ttl as u64 + self.stale_secs {
            let mut msg = entry.decode_message()?;
            set_all_ttl(&mut msg, self.stale_reply_ttl);
            Some(msg)
        } else {
            None
        }
    }

    /// 精确 ECS 键未命中时，再按 scope 超网查找 stale 条目。
    pub fn lookup_stale(&self, base_key: &CacheKey) -> Option<(CacheKey, Message)> {
        if let Some(msg) = self.get_stale(base_key) {
            return Some((base_key.clone(), msg));
        }
        let prefix = base_key.ecs.prefix_len()?;
        for scope in (0..prefix).rev() {
            let ecs = base_key.ecs.broadened(scope)?;
            let key = CacheKey {
                ecs,
                ..base_key.clone()
            };
            if let Some(msg) = self.get_stale(&key) {
                return Some((key, msg));
            }
        }
        None
    }

    /// 面板缓存管理：单次遍历筛选仍有效/乐观窗口内的条目，按命中次数降序、域名升序排序后分页。
    /// `search_lower` 必须是已转小写并 trim 的域名子串；`qtype` 为 None 表示全部类型。
    /// 返回（匹配总数, 当前页）。热路径不调用本方法。
    pub fn list_entries(
        &self,
        search_lower: &str,
        qtype: Option<u16>,
        limit: usize,
        offset: usize,
    ) -> (usize, Vec<CacheListEntry>) {
        self.inner.run_pending_tasks();
        let mut rows: Vec<CacheListEntry> = Vec::new();
        for (key, entry) in self.inner.iter() {
            let elapsed = entry.inserted.elapsed().as_secs();
            let ttl = u64::from(entry.ttl);
            let keep_until = ttl.saturating_add(self.stale_secs);
            if elapsed >= keep_until {
                continue;
            }
            if qtype.is_some_and(|want| key.qtype != want) {
                continue;
            }
            if !search_lower.is_empty() {
                let domain = key.name.to_ascii().to_ascii_lowercase();
                if !domain.contains(search_lower) {
                    continue;
                }
            }
            let fresh = elapsed < ttl;
            rows.push(CacheListEntry {
                key: key.as_ref().clone(),
                fresh,
                remaining_ttl: if fresh { (ttl - elapsed) as u32 } else { 0 },
                keep_secs: keep_until - elapsed,
                original_ttl: entry.ttl,
                age_secs: elapsed,
                hits: entry.hits.load(Ordering::Relaxed),
                negative: entry.negative,
                bytes: entry_weight(&key, &entry),
            });
        }
        rows.sort_by(|a, b| {
            b.hits
                .cmp(&a.hits)
                .then_with(|| a.key.name.cmp(&b.key.name))
                .then_with(|| a.key.qtype.cmp(&b.key.qtype))
                .then_with(|| a.key.qclass.cmp(&b.key.qclass))
                .then_with(|| a.key.to_string().cmp(&b.key.to_string()))
        });
        let matched = rows.len();
        let items = rows.into_iter().skip(offset).take(limit).collect();
        (matched, items)
    }

    /// 删除精确匹配的单条缓存键（同时清掉对应失败短缓存）；返回是否删到了条目。
    pub fn remove_key(&self, key: &CacheKey) -> bool {
        let existed = self.inner.get(key).is_some();
        if existed {
            self.inner.invalidate(key);
        }
        let failure_removed = self
            .failures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(key)
            .is_some();
        if existed {
            self.inner.run_pending_tasks();
        }
        existed || failure_removed
    }

    /// 按域名清空所有类型/ECS/DO 位组合的缓存与失败短缓存。
    pub fn clear_domain(&self, name: &Name) -> usize {
        let keys: Vec<Arc<CacheKey>> = self
            .inner
            .iter()
            .filter(|(key, _)| key.name == *name)
            .map(|(key, _)| key)
            .collect();
        for key in &keys {
            self.inner.invalidate(key.as_ref());
        }
        self.failures
            .lock()
            .expect("failure cache lock")
            .retain(|key, _| key.name != *name);
        self.inner.run_pending_tasks();
        keys.len()
    }

    /// 清空全部缓存和失败短缓存，返回清空前的条目数（近似值）。
    pub fn clear_all(&self) -> usize {
        self.inner.run_pending_tasks();
        let count = self.inner.entry_count() as usize;
        self.inner.invalidate_all();
        self.failures.lock().expect("failure cache lock").clear();
        self.inner.run_pending_tasks();
        count
    }

    #[allow(dead_code)]
    pub fn insert(&self, key: &CacheKey, message: &Message) {
        let _ = self.insert_at(key, message);
    }

    /// 将响应按 RFC 7871 ECS scope 写入共享缓存：scope 更短则放宽 ECS 前缀；
    /// scope 超过发送前缀属于上游异常（例如上游未按请求前缀回显 scope），
    /// 此时把 scope 钳制到发送前缀，仅按原客户端前缀缓存，避免同一前缀反复回源。
    pub fn insert_scoped(&self, base_key: &CacheKey, message: &Message) -> Option<CacheKey> {
        let target = Self::key_for_response(base_key, message)?;
        let overlong_scope = matches!(
            (base_key.ecs.prefix_len(), response_ecs_scope(message)),
            (Some(sent), Some(scope)) if scope > sent
        );
        let sanitized = if overlong_scope || target.ecs.prefix_len() < base_key.ecs.prefix_len() {
            // 跨子网共享的答案，或上游返回了越界的 ECS scope：去掉上游回显的原始请求方 ECS，
            // 避免把 A 客户端的子网泄露给 B 客户端，也避免向客户端回显非法的 scope。
            let mut cleaned = message.clone();
            if let Some(edns) = cleaned.edns.as_mut() {
                edns.options_mut().remove(EdnsCode::Subnet);
            }
            Some(cleaned)
        } else {
            None
        };
        let store_message = sanitized.as_ref().unwrap_or(message);
        if self.insert_at(&target, store_message) {
            Some(target)
        } else {
            None
        }
    }

    /// 计算响应应写入的缓存键：无 ECS / 响应未带 ECS → 原键；
    /// scope 更短 → 将 ECS 键放宽到 scope；scope 超过发送前缀 → 钳制到发送前缀
    /// （只对同一客户端前缀复用，不会扩大到更粗的子网）。
    pub fn key_for_response(base: &CacheKey, message: &Message) -> Option<CacheKey> {
        let Some(sent) = base.ecs.prefix_len() else {
            return Some(base.clone());
        };
        let Some(scope) = response_ecs_scope(message) else {
            return Some(base.clone());
        };
        let effective_scope = scope.min(sent);
        let ecs = base.ecs.broadened(effective_scope)?;
        Some(CacheKey {
            ecs,
            ..base.clone()
        })
    }

    fn insert_at(&self, key: &CacheKey, message: &Message) -> bool {
        if matches!(
            message.metadata.response_code,
            ResponseCode::ServFail
                | ResponseCode::Refused
                | ResponseCode::FormErr
                | ResponseCode::NotImp
        ) {
            return false;
        }
        let ttl = message_ttl(message);
        if ttl < self.min_ttl {
            return false;
        }
        let ttl = ttl.min(self.max_ttl);
        let negative = is_negative(message);
        if self.detailed_metrics && negative {
            self.stats.negative_inserts.fetch_add(1, Ordering::Relaxed);
        }
        let Some(entry) = make_cached_entry(message, ttl, negative) else {
            return false;
        };
        self.failures
            .lock()
            .expect("failure cache lock")
            .remove(key);
        self.inner.insert(key.clone(), Arc::new(entry));
        true
    }

    /// 将当前新鲜条目以及乐观缓存窗口内的过期条目快照到磁盘（原子替换），供重启后热启动。
    /// 快照格式 NSGGOC03：每条保存原始 TTL 与已过去秒数，加载时恢复真实年龄，
    /// 因而重启后仍在窗口内的过期条目可以立即作为乐观缓存应答。
    pub fn persist_save(&self) -> Result<usize> {
        let Some(path) = &self.persist_path else {
            return Ok(0);
        };
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .with_context(|| format!("创建缓存目录失败: {}", parent.display()))?;
        }
        let seq = PERSIST_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let base = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("cache");
        // 唯一临时文件名，避免定时保存与退出前保存并发时互相截断/覆盖。
        let tmp = path.with_file_name(format!(".{base}.{}.{seq}.tmp", std::process::id()));
        let result = (|| -> Result<usize> {
            let mut options = OpenOptions::new();
            options.create(true).truncate(true).write(true);
            #[cfg(unix)]
            options.mode(0o600);
            let mut file = options
                .open(&tmp)
                .with_context(|| format!("创建缓存快照临时文件失败: {}", tmp.display()))?;
            #[cfg(unix)]
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
            let count;
            {
                let mut writer = BufWriter::new(&mut file);
                writer.write_all(PERSIST_MAGIC)?;
                writer.write_all(&0u32.to_le_bytes())?;
                let mut written = 0u32;
                for (key, entry) in self.inner.iter() {
                    let elapsed = entry.inserted.elapsed().as_secs();
                    if elapsed >= entry.ttl as u64 + self.stale_secs {
                        continue;
                    }
                    let wire = entry.wire.bytes();
                    if wire.len() > u16::MAX as usize {
                        continue;
                    }
                    write_key(&mut writer, &key)?;
                    writer.write_all(&entry.ttl.to_le_bytes())?;
                    writer.write_all(&elapsed.to_le_bytes())?;
                    writer.write_all(&(wire.len() as u32).to_le_bytes())?;
                    writer.write_all(wire)?;
                    written = written.saturating_add(1);
                    if written >= MAX_PERSIST_ENTRIES {
                        break;
                    }
                }
                writer.flush()?;
                writer.seek(SeekFrom::Start(PERSIST_MAGIC.len() as u64))?;
                writer.write_all(&written.to_le_bytes())?;
                writer.flush()?;
                count = written as usize;
            }
            drop(file);
            crate::secure::replace_file(&tmp, path)
                .with_context(|| format!("替换缓存快照失败: {}", path.display()))?;
            Ok(count)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }

    /// 从磁盘快照加载仍在新有效期内的条目。
    pub fn persist_load(&self) -> Result<usize> {
        let Some(path) = &self.persist_path else {
            return Ok(0);
        };
        if !path.exists() {
            return Ok(0);
        }
        // 旧版本快照可能是 0644；缓存含查询域名/响应/ECS，读取时就地收紧权限。
        let _ = crate::secure::harden_permissions_best_effort(path, 0o600);
        let mut data = Vec::new();
        File::open(path)
            .with_context(|| format!("打开缓存快照失败: {}", path.display()))?
            .read_to_end(&mut data)
            .with_context(|| format!("读取缓存快照失败: {}", path.display()))?;
        if data.len() < PERSIST_MAGIC.len() + 4 {
            bail!("缓存快照格式不匹配: {}", path.display());
        }
        let magic = &data[..PERSIST_MAGIC.len()];
        if magic == OLD_PERSIST_MAGIC {
            // 旧版快照没有 view_id/新的 ECS scope 语义：直接忽略，让程序以空缓存启动并写新格式。
            return Ok(0);
        }
        let current_format = magic == PERSIST_MAGIC;
        let previous_format = magic == PREV_PERSIST_MAGIC;
        if !current_format && !previous_format {
            bail!("缓存快照格式不匹配: {}", path.display());
        }
        let mut pos = PERSIST_MAGIC.len();
        let count = read_u32(&data, &mut pos)?;
        if count > MAX_PERSIST_ENTRIES {
            bail!("缓存快照条目数异常: {count}");
        }
        let mut loaded = 0usize;
        for _ in 0..count {
            if pos >= data.len() {
                break;
            }
            let key = read_key(&data, &mut pos)?;
            if current_format {
                let saved_ttl = read_u32(&data, &mut pos)?;
                let elapsed = read_u64(&data, &mut pos)?;
                let wire_len = read_u32(&data, &mut pos)? as usize;
                if wire_len > u16::MAX as usize
                    || pos.checked_add(wire_len).is_none_or(|end| end > data.len())
                {
                    bail!("缓存快照条目损坏");
                }
                let wire = &data[pos..pos + wire_len];
                pos += wire_len;
                let ttl = saved_ttl.min(self.max_ttl).max(1);
                if elapsed >= ttl as u64 + self.stale_secs {
                    continue;
                }
                let Some(inserted) = Instant::now().checked_sub(Duration::from_secs(elapsed)) else {
                    continue;
                };
                if let Ok(message) = Message::from_vec(wire) {
                    let negative = is_negative(&message);
                    if let Some(entry) = make_cached_entry_at(&message, ttl, negative, inserted) {
                        self.inner.insert(key, Arc::new(entry));
                        loaded += 1;
                    }
                }
            } else {
                // NSGGOC02 旧格式只保存新鲜条目剩余 TTL，按原语义作为新条目加载。
                let remaining = read_u32(&data, &mut pos)?;
                let wire_len = read_u32(&data, &mut pos)? as usize;
                if wire_len > u16::MAX as usize
                    || pos.checked_add(wire_len).is_none_or(|end| end > data.len())
                {
                    bail!("缓存快照条目损坏");
                }
                let wire = &data[pos..pos + wire_len];
                pos += wire_len;
                if remaining == 0 {
                    continue;
                }
                if let Ok(message) = Message::from_vec(wire) {
                    let ttl = remaining.min(self.max_ttl).max(1);
                    let negative = is_negative(&message);
                    if let Some(entry) = make_cached_entry(&message, ttl, negative) {
                        self.inner.insert(key, Arc::new(entry));
                        loaded += 1;
                    }
                }
            }
        }
        Ok(loaded)
    }
}

fn write_key<W: Write>(w: &mut W, key: &CacheKey) -> Result<()> {
    // 仍写成与旧版兼容的小写 ASCII 域名，旧缓存文件可直接恢复。
    let name_string = key.name.to_ascii();
    let name = name_string.as_bytes();
    if name.len() > u16::MAX as usize {
        bail!("缓存键域名过长");
    }
    w.write_all(&(name.len() as u16).to_le_bytes())?;
    w.write_all(name)?;
    w.write_all(&key.qtype.to_le_bytes())?;
    w.write_all(&key.qclass.to_le_bytes())?;
    w.write_all(&[u8::from(key.dnssec_ok)])?;
    w.write_all(&key.view_id.to_le_bytes())?;
    match key.ecs {
        EcsKey::None => w.write_all(&[0])?,
        EcsKey::V4(addr, prefix) => {
            w.write_all(&[1])?;
            w.write_all(&addr.to_le_bytes())?;
            w.write_all(&[prefix])?;
        }
        EcsKey::V6(addr, prefix) => {
            w.write_all(&[2])?;
            w.write_all(&addr.to_be_bytes())?;
            w.write_all(&[prefix])?;
        }
    }
    Ok(())
}

fn read_key(data: &[u8], pos: &mut usize) -> Result<CacheKey> {
    let name_len = read_u16(data, pos)? as usize;
    if *pos + name_len > data.len() {
        bail!("缓存键域名损坏");
    }
    let name_text =
        std::str::from_utf8(&data[*pos..*pos + name_len]).context("缓存键域名不是 UTF-8")?;
    let name = Name::from_ascii(name_text).context("缓存键域名不合法")?;
    *pos += name_len;
    let qtype = read_u16(data, pos)?;
    let qclass = read_u16(data, pos)?;
    let dnssec_ok = read_u8(data, pos)? != 0;
    let view_id = read_u32(data, pos)?;
    let ecs = match read_u8(data, pos)? {
        0 => EcsKey::None,
        1 => {
            let addr = read_u32(data, pos)?;
            let prefix = read_u8(data, pos)?;
            EcsKey::V4(addr, prefix)
        }
        2 => {
            let mut raw = [0u8; 16];
            if *pos + 16 > data.len() {
                bail!("缓存键 IPv6 损坏");
            }
            raw.copy_from_slice(&data[*pos..*pos + 16]);
            *pos += 16;
            let prefix = read_u8(data, pos)?;
            EcsKey::V6(u128::from_be_bytes(raw), prefix)
        }
        _ => bail!("未知 ECS 键类型"),
    };
    Ok(CacheKey {
        name,
        qtype,
        qclass,
        dnssec_ok,
        ecs,
        view_id,
    })
}

/// 从响应 EDNS 中提取 ECS scope prefix；没有 ECS 选项返回 None。
fn response_ecs_scope(message: &Message) -> Option<u8> {
    let edns = message.edns.as_ref()?;
    for (_, option) in edns.options().as_ref() {
        if let EdnsOption::Subnet(subnet) = option {
            return Some(subnet.scope_prefix());
        }
    }
    None
}

fn read_u8(data: &[u8], pos: &mut usize) -> Result<u8> {
    if *pos >= data.len() {
        bail!("缓存快照提前结束");
    }
    let v = data[*pos];
    *pos += 1;
    Ok(v)
}
fn read_u16(data: &[u8], pos: &mut usize) -> Result<u16> {
    if *pos + 2 > data.len() {
        bail!("缓存快照提前结束");
    }
    let v = u16::from_le_bytes([data[*pos], data[*pos + 1]]);
    *pos += 2;
    Ok(v)
}
fn read_u32(data: &[u8], pos: &mut usize) -> Result<u32> {
    if *pos + 4 > data.len() {
        bail!("缓存快照提前结束");
    }
    let v = u32::from_le_bytes([data[*pos], data[*pos + 1], data[*pos + 2], data[*pos + 3]]);
    *pos += 4;
    Ok(v)
}

fn read_u64(data: &[u8], pos: &mut usize) -> Result<u64> {
    if *pos + 8 > data.len() {
        bail!("缓存快照提前结束");
    }
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&data[*pos..*pos + 8]);
    *pos += 8;
    Ok(u64::from_le_bytes(raw))
}

fn entry_weight(key: &CacheKey, entry: &Arc<CachedEntry>) -> u32 {
    // 近似内存占用：缓存键 + DNS wire 长度 + 固定开销；直接用已保存的 wire，不在插入/查询时重新编码。
    let wire = entry.wire.bytes().len();
    let weight = 96usize
        .saturating_add(key.name.len())
        .saturating_add(wire)
        .min(u32::MAX as usize);
    weight as u32
}

fn message_ttl(message: &Message) -> u32 {
    let mut ttl = u32::MAX;
    for record in message
        .answers
        .iter()
        .chain(message.authorities.iter())
        .chain(message.additionals.iter())
    {
        if record.record_type() == RecordType::OPT {
            continue;
        }
        ttl = ttl.min(record.ttl);
    }
    if ttl == u32::MAX {
        return 0;
    }
    // RFC 2308：否定应答（NXDOMAIN/NODATA）的缓存 TTL 必须同时受 SOA.MINIMUM 限制，
    // 否则会把“域不存在”缓存得比权威规定的更久。
    if is_negative(message) {
        for record in &message.authorities {
            if let RData::SOA(soa) = &record.data {
                ttl = ttl.min(soa.minimum);
            }
        }
    }
    ttl
}

fn subtract_ttl(message: &mut Message, elapsed: u32) {
    for record in message
        .answers
        .iter_mut()
        .chain(message.authorities.iter_mut())
        .chain(message.additionals.iter_mut())
    {
        record.ttl = record.ttl.saturating_sub(elapsed);
    }
}

fn set_all_ttl(message: &mut Message, ttl: u32) {
    for record in message
        .answers
        .iter_mut()
        .chain(message.authorities.iter_mut())
        .chain(message.additionals.iter_mut())
    {
        if record.record_type() == RecordType::OPT {
            continue;
        }
        record.ttl = ttl;
    }
}

fn is_negative(message: &Message) -> bool {
    message.metadata.response_code == ResponseCode::NXDomain
        || (message.metadata.response_code == ResponseCode::NoError && message.answers.is_empty())
}

fn build_inner(
    capacity: u64,
    capacity_bytes: bool,
    stale_secs: u64,
    detailed_metrics: bool,
    stats: Arc<CacheStats>,
) -> Cache<CacheKey, Arc<CachedEntry>> {
    let mut builder = Cache::builder()
        .max_capacity(capacity)
        .expire_after(EntryExpiry { stale_secs });
    if capacity_bytes {
        builder = builder.weigher(entry_weight);
    }
    if detailed_metrics {
        builder = builder.eviction_listener(move |_key, _value, cause| match cause {
            RemovalCause::Size => {
                stats.size_evictions.fetch_add(1, Ordering::Relaxed);
            }
            RemovalCause::Expired => {
                stats.expired_evictions.fetch_add(1, Ordering::Relaxed);
            }
            RemovalCause::Replaced => {
                stats.replaced_evictions.fetch_add(1, Ordering::Relaxed);
            }
            RemovalCause::Explicit => {}
        });
    }
    builder.build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_server::proto::op::{Edns, MessageType, OpCode, Query};
    use hickory_server::proto::rr::rdata::opt::ClientSubnet;
    use hickory_server::proto::rr::{Name, RData, Record};
    use std::str::FromStr;

    #[test]
    fn detailed_metrics_count_negative_and_weighted_size() {
        let cache = DnsCache::new(100, 1, 300, 60).with_detailed_metrics(true);
        let mut msg = response(100);
        msg.metadata.response_code = ResponseCode::NXDomain;
        let key = DnsCache::make_key(&msg, EcsKey::None).unwrap();
        cache.insert(&key, &msg);
        cache.get_fresh(&key);
        cache.insert(&key, &msg);
        let stats = cache.detailed_stats();
        assert!(stats.negative_inserts >= 1);
        assert!(stats.negative_hits >= 1);
        assert!(cache.weighted_size() > 0);
    }

    fn response(ttl: u32) -> Message {
        let mut msg = Message::new(1, MessageType::Response, OpCode::Query);
        msg.add_query(Query::query(
            Name::from_str("example.com.").unwrap(),
            RecordType::A,
        ));
        msg.add_answer(Record::from_rdata(
            Name::from_str("example.com.").unwrap(),
            ttl,
            RData::A("198.51.100.34".parse().unwrap()),
        ));
        msg
    }

    #[test]
    fn peek_fresh_does_not_count_hits_and_clear_works() {
        let cache = DnsCache::new(100, 1, 300, 60);
        let msg = response(100);
        let key = DnsCache::make_key(&msg, EcsKey::None).unwrap();
        cache.insert(&key, &msg);
        assert!(cache.peek_fresh(&key).is_some());
        let (_, _, _, hits) = cache.get_fresh_with_meta(&key).expect("must hit");
        assert_eq!(hits, 1, "peek_fresh 不应增加命中计数");
        assert_eq!(
            cache.clear_domain(&Name::from_str("example.com.").unwrap()),
            1
        );
        assert!(cache.get_fresh(&key).is_none());
        cache.insert(&key, &msg);
        assert_eq!(cache.clear_all(), 1);
        assert!(cache.peek_fresh(&key).is_none());
    }

    #[test]
    fn list_entries_filters_sorts_pages_and_removes_single_key() {
        let cache = DnsCache::new(100, 1, 300, 60);
        let make_msg = |name: &str| {
            let fqdn = format!("{name}.");
            let mut msg = Message::new(1, MessageType::Response, OpCode::Query);
            msg.add_query(Query::query(Name::from_str(&fqdn).unwrap(), RecordType::A));
            msg.add_answer(Record::from_rdata(
                Name::from_str(&fqdn).unwrap(),
                100,
                RData::A("198.51.100.34".parse().unwrap()),
            ));
            msg
        };
        let msg_a = make_msg("example.com");
        let msg_b = make_msg("api.example.com");
        let msg_c = make_msg("sample.org");
        let key_a = DnsCache::make_key(&msg_a, EcsKey::None).unwrap();
        let key_b = DnsCache::make_key(&msg_b, EcsKey::None).unwrap();
        let key_c = DnsCache::make_key(&msg_c, EcsKey::None).unwrap();
        cache.insert(&key_a, &msg_a);
        cache.insert(&key_b, &msg_b);
        cache.insert(&key_c, &msg_c);
        assert!(cache.get_fresh(&key_a).is_some());
        assert!(cache.get_fresh(&key_a).is_some());
        assert!(cache.get_fresh(&key_b).is_some());

        let (matched, items) = cache.list_entries("", None, 50, 0);
        assert_eq!(matched, 3);
        assert_eq!(items[0].key.name.to_ascii(), "example.com.");
        assert_eq!(items[0].hits, 2);
        assert!(items[0].fresh);
        assert!(items[0].remaining_ttl <= 100);
        assert!(items[0].keep_secs > 100);
        assert!(items[0].bytes > 0);

        let (matched, items) = cache.list_entries("example.com", None, 50, 0);
        assert_eq!(matched, 2);
        assert_eq!(items.len(), 2);
        let (matched, page) = cache.list_entries("example.com", None, 1, 1);
        assert_eq!(matched, 2);
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].key.name.to_ascii(), "api.example.com.");
        let (matched, _) = cache.list_entries("example.com", Some(28), 50, 0);
        assert_eq!(matched, 0);
        let (matched, _) = cache.list_entries("missing.invalid", None, 50, 0);
        assert_eq!(matched, 0);

        assert!(cache.remove_key(&key_a));
        assert!(cache.get_fresh(&key_a).is_none());
        assert!(!cache.remove_key(&key_a));
        let (matched, _) = cache.list_entries("example.com", None, 50, 0);
        assert_eq!(matched, 1, "只应删除精确匹配的一条键");
        assert!(cache.get_fresh(&key_b).is_some());
    }

    #[test]
    fn list_entries_marks_optimistic_stale_and_skips_when_expired() {
        let msg = response(30);
        let key = DnsCache::make_key(&msg, EcsKey::None).unwrap();
        let cache = DnsCache::new(100, 1, 300, 60);
        let entry = make_cached_entry_at(
            &msg,
            1,
            false,
            Instant::now() - Duration::from_secs(2),
        )
        .unwrap();
        cache.inner.insert(key.clone(), Arc::new(entry));
        let (matched, items) = cache.list_entries("example.com", Some(1), 50, 0);
        assert_eq!(matched, 1);
        assert!(!items[0].fresh);
        assert_eq!(items[0].remaining_ttl, 0);
        assert_eq!(items[0].original_ttl, 1);
        assert_eq!(items[0].age_secs, 2);
        assert_eq!(items[0].keep_secs, 59);

        let no_stale = DnsCache::new(100, 1, 300, 0);
        let entry = make_cached_entry_at(
            &msg,
            1,
            false,
            Instant::now() - Duration::from_secs(2),
        )
        .unwrap();
        no_stale.inner.insert(key, Arc::new(entry));
        let (matched, _) = no_stale.list_entries("", None, 50, 0);
        assert_eq!(matched, 0, "关闭乐观缓存后不应列出已过期条目");
    }

    #[test]
    fn cache_hit_and_ttl_decrease() {
        let cache = DnsCache::new(100, 1, 300, 60);
        let msg = response(100);
        let key = DnsCache::make_key(&msg, EcsKey::None).unwrap();
        cache.insert(&key, &msg);
        let (hit, remaining, original, hits) = cache.get_fresh_with_meta(&key).expect("must hit");
        assert_eq!(hit.answers[0].ttl, 100);
        assert_eq!(remaining, 100);
        assert_eq!(original, 100);
        assert_eq!(hits, 1);
        assert!(cache.get_stale(&key).is_none());
    }

    #[test]
    fn servfail_is_not_cached() {
        let cache = DnsCache::new(100, 1, 300, 60);
        let mut msg = response(100);
        msg.metadata.response_code = ResponseCode::ServFail;
        let key = DnsCache::make_key(&msg, EcsKey::None).unwrap();
        cache.insert(&key, &msg);
        assert!(cache.get_fresh(&key).is_none());
    }

    #[test]
    fn persistence_roundtrip() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "nsgogogo-cache-test-{}-{nanos}.bin",
            std::process::id()
        ));
        let cache = DnsCache::new(100, 1, 300, 60).with_persist(Some(path.clone()));
        let msg = response(100);
        let key = DnsCache::make_key(&msg, EcsKey::None).unwrap();
        cache.insert(&key, &msg);
        cache.persist_save().unwrap();
        let restored = DnsCache::new(100, 1, 300, 60).with_persist(Some(path.clone()));
        let loaded = restored.persist_load().unwrap();
        assert_eq!(loaded, 1);
        assert!(restored.get_fresh(&key).is_some());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn optimistic_stale_served_and_persisted_across_restart() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "nsgogogo-cache-optimistic-{}-{nanos}.bin",
            std::process::id()
        ));
        let cache = DnsCache::new(100, 1, 300, 43_200).with_persist(Some(path.clone()));
        let msg = response(100);
        let key = DnsCache::make_key(&msg, EcsKey::None).unwrap();
        // 模拟一个 150 秒前写入、TTL=100 的条目：已过期 50 秒，仍在 12 小时乐观窗口内。
        let inserted = Instant::now() - Duration::from_secs(150);
        let entry = make_cached_entry_at(&msg, 100, false, inserted).unwrap();
        cache.inner.insert(key.clone(), Arc::new(entry));
        assert!(cache.get_fresh(&key).is_none());
        let stale = cache.get_stale(&key).expect("过期条目应命中乐观缓存");
        assert_eq!(stale.answers[0].ttl, 10);
        assert_eq!(cache.persist_save().unwrap(), 1);

        let restored = DnsCache::new(100, 1, 300, 43_200).with_persist(Some(path.clone()));
        assert_eq!(restored.persist_load().unwrap(), 1);
        assert!(restored.get_fresh(&key).is_none());
        let stale = restored
            .get_stale(&key)
            .expect("重启后窗口内过期条目仍应立即应答");
        assert_eq!(stale.answers[0].ttl, 10);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn persist_load_accepts_nsggoc02_snapshot() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "nsgogogo-cache-c02-{}-{nanos}.bin",
            std::process::id()
        ));
        let msg = response(100);
        let key = DnsCache::make_key(&msg, EcsKey::None).unwrap();
        let entry = make_cached_entry(&msg, 100, false).unwrap();
        let wire = entry.wire.bytes();
        let mut data = Vec::new();
        data.extend_from_slice(PREV_PERSIST_MAGIC);
        data.extend_from_slice(&1u32.to_le_bytes());
        write_key(&mut data, &key).unwrap();
        data.extend_from_slice(&100u32.to_le_bytes()); // remaining TTL
        data.extend_from_slice(&(wire.len() as u32).to_le_bytes());
        data.extend_from_slice(wire);
        std::fs::write(&path, &data).unwrap();

        let restored = DnsCache::new(100, 1, 300, 43_200).with_persist(Some(path.clone()));
        assert_eq!(restored.persist_load().unwrap(), 1);
        let hit = restored.get_fresh(&key).expect("C02 快照应兼容加载为新鲜条目");
        assert_eq!(hit.answers[0].ttl, 100);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn negative_ttl_respects_soa_minimum() {
        use hickory_server::proto::rr::rdata::SOA;

        let mut msg = Message::new(9, MessageType::Response, OpCode::Query);
        msg.metadata.response_code = ResponseCode::NXDomain;
        let soa = SOA::new(
            Name::from_str("ns.example.").unwrap(),
            Name::from_str("hostmaster.example.").unwrap(),
            1,
            3600,
            600,
            86400,
            60,
        );
        msg.authorities.push(Record::from_rdata(
            Name::from_str("example.").unwrap(),
            900,
            RData::SOA(soa),
        ));
        assert_eq!(message_ttl(&msg), 60);
    }

    #[test]
    fn ecs_scope_shared_cache_and_overlong_scope_clamped() {
        let cache = DnsCache::new(100, 1, 300, 60);
        let msg = response(100);
        let v4 = |a: u32| EcsKey::V4(a, 24);
        let client_a = u32::from(std::net::Ipv4Addr::new(203, 0, 113, 0));
        let client_b = u32::from(std::net::Ipv4Addr::new(203, 0, 114, 0));
        let base_a = DnsCache::make_key(&msg, v4(client_a)).unwrap();
        let base_b = DnsCache::make_key(&msg, v4(client_b)).unwrap();

        let mut resp = response(100);
        let mut edns = Edns::new();
        // scope=16：203.0.113.0/24 的答案对 203.0.0.0/16 内所有客户端可共享
        edns.options_mut()
            .insert(EdnsOption::Subnet(ClientSubnet::new(
                "203.0.113.1".parse().unwrap(),
                24,
                16,
            )));
        resp.edns = Some(edns);
        let stored = cache.insert_scoped(&base_a, &resp).expect("应写入缓存");
        assert_eq!(
            stored.ecs,
            EcsKey::V4(u32::from(std::net::Ipv4Addr::new(203, 0, 0, 0)), 16)
        );
        // 同 /16 不同 /24 客户端可通过超网命中
        let (matched, cached_msg, _, _, _, _) = cache
            .lookup_fresh_with_meta(&base_b, 60)
            .expect("scope /16 应被共享命中");
        assert_eq!(matched.ecs, stored.ecs);
        assert!(
            cached_msg
                .edns
                .as_ref()
                .is_none_or(|e| e.options().get(EdnsCode::Subnet).is_none()),
            "跨子网共享缓存不应回显原始 ECS"
        );
        // 不同 /16 不命中
        let base_c = DnsCache::make_key(
            &msg,
            v4(u32::from(std::net::Ipv4Addr::new(198, 51, 100, 0))),
        )
        .unwrap();
        assert!(cache.lookup_fresh_with_meta(&base_c, 60).is_none());

        // scope 超过发送前缀（上游异常，如发送 /24 却回 scope=32）→ 钳制到发送前缀并缓存，
        // 只允许同一 /24 客户端命中，且不回显非法 ECS 选项，避免重复回源。
        let mut bad = response(100);
        let mut edns = Edns::new();
        edns.options_mut()
            .insert(EdnsOption::Subnet(ClientSubnet::new(
                "203.0.113.1".parse().unwrap(),
                24,
                32,
            )));
        bad.edns = Some(edns);
        let clamped = cache
            .insert_scoped(&base_c, &bad)
            .expect("scope 越界应钳制到发送前缀并缓存");
        assert_eq!(clamped.ecs, base_c.ecs);
        let (matched, cached_bad, _, _, _, _) = cache
            .lookup_fresh_with_meta(&base_c, 60)
            .expect("同 /24 客户端应命中钳制后的缓存");
        assert_eq!(matched.ecs, base_c.ecs);
        assert!(
            cached_bad
                .edns
                .as_ref()
                .is_none_or(|e| e.options().get(EdnsCode::Subnet).is_none()),
            "越界 scope 的响应不应回显非法 ECS"
        );
        assert!(
            cache.insert_scoped(&base_c, &bad).is_some(),
            "同一响应再次写入仍应成功"
        );

        // 未发送 ECS 时，缓存键保持 EcsKey::None，不按 /24 分片
        let no_ecs = DnsCache::make_key(&msg, EcsKey::None).unwrap();
        let stored_no_ecs = cache.insert_scoped(&no_ecs, &resp).unwrap();
        assert_eq!(stored_no_ecs.ecs, EcsKey::None);
    }

    #[test]
    fn window_hits_count_for_popularity_prefetch() {
        let cache = DnsCache::new(100, 1, 300, 60);
        let msg = response(100);
        let key = DnsCache::make_key(&msg, EcsKey::None).unwrap();
        cache.insert(&key, &msg);
        let (_, _, _, total, window) = cache.get_fresh_for_key(&key, 60).unwrap();
        assert_eq!((total, window), (1, 1));
        let (_, _, _, total, window) = cache.get_fresh_for_key(&key, 60).unwrap();
        assert_eq!((total, window), (2, 2));
        let (_, _, _, total, window) = cache.get_fresh_for_key(&key, 0).unwrap();
        assert_eq!((total, window), (3, 3));
    }

    #[test]
    fn peek_fresh_meta_does_not_count_hits_or_decode() {
        let cache = DnsCache::new(100, 1, 300, 60);
        let msg = response(100);
        let key = DnsCache::make_key(&msg, EcsKey::None).unwrap();
        cache.insert(&key, &msg);
        let (matched, remaining, original) = cache.peek_fresh_meta_scoped(&key).unwrap();
        assert_eq!(matched, key);
        assert!(remaining <= 100 && remaining > 0);
        assert_eq!(original, 100);
        let (_, _, _, hits) = cache.get_fresh_with_meta(&key).unwrap();
        assert_eq!(hits, 1, "peek 不应增加缓存命中次数");
    }

    #[test]
    fn key_normalizes_name_case_and_edns_do_bit() {
        let mut msg = Message::new(1, MessageType::Query, OpCode::Query);
        msg.add_query(Query::query(
            Name::from_str("WWW.Example.COM.").unwrap(),
            RecordType::A,
        ));
        msg.edns = Some(Edns::new());
        let key = DnsCache::make_key(&msg, EcsKey::None).unwrap();
        assert_eq!(key.name.to_ascii(), "www.example.com.");
        assert!(!key.dnssec_ok);
    }
    #[test]
    fn wire_only_cache_decodes_lazily_and_derives_no_edns() {
        let cache = DnsCache::new(100, 1, 300, 60);
        let mut msg = response(120);
        msg.edns = Some(Edns::new());
        let key = DnsCache::make_key(&msg, EcsKey::None).unwrap();
        cache.insert(&key, &msg);

        let hit_edns = cache
            .fast_lookup_fresh(&key, 0, true)
            .expect("EDNS fast hit");
        let decoded_edns = hit_edns
            .template
            .decode_message()
            .expect("decode EDNS template");
        assert!(decoded_edns.edns.is_some());
        assert_eq!(decoded_edns.answers.len(), 1);

        let hit_plain = cache
            .fast_lookup_fresh(&key, 0, false)
            .expect("plain fast hit");
        let decoded_plain = hit_plain
            .template
            .decode_message()
            .expect("decode plain template");
        assert!(decoded_plain.edns.is_none(), "无 EDNS 派生模板必须去掉 OPT");
        assert_eq!(decoded_plain.answers.len(), 1);
        let hit_plain2 = cache
            .fast_lookup_fresh(&key, 0, false)
            .expect("plain fast hit 2");
        assert!(
            Arc::ptr_eq(&hit_plain.template, &hit_plain2.template),
            "无 EDNS 模板应只派生一次并复用"
        );

        let (cached, remaining, original, _) =
            cache.get_fresh_with_meta(&key).expect("slow path decode");
        assert!(cached.edns.is_some(), "慢路径保持原始缓存响应语义");
        assert_eq!(remaining, 120);
        assert_eq!(original, 120);
        assert_eq!(cached.answers.len(), 1);
    }

    #[test]
    fn no_edns_cached_entry_reuses_same_wire_template() {
        let cache = DnsCache::new(100, 1, 300, 60);
        let msg = response(120);
        assert!(msg.edns.is_none());
        let key = DnsCache::make_key(&msg, EcsKey::None).unwrap();
        cache.insert(&key, &msg);
        let hit_plain = cache.fast_lookup_fresh(&key, 0, false).expect("plain hit");
        let hit_edns = cache
            .fast_lookup_fresh(&key, 0, true)
            .expect("edns client hit");
        assert!(Arc::ptr_eq(&hit_plain.template, &hit_edns.template));
        let decoded = hit_edns.template.decode_message().unwrap();
        assert!(decoded.edns.is_none());
    }

    #[test]
    fn raw_wire_fallback_keeps_unsupported_layout_cacheable_for_slow_path() {
        let cache = DnsCache::new(100, 1, 300, 60);
        let mut msg = response(120);
        msg.add_query(Query::query(
            Name::from_str("second.example.").unwrap(),
            RecordType::AAAA,
        ));
        let key = DnsCache::make_key(&msg, EcsKey::None).unwrap();
        cache.insert(&key, &msg);
        assert!(
            cache.fast_lookup_fresh(&key, 0, false).is_none(),
            "多问题报文不能走 wire 快路径"
        );
        let (cached, _, _, _) = cache
            .get_fresh_with_meta(&key)
            .expect("Raw wire 仍应支持慢路径解码");
        assert_eq!(cached.queries.len(), 2);
        assert_eq!(cached.answers.len(), 1);
    }

    #[test]
    fn persistence_preserves_edns_and_lazy_plain_template() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "nsgogogo-cache-edns-test-{}-{nanos}.bin",
            std::process::id()
        ));
        let cache = DnsCache::new(100, 1, 300, 60).with_persist(Some(path.clone()));
        let mut msg = response(150);
        msg.edns = Some(Edns::new());
        let key = DnsCache::make_key(&msg, EcsKey::None).unwrap();
        cache.insert(&key, &msg);
        cache.persist_save().unwrap();
        let restored = DnsCache::new(100, 1, 300, 60).with_persist(Some(path.clone()));
        assert_eq!(restored.persist_load().unwrap(), 1);
        let hit_edns = restored
            .fast_lookup_fresh(&key, 0, true)
            .expect("EDNS hit after load");
        assert!(hit_edns.template.decode_message().unwrap().edns.is_some());
        let hit_plain = restored
            .fast_lookup_fresh(&key, 0, false)
            .expect("plain hit after load");
        assert!(hit_plain.template.decode_message().unwrap().edns.is_none());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn fast_lookup_fresh_returns_wire_template_and_summary() {
        let cache = DnsCache::new(100, 1, 300, 60);
        let msg = response(200);
        let key = DnsCache::make_key(&msg, EcsKey::None).unwrap();
        cache.insert(&key, &msg);
        let hit = cache.fast_lookup_fresh(&key, 0, false).expect("fast hit");
        assert_eq!(hit.original_ttl, 200);
        assert!(hit.template.wire_len() > 12);
        assert!(hit.template.ttl_offsets_len() >= 1);
        assert!(hit.template.decode_message().is_some());
        // 带 EDNS 的客户端使用独立的 wire 模板选择（无 EDNS 响应消息时退化为同一模板）。
        let hit_edns = cache
            .fast_lookup_fresh(&key, 0, true)
            .expect("fast hit edns");
        assert!(hit_edns.template.wire_len() > 12);
    }
}
