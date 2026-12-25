//! `alloc-probe` 特性下的缓存内存/插入/查询微基准（默认不编译，不影响生产构建）。
//!
//! 运行：`cargo test --release --locked --features alloc-probe -- --ignored --nocapture --test-threads=1 cache_wire_probe`
//!
//! 流量分布参照 Cloudflare 2026-08 缓存文章：56% A、25% AAAA、19% TXT；
//! 每条 1–4 个记录；TXT 值长度 64–224 字节；一半响应带 EDNS（覆盖双模板场景）。

#![cfg(all(test, feature = "alloc-probe"))]

use std::net::{Ipv4Addr, Ipv6Addr};
use std::str::FromStr;
use std::time::Instant;

use hickory_server::proto::op::{Edns, Message, MessageType, OpCode, Query};
use hickory_server::proto::rr::rdata::{AAAA, TXT};
use hickory_server::proto::rr::{Name, RData, Record, RecordType};

use crate::alloc_probe;
use crate::cache::DnsCache;
use crate::ecs::EcsKey;

const ENTRIES: usize = 12_000;
const LOOKUP_ROUNDS: usize = 20;

fn synth_message(i: usize) -> (Message, bool) {
    let name = Name::from_str(&format!("n{i}.bench.example.")).unwrap();
    let kind = i % 100;
    let records = i % 4 + 1;
    let with_edns = i.is_multiple_of(2);
    let mut msg = Message::new((i & 0xffff) as u16, MessageType::Response, OpCode::Query);
    msg.metadata.recursion_desired = true;
    msg.metadata.recursion_available = true;
    let qtype = if kind < 56 {
        RecordType::A
    } else if kind < 81 {
        RecordType::AAAA
    } else {
        RecordType::TXT
    };
    msg.add_query(Query::query(name.clone(), qtype));
    for r in 0..records {
        let rdata = match qtype {
            RecordType::A => RData::A(Ipv4Addr::new(198, 51, 100, (i + r) as u8).into()),
            RecordType::AAAA => RData::AAAA(AAAA(Ipv6Addr::new(
                0x2001,
                0xdb8,
                0,
                0,
                0,
                0,
                (i & 0xffff) as u16,
                r as u16,
            ))),
            _ => {
                let len = 64 + ((i * 37 + r * 53) % 161);
                let payload = "x".repeat(len);
                RData::TXT(TXT::try_new(std::iter::once(payload.into_bytes())).unwrap())
            }
        };
        msg.add_answer(Record::from_rdata(name.clone(), 300, rdata));
    }
    if with_edns {
        msg.edns = Some(Edns::new());
    }
    (msg, with_edns)
}

#[test]
#[ignore = "需 --features alloc-probe 显式运行的内存探测基准"]
fn cache_wire_probe() {
    let mut prepared = Vec::with_capacity(ENTRIES);
    for i in 0..ENTRIES {
        let (msg, edns) = synth_message(i);
        let key = DnsCache::make_key(&msg, EcsKey::None).unwrap();
        prepared.push((key, msg, edns));
    }

    let cache = DnsCache::new((ENTRIES as u64) * 2, 1, 300, 60);
    // 预热 Moka 内部结构，避免把首次建表开销算入条目。
    let _ = cache.entry_count();
    alloc_probe::reset_peak();
    let before = alloc_probe::snapshot();
    let start_insert = Instant::now();
    for (key, msg, _) in &prepared {
        cache.insert(key, msg);
    }
    let insert_secs = start_insert.elapsed().as_secs_f64();
    let after_insert = alloc_probe::snapshot();
    let count = cache.entry_count();
    // 统计稳定后的保留内存（触发 pending 任务后）。
    let _ = cache.entry_count();
    let after = alloc_probe::snapshot();

    let mut checksum = 0usize;
    let warm = Instant::now();
    for (key, _, edns) in &prepared {
        if let Some(hit) = cache.fast_lookup_fresh(key, 0, *edns) {
            checksum = checksum.wrapping_add(hit.template.wire_len());
        }
    }
    let warm_ns = warm.elapsed().as_nanos() as f64 / ENTRIES as f64;
    let start_lookup = Instant::now();
    for _ in 0..LOOKUP_ROUNDS {
        for (key, _, edns) in &prepared {
            if let Some(hit) = cache.fast_lookup_fresh(key, 0, *edns) {
                checksum = checksum.wrapping_add(hit.template.wire_len());
            }
        }
    }
    let lookup_ns =
        start_lookup.elapsed().as_nanos() as f64 / (ENTRIES as f64 * LOOKUP_ROUNDS as f64);

    // 再模拟所有 EDNS 缓存条目首次被无 EDNS 客户端命中：派生模板只构建一次。
    for (key, _, _) in &prepared {
        if let Some(hit) = cache.fast_lookup_fresh(key, 0, false) {
            checksum = checksum.wrapping_add(hit.template.wire_len());
        }
    }
    let _ = cache.entry_count();
    let after_plain = alloc_probe::snapshot();

    let retained = after.current_bytes.saturating_sub(before.current_bytes);
    let retained_full = after_plain
        .current_bytes
        .saturating_sub(before.current_bytes);
    let insert_alloc_calls = (after_insert.alloc_calls + after_insert.realloc_calls)
        .saturating_sub(before.alloc_calls + before.realloc_calls);
    let total_alloc_calls = (after.alloc_calls + after.realloc_calls)
        .saturating_sub(before.alloc_calls + before.realloc_calls);

    println!(
        "CACHE_PROBE {{\"entries\":{},\"retained_bytes\":{},\"bytes_per_entry\":{:.1},\"bytes_per_entry_after_plain\":{:.1},\"insert_alloc_calls\":{},\"insert_allocs_per_entry\":{:.2},\"retained_allocs_per_entry\":{:.2},\"insert_entries_per_sec\":{:.0},\"lookup_warm_ns\":{:.1},\"lookup_ns\":{:.1},\"peak_delta\":{},\"checksum\":{}}}",
        count,
        retained,
        retained as f64 / count.max(1) as f64,
        retained_full as f64 / count.max(1) as f64,
        insert_alloc_calls,
        insert_alloc_calls as f64 / count.max(1) as f64,
        total_alloc_calls as f64 / count.max(1) as f64,
        count as f64 / insert_secs.max(f64::EPSILON),
        warm_ns,
        lookup_ns,
        after.peak_bytes.saturating_sub(before.current_bytes),
        checksum
    );
    assert_eq!(count as usize, ENTRIES);
    assert!(retained > 0);
    assert!(checksum > 0);
}
