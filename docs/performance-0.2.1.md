# NSGoGoGo Home 0.2.1 五方缓存命中性能实测（2026-12-25）

本报告在同一台 4 vCPU ARM64 主机、同一查询集、同一上游 **1.1.1.1** 下，重新实测：

- **NSGoGoGo Home 0.2.1**（Rust，独立加密 DNS 转发网关）
- **Unbound 1.26.3**（4 线程，转发 DoT）
- **SmartDNS Release 48.5**
- **MosDNS v5.3.4**
- **AdGuard Home v1.0.3**

所有程序均使用正式发布二进制；本次每一轮开始前都重新预热 19 个域名的缓存，避免个别域名实时 TTL 较短（预热时观察到最低约 14 s）导致中途回源。

## 1. 环境、配置与测试方法

### 1.1 环境

- 主机：4 vCPU ARM64（Neoverse-N1 @ 2.0 GHz）、24 GiB、Debian 13、Linux 6.12.122-arm64；**本机回环**（`127.0.0.1`）。
- 压测工具：`dnsperf 2.14.0`；**客户端与服务端共享同一 4 vCPU 主机**，客户端也占用 CPU。热缓存上限测试，不代表真实公网/家庭流量。
- 宿主为共享环境：压测期间 `loadavg` 约 1.9–11.8（包含压测自身与同机其他会话）；每项 3 轮取均值，原始 JSON 保留单轮最小/最大值。
- 查询集：`queries-stable.txt` 的 19 个可解析 A 记录域名（含 baidu.com、taobao.com、aliyun.com、cloudflare.com、apple.com、google 相关域名等），每轮前逐域名预热两遍。

### 1.2 档位

| 场景名 | 模式 | dnsperf 参数 |
| --- | --- | --- |
| `udp_q100` | UDP | `-c 50 -T 2 -q 100 -l 5` |
| `udp_q1000` | UDP | `-c 50 -T 2 -q 1000 -l 6` |
| `tcp_q20` | TCP | `-c 20 -T 2 -q 20 -l 6` |
| `tcp_q200` | TCP | `-c 20 -T 2 -q 200 -l 6` |
| `tcp_q1000` | TCP | `-c 20 -T 2 -q 1000 -l 6` |

### 1.3 各程序配置（均指向 1.1.1.1，尽量保留各自典型配置）

| 程序（版本） | 监听 | 关键配置 | 上游 |
| --- | --- | --- | --- |
| **NSGoGoGo Home 0.2.1** | `127.0.0.1:15358` | 查询日志（内存 2000 条）+ 统计 + ECS 开启；`edns_padding=false`；缓存 100,000 条 / 64 MiB；`stale_policy=immediate`；`abuse.enabled=false`；限速阈值调大 | `https://1.1.1.1/dns-query`（DoH；国内/国外两组均指向它） |
| Unbound 1.26.3 | `127.0.0.1:15384` | 4 线程、`so-reuseport`、`so-rcvbuf: 4m`；`msg-cache-size: 64m`、`rrset-cache-size: 128m`；`cache-min-ttl: 3600` | `1.1.1.1@853#cloudflare-dns.com`（DoT） |
| SmartDNS 48.5 | `127.0.0.1:15359` | 最小配置；`cache-size 32768`；`prefetch-domain no`；`speed-check-mode none`；无 WebUI 插件/审计查询日志 | `https://1.1.1.1/dns-query`（DoH） |
| MosDNS v5.3.4 | `127.0.0.1:15360` | 最小配置；`cache` 32768 + `forward`（`concurrent: 1`）+ `sequence`；无 query_summary / metrics API | `https://1.1.1.1/dns-query`（DoH） |
| AdGuard Home v1.0.3 | `127.0.0.1:15357` | `protection/filtering=false`、`safe_search` 关闭、`ratelimit=0`；默认 `cache_size=4 MiB`；查询日志在内存（`file_enabled=false`）+ 统计开启 | `https://1.1.1.1/dns-query`（DoH） |

> 说明：所有测试均在上游响应已进入本地缓存后测吞吐，因此 Unbound 使用 DoT、其余使用 DoH 这一差异不影响热缓存命中路径；冷查询/上游选择不在本报告范围内。

## 2. 五方实测结果

### 2.1 缓存命中吞吐（QPS，3 轮均值）

| 场景（dnsperf） | **NSGoGoGo Home 0.2.1** | Unbound 1.26.3 | SmartDNS 48.5 | MosDNS 5.3.4 | AdGuard Home 1.0.3 |
| --- | ---: | ---: | ---: | ---: | ---: |
| UDP `q100` | **253,955** | 201,285 | 81,938 | 108,513 | 40,166 |
| UDP `q1000` | **280,246** | 254,179 | 82,737\* | 108,232\* | 38,500\* |
| TCP `q20` | **107,549** | 83,757 | 61,264 | 69,782 | 35,944 |
| TCP `q200` | **199,876** | 175,380 | 73,948 | 118,906 | 43,278 |
| TCP `q1000` | **238,646** | 235,837 | 78,044 | 140,514 | 42,469 |

