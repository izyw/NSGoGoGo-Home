# 0.2.9/0.3.0 乐观缓存性能验证

完整调研与实现见 [`feature-evaluation-optimistic-cache.md`](feature-evaluation-optimistic-cache.md)。0.3.0 起乐观缓存默认关闭，需在面板「配置与调试 → DNS 缓存 / 乐观缓存」手动开启；以下性能数据为开启乐观缓存时两版对比（0.2.8 对应旧版；0.3.0 仅增加开关、默认值变 false，热路径与 0.2.9 相同）。

## 方法

- 环境：4 vCPU ARM64 容器回环；dnsperf 2.14；`0.2.8` 与 `0.2.9` 均为 `aarch64-unknown-linux-musl` 正式包解包二进制。
- 上游：本机 mock UDP/TCP 上游，TTL=3600（新鲜命中）/ TTL=1（过期命中）。
- 配置：`stale_policy=immediate`、`stale_secs=43200`、`stale_reply_ttl_secs=10`、`query_log=false`、`edns_padding=false`、ECS 关。
- 新鲜命中：19 个域名预热，`dnsperf` UDP `-c50 -T2 -q1000 -l3`、TCP `-c20 -T2 -q200 -l3`，0.2.8/0.2.9 交替各 2 轮。
- 过期命中：5 个域名 TTL=1s 预热后等 2.4s，上游改为返回 SERVFAIL，单客户端顺序 100 次。

## 结果

| 指标 | 0.2.8 | 0.2.9 |
|---|---:|---:|
| 新鲜命中 UDP QPS（轮 1 / 轮 2，均值） | 289,865 / 283,791（286,828） | 283,192 / 288,824（286,008） |
| 新鲜命中 UDP 平均延迟 | 1.302 / 1.488 ms | 1.379 / 1.249 ms |
| 新鲜命中 UDP 丢包 | 0 / 0 | 0 / 0 |
| 新鲜命中 TCP QPS（轮 1 / 轮 2，均值） | 259,995 / 251,073（255,534） | 261,766 / 248,009（254,888） |
| 新鲜命中 TCP 丢包 | 0 / 0 | 0 / 0 |
| 上游查询计数（预热后→压测后） | 21 → 21 | 21 → 21 |
| 过期命中 P50 / P95 / 平均 | 0.263 / 0.598 / 0.442 ms | 0.252 / 0.335 / 0.273 ms |
| 过期命中 rcode | 0 (NOERROR) | 0 (NOERROR) |
| 过期期间后台刷新尝试 | 3 | 3 |

结论：新旧版本在新鲜命中路径吞吐一致（差 <0.5%，测量噪声内），0.2.9 未引入热路径回退；过期命中仍在 0.25ms 量级，且过期保留窗口由 10 分钟提升到 12 小时、支持跨重启恢复（E2E 见调研报告第 4.2 节）。

原始数据：`docs/benchmarks/optimistic-cache-perf-0.2.9.json`、`docs/benchmarks/optimistic-cache-e2e-0.2.9.json`。
