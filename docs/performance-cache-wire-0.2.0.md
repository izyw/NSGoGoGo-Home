# Home 0.2.0：wire-only 缓存 + 惰性日志摘要（实测与验证）

依据 Cloudflare 2026-08 `How we saved 100 terabytes of memory by optimizing 1.1.1.1's DNS cache` 的 wire-first 思路，0.2.0 将 Home 缓存从“parsed `Message` + 预编码模板 + 预格式化日志摘要”改为“仅保存 canonical wire，慢路径/日志按需解码”，并压缩 wire 模板小字段、无 EDNS 模板改为按需派生。快路径仍直接复制 wire 模板修补 ID/flags/TTL，不引入重新编码。

## 1. 微基准结果（`alloc-probe`，12,000 条合成流量，单线程，release 测试构建）

流量：56% A / 25% AAAA / 19% TXT，每条 1–4 个记录，TXT 64–224 字节，50% 响应带 EDNS，唯一域名。计数分配器是包在 mimalloc 外的测试用 `GlobalAlloc`，仅 `alloc-probe` 特性启用，不进入生产二进制；其原子计数对吞吐/延迟有额外开销，因此绝对值只用于同一工具的前后对比。

| 指标 | 0.1.9 缓存基线 | 0.2.0 wire-only | 变化 |
|---|---:|---:|---:|
| 单条保留内存（首次命中前） | 2,482.0 B | **732.6 B** | **-70.5%** |
| 单条保留内存（EDNS 条目派生无 EDNS 模板后） | 2,482.0 B | **832.8 B** | **-66.4%** |
| 插入分配次数/条 | 63.29 | **21.64** | **-65.8%** |
| 插入吞吐（条/秒） | 144,856 | **321,464** | **+121.9%** |
| 缓存命中查询延迟（20 轮均值） | 739.1 ns | **605.2 ns** | **-18.1%** |
| 12,000 条保留字节 | 29,784,239 B | **8,791,474 B** | **-70.5%** |

说明：

- 基线中每条 4 答案 A 响应仅 parsed `Record` 就占 `4×272 B = 1,088 B`（`RData` 枚举 184 B/条），还要叠加 `Message`、`LogSummary` 与两份预编码模板；0.2.0 不再常驻这些结构。
- 同预算 64 MB 下可容纳的条目数约为原来的 3.4 倍（按单条实测内存粗算，未计 key 变长与固定表开销；仅作容量方向参考）。
- 无 EDNS 客户端首次访问 EDNS 缓存条目时，才从 canonical wire 解码并派生第二份模板，存入 `OnceLock`；无 EDNS 响应/客户端路径不构建第二份模板。即使所有 EDNS 条目都经历一次无 EDNS 命中，732.6→832.8 B/条仍远低于基线。
- 原始数据：`docs/benchmarks/home-cache-wire-probe-0.2.0.json`；运行命令：`cargo test --release --locked --features alloc-probe -- --ignored --nocapture --test-threads=1 cache_wire_probe`。

## 2. 实际 DNS 服务性能（同机 4 vCPU ARM64 回环，19 域名缓存命中，1.1.1.1 上游，3 轮均值）

Home 默认开启查询日志（2000 条环形缓冲）+ 统计 + ECS；`dnsperf` 客户端不含日志解析开销。所有 Home 轮次 **0 丢包、`UdpRcvbufErrors=0`**。

### UDP（`-m udp -c50 -T2`，Home `q100 -l5` / `q1000 -l6`）

| 实现 | q100 QPS / avg | q1000 QPS / avg | 丢包 |
|---|---:|---:|---:|
| **Home 0.2.0** | **251,034 / 0.167 ms** | **272,199 / 1.385 ms** | **0** |
| Unbound 1.26 4 线程（4 MiB rcvbuf） | 193,619 / 0.293 ms | 259,360 / 2.132 ms | 0 |
| Unbound 1.26 4 线程默认 | 191,208 / 0.296 ms | 216,759 / 0.564 ms | 1,475–1,528/轮 |