### 2.2 平均延迟（ms，3 轮均值）

| 场景（dnsperf） | **NSGoGoGo Home 0.2.1** | Unbound 1.26.3 | SmartDNS 48.5 | MosDNS 5.3.4 | AdGuard Home 1.0.3 |
| --- | ---: | ---: | ---: | ---: | ---: |
| UDP `q100` | **0.168** | 0.266 | 1.192 | 0.804 | 2.318 |
| UDP `q1000` | **1.304** | 2.207 | 1.997\* | 0.865\* | 5.442\* |
| TCP `q20` | **0.085** | 0.171 | 0.316 | 0.162 | 0.365 |
| TCP `q200` | **0.317** | 0.798 | 2.689 | 1.498 | 4.482 |
| TCP `q1000` | **1.025** | 3.006 | 12.751 | 6.743 | 23.278 |

**`*` UDP q1000 饱和丢包说明：**

- NSGoGoGo Home、Unbound 与所有 TCP 轮次均 **0 丢包**（`lost=0`），UDP q100 也全部 0 丢包。
- SmartDNS、MosDNS、AdGuard Home 在 UDP `q1000 -c50` 下达到默认配置瓶颈，3 轮合计 `lost`（同时 `Udp.RcvbufErrors` 同步增加）分别为 **4,992**（1,664/轮）、**5,364**（1,788/轮）、**4,694**（1,565/轮）。它们的 `avg` 延迟只统计完成的查询，不能与 0 丢包结果直接比较；其 q1000 数字代表该过载点下的实际完成吞吐。
- 所有程序返回码均为 100% NOERROR（完成的查询中）；NSGoGoGo Home 全部轮次 0 失败、0 限流、0 SERVFAIL。

### 2.3 内存、CPU 与响应大小

| 程序 | 预热后 RSS | 压测峰值 RSS/HWM | 服务端 CPU 秒/轮：UDP q1000 / TCP q200 / TCP q1000 | 单条 UDP 响应字节 |
| --- | ---: | ---: | ---: | ---: |
| **NSGoGoGo Home 0.2.1** | 38.0 MiB | 42.0（UDP）/ 58.0（TCP）MiB | 12.3 / 13.9 / 13.8 | 77 B |
| Unbound 1.26.3 | 31.5 MiB | 31.5 MiB | 11.2 / 12.1 / 14.2 | 77 B |
| SmartDNS 48.5 | 6.6 MiB | 6.8 MiB | 6.0 / 6.0 / 6.0 | 77 B |
| MosDNS 5.3.4 | 24.3 MiB | 33.5 MiB | 12.2 / 15.1 / 15.4 | 108 B |
| AdGuard Home 1.0.3 | 51.3 MiB | 74.9 MiB | 15.2 / 16.3 / 16.2 | 77 B |

- 服务端 CPU 时间为每次 5/6 秒压测的 `/proc/<pid>/stat` 增量。NSGoGoGo Home 在保留内存查询日志/统计/ECS/面板的同时吞吐最高；NSGoGoGo Home 与 MosDNS 的每轮 CPU 秒数接近（TCP q200/q1000 甚至更低），但 NSGoGoGo Home 吞吐高 1.7×；SmartDNS 只处理纯转发核心，CPU 秒数最低（约 1 核）。NSGoGoGo Home 相比 Unbound 多用约 6–26 MiB 常驻内存。
- MosDNS 单条响应 108 B，比其余 77 B 大；这会带来略多带宽/序列化开销，报告保留该事实，未作调整。
- 完整逐轮数据（含最小/最大值、CPU、RSS、`warm_min_ttl`、`loadavg` 范围等）在 [`benchmarks/five-way-cache-hit-0.2.1.json`](benchmarks/five-way-cache-hit-0.2.1.json) 的 `raw_rounds` 中。

### 2.4 相对 NSGoGoGo Home 0.2.1 的吞吐与延迟

| 对手 | UDP q100 | UDP q1000 | TCP q20 | TCP q200 | TCP q1000 |
| --- | ---: | ---: | ---: | ---: | ---: |
| **Unbound 1.26.3** | 1.26× / -36.8% | 1.10× / -40.9% | 1.28× / -50.3% | 1.14× / -60.3% | 1.01× / -65.9% |
| **SmartDNS 48.5** | 3.10× / -85.9% | 3.39× / -34.7%\* | 1.76× / -73.1% | 2.70× / -88.2% | 3.06× / -92.0% |
| **MosDNS 5.3.4** | 2.34× / -79.1% | 2.59× / +50.8%\* | 1.54× / -47.5% | 1.68× / -78.8% | 1.70× / -84.8% |
| **AdGuard Home 1.0.3** | 6.32× / -92.8% | 7.28× / -76.0%\* | 2.99× / -76.7% | 4.62× / -92.9% | 5.62× / -95.6% |

