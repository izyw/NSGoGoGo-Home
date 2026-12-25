# NSGoGoGo Home 0.2.1 缓存命中性能复测（2026-12-25）

本报告用正式 **0.2.1** aarch64 静态 musl 二进制复测缓存命中性能，并与 Unbound 1.26.3 同轮对比。
0.2.1 沿用 0.2.0 数据面（wire-only 缓存）与 0.1.8/0.1.9 UDP/TCP 阻塞数据面；本版新增 Windows 启动器、统一“配置与调试”网页与测试，不触及 DNS 热路径。本报告用于确认 0.2.1 没有性能回退，并补齐 0.2.1 的原始数据。

## 1. 环境与统一口径

- 主机：4 vCPU ARM64（Neoverse-N1 @ 2.0 GHz）、24 GiB、Debian 13、Linux 6.12.122-arm64；**回环网络**（`127.0.0.1`），`dnsperf` 客户端与服务端共享同一 4 vCPU，客户端本身也占 CPU。
- Home：`NSGoGoGo-Home 0.2.1` 官方 aarch64 musl 发布二进制（SHA-256 `26e70b59c0ec1453a0eee631c422615075e1208d622473da8e654d4146648191`）。
  - 配置与既有报告一致：`query_log.enabled=true`（内存 2000 条）、统计开启、`ecs.enabled=true`、`edns_padding=false`、缓存 `100,000` 条 / `64 MiB`、`stale_policy=immediate`、`prewarm=true`、`abuse.enabled=false`、限速阈值极大（仅供压满，不代表生产默认值）。
  - 两个路由组（`domestic` / `foreign`）均指向 `https://1.1.1.1/dns-query`（DoH，IP 直连）。
- Unbound：`1.26.3`，`num-threads: 4`、`so-reuseport: yes`，`msg-cache-size: 64m`、`rrset-cache-size: 128m`，`forward-addr: 1.1.1.1@853#cloudflare-dns.com`（DoT）；默认配置约 212 KiB 接收缓冲，另测 `so-rcvbuf: 4m`（4 MiB）版本。4 MiB 版本为 0 丢包的公平对照。
- 查询集：`queries-stable.txt` 的 **19 个 TTL ≥ 120 s 域名**（A 记录），先逐域名查询预热，之后 100% 缓存命中。
- 压测工具：`dnsperf 2.14.0`。
  - UDP：`-c 50 -T 2`；`-q 100 -l 5` 与 `-q 1000 -l 6`（Home 各 3 轮；Unbound 默认/4 MiB 的 q100 各 2 轮，q1000 各 3 轮，均取均值）。
  - TCP：`-c 20 -T 2`；`-q 20 / -q 200 / -q 1000 -l 6`（Home 与 Unbound 4 线程各 3 轮，取均值）。
- 指标：`dnsperf` 输出的 QPS / 平均延迟 / lost；服务端 CPU 取 `/proc/<pid>/stat` 增量 / `CLK_TCK`；内存取 `/proc/<pid>/status` 的 `VmRSS` / `VmHWM`；UDP 接收缓冲丢包取 `/proc/net/snmp` 的 `Udp.RcvbufErrors` 增量。

> 说明：这是热缓存上限测试，不是公网冷查询吞吐或真实家庭流量的预测；本机回环会放大内核发送/接收成本，且客户端与服务端抢同一组 4 vCPU。生产实际容量请结合缓存命中率、上游 RTT、带宽和 30–50% 余量估算。

## 2. 结果：Home 0.2.1 vs Unbound 1.26.3（4 线程、4 MiB 接收缓冲）

### 2.1 UDP

| 场景 | 实现 | QPS 均值 | 平均延迟 | lost | Udp.RcvbufErrors | 服务端 CPU 秒/轮 | RSS |
|---|---|---:|---:|---:|---:|---:|---:|
| `q100 -c50 -T2 -l5` | **Home 0.2.1** | **246,372.6** | **0.174 ms** | 0 | 0 | 9.40 | ~43 MB |
| `q100 -c50 -T2 -l5` | Unbound 4T 4 MiB | 195,374.9 | 0.287 ms | 0 | 0 | 8.04 | ~32 MB |
| `q1000 -c50 -T2 -l6` | **Home 0.2.1** | **285,392.5** | **1.315 ms** | 0 | 0 | 12.40 | ~43 MB |
| `q1000 -c50 -T2 -l6` | Unbound 4T 4 MiB | 251,354.6 | 2.319 ms | 0 | 0 | 11.29 | ~32 MB |

