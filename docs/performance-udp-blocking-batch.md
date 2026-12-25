> 后续 0.1.9 已将 TCP 数据面改为每连接阻塞线程 + wire 快路径（q1000 237.9k / 1.073ms，Unbound4 214.6k / 3.689ms），见 `docs/performance-tcp-blocking-fastpath.md`；本文件保留 UDP 0.1.8 数据。

# Home 0.1.8 UDP 阻塞数据面 + recvmmsg/sendmmsg：饱和延迟与吞吐全面对比 Unbound

## 结论（4 vCPU ARM64 同机回环，19 域名 TTL≥120s 预热命中，上游 1.1.1.1，`dnsperf -m udp -c50 -T2`，Home 默认含查询日志+统计+ECS）

| 实现 / 配置 | q100（在途上限 100）QPS / avg | q1000（在途上限 1000，饱和）QPS / avg | q1000 丢包 | 备注 |
|---|---:|---:|---:|---|
| **Home 0.1.8 默认**（3 轮均值） | **249,578 / 0.167 ms**（0.164–0.171） | **280,032 / 1.217 ms**（1.117–1.272） | **0** | `UdpRcvbufErrors=0`，RSS ~41 MB，10 线程 |
| Unbound 4 线程默认（3 轮均值） | 193,866 / 0.288 ms | 214,296 / 0.562 ms | **0.12%**（1586/1610/1608） | 丢弃数 == 内核 `UdpRcvbufErrors`；5s 超时，wall 10.6–10.9 s |
| Unbound 4 线程 + `so-rcvbuf: 4m`（3 轮均值） | 200,093 / 0.278 ms | 257,298 / 2.158 ms | **0** | 与 Home 同为 0 丢包条件；RSS ~32 MB，4 线程 |

- **q100**：Home 比 Unbound4 默认 **QPS +28.8%、平均延迟 -42%**；比 4 MiB rcvbuf 版 **QPS +24.7%、延迟 -40%**。
- **q1000 同 0 丢包条件**：Home 比 Unbound4+4MiB rcvbuf **QPS +8.8%、平均延迟 -43.6%**；且 Home 带查询日志/统计/ECS/面板，Unbound 无这些功能。
- **Unbound 默认“0.56ms 低延迟”的真实原因**：`so-reuseport` 4 个 socket 默认接收缓冲仅 ~212 KiB，突发流量下内核 `UdpRcvbufErrors` 溢出丢包，每轮丢 1,586–1,610 条（0.12%），丢失请求在客户端 5s 超时后才结束，平均延迟只统计完成的请求，且 `dnsperf` 平均 QPS 按 6s 发送窗口计；wall 实际 10.6–10.9s（Home 6.01s）。`lost` 与 `UdpRcvbufErrors` 增量**逐轮完全相等**；把 `so-rcvbuf` 调至 4 MiB 后丢包变 0，avg 延迟升至 2.158ms、QPS 257.3k。即：比较饱和平均延迟必须对齐丢包/缓冲条件。
- 单次早期 0.1.6/0.1.7 对照：0.1.6 默认 140,188 QPS / 4.02ms；0.1.7（P0–P3 快路径，Tokio 异步 UDP）218,420 QPS / 4.02ms；0.1.8 280k / 1.217ms。吞吐较 0.1.6 **+99.7%**，饱和延迟 -70%。

## 为什么 0.1.7 快路径饱和延迟仍是 4ms

1. **Tokio 异步 UDP 每包调度**：`handle_udp` 每包 `recv_from().await`、`send_to().await`，即使 P2 已去 spawn，仍有运行时唤醒、任务调度、future poll 与每包 `SerialMessage` 分配；q1000 下服务端进程只用约 2 个核，存量在 ~900 个在途请求 → 平均 4ms 是服务端处理能力边界排队，而非单包处理 4ms。
2. **SO_REUSEPORT 固定哈希冷热不均**：4 个 socket 按四元组哈希，dnsperf 的 50 个客户端在 4/6/8 个 socket 上负载差异大（worker CPU 实测 1.08–2.03 核 / 6s，部分线程空闲）；高并发下热 socket 形成长队列。
3. **每包两次 syscall + 多次线程唤醒**：阻塞前 user CPU 4.06s、sys CPU 8.03s / 6s（6 线程），内核收发占约 2/3 CPU；q1000 总 CPU 接近 4 核边界。
4. Unbound 默认对比中其“低延迟”主要因为接收缓冲丢包（见上），并非同丢包率下的架构优势。

## 0.1.8 实现

### 1) 单共享阻塞 socket + N 个 OS 线程
- `home_dns.rs::bind_udp_socket` 只创建一个阻塞式 `std::net::UdpSocket`（4 MiB 收发缓冲，受 `rmem_max`/`wmem_max` 限制），`home.udp_workers`（默认自动 CPU 数限制 1–4，可设 1–8）个 OS 线程共享同一 socket 阻塞收包；
- Linux 内核每到达一包唤醒一个等待线程，天然动态均衡，避免 SO_REUSEPORT 固定流哈希；无 Tokio async 调度/唤醒开销。
- 保留 TCP listener 由 hickory 原路径处理；UDP 阻塞线程由 `Server::register_blocking_socket_shared` 启动。