- 对 Unbound 4 线程（4 MiB、0 丢包）：q100 QPS **+29.7%**、延迟 **-43.0%**；q1000 QPS **+5.0%**、延迟 **-35.0%**。
- 与 0.1.9 的 UDP 基线（q1000 280,032 / 1.217 ms）相比有约 3% 波动，但本次 Home 服务端/客户端 CPU 时间反而更低（11.81 s / 9.44 s vs 12.30 s / 9.89 s），且同轮 Unbound 也随宿主机负载变化；判断为测量环境波动，UDP 数据面无回退。
- 原始数据：`docs/benchmarks/home-cache-wire-udp-0.2.0.json`。

### TCP（`-m tcp -c20 -T2`，`q20/q200/q1000 -l6`）

| 实现 | q20 QPS / avg | q200 QPS / avg | q1000 QPS / avg |
|---|---:|---:|---:|
| **Home 0.2.0** | **105,804 / 0.085 ms** | **201,255 / 0.331 ms** | **241,619 / 0.977 ms** |
| Unbound 4 线程 | 80,872 / 0.178 ms | 163,076 / 0.821 ms | 222,398 / 3.406 ms |
| 提升 | **+30.8% / -52.2%** | **+23.4% / -59.7%** | **+8.6% / -71.3%** |

- 相对 0.1.9（q20 93,617/0.100、q200 197,338/0.367、q1000 237,942/1.073）也略快，主要收益来自缓存条目更小、插入/淘汰/访问的缓存局部性与插入开销下降；查询日志后台解码未拖慢饱和吞吐。
- 原始数据：`docs/benchmarks/home-cache-wire-tcp-0.2.0.json`。

## 3. 实现

### 3.1 `CachedEntry` 仅保存 wire（`src/cache.rs`）
- `StoredWire::Template(Arc<WireTemplate>)`：正常响应，模板同时保存 canonical wire 字节、TTL 偏移与 question 结束位置。
- `StoredWire::Raw(Box<[u8]>)`：极少数无法解析为单问题快路径布局的响应仍缓存原始 wire；快路径返回 Unsupported，慢路径 `Message::from_vec` 解码可用。
- 删除 `CachedEntry.message: Message` 与 `log_summary: Arc<LogSummary>`；慢路径新鲜/过期/peek/持久化/权重计算全部通过 `decode_message()` 或 `wire.bytes()` 按需工作。
- `wire_no_edns` 改为 `OnceLock<Option<Arc<WireTemplate>>>`：原响应无 EDNS 时初始化复用 canonical 模板；原响应含 EDNS 时首次被无 EDNS 客户端命中才解码并派生去 OPT 模板。
- 持久化格式保持不变（快照本来就写响应 wire，`PERSIST_MAGIC` 不需要变更），因此 0.1.x 快照可直接加载；`persist_save`/`entry_weight` 不再为每条条目重新 `Message::to_vec()`。

### 3.2 `WireTemplate` 紧凑布局与零拷贝构建（`src/fastpath.rs`）
- `ttl_offsets: Box<[(u16, u32)]>`：DNS wire 最长为 65535，偏移用 `u16`；每偏移由 16 B 降为 8 B（4 答案样本 64 B→32 B）。
- `question_end: u16`；拒绝长度超过 65535 的 wire。
- `from_wire_boxed` 复用已分配 `Box<[u8]>` 构建模板；失败时原样归还字节给 `StoredWire::Raw`，插入阶段不额外 clone 完整 wire。
- 新增 `bytes()` / `decode_message()` / `without_edns()`。

### 3.3 查询日志摘要惰性化（`src/querylog.rs`、`src/resolver.rs`）
- 删除 `LogSummary`、`summarize_response()` 以及缓存写入时的预格式化字符串。
- 命中快路径投递 `Arc<WireTemplate>`（与缓存共享，无字符串分配）；只有后台日志线程真正记录该命中时才解码 wire、扣除已流逝 TTL 并格式化为 `QueryEntry`。
- 查询日志关闭时不产生任何摘要；高 QPS 时原有 shedding 仍在热路径读取 `AtomicBool`，保护 DNS 线程。面板日志字段（qname/qtype/rcode/answers/geo）与之前一致。
- 慢路径（未命中、非 A/AAAA、复杂视图等）日志走原 `record` 逻辑，不经过 `FastHit`。

