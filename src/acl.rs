use std::collections::HashMap;
use std::fs;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use ipnet::IpNet;

use crate::config::{AbuseConfig, AclConfig};

#[derive(Debug)]
struct Bucket {
    tokens: f64,
    last: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateDecision {
    Allow,
    /// 单 IP 令牌桶超限
    PerIp,
    /// 聚合前缀令牌桶超限
    Prefix,
    /// 前缀处于动态封禁窗口
    DynamicBlock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum PrefixKey {
    V4(u32, u8),
    V6(u128, u8),
}

#[derive(Debug)]
struct PrefixBucket {
    tokens: f64,
    last: Instant,
    window_start: Instant,
    requests: u64,
    misses: u64,
    bytes: u64,
    violations: u32,
    last_violation: Option<Instant>,
    blocked_until: Option<Instant>,
}

#[derive(Debug)]
struct AbuseState {
    prefix_v4: u8,
    prefix_v6: u8,
    prefix_qps: f64,
    prefix_burst: f64,
    window: Duration,
    window_secs: f64,
    min_requests: u64,
    miss_threshold: f64,
    max_bytes_per_sec: f64,
    block: Duration,
    violation_threshold: u32,
    decay: Duration,
    whitelist: Vec<IpNet>,
    shards: Vec<Mutex<HashMap<PrefixKey, PrefixBucket>>>,
}

const ABUSE_SHARDS: usize = 64;

impl AbuseState {
    fn new(cfg: &AbuseConfig) -> Result<Self> {
        let mut whitelist = Vec::with_capacity(cfg.whitelist.len());
        for entry in &cfg.whitelist {
            whitelist.push(
                parse_allow_entry(entry)
                    .with_context(|| format!("解析 abuse.whitelist 失败: {entry}"))?,
            );
        }
        Ok(Self {
            prefix_v4: cfg.prefix_v4.min(32),
            prefix_v6: cfg.prefix_v6.min(128),
            prefix_qps: cfg.prefix_qps,
            prefix_burst: cfg.prefix_burst,
            window: Duration::from_secs(cfg.window_secs.max(1)),
            window_secs: cfg.window_secs.max(1) as f64,
            min_requests: cfg.min_requests,
            miss_threshold: cfg.cache_miss_threshold,
            max_bytes_per_sec: cfg.max_bytes_per_sec,
            block: Duration::from_secs(cfg.block_secs.max(1)),
            violation_threshold: cfg.violation_threshold.max(1),
            decay: Duration::from_secs(cfg.violation_decay_secs.max(1)),
            whitelist,
            shards: (0..ABUSE_SHARDS)
                .map(|_| Mutex::new(HashMap::new()))
                .collect(),
        })
    }

    fn exempt(&self, ip: IpAddr) -> bool {
        ip.is_loopback() || self.whitelist.iter().any(|net| net.contains(&ip))
    }

    fn prefix_key(&self, ip: IpAddr) -> PrefixKey {
        match ip {
            IpAddr::V4(v4) => {
                let prefix = self.prefix_v4.min(32);
                let raw = u32::from(v4);
                let mask = if prefix == 0 {
                    0
                } else {
                    u32::MAX << (32 - prefix)
                };
                PrefixKey::V4(raw & mask, prefix)
            }
            IpAddr::V6(v6) => {
                let prefix = self.prefix_v6.min(128);
                let raw = u128::from(v6);
                let mask = if prefix == 0 {
                    0
                } else {
                    u128::MAX << (128 - prefix)
                };
                PrefixKey::V6(raw & mask, prefix)
            }
        }
    }

    fn shard_index(key: PrefixKey) -> usize {
        let raw = match key {
            PrefixKey::V4(addr, _) => addr as usize,
            PrefixKey::V6(addr, _) => (addr as usize) ^ ((addr >> 64) as usize),
        };
        raw & (ABUSE_SHARDS - 1)
    }

    fn note_violation(&self, entry: &mut PrefixBucket, now: Instant) {
        if entry
            .last_violation
            .is_none_or(|last| now.duration_since(last) > self.decay)
        {
            entry.violations = 0;
        }
        entry.violations = entry.violations.saturating_add(1);
        entry.last_violation = Some(now);
        if entry.violations >= self.violation_threshold {
            entry.blocked_until = Some(now + self.block);
            entry.violations = 0;
        }
    }
}

#[derive(Debug)]
pub struct AccessControl {
    allow: Vec<IpNet>,
    qps: f64,
    burst: f64,
    buckets: Vec<Mutex<HashMap<IpAddr, Bucket>>>,
    abuse: Option<Arc<AbuseState>>,
}

const ACL_SHARDS: usize = 64;

impl AccessControl {
    #[allow(dead_code)]
    pub fn new(allow: &[String], qps: f64, burst: f64) -> Result<Self> {
        Self::new_with_abuse(allow, qps, burst, None)
    }

    fn new_with_abuse(
        allow: &[String],
        qps: f64,
        burst: f64,
        abuse: Option<Arc<AbuseState>>,
    ) -> Result<Self> {
        let mut nets = Vec::with_capacity(allow.len());
        for entry in allow {
            nets.push(
                parse_allow_entry(entry)
                    .with_context(|| format!("解析 acl.allow 失败: {entry}"))?,
            );
        }
        Ok(Self {
            allow: nets,
            qps,
            burst,
            buckets: (0..ACL_SHARDS)
                .map(|_| Mutex::new(HashMap::new()))
                .collect(),
            abuse,
        })
    }

    /// 结合 `acl.allow` 与 `acl.allow_file` 构建（不启用前缀动态封禁，兼容测试/旧调用）。
    #[allow(dead_code)]
    pub fn from_config(cfg: &AclConfig) -> Result<Self> {
        Self::from_config_with_abuse(cfg, &AbuseConfig::default())
    }

    /// 结合 `acl.allow`、`acl.allow_file` 与 `[abuse]` 构建；allow_file 修改后可重载。
    pub fn from_config_with_abuse(cfg: &AclConfig, abuse: &AbuseConfig) -> Result<Self> {
        let mut allow = cfg.allow.clone();
        if let Some(path) = &cfg.allow_file {
            let text = fs::read_to_string(path)
                .with_context(|| format!("读取 acl.allow_file 失败: {}", path.display()))?;
            let mut file_entries = 0usize;
            for raw_line in text.lines() {
                let line = raw_line.split('#').next().unwrap_or("").trim();
                if line.is_empty() {
                    continue;
                }
                for token in line.split(|c: char| c.is_whitespace() || c == ',') {
                    let token = token.trim();
                    if token.is_empty() {
                        continue;
                    }
                    // 提前校验并给出带文件名的错误
                    parse_allow_entry(token)
                        .with_context(|| format!("{} 中的网段不合法: {token}", path.display()))?;
                    allow.push(token.to_string());
                    file_entries += 1;
                }
            }
            if file_entries == 0 {
                bail!("acl.allow_file 中没有任何有效网段: {}", path.display());
            }
        }
        let abuse_state = if abuse.enabled {
            Some(Arc::new(AbuseState::new(abuse)?))
        } else {
            None
        };
        Self::new_with_abuse(
            &allow,
            cfg.rate_limit_qps,
            cfg.rate_limit_burst,
            abuse_state,
        )
    }

    pub fn allow_count(&self) -> usize {
        self.allow.len()
    }

    pub fn abuse_enabled(&self) -> bool {
        self.abuse.is_some()
    }

    pub fn allowed(&self, ip: IpAddr) -> bool {
        if self.allow.is_empty() {
            return true;
        }
        self.allow.iter().any(|net| net.contains(&ip))
    }

    fn per_ip_ok(&self, ip: IpAddr, qps: f64, burst: f64) -> bool {
        let now = Instant::now();
        let shard = match ip {
            IpAddr::V4(v4) => (u32::from(v4) as usize) & (ACL_SHARDS - 1),
            IpAddr::V6(v6) => (u128::from(v6) as usize) & (ACL_SHARDS - 1),
        };
        let mut map = match self.buckets[shard].lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if map.len() > 2_048 {
            map.retain(|_, b| now.duration_since(b.last).as_secs() < 120);
        }
        let bucket = map.entry(ip).or_insert(Bucket {
            tokens: burst,
            last: now,
        });
        let elapsed = now.duration_since(bucket.last).as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * qps).min(burst);
        bucket.last = now;
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    /// 速率阈值高到不可能触发、且未启用 abuse 前缀统计时，热路径可跳过锁+HashMap 令牌桶检查。
    pub fn rate_limit_effectively_unlimited(&self) -> bool {
        self.abuse.is_none() && self.qps >= 5_000_000.0 && self.burst >= 5_000_000.0
    }

    /// 每请求限速检查：前缀动态封禁/前缀令牌桶 + 单 IP 令牌桶。
    /// `rate_override` 来自匹配的客户端 View（qps, burst）。
    pub fn check_rate(&self, ip: IpAddr, rate_override: Option<(f64, f64)>) -> RateDecision {
        let (qps, burst) = rate_override.unwrap_or((self.qps, self.burst));
        if let Some(abuse) = &self.abuse
            && !abuse.exempt(ip)
        {
            let key = abuse.prefix_key(ip);
            let shard = AbuseState::shard_index(key);
            let now = Instant::now();
            let mut map = match abuse.shards[shard].lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            let entry = map.entry(key).or_insert_with(|| PrefixBucket {
                tokens: abuse.prefix_burst,
                last: now,
                window_start: now,
                requests: 0,
                misses: 0,
                bytes: 0,
                violations: 0,
                last_violation: None,
                blocked_until: None,
            });
            if let Some(until) = entry.blocked_until {
                if now < until {
                    return RateDecision::DynamicBlock;
                }
                entry.blocked_until = None;
            }
            let elapsed = now.duration_since(entry.last).as_secs_f64();
            entry.tokens = (entry.tokens + elapsed * abuse.prefix_qps).min(abuse.prefix_burst);
            entry.last = now;
            if entry.tokens < 1.0 {
                abuse.note_violation(entry, now);
                return RateDecision::Prefix;
            }
            entry.tokens -= 1.0;
        }
        if self.per_ip_ok(ip, qps, burst) {
            RateDecision::Allow
        } else {
            RateDecision::PerIp
        }
    }

    /// 兼容旧调用：不限 View 覆盖、返回 bool。
    #[allow(dead_code)]
    pub fn rate_ok(&self, ip: IpAddr) -> bool {
        self.check_rate(ip, None) == RateDecision::Allow
    }

    /// 请求完成后回填缓存未命中/响应字节，供动态封禁评估；仅在 abuse 开启时有开销。
    pub fn record_outcome(&self, ip: IpAddr, bytes: usize, cache_hit: bool) {
        let Some(abuse) = &self.abuse else {
            return;
        };
        if abuse.exempt(ip) {
            return;
        }
        let key = abuse.prefix_key(ip);
        let shard = AbuseState::shard_index(key);
        let now = Instant::now();
        let mut map = match abuse.shards[shard].lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let entry = map.entry(key).or_insert_with(|| PrefixBucket {
            tokens: abuse.prefix_burst,
            last: now,
            window_start: now,
            requests: 0,
            misses: 0,
            bytes: 0,
            violations: 0,
            last_violation: None,
            blocked_until: None,
        });
        if entry.blocked_until.is_some_and(|until| until <= now) {
            entry.blocked_until = None;
        }
        if now.duration_since(entry.window_start) >= abuse.window {
            entry.window_start = now;
            entry.requests = 0;
            entry.misses = 0;
            entry.bytes = 0;
        }
        entry.requests = entry.requests.saturating_add(1);
        if !cache_hit {
            entry.misses = entry.misses.saturating_add(1);
        }
        entry.bytes = entry.bytes.saturating_add(bytes as u64);
        if entry.requests >= abuse.min_requests {
            let miss_ratio = entry.misses as f64 / entry.requests as f64;
            let byte_rate = entry.bytes as f64 / abuse.window_secs;
            let miss_bad = abuse.miss_threshold > 0.0 && miss_ratio >= abuse.miss_threshold;
            let byte_bad = abuse.max_bytes_per_sec > 0.0 && byte_rate >= abuse.max_bytes_per_sec;
            if miss_bad || byte_bad {
                abuse.note_violation(entry, now);
                entry.window_start = now;
                entry.requests = 0;
                entry.misses = 0;
                entry.bytes = 0;
            }
        }
    }
}

pub(crate) fn parse_allow_entry(entry: &str) -> Result<IpNet> {
    let trimmed = entry.trim();
    if let Ok(net) = trimmed.parse::<IpNet>() {
        return Ok(net);
    }
    let ip: IpAddr = trimmed
        .parse()
        .with_context(|| format!("既不是 CIDR 也不是 IP: {trimmed}"))?;
    let prefix = match ip {
        IpAddr::V4(_) => 32,
        IpAddr::V6(_) => 128,
    };
    format!("{ip}/{prefix}")
        .parse::<IpNet>()
        .context("构造单 IP 网段失败")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist_and_rate_limit() {
        let acl = AccessControl::new(&["127.0.0.1/32".into()], 1.0, 2.0).unwrap();
        let lo: IpAddr = "127.0.0.1".parse().unwrap();
        let other: IpAddr = "192.0.2.1".parse().unwrap();
        assert!(acl.allowed(lo));
        assert!(!acl.allowed(other));
        assert!(acl.rate_ok(lo));
        assert!(acl.rate_ok(lo));
        assert!(!acl.rate_ok(lo));
    }

    #[test]
    fn abuse_prefix_limit_and_dynamic_block() {
        let abuse = AbuseConfig {
            enabled: true,
            prefix_qps: 1.0,
            prefix_burst: 1.0,
            min_requests: 2,
            cache_miss_threshold: 0.5,
            max_bytes_per_sec: 0.0,
            violation_threshold: 2,
            block_secs: 60,
            ..Default::default()
        };
        let acl_cfg = AclConfig {
            allow: vec![],
            allow_file: None,
            rate_limit_qps: 100.0,
            rate_limit_burst: 100.0,
        };
        let acl = AccessControl::from_config_with_abuse(&acl_cfg, &abuse).unwrap();
        let a = "203.0.113.1".parse::<IpAddr>().unwrap();
        let b = "203.0.113.2".parse::<IpAddr>().unwrap();
        let c = "198.51.100.1".parse::<IpAddr>().unwrap();
        let d = "192.0.2.10".parse::<IpAddr>().unwrap();
        assert_eq!(acl.check_rate(a, None), RateDecision::Allow);
        assert_eq!(acl.check_rate(b, None), RateDecision::Prefix);
        assert_eq!(acl.check_rate(c, None), RateDecision::Allow);
        // loopback 自动豁免
        assert_eq!(
            acl.check_rate("127.0.0.1".parse().unwrap(), None),
            RateDecision::Allow
        );

        // 同一 /24 连续未命中达到阈值后触发动态封禁；另一个 /24 不受影响。
        acl.record_outcome(a, 100, false);
        acl.record_outcome(b, 100, false);
        assert_eq!(acl.check_rate(a, None), RateDecision::DynamicBlock);
        assert_eq!(acl.check_rate(d, None), RateDecision::Allow);
    }

    #[test]
    fn allow_file_merges_with_inline_allow() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "nsgogogo-acl-test-{}-{nanos}.txt",
            std::process::id()
        ));
        std::fs::write(
            &path,
            "# home IP\n203.0.113.7\n198.51.100.0/24, 192.0.2.9 # comment\n",
        )
        .unwrap();
        let cfg = AclConfig {
            allow: vec!["127.0.0.1/32".into()],
            allow_file: Some(path.clone()),
            rate_limit_qps: 100.0,
            rate_limit_burst: 100.0,
        };
        let acl = AccessControl::from_config(&cfg).unwrap();
        assert!(acl.allowed("127.0.0.1".parse().unwrap()));
        assert!(acl.allowed("203.0.113.7".parse().unwrap()));
        assert!(acl.allowed("198.51.100.42".parse().unwrap()));
        assert!(!acl.allowed("198.51.101.1".parse().unwrap()));
        let _ = std::fs::remove_file(path);
    }
}
