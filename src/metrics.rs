use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::Serialize;

/// 细粒度固定桶延迟直方图（毫秒），用于不引入额外依赖地估算 P50/P95/P99。
///
/// 旧版在 50/100/200/500ms 处只有稀疏桶，分位数直接返回桶上界，导致 50–100ms 的样本
/// 全部显示 P50=100ms（甚至大于平均值）。现在 1–100ms 用 1ms 桶，100ms 以上逐步放宽，
/// 保留低延迟缓存路径的亚毫秒桶，避免分位数看起来像“50 的整数倍”。
pub const LATENCY_BUCKET_COUNT: usize = 279;
pub static LATENCY_BUCKETS_MS: LazyLock<Vec<f64>> = LazyLock::new(|| {
    let mut buckets = Vec::with_capacity(LATENCY_BUCKET_COUNT);
    buckets.extend_from_slice(&[0.01, 0.02, 0.05, 0.1, 0.2, 0.3, 0.5, 0.75, 1.0]);
    buckets.extend((2..=100).map(|v| v as f64));
    buckets.extend((105..=500).step_by(5).map(|v| v as f64));
    buckets.extend((525..=2000).step_by(25).map(|v| v as f64));
    buckets.extend((2100..=5000).step_by(100).map(|v| v as f64));
    buckets.push(10_000.0);
    debug_assert_eq!(buckets.len(), LATENCY_BUCKET_COUNT);
    buckets
});

#[derive(Debug)]
pub struct LatencyHistogram {
    counts: [AtomicU64; LATENCY_BUCKET_COUNT],
    total: AtomicU64,
    sum_us: AtomicU64,
}

impl Default for LatencyHistogram {
    fn default() -> Self {
        Self {
            counts: std::array::from_fn(|_| AtomicU64::new(0)),
            total: AtomicU64::new(0),
            sum_us: AtomicU64::new(0),
        }
    }
}

impl LatencyHistogram {
    pub fn observe(&self, duration: Duration) {
        let us = duration.as_micros().min(u128::from(u64::MAX)) as u64;
        self.total.fetch_add(1, Ordering::Relaxed);
        self.sum_us.fetch_add(us, Ordering::Relaxed);
        let ms = duration.as_secs_f64() * 1000.0;
        let index = LATENCY_BUCKETS_MS
            .iter()
            .position(|bound| ms <= *bound)
            .unwrap_or(LATENCY_BUCKET_COUNT);
        if index < self.counts.len() {
            self.counts[index].fetch_add(1, Ordering::Relaxed);
        }
    }

    #[cfg(test)]
    pub fn observe_ms(&self, ms: f64) {
        self.observe(Duration::from_secs_f64((ms.max(0.0)) / 1000.0));
    }

    fn quantile_ms(&self, total: u64, q: f64, avg_ms: f64) -> f64 {
        if total == 0 {
            return 0.0;
        }
        let target = ((total as f64) * q).ceil() as u64;
        let target = target.clamp(1, total);
        let mut cumulative = 0u64;
        for (idx, count) in self.counts.iter().enumerate() {
            cumulative = cumulative.saturating_add(count.load(Ordering::Relaxed));
            if cumulative >= target {
                return LATENCY_BUCKETS_MS[idx];
            }
        }
        avg_ms
    }

