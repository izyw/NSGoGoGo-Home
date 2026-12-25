# Home 0.1.9 TCP 阻塞连接数据面 + wire 快路径：全面对比 Unbound

## 结论（4 vCPU ARM64 同机回环，19 域名 TTL≥120s 预热命中，上游 1.1.1.1，`dnsperf -m tcp -c20 -T2 -l6`，Home 默认含查询日志+统计+ECS，3 轮均值）

| 实现 | q20（在途 20）QPS / avg | q200（在途 200）QPS / avg | q1000（在途 1000）QPS / avg | 丢包 |
|---|---:|---:|---:|---:|
| **Home 0.1.9 默认（TCP 阻塞线程 + wire 快路径）** | **93,617 / 0.100 ms** | **197,338 / 0.367 ms** | **237,942 / 1.073 ms** | **0** |
| Unbound 4 线程（TCP） | 73,997 / 0.197 ms | 156,178 / 0.890 ms | 214,635 / 3.689 ms | 0 |
| Home 0.1.8 旧版（hickory 异步 TCP 慢路径） | 36,781 / 0.393 ms | 104,503 / 1.674 ms | 183,165 / 4.964 ms | 0 |

- Home 0.1.9 对 Unbound 4 线程：**q20 QPS +26.5%、延迟 -49.2%；q200 QPS +26.4%、延迟 -58.8%；q1000 QPS +10.9%、延迟 -70.9%**，全部 0 丢包、100% NOERROR。
- 对 0.1.8 旧版：q20 QPS +154.5% / 延迟 -74.6%；q200 +88.8% / -78.1%；q1000 +29.9% / -78.4%。
- 同机 UDP 未回退：0.1.9 最终构建单轮复测 `q1000 UDP 281,723 QPS / 1.392 ms / 0 lost`（0.1.8 三轮均值 280,032 / 1.217 ms；均为 Home 默认日志+统计+ECS）。

## 0.1.8 TCP 慢在哪里

1. 走 hickory `handle_tcp` → 每请求 `handle_raw_request`：完整 `Request/Message` 解码、`Arc`/名称克隆、`Resolver` 通用路径（缓存命中仍构造 `Message` + `restore_client_header`）、`MessageResponseBuilder` 编码、`Message` clone 交给查询日志（慢路径 `record` 展开应答）；命中没有任何 wire 模板复用。
2. 每个连接在 `TimeoutStream<TcpStream>` 状态机中按「读长度(1~2 syscall) → 回调 → 写长度+内容（分段 write/flush）→ 再读」串行推进；无 `TCP_NODELAY`，小应答受 Nagle/延迟 ACK 影响；异步调度/通道额外增加往返延迟。
3. 低并发 `q20` 只有 20 个连接串行往返，单连接 RTT 被上述开销放大：0.393ms vs Unbound 0.197ms。

## 0.1.9 实现

### 1) 每连接阻塞线程（`src/home_dns.rs`）
- Tokio `TcpListener` 只负责 accept；每个连接 `into_std()` 后设置 `TCP_NODELAY=true`、4 MiB 收发缓冲、读超时 5s / 写超时 10s，随后 `std::thread::Builder` 启动独立线程 `nsgg-tcp`（512 KiB 栈；全局上限 `MAX_TCP_CONNECTIONS=256`，超限拒绝；非法源地址拒绝；accept 错误 10ms 退避）。
- 连接线程用 16 KiB `BufReader<&TcpStream>` 批量读 2 字节长度前缀 + 原始 DNS 查询，避免每查询多次 `read`；查询/应答/frame 缓冲在线程内复用。
- 命中：`Resolver::fast_tcp_reply_into` 写入复用 `reply`（零堆分配，除既有 CacheKey/Arc），前置 2 字节长度写入复用 `frame`，单次 `write_all` 回包；保持 pipelined 请求顺序。
- 未命中/复杂：复制原始查询到 Tokio 任务执行 `RequestCapture::handle_tcp_to_bytes`（hickory 完整流水线），连接线程通过 `sync_channel` 等待（15s 上限），按顺序写回全部响应后继续读下一请求。

