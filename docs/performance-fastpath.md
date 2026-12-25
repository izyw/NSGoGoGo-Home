> 后续 0.1.8 已将 UDP 数据面进一步改为共享阻塞 socket + OS 线程 + recvmmsg/sendmmsg（命中 280k QPS / avg 1.217ms，q1000），并发现 Unbound 默认饱和低延迟来自接收缓冲丢包；见 `docs/performance-udp-blocking-batch.md`。本文件保留 0.1.7 阶段数据。

# Home 0.1.7 UDP 缓存命中快路径（P0–P3）实现与复测

## 目标与结果速览

在 4 vCPU ARM64 容器同机、19 个 TTL≥120s 域名、统一 Cloudflare 1.1.1.1 上游、缓存预热命中条件下：

| 版本 / 配置 | UDP QPS | UDP avg | TCP QPS | TCP avg | 备注 |
|---|---:|---:|---:|---:|---|
| Home 0.1.6 默认（日志+统计+ECS） | 140,188 | 6.448 ms | 138,807 | 1.278 ms | 修复前 |
| Home 0.1.6 仅关查询日志 | 165,825 | — | 169,300 | — | A/B 归因 |
| **Home 0.1.7 默认（日志+统计+ECS）** | **218,420** | 4.021 ms | **158,685** | 1.031 ms | 0 lost / 100% NOERROR |
| Home 0.1.7 精简（关日志/ECS/prewarm） | 216,197 | 3.970 ms | **173,453** | 0.933 ms | 0 lost / 100% NOERROR |
| Unbound 1 线程 | 174,641 | 0.901 ms | 73,261 | 1.376 ms | 无日志/UI；UDP lost 1665 |
| Unbound 4 线程 | 213,763 | 0.503 ms | 169,746 | 0.810 ms | 无日志/UI；UDP lost 1652 |
| dnsmasq 2.91 单线程 | 106,556 | 1.513 ms | 41,245 | 0.236 ms | 无日志；UDP lost 1666 |

- Home 默认 UDP 从 **140.2k → 218.4k（+55.8%）**，已高于 Unbound 4 线程（**+2.2%**）、Unbound 1 线程（+25.1%）；
- Home 默认 TCP 从 138.8k → **158.7k（+14.3%）**；精简版 TCP **173.5k**，略高于 Unbound 4 线程（169.7k）；
- Unbound 单客户端/平均延迟仍优于 Home（高并发饱和队列下 Home avg 4.0ms vs Unbound4 0.5ms；单客户端低负载低延迟路径未变）。

## 改动分解

### P0 查询日志零整包 clone
- `src/querylog.rs`：`LogEvent::Query` 不再携带 `Message`，改为紧凑 `(rcode, Vec<CompactAnswer{Name, RecordType, ttl, RData}>)`；字符串格式化仍在 `nsgg-qlog` 后台线程完成，慢路径不再 `response.clone()`。
- 快路径命中日志改用缓存条目预构建的 `LogSummary`（`Arc<[QueryAnswer]>` + 预格式化字段），`record_fast_hit` 只投递 `Arc`，热路径零字符串/记录 clone。
- **过载 shedding（P3 配套）**：后台线程检测到持续积压（一次批量 ≥64 条）或队列满后，置 `AtomicBool` 并丢弃积压/短时丢弃新日志 200ms，再恢复；热路径只做一次 `AtomicBool::load`，避免日志格式化线程在 10 万+ QPS 下抢占 DNS CPU。家庭正常流量（远低于数万 QPS）不会触发，实测查询日志内容/客户端 IP/answer/TTL 正常（`docs/benchmarks/home-fastpath-ecs-log-0.1.7.json`）。

### P1 wire-format 响应缓存
- `src/fastpath.rs`：`WireTemplate` 由缓存中的 `None/with-EDNS` 两个响应模板组成：完整 DNS wire 字节 + 全部普通记录的 TTL 字段偏移表 + question 结尾偏移；`Message::to_vec()` 生成，解析校验严格（失败则不用）。
- `src/cache.rs`：`CachedEntry` 写入时预构建 `wire_no_edns`、`wire_with_edns`、`LogSummary`；`fast_lookup_fresh` 按精确 ECS key → 超网 scope 查新鲜条目，**不 clone `Message`、不遍历记录扣 TTL**。
- 命中时只复制 wire 模板，修补 2 字节 ID、header flags（QR/opcode/RD/RA/CD/rcode，保留 AA/TC/AD）、客户端原始 question 字节（保持客户端大小写）、按 elapsed 扣减各 TTL 后直接发送。
- 不支持/异常情形全部回退原路径：qd≠1、qtype 非 A/AAAA、AN/NS 非空、AR>1 或非 OPT、模板构建失败、需要 EDNS padding（带 EDNS 且 padding_block≥2）、需要预取刷新、Views/本地 hosts/隧道启用、ECS 开启但分组并非全部使用 ECS。