### 2) recvmmsg / sendmmsg 批处理
- 每线程 `recvmmsg(MSG_WAITFORONE)` 最多批收 16 包（有一包即返回，不额外等满批；高负载时一次 syscall 收多包）；`sendmmsg` 批量回包，部分发送/`EINTR` 重试。
- 线程复用接收缓冲（16×4096 B）与回复缓冲（16×1024 B 起）；`fast_udp_response_into` → `fast_udp_reply_into` → `build_fast_reply_into` 直接写入复用 Vec，命中路径**零堆分配**（除 CacheKey/Arc 既有逻辑）。
- 批大小扫描：batch=16 最优（q1000 283k/1.33ms），batch=4/8 为 277k/1.30–1.37ms，batch=1 257k/1.79ms，batch=32 277k/1.43ms（`docs/benchmarks/home-udp-batch-scaling-0.1.8.json`）。
- 线程数扫描（batch=16，共享 socket）：2 线程 288k/3.15ms，3 线程 294k/1.56ms，4 线程 272–286k/1.28–1.35ms，5 线程 265k/1.22–1.35ms，6 线程 252k/1.15ms，8 线程 211k/0.94ms；默认 4（4 核）兼顾吞吐与延迟，生产低流量更关注 P50/无丢包。

### 3) 慢路径零语义变化
- 阻塞线程快路径返回 false（缓存未命中、qtype 非 A/AAAA、Views/hosts/隧道/EDNS padding/混合 ECS/模板不匹配/预取窗口等）时：
  - 原始报文 `Bytes` + 源地址 `runtime.spawn` 到 Tokio；
  - 调用 hickory 原有 `ServerContext::handle_request`（完整 header 校验、AccessControl、Request 解码、错误响应、ACL/限速/查询日志、Resolver 解析），用新增 `CaptureResponseHandler` 捕获 `MessageResponse::encode(Protocol::Udp)` 的 wire 字节；
  - 从**同一个共享 socket** `send_to` 回客户端。
- 快路径仍保留 ACL、限速（有效无限阈值时跳令牌桶锁）、统计、`trust_ecs_client` 完整 /32、/128 ECS 还原、查询日志（过载 shedding）。

## 正确性与协议验证（0.1.8 最终二进制）

- `cargo test --locked` **87 passed**（新增 `build_fast_reply_into` 复用缓冲不残留旧字节测试）；`cargo clippy --locked --all-targets -- -D warnings` 无警告。
- 冷（慢路径）/热（快路径）对照（忽略 TTL）：baidu A、www.jd.com CNAME+A、cloudflare AAAA、dns.google EDNS、gmail MX（走慢路径）、负响应、EDNS DO（AR=1/OPT class 1232）一致；混合大小写 question 原样回显（`docs/benchmarks/home-blocking-udp-correctness-0.1.8.json`）。
- OpenWrt `trust_ecs_client=true` + ACL 仅 `10.0.0.88/32`：完整 ECS/32 冷 3.98ms、热 0.21ms NOERROR（4 答案）；无 ECS/部分 ECS 均 REFUSED（RCODE 5）；面板 `/api/queries` 显示 `client_ip=10.0.0.88`、`source=cache`/`upstream`、答案与 TTL 正常（`home-blocking-udp-ecs-log-0.1.8.json`）。
- 边界协议：过短报文无响应；截断问题 FORMERR（12B）；QR=1 响应报文忽略；ANY REFUSED(5)；正常 UDP 100B/4 answers、缓存命中 91B；TCP 查询 NOERROR 100B/4 answers；SIGTERM 退出码 0 且 `cache.bin` 133B 落盘（`home-blocking-udp-protocol-0.1.8.json`）。

## 复现与数据

- 原始数据：`docs/benchmarks/home-blocking-udp-0.1.8.json`（Home/Unbound 默认/Unbound 4MiB rcvbuf 各 3 轮，含 QPS、avg/max、lost、`UdpRcvbufErrors`、CPU、RSS、线程、包大小）；`home-udp-batch-scaling-0.1.8.json`（batch 扫描）。
- 环境：Linux 6.12.122+deb13-arm64，4 vCPU VM，`nproc=4`；Home 静态 musl x86_64/aarch64 可复现；Unbound 1.26.3 配置 `/etc/unbound/nsgg-unbound4.conf`（`so-reuseport: yes`、`num-threads: 4`、`cache-min-ttl: 3600`、上游 DoT 1.1.1.1）与 `nsgg-unbound4-buf.conf`（仅加 `so-rcvbuf: 4m` 与端口 15384）。
- 结论边界：以上为缓存命中 UDP 吞吐/延迟极限对比；冷查询受上游 RTT 主导；Home RSS 41MB 高于 Unbound 32MB、进程 CPU 略高（Home 服务端 ~2.0 核 vs Unbound 4MiB ~1.8 核），但 Home 吞吐更高且带日志/统计/ECS/面板。