> 每格为「NSGoGoGo Home 吞吐 / 对手吞吐」倍数，以及平均延迟变化百分比（负值表示 NSGoGoGo Home 更低）。带 `*` 的 UDP q1000 行对手有丢包，延迟比较仅供参考；例如 MosDNS 的 0.865 ms 比 NSGoGoGo Home 的 1.304 ms 更低，但它同时丢了 1,788 条/轮，不能当作无丢包延迟优势。

## 3. 分项解读

### 3.1 NSGoGoGo Home 0.2.1 vs Unbound 1.26.3

- **吞吐**：NSGoGoGo Home 五档全部领先，但 UDP q1000（+10.3%）与 TCP q1000（+1.2%）差距较小，不能把单轮差异夸大为稳定倍差；UDP q100（+26.2%）、TCP q20（+28.4%）、TCP q200（+14.0%）优势更明显。
- **延迟**：NSGoGoGo Home 在 5 档的 0 丢包平均延迟均低于 Unbound（-36.8%～-65.9%）。
- **资源**：Unbound 只占 31.5 MiB，NSGoGoGo Home 为 38.0 MiB 预热 / 42–58 MiB 压测；NSGoGoGo Home 额外内存用于查询日志、统计、ECS 与面板。Unbound 是成熟递归解析器（支持本地 DNSSEC 验证等），NSGoGoGo Home 是聚焦“LAN 53 → 加密上游分流”的网关；两者定位不同。
- 参考：[dnsmasq / Unbound 历史对比（0.1.6）](dnsmasq-unbound-comparison.md) 中旧版 NSGoGoGo Home 当时在 UDP 上落后于 Unbound，现 0.2.1 已反超。

### 3.2 NSGoGoGo Home 0.2.1 vs SmartDNS 48.5

- SmartDNS 以 **6.6–6.8 MiB 常驻内存、约 1 核 CPU** 为最大优势，适合低内存 OpenWrt 路由器；本次已按历史口径关闭 `speed-check-mode`（最快 IP 测速）且不装 WebUI/审计日志，是“纯转发核心”的对比。
- NSGoGoGo Home 吞吐在 UDP q100 / TCP 各档领先约 1.8–3.4×；SmartDNS 在 UDP q1000 饱和时丢约 1,664 条/轮（`RcvbufErrors` 同步），其延迟与吞吐应结合丢包看。
- 若路由器内存非常紧张且只要求轻量转发，SmartDNS 仍然更有优势；NSGoGoGo Home 用更多资源换取内置查询日志/统计/面板/统一配置页和更高缓存吞吐。

### 3.3 NSGoGoGo Home 0.2.1 vs MosDNS 5.3.4

- MosDNS 是可编程插件框架：最小配置下无仪表盘/查询日志/统计，本次 UDP 约 10.8 万 QPS、TCP 约 7.0–14.1 万 QPS；NSGoGoGo Home 各档高约 **1.5–2.6×**，且多出内置 UI/统计/日志/ECS。
- MosDNS 在 UDP q1000 也出现约 1,788 条/轮丢包；无丢包时它 UDP q100 延迟 0.804 ms，高于 NSGoGoGo Home 的 0.168 ms。其单条响应 108 B 比其余实现的 77 B 大。
- 对需要自定义插件链/OpenWrt 高级玩法的人，MosDNS 仍值得选；NSGoGoGo Home 是一体化成品。

### 3.4 NSGoGoGo Home 0.2.1 vs AdGuard Home v1.0.3

- 在关闭过滤、安全搜索、限速，保持内存查询日志 + 统计的公平热路径对照下，AGH v1.0.3 为 UDP 38.5k–40.2k QPS、TCP 35.9k–43.3k QPS；NSGoGoGo Home 约 **3.0–7.3×**，平均延迟约为其 **1/4–1/23**（同样注意 AGH UDP q1000 丢包）。
- AGH 的强项是功能广度：广告/跟踪过滤、DHCP、入站 DoH/DoT/DoQ/DNSCrypt、重写、客户端管理、长期统计落盘、27 种发布平台等；NSGoGoGo Home 定位是家庭加密转发与国内/国外分流网关，不提供过滤/DHCP/入站加密服务。
- AGH 预热 RSS 51.3 MiB、峰值约 74.9 MiB；NSGoGoGo Home 更低（38.0 / 42–58 MiB），且 NSGoGoGo Home 也保留了内存查询日志与统计。
- 逐项功能对照见 [`adguard-home-comparison.md`](adguard-home-comparison.md)；其中 AGH 的旧数据为 0.1.1 轮次（当时 NSGoGoGo Home UDP 84.8k、AGH 38.5k），本报告已用 0.2.1 与 v1.0.3 重新实测。

