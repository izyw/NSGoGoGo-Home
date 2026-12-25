# Home vs dnsmasq vs Unbound 缓存命中吞吐实测（容器）

- 环境：4 vCPU ARM64 容器（Linux 6.12），回环；同一查询集：19 个 TTL≥120s 域名（`queries-stable.txt`），全部预热后测缓存命中；
- 压测：`dnsperf` UDP `-c 50 -T 2 -q 1000 -l 8`，TCP `-c 20 -T 2 -q 200 -l 6`；上游 Cloudflare `1.1.1.1`（Home DoH、Unbound DoT；dnsmasq 经本地 Unbound 预热回源）；
- 版本：NSGoGoGo Home 0.1.6、dnsmasq 2.91（Debian 无 DoT）、Unbound 1.26.3；均为纯缓存命中压测，100% NOERROR；
- 时间：2026-12-24。

## 结果

| 程序 / 配置 | UDP QPS | UDP lost | UDP avg | TCP QPS | TCP lost | TCP avg | RSS 后 | 线程 | UDP 服务端 CPU/8s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **Home 0.1.6 默认**（日志+统计+ECS） | 140,188 | 0 | 6.448 ms | 138,807 | 0 | 1.278 ms | 40.7 MB | 6 | 22.1 s |
| Home 0.1.6 仅关查询日志 | 165,825 | 0 | — | 169,300 | 0 | — | — | — | — |
| Home 0.1.6 精简（关日志/ECS） | 168,077 | 0 | 5.091 ms | **174,732** | 0 | 0.941 ms | — | — | — |
| **Unbound 1 线程** | 174,641 | 1,665 | 0.901 ms | 73,261 | 100 | 1.376 ms | 18.9 MB | 1 | 7.92 s |
| **Unbound 4 线程**（reuseport） | **213,763** | 1,652 | **0.503 ms** | 169,746 | 0 | 0.810 ms | 32.3 MB | 4 | 14.44 s |
| **dnsmasq 2.91**（单线程） | 106,556 | 1,666 | 1.513 ms | 41,245 | 375 | 0.236 ms | 15.2 MB | 1 | 7.96 s |

> UDP 平均应答大小：Home 88 B，Unbound/dnsmasq 77 B（Home 的应答内容/EDNS 组织略有差异）；Unbound/dnsmasq 的 lost 约占 0.1% 的 50 并发超时，Home 为 0。

## 结论

1. **UDP 缓存命中吞吐：Unbound 第一**。Unbound 1 线程（174.6k）已高于 Home 默认（140.2k，+25%）和 Home 精简（168.1k，+3.9%）；Unbound 4 线程达到 **213.8k**，比 Home 默认高约 **52%**、比 Home 精简高约 27%。
2. **TCP 缓存命中吞吐：Home 精简版最高**（174.7k，略高于 Unbound 4 线程 169.7k）；Home 默认 138.8k，高于 Unbound 1 线程（73.3k）和 dnsmasq（41.2k）。Unbound 单线程 TCP 明显弱于 UDP。
3. **dnsmasq 2.91 单线程**：UDP 106.6k、TCP 41.2k，均低于 Home 和 Unbound（其 TCP 压测 CPU 仅 0.93s/6s、375 lost，表现受连接/超时限制）；优点是 RSS 最小（15.2MB）且是 OpenWrt 默认组件。
4. **Home 自身代价与归因（A/B）**：默认 140,188/138,807 → **仅关查询日志 165,825/169,300** → 再关 ECS/prewarm 精简版 168,077/174,732（UDP/TCP QPS）。即查询日志在热路径上每次命中 clone 整个应答 `Message`，是主要损耗（UDP +25.6k / TCP +30.5k，约 +18%/22%）；ECS/prewarm 合计仅约 +2.3k/+5.4k。即便精简，UDP 仍未超过 Unbound（4 线程差约 27%）。
5. **对“最强”的意义**：此前“在已测四项中 Home 缓存吞吐第一”的结论仅限 MosDNS/SmartDNS/AGH；补测后 **Unbound 在 UDP 缓存命中吞吐上强于 Home**，Home 在 TCP（尤其精简版）与功能集成度上占优。OpenWrt 实际还多一层 dnsmasq→Home 转发，且多数路由器 1–4 核、内存更小，结论需真机复测，不能宣称 OpenWrt 全面最强；Unbound 内存/CPU 也更省。

原始数据：`docs/benchmarks/home-vs-dnsmasq-unbound-0.1.6.json`。


## 0.1.7 快路径复测（2026-12-24）

P0–P3 UDP 快路径（紧凑查询日志 + wire 模板缓存 + hickory UDP 同步直发 + 热路径去克隆）完成后同一压测方法：

| 程序 / 配置 | UDP QPS | TCP QPS | UDP avg | 备注 |
|---|---:|---:|---:|---|
| **Home 0.1.7 默认**（日志+统计+ECS） | **218,420** | 158,685 | 4.021 ms | 0 lost，100% NOERROR |
| Home 0.1.7 精简（关日志/ECS/prewarm） | 216,197 | **173,453** | 3.970 ms | 0 lost |
| Unbound 4 线程 | 213,763 | 169,746 | 0.503 ms | lost 1652 |
| Unbound 1 线程 | 174,641 | 73,261 | 0.901 ms | lost 1665 |
| dnsmasq 2.91 单线程 | 106,556 | 41,245 | 1.513 ms | lost 1666 |

Home 默认 UDP 已超过 Unbound 4 线程约 2.2%、Unbound 1 线程约 25%；精简 TCP 略高于 Unbound 4 线程。Home 默认带查询日志/统计/ECS（高 QPS 下日志自动 shedding），Unbound/dnsmasq 无这些功能；单客户端平均延迟 Unbound 仍更低。报告见 `docs/performance-fastpath.md`，原始数据 `docs/benchmarks/home-fastpath-0.1.7.json`。


## 0.1.8 阻塞 UDP 数据面复测与 Unbound 丢包归因（2026-12-24）

Home 0.1.8 将 UDP 数据面改为**共享阻塞 socket + OS 线程 + recvmmsg/sendmmsg 批 16**（不再使用 Tokio 异步收包与 SO_REUSEPORT 多 socket），q1000 下：

| 实现 / 配置 | q100 QPS / avg | q1000 QPS / avg | q1000 丢包 / RcvbufErrors |
|---|---:|---:|---:|
| **Home 0.1.8 默认**（日志+统计+ECS） | **249,578 / 0.167 ms** | **280,032 / 1.217 ms** | **0 / 0** |
| Unbound4 默认（212 KiB rcvbuf） | 193,866 / 0.288 ms | 214,296 / 0.562 ms | 1,586–1,610（0.12%）/ 完全相同 |
| Unbound4 + so-rcvbuf 4m | 200,093 / 0.278 ms | 257,298 / 2.158 ms | 0 / 0 |

- Unbound 默认饱和平均延迟低是因为 UDP 接收缓冲溢出丢包（客户端 5s 超时、wall 10.6–10.9s），与内核 `UdpRcvbufErrors` 计数完全一致；不是无丢包条件下的低延迟优势。给 Unbound 足够接收缓冲后，Home 在 0 丢包条件下 QPS 高 8.8%、平均延迟低 43.6%。
- 单客户端低负载（q100）Home 也全面领先 Unbound4（QPS +28.8%、延迟 -42%）。详见 `docs/performance-udp-blocking-batch.md`、原始数据 `docs/benchmarks/home-blocking-udp-0.1.8.json`。