    pub fn snapshot(&self) -> LatencySnapshot {
        let total = self.total.load(Ordering::Relaxed);
        let sum_us = self.sum_us.load(Ordering::Relaxed);
        let avg_ms = if total > 0 {
            (sum_us as f64 / total as f64) / 1000.0
        } else {
            0.0
        };
        LatencySnapshot {
            count: total,
            p50_ms: self.quantile_ms(total, 0.50, avg_ms),
            p95_ms: self.quantile_ms(total, 0.95, avg_ms),
            p99_ms: self.quantile_ms(total, 0.99, avg_ms),
            avg_ms,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct LatencySnapshot {
    pub count: u64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub avg_ms: f64,
}

#[derive(Debug, Default)]
pub struct Metrics {
    pub queries_total: AtomicU64,
    pub cache_hits: AtomicU64,
    pub cache_misses: AtomicU64,
    pub cache_stale_hits: AtomicU64,
    pub upstream_failures: AtomicU64,
    pub refused: AtomicU64,
    pub acl_refused: AtomicU64,
    pub rate_limited: AtomicU64,
    pub prefix_limited: AtomicU64,
    pub dynamically_blocked: AtomicU64,
    pub peer_refused: AtomicU64,
    pub servfail: AtomicU64,
    pub singleflight_coalesced: AtomicU64,
    pub prefetch_total: AtomicU64,
    pub prefetch_completed: AtomicU64,
    pub prefetch_failed: AtomicU64,
    pub prefetch_ttl_extended: AtomicU64,
    pub prefetch_no_gain: AtomicU64,
    pub stale_fallback_hits: AtomicU64,
    pub stale_verify_revalidated: AtomicU64,
    pub stale_verify_timeouts: AtomicU64,
    pub ede_generated: AtomicU64,
    pub servfail_cache_hits: AtomicU64,
    pub local_hosts_hits: AtomicU64,
    pub request_latency: LatencyHistogram,
    pub cache_hit_latency: LatencyHistogram,
    pub cache_miss_latency: LatencyHistogram,
    pub local_hosts_latency: LatencyHistogram,
}

impl Metrics {
    pub fn inc_queries(&self) {
        self.queries_total.fetch_add(1, Ordering::Relaxed);
    }
    pub fn inc_cache_hits(&self) {
        self.cache_hits.fetch_add(1, Ordering::Relaxed);
    }
    pub fn inc_cache_misses(&self) {
        self.cache_misses.fetch_add(1, Ordering::Relaxed);
    }
    pub fn inc_cache_stale_hits(&self) {
        self.cache_stale_hits.fetch_add(1, Ordering::Relaxed);
    }
    pub fn inc_upstream_failures(&self) {
        self.upstream_failures.fetch_add(1, Ordering::Relaxed);
    }
    pub fn inc_acl_refused(&self) {
        self.refused.fetch_add(1, Ordering::Relaxed);
        self.acl_refused.fetch_add(1, Ordering::Relaxed);
    }
    pub fn inc_rate_limited(&self) {
        self.refused.fetch_add(1, Ordering::Relaxed);
        self.rate_limited.fetch_add(1, Ordering::Relaxed);
    }
    pub fn inc_prefix_limited(&self) {
        self.refused.fetch_add(1, Ordering::Relaxed);
        self.prefix_limited.fetch_add(1, Ordering::Relaxed);
    }
    pub fn inc_dynamically_blocked(&self) {
        self.refused.fetch_add(1, Ordering::Relaxed);
        self.dynamically_blocked.fetch_add(1, Ordering::Relaxed);
    }
    pub fn inc_peer_refused(&self) {
        self.refused.fetch_add(1, Ordering::Relaxed);
        self.peer_refused.fetch_add(1, Ordering::Relaxed);
    }
    pub fn inc_servfail(&self) {
        self.servfail.fetch_add(1, Ordering::Relaxed);
    }
    pub fn inc_singleflight_coalesced(&self) {
        self.singleflight_coalesced.fetch_add(1, Ordering::Relaxed);
    }
    pub fn inc_prefetch(&self) {
        self.prefetch_total.fetch_add(1, Ordering::Relaxed);
    }
    pub fn inc_prefetch_completed(&self) {
        self.prefetch_completed.fetch_add(1, Ordering::Relaxed);
    }
    pub fn inc_prefetch_failed(&self) {
        self.prefetch_failed.fetch_add(1, Ordering::Relaxed);
    }
    pub fn inc_prefetch_ttl_extended(&self) {
        self.prefetch_ttl_extended.fetch_add(1, Ordering::Relaxed);
    }
    pub fn inc_prefetch_no_gain(&self) {
        self.prefetch_no_gain.fetch_add(1, Ordering::Relaxed);
    }
    pub fn inc_stale_fallback_hits(&self) {
        self.stale_fallback_hits.fetch_add(1, Ordering::Relaxed);
    }
    pub fn inc_stale_verify_revalidated(&self) {
        self.stale_verify_revalidated
            .fetch_add(1, Ordering::Relaxed);
    }
    pub fn inc_stale_verify_timeouts(&self) {
        self.stale_verify_timeouts.fetch_add(1, Ordering::Relaxed);
    }
    pub fn inc_ede_generated(&self) {
        self.ede_generated.fetch_add(1, Ordering::Relaxed);
    }
    pub fn inc_servfail_cache_hits(&self) {
        self.servfail_cache_hits.fetch_add(1, Ordering::Relaxed);
    }
    pub fn observe_request_latency(&self, duration: Duration) {
        self.request_latency.observe(duration);
    }
    pub fn observe_cache_hit_latency(&self, duration: Duration) {
        self.cache_hit_latency.observe(duration);
    }
    pub fn observe_cache_miss_latency(&self, duration: Duration) {
        self.cache_miss_latency.observe(duration);
    }
    pub fn inc_local_hosts_hits(&self) {
        self.local_hosts_hits.fetch_add(1, Ordering::Relaxed);
    }
    pub fn observe_local_hosts_latency(&self, duration: Duration) {
        self.local_hosts_latency.observe(duration);
    }

    pub fn snapshot(&self) -> MetricsSnapshot {
        MetricsSnapshot {
            queries_total: self.queries_total.load(Ordering::Relaxed),
            cache_hits: self.cache_hits.load(Ordering::Relaxed),
            cache_misses: self.cache_misses.load(Ordering::Relaxed),
            cache_stale_hits: self.cache_stale_hits.load(Ordering::Relaxed),
            upstream_failures: self.upstream_failures.load(Ordering::Relaxed),
            refused: self.refused.load(Ordering::Relaxed),
            acl_refused: self.acl_refused.load(Ordering::Relaxed),
            rate_limited: self.rate_limited.load(Ordering::Relaxed),
            prefix_limited: self.prefix_limited.load(Ordering::Relaxed),
            dynamically_blocked: self.dynamically_blocked.load(Ordering::Relaxed),
            peer_refused: self.peer_refused.load(Ordering::Relaxed),
            servfail: self.servfail.load(Ordering::Relaxed),
            singleflight_coalesced: self.singleflight_coalesced.load(Ordering::Relaxed),
            prefetch_total: self.prefetch_total.load(Ordering::Relaxed),
            prefetch_completed: self.prefetch_completed.load(Ordering::Relaxed),
            prefetch_failed: self.prefetch_failed.load(Ordering::Relaxed),
            prefetch_ttl_extended: self.prefetch_ttl_extended.load(Ordering::Relaxed),
            prefetch_no_gain: self.prefetch_no_gain.load(Ordering::Relaxed),
            stale_fallback_hits: self.stale_fallback_hits.load(Ordering::Relaxed),
            stale_verify_revalidated: self.stale_verify_revalidated.load(Ordering::Relaxed),
            stale_verify_timeouts: self.stale_verify_timeouts.load(Ordering::Relaxed),
            ede_generated: self.ede_generated.load(Ordering::Relaxed),
            servfail_cache_hits: self.servfail_cache_hits.load(Ordering::Relaxed),
            local_hosts_hits: self.local_hosts_hits.load(Ordering::Relaxed),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct MetricsSnapshot {
    pub queries_total: u64,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub cache_stale_hits: u64,
    pub upstream_failures: u64,
    pub refused: u64,
    pub acl_refused: u64,
    pub rate_limited: u64,
    pub prefix_limited: u64,
    pub dynamically_blocked: u64,
    pub peer_refused: u64,
    pub servfail: u64,
    pub singleflight_coalesced: u64,
    pub prefetch_total: u64,
    pub prefetch_completed: u64,
    pub prefetch_failed: u64,
    pub prefetch_ttl_extended: u64,
    pub prefetch_no_gain: u64,
    pub stale_fallback_hits: u64,
    pub stale_verify_revalidated: u64,
    pub stale_verify_timeouts: u64,
    pub ede_generated: u64,
    pub servfail_cache_hits: u64,
    pub local_hosts_hits: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histogram_reports_buckets() {
        let h = LatencyHistogram::default();
        h.observe_ms(0.005);
        h.observe_ms(0.015);
        h.observe_ms(0.12);
        h.observe_ms(0.5);
        h.observe_ms(3.0);
        h.observe_ms(30.0);
        let s = h.snapshot();
        assert_eq!(s.count, 6);
        // 排序后 0.005,0.015,0.12,0.5,3,30；P50 是第 3 个样本（0.12ms），P95 是第 6 个（30ms）。
        assert!(s.p50_ms > 0.1 && s.p50_ms <= 0.25);
        assert!(s.p95_ms >= 30.0 && s.p95_ms < 35.0);
        assert!(s.avg_ms > 0.0);
    }

    #[test]
    fn histogram_has_fine_resolution_in_typical_upstream_range() {
        // 回归：两个 ~68ms 样本曾因稀疏桶（50/100ms）被报成 P50/P95/P99=100ms，且大于平均值。
        let h = LatencyHistogram::default();
        h.observe_ms(67.2);
        h.observe_ms(70.4);
        let s = h.snapshot();
        assert_eq!(s.count, 2);
        assert!((67.0..=71.0).contains(&s.p50_ms), "p50={}", s.p50_ms);
        assert!((67.0..=71.0).contains(&s.p95_ms), "p95={}", s.p95_ms);
        assert!((67.0..=71.0).contains(&s.p99_ms), "p99={}", s.p99_ms);
        assert!(s.p50_ms <= s.avg_ms + 1.5);
        assert!(s.p50_ms < 100.0);
        // 50ms 整数倍不再是唯一输出；60.3ms 在 1ms 桶内给出 61ms。
        let h2 = LatencyHistogram::default();
        h2.observe_ms(60.3);
        let s2 = h2.snapshot();
        assert!(s2.p50_ms > 60.0 && s2.p50_ms <= 61.0, "p50={}", s2.p50_ms);
    }

    #[test]
    fn refused_breakdown_counters_are_consistent() {
        let metrics = Metrics::default();
        metrics.inc_acl_refused();
        metrics.inc_rate_limited();
        metrics.inc_rate_limited();
        metrics.inc_prefix_limited();
        metrics.inc_dynamically_blocked();
        metrics.inc_peer_refused();
        let snap = metrics.snapshot();
        assert_eq!(snap.refused, 6);
        assert_eq!(snap.acl_refused, 1);
        assert_eq!(snap.rate_limited, 2);
        assert_eq!(snap.prefix_limited, 1);
        assert_eq!(snap.dynamically_blocked, 1);
        assert_eq!(snap.peer_refused, 1);
    }
}