### 3.5 选型建议（五者放在一起）

| 需求 | 推荐 |
| --- | --- |
| 家庭/小局域网，要国内/国外自动分流、中英双语面板、日志/统计、统一配置页，Linux/OpenWrt/Windows | **NSGoGoGo Home** |
| 纯递归/转发，要求成熟 DNSSEC 验证、运维生态 | **Unbound** |
| 路由器内存极小，只要轻量纯转发/测速核心 | **SmartDNS** |
| 需要插件链、高级自定义 DNS 流水线 | **MosDNS** |
| 需要广告过滤、DHCP、入站加密 DNS、完整管理套件 | **AdGuard Home** |

## 4. 缓存内存布局（0.2.0 引入，0.2.1 沿用）

`alloc-probe` 微基准（12,000 条合成流量：56% A / 25% AAAA / 19% TXT，1–4 条记录/响应，50% EDNS，单线程；计数分配器有额外原子开销，仅同夹具前后可比）：

| 指标 | 0.1.9 parsed 缓存 | 0.2.x wire-only | 变化 |
| --- | ---: | ---: | ---: |
| 单条保留内存（首次普通命中前） | 2,482.0 B | **732.6 B** | **-70.5%** |
| EDNS 条目派生无 EDNS 模板后 | 2,482.0 B | **832.8 B** | **-66.4%** |
| 插入分配次数/条 | 63.29 | **21.64** | -65.8% |
| 插入吞吐（条/秒） | 144,856 | **321,464** | **+121.9%** |
| 缓存命中查询延迟 | 739.1 ns | **605.2 ns** | -18.1% |

详见 [`performance-cache-wire-0.2.0.md`](performance-cache-wire-0.2.0.md) 与 [`benchmarks/home-cache-wire-probe-0.2.0.json`](benchmarks/home-cache-wire-probe-0.2.0.json)。

## 5. 与其他历史报告的关系

- **本报告（0.2.1 五方实测）为目前最新、唯一同轮数据**；此前 `home-vs-unbound-0.2.1-udp.json` / `-tcp.json` 的二方复测数字（NSGoGoGo Home UDP q1000 285,393、Unbound 4T 4MiB 251,355 等）来自不同轮次，已从仓库移除，不再用于 README 表格。
- 早期对手横评（[SmartDNS/MosDNS 0.1.3 轮次](smartdns-mosdns-comparison.md)、[AGH 0.1.1 轮次](adguard-home-comparison.md)、[dnsmasq/Unbound 0.1.6 轮次](dnsmasq-unbound-comparison.md)）保留作版本演进参考；不要与本报告数字混用为“同轮”。
- 0.1.8 UDP 阻塞批处理、0.1.9 TCP 阻塞数据面、0.2.0 wire-only 缓存分别见对应 `docs/performance-*.md`。

## 6. 原始数据与复现

- 汇总与逐轮原始数据：[`benchmarks/five-way-cache-hit-0.2.1.json`](benchmarks/five-way-cache-hit-0.2.1.json)（含每个程序 3 轮 × 5 档的 QPS、平均/最大延迟、lost、CPU 秒、RSS/HWM、响应字节、`Udp.RcvbufErrors`、预热最小 TTL、`loadavg` 范围）。
- 原始工具输出/脚本位于测试机 scratch 目录 `perf-5way/`（临时目录，按缓存策略可能被清理）；本报告的汇总 JSON 已包含所有关键逐轮数值。

复现命令（每个程序只需替换 `-p` 监听端口；先按第 1.3 节配置并预热）：

```bash
dnsperf -s 127.0.0.1 -p 15358 -d queries-stable.txt -m udp -c 50 -T 2 -q 100  -l 5
dnsperf -s 127.0.0.1 -p 15358 -d queries-stable.txt -m udp -c 50 -T 2 -q 1000 -l 6
dnsperf -s 127.0.0.1 -p 15358 -d queries-stable.txt -m tcp -c 20 -T 2 -q 20   -l 6
dnsperf -s 127.0.0.1 -p 15358 -d queries-stable.txt -m tcp -c 20 -T 2 -q 200  -l 6
dnsperf -s 127.0.0.1 -p 15358 -d queries-stable.txt -m tcp -c 20 -T 2 -q 1000 -l 6
```

端口：NSGoGoGo Home 15358、Unbound 15384、SmartDNS 15359、MosDNS 15360、AGH 15357。**对比时必须同时记录 `lost` 与 `Udp.RcvbufErrors`**，不能只比较平均延迟；共享宿主环境请同轮复测并注明负载范围。