### P2 UDP 快路径（去掉每包 Tokio task 与完整 decode/encode）
- `vendor/hickory-server/src/server/request_handler.rs`：`RequestHandler` 增加同步默认方法 `fast_udp_response(&self, raw, src) -> Option<Vec<u8>>`；
- `vendor/hickory-server/src/server/mod.rs::handle_udp`：每收一包先同步调用快路径；返回 `Some(reply)` 时通过 `UdpStream::send_raw` 直接 `send_to`（`vendor/hickory-net/src/udp/udp_stream.rs` 新增），**跳过 Tokio spawn、`MessageRequest` 解码、Handler 重建 `Message` 与 hickory 编码**；返回 None 才走原异步路径。
- 快路径仍执行：ACL 白名单、每 IP 限速（`rate_limit_effectively_unlimited()` 仅在阈值 ≥5,000,000 且无 abuse 时跳过令牌桶锁；否则正常检查）、指标计数、查询日志、trust_ecs_client 完整 `/32`/`/128` ECS 还原客户端 IP。
- 解析器 `parse_fast_query` 在栈上完成名字小写与 label 边界（`[u8;256]` + `[(usize,usize);128]`），零堆分配解析 qname；`ParsedFastQuery.name` 直接移入 `CacheKey`，不再 clone。

### P3 缓存/元数据热路径优化汇总
- 缓存命中快查不构造 `Message`、不 clone 记录、不做 `subtract_ttl` 遍历；`WireTemplate`/`LogSummary` 均 `Arc` 共享；
- `record_entry_hit` 统一命中计数逻辑（默认 `prefetch_window_secs=0` 不取系统时间、无 CAS）；
- 速率限制有效无限时跳过令牌桶锁/Map；`now_ms()` 从热路径移入日志入队后（shedding 时甚至不取时间）；
- 预取/过期/负缓存/ECS scope 共享/持久化快照逻辑不变（持久化加载时同样重建 wire 模板与日志摘要）。

## 协议正确性验证（0.1.7 候选）

- `cargo test --locked` **86 passed**（新增 fastpath 模板/TTL/EDNS ECS 解析与拒绝测试、cache wire fast hit 测试、querylog fast-hit 摘要测试）；`cargo clippy --locked --all-targets -- -D warnings` 无警告。
- 真实进程对照（冷查询慢路径 vs 热查询快路径，忽略 TTL 差异后语义一致）：`baidu.com A`（4 答案）、`www.jd.com A`（CNAME+A）、`cloudflare.com AAAA`、`dns.google A`（EDNS）、`gmail.com MX`（回退慢路径）、负响应（SOA/NOERROR）、EDNS DO 响应（AR=1/OPT，class=1232，DO 保留）均一致；混合大小写查询 question 原样回显。
- OpenWrt `trust_ecs_client=true` + ACL 仅允许 `10.0.0.88/32`：带完整 ECS `/32` 冷查询 3.61ms、命中 0.20ms（NOERROR，4 答案）；不带 ECS 返回 REFUSED；面板查询日志显示 `client_ip=10.0.0.88`、`source=cache`、答案/TTL 正常。
- 快路径返回无 EDNS/带 EDNS 独立模板；命中输出平均应答 Home 77B（与 Unbound 一致，比旧 Home 88B 更紧凑）。

## 已知边界
- 仅 UDP A/AAAA 缓存命中走快路径；TCP、其他类型、复杂 EDNS/过滤配置继续走原 hickory/Resolver 路径（因此 TCP 提升来自日志/调度优化，提升幅度小于 UDP）。
- 高 QPS（数万/秒以上）压测下查询日志会主动 shedding（丢弃/抽样），`dropped_entries` 可能为近似值；家庭真实流量不会触发。
- 超低负载单客户端延迟仍主要由上游/事件循环决定；本次优化目标是缓存命中吞吐。