- q100：Home QPS **+26.1%**、平均延迟 **-39.4%**。
- q1000：Home QPS **+13.5%**、平均延迟 **-43.3%**。
- Unbound **默认 212 KiB 接收缓冲**：q100 = 197,123.5 QPS / 0.296 ms（0 丢包，2 轮）；q1000 = 210,398.1 QPS / 0.529 ms，但 3 轮合计 `lost=4,828`、`Udp.RcvbufErrors=4,828`（约 1,600/轮）。该 0.529 ms 的“低平均延迟”来自被丢弃/超时的查询未计入延迟统计，不能与 0 丢包数字直接比较。

### 2.2 TCP

| 场景 | 实现 | QPS 均值 | 平均延迟 | lost | 服务端 CPU 秒/轮 | RSS |
|---|---|---:|---:|---:|---:|---:|
| `q20 -c20 -T2 -l6` | **Home 0.2.1** | **104,738.3** | **0.086 ms** | 0 | 11.06 | ~61 MB |
| `q20 -c20 -T2 -l6` | Unbound 4T | 79,403.4 | 0.183 ms | 0 | 9.25 | ~32 MB |
| `q200 -c20 -T2 -l6` | **Home 0.2.1** | **203,674.7** | **0.324 ms** | 0 | 14.12 | ~62 MB |
| `q200 -c20 -T2 -l6` | Unbound 4T | 169,006.5 | 0.797 ms | 0 | 11.98 | ~32 MB |
| `q1000 -c20 -T2 -l6` | **Home 0.2.1** | **243,294.1** | **0.939 ms** | 0 | 14.30 | ~60 MB |
| `q1000 -c20 -T2 -l6` | Unbound 4T | 229,527.9 | 3.267 ms | 0 | 14.12 | ~32 MB |

- q20：Home QPS **+31.9%**、平均延迟 **-52.7%**。
- q200：Home QPS **+20.5%**、平均延迟 **-59.4%**。
- q1000：Home QPS **+6.0%**、平均延迟 **-71.3%**。
- 所有 Home 轮次 `lost=0`、`Udp.RcvbufErrors=0`；Unbound 4 线程 4 MiB 轮次也 `lost=0`。

### 2.3 资源与限制

| 指标 | Home 0.2.1 | Unbound 1.26.3（4 线程） |
|---|---:|---:|
| 预热后 RSS（UDP/TCP） | ~43 MB / ~60–62 MB | ~32 MB |
| 单文件二进制（aarch64 发布包内） | 9.6 MB | 系统包（`/usr/sbin/unbound` + 依赖/根锚） |
| 压测时服务端 CPU | UDP q1000 12.4 s/6 s、TCP q200 14.1 s/6 s、TCP q1000 14.3 s/6 s | UDP q1000 11.3 s/6 s、TCP q200 12.0 s/6 s、TCP q1000 14.1 s/6 s |
| 内置功能 | 查询日志/统计/P50-P99/ECS/国内分流/面板/统一配置页/自动更新 | 通用递归/转发缓存、DNSSEC 验证等；无面板、查询统计/查询日志等（需另配） |

Home 比 Unbound 多约 11–30 MB 常驻内存，主要来自内置内存查询日志、统计与解析面板；换取的是开箱即用的面板/日志/ECS/分流管理。若只需要极简递归转发，Unbound 仍更省内存且生态成熟；若需要轻量家庭加密网关与可视化管理，Home 的一体化更直接。

## 3. 与同类实现的历史同机记录（非本轮重测）

以下对手数据来自本仓库早先的**独立轮次**，同一 4 vCPU ARM64 主机、同一 1.1.1.1 上游、同样缓存命中、UDP `q1000` 与 TCP `q200`；各轮次间配置/版本不同，**只作量级参考，不能与本轮 0.2.1 数字当作同日同轮对照**：

| 实现（测试时版本） | 配置摘要 | UDP q1000 QPS | TCP q200 QPS | 预热→压测后 RSS | 来源 |
|---|---|---:|---:|---:|---|
| **Home 0.2.1** | 日志+统计+ECS 开，`edns_padding=false` | **285,393** | **203,675** | ~43 / ~62 MB | 本报告（2026-12-25） |
| Unbound 1.26.3 4T 4 MiB | 0 丢包，DoT 上游 | 251,355 | 169,007 | ~32 MB | 本报告（2026-12-25） |
| MosDNS 5.3.4 | 最小配置，无日志/面板 | 102,832 | 114,061 | 24.9 → 27.2 MB | `smartdns-mosdns-comparison.md`（0.1.3 轮次） |
| SmartDNS Release 48.5 | 关闭测速，无日志/UI/仪表盘 | 82,617 | 72,988 | 6.8 → 6.9 MB | 同上（0.1.3 轮次） |
| dnsmasq 2.91 | 单线程 | 106,556 | 41,245 | 15.2 MB | `dnsmasq-unbound-comparison.md`（0.1.6 轮次；UDP 饱和有丢包） |
| AdGuard Home v1.0.3 | 关闭过滤，内存日志+统计开 | 38,493 | 41,867 | 82.5 → 135.5 MB | `adguard-home-comparison.md`（0.1.1 轮次） |