### 2) 复用 UDP 快路径（`src/fastpath.rs` / `src/resolver.rs`）
- `fastpath::build_fast_reply_into_limit(template, raw, meta, elapsed, max_payload, out)`：UDP 走原客户端 EDNS/512 上限；TCP 用 65535 上限（`Resolver::fast_tcp_reply_into`）。TTL 修补、ID/flags/question 回显、EDNS 模板选择完全复用 0.1.7/0.1.8 逻辑。
- `Resolver` 抽出 `try_fast_reply_into(..., tcp: bool)` 公共流程：视图/本地 hosts/隧道、A/AAAA、EDNS padding、全分组 ECS 条件、ACL、限速（有效无限阈值时跳过）、缓存新鲜命中（含 ECS scope）、预取窗口回退、指标与 `LogSummary` 查询日志均与 UDP 一致。
- hickory `RequestHandler` 新增 `fast_tcp_response` / `fast_tcp_response_into` 默认方法；`handle_tcp` 异步路径也加入相同 hook（保持通用 API 一致性）。Home 实际 TCP 数据面使用阻塞线程直接调用 resolver 快路径。

### 3) 慢路径零语义变化（vendor hickory）
- `CaptureResponseHandler` 增加 `protocol` 字段（UDP/TCP 分别用对应 `MessageResponse::encode` 上限与截断语义）。
- 新增 `Server::capture_handle() -> RequestCapture<T>` 与 `RequestCapture::handle_tcp_to_bytes(raw, src)`：内部调用原 `ServerContext::handle_request(Bytes, src, Protocol::Tcp, capture)`，完整保留 hickory header 校验、AccessControl、FORMERR/REFUSED、hickory 请求解码、ForwardHandler ACL/限速/日志/Resolver/EDNS/上游失败处理。
- TCP 查询日志复用同一 `QueryLog`：快路径投递 `Arc<LogSummary>`，慢路径走 ForwardHandler 原记录；ECS `trust_ecs_client` 在 `parse_fast_query` 与 `handle_request` 都生效。

## 正确性/协议验证（0.1.9 最终构建）

- `cargo test --locked` **87 passed**；`cargo clippy --locked --all-targets -- -D warnings` 无警告。
- 单连接冷/热：baidu TCP 冷 7.32ms（4 答案）→ 热 0.18ms（4 答案）；MX（慢路径 5 答案）、AAAA、EDNS DO（AR=1/OPT）、负响应（SOA）、混合大小写 question、ANY REFUSED(5)、截断问题 FORMERR(1) 均正确；12 条 pipelined 查询 ID 顺序 100..111 全部对应。
- OpenWrt `trust_ecs_client=true` + ACL 仅 `10.0.0.88/32`（TCP）：完整 ECS 冷 4.07ms/热 0.33ms NOERROR（4 答案）；无 ECS/部分 ECS REFUSED(5)；面板查询日志 `client_ip=10.0.0.88`、`source=cache/upstream`。
- UDP/TCP 共存：最终构建 UDP 冷/热正常、TCP 面板日志正常；`SIGTERM` 退出码 0、缓存快照 133B；TCP 慢路径/畸形报文/无效 QR 与 hickory 原行为一致。
- 数据：`docs/benchmarks/home-tcp-blocking-0.1.9.json`（3 轮完整 QPS/延迟/CPU/RSS/线程）、`home-tcp-blocking-{correctness,ecs-log,protocol,validate}-0.1.9.json`。

## 取舍与边界

- 每 TCP 连接一个 OS 线程：家用/OpenWrt 场景连接数少，换来低延迟与实现简单；上限 256 防止线程无限增长；读超时 5s 自动回收空闲连接。
- 单连接内慢查询会阻塞该连接后续请求（与原 hickory 顺序处理一致），不影响其他连接；Home 实际多为缓存命中。
- RSS：TCP 20 连接时约 59–63 MB（0.1.8 UDP 约 41 MB）；Unbound 4 线程约 32 MB。Home 仍含查询日志/统计/ECS/面板。
- 环境注意：测试期间曾遇同机其他 profile 的 Rust 交叉编译占用 1 核，导致 TCP 与 Unbound 数据同时下跌；最终数据在负载空闲时复测（`load` 无 CPU 竞争），3 轮稳定。