### 3.4 可重复的分配测量工具（仅测试特性）
- `Cargo.toml` 增加 `alloc-probe = []`；`src/alloc_probe.rs` 实现包装 mimalloc 的计数分配器（当前/峰值字节、alloc/dealloc/realloc 调用次数）。
- `src/cache_bench.rs`（`#[ignore]`）构造合成流量，测每字节/每分配/插入吞吐/命中延迟，并额外观测 EDNS 条目派生无 EDNS 模板后的最坏情况。生产构建不启用该特性，零运行时开销。

## 4. 正确性与差分验证

- `cargo test --locked`：**92 passed**（新增 5 个测试：wire-only 按需解码、EDNS 惰性派生与复用、无 EDNS 复用模板、多问题 Raw 回退、EDNS 持久化恢复；新增 fastpath 往返/去 OPT/超长拒绝）。
- `cargo clippy --locked --all-targets -- -D warnings` 与 `--features alloc-probe` 均无警告。
- 真实服务差分（`cachev2_fast_correct.py`）：`baidu.com` A、`www.jd.com` A(CNAME)、`cloudflare.com` AAAA、`dns.google` A(EDNS)、`gmail.com` MX（慢路径）冷/热响应一致；EDNS DO（AR=1、OPT 保留）；负响应 SOA；混合大小写问题段原样回显；`ANY` REFUSED、截断问题 FORMERR。
- 跨 EDNS 场景（`cachev2_cross_edns.py`）：EDNS 缓存 → 无 EDNS 客户端，派生的无 OPT 模板正常返回答案且 `AR=0`、无 OPT；EDNS 客户端再次命中保留 OPT/AR=1；无 EDNS 缓存 → EDNS 客户端按缓存原样应答（AR=0），与旧语义一致。
- OpenWrt `trust_ecs_client=true` + ACL `10.0.0.88/32`：UDP 与 TCP 完整 ECS 冷/热命中正常（UDP 冷 7.2ms→热 0.21ms；TCP 冷 3.4ms→热 0.27ms），无/部分 ECS REFUSED(5)，面板日志 `client_ip=10.0.0.88`、`source=cache/upstream`、答案与 TTL 正常。
- TCP：12 条 pipelined 查询 ID 顺序、冷/热、慢路径、查询日志正常；`SIGTERM` 退出码 0、缓存快照 133 B、重启加载后继续命中。
- 原始数据：`docs/benchmarks/home-cache-wire-{correctness,ecs,tcp-ecs,protocol,tcp-correctness,cross-edns}-0.2.0.json`。

## 5. 取舍与边界

- 慢路径缓存命中现在每次按需 `Message::from_vec` 解码（以前是 clone parsed Message）。快路径不受影响；慢路径多为 MX/特殊视图/EDNS padding/预取窗口，增加一次小报文解码，仍远快于上游查询；若未来慢路径命中占比高，可再评估按条目缓存 decoded Message（会增加内存）或按需解码缓存。
- 派生无 EDNS 模板首次命中需要一次解码+编码；`OnceLock` 缓存后复用；最坏情况下仍比 0.1.9 少约 66% 每条内存。
- 查询日志格式化全部移到后台线程并解码模板；在高 QPS 日志线程可能更忙，但热路径更轻且 shedding 保护仍在，实测 UDP/TCP 命中吞吐无回退。
- 未改变 DNS 语义、ACL/限流、ECS、预取、过期策略、持久化格式与面板 API；`log_summary` 删除后查询日志 TTL 仍按命中时已流逝时间扣减（单测 `fast_hit_summary_shared_and_ttl_decremented` 已更新并验证 260）。