解读：

- 在已测家庭 DNS 方案中，Home 0.2.1 的缓存命中吞吐处于第一梯队；本轮对 Unbound 4 线程的 UDP/TCP 全部档位均领先，并且是 0 丢包对比。
- SmartDNS 仍是最低内存/最低 CPU 的代表（约 6.9 MB RSS，关闭业务测速）；MosDNS 在无日志/无面板最小配置下 UDP 约 10 万 QPS、TCP 约 11 万 QPS；AGH 优势是完整的功能套件（过滤、DHCP、入站 DoH/DoT 等），不是纯缓存吞吐。
- 不同实现的日志/面板/测速/过滤开关差异很大；真实 OpenWrt 还多一层 dnsmasq→Home 转发、CPU 通常只有 1–4 核且共享内存，部署前应以目标设备实测为准。

## 4. 缓存内存布局（0.2.0 引入，0.2.1 沿用）

`alloc-probe` 微基准（12,000 条合成流量：56% A / 25% AAAA / 19% TXT，1–4 记录/应答，50% 带 EDNS，单线程，计数分配器有额外原子开销；仅同一夹具前后可比）：

| 指标 | 0.1.9 parsed 缓存 | 0.2.x wire-only | 变化 |
|---|---:|---:|---:|
| 单条保留内存（首次普通命中前） | 2,482.0 B | **732.6 B** | **-70.5%** |
| EDNS 条目派生无 EDNS 模板后 | 2,482.0 B | **832.8 B** | **-66.4%** |
| 插入分配次数/条 | 63.29 | **21.64** | -65.8% |
| 插入吞吐（条/秒） | 144,856 | **321,464** | **+121.9%** |
| 缓存命中查询延迟 | 739.1 ns | **605.2 ns** | -18.1% |

详见 [`performance-cache-wire-0.2.0.md`](performance-cache-wire-0.2.0.md) 与 [`benchmarks/home-cache-wire-probe-0.2.0.json`](benchmarks/home-cache-wire-probe-0.2.0.json)。

## 5. 原始数据与复现

- 本轮 UDP 原始数据：[`benchmarks/home-vs-unbound-0.2.1-udp.json`](benchmarks/home-vs-unbound-0.2.1-udp.json)
- 本轮 TCP 原始数据：[`benchmarks/home-vs-unbound-0.2.1-tcp.json`](benchmarks/home-vs-unbound-0.2.1-tcp.json)
- 0.2.0 wire-only 实现与正确性：[`performance-cache-wire-0.2.0.md`](performance-cache-wire-0.2.0.md)
- 0.1.8 UDP 阻塞数据面：[`performance-udp-blocking-batch.md`](performance-udp-blocking-batch.md)
- 0.1.9 TCP 阻塞数据面：[`performance-tcp-blocking-fastpath.md`](performance-tcp-blocking-fastpath.md)

复现要点（与既有脚本一致）：

```bash
# Home 0.2.1 监听 127.0.0.1:15358（无 EDNS Padding，日志/统计/ECS 开）
dnsperf -s 127.0.0.1 -p 15358 -d queries-stable.txt -m udp -c 50 -T 2 -q 1000 -l 6
dnsperf -s 127.0.0.1 -p 15358 -d queries-stable.txt -m tcp -c 20 -T 2 -q 200  -l 6
# Unbound 4 线程（4 MiB rcvbuf 配置）监听 127.0.0.1:15384
dnsperf -s 127.0.0.1 -p 15384 -d queries-stable.txt -m udp -c 50 -T 2 -q 1000 -l 6
dnsperf -s 127.0.0.1 -p 15384 -d queries-stable.txt -m tcp -c 20 -T 2 -q 200  -l 6
```

测试时查询集先全部预热；每个档位重复 3 轮取均值（本报告 2 轮例外已在第 1 节注明）。若要对比，请保持同一主机、同一上游、同一查询集、同一轮次并同时记录 `lost` / `Udp.RcvbufErrors`；只看平均延迟而忽略丢包会得到误导结论。
