# 依赖最小补丁说明（hickory-net / hickory-server 0.26.4）

NSGoGoGo 默认锁定 hickory 0.26.4。上游存在几处会直接限制 DoH3 性能或把可解释的 DoH 请求错误变成连接重置的问题，因此把这两个 crate 以最小改动放入 `vendor/`，并通过 Cargo.toml 的 `[patch.crates-io]` 指向本地副本：

```toml
[patch.crates-io]
hickory-net = { path = "vendor/hickory-net" }
hickory-server = { path = "vendor/hickory-server" }
```

两仓库的原 MIT/Apache-2.0 许可证文件均保留在对应 `vendor/*` 目录中。补丁只改下列文件，其余代码未改。

## 1. DoH3 每连接并发流上限（vendor/hickory-net/src/h3/mod.rs）

- 上游 `max_concurrent_bidi_streams` 写死为 **3**，Quinn 服务端每连接最多允许 3 个并发请求流，DoH3 高并发时明显排队。
- 本地补丁改为 **128**（非单向流；H3 控制/QPACK 单流仍保持原值）；隧道优先使用同一条 QUIC 连接承载并发 DNS 流，实测 96 并发无错误。
- 实测（旧 VPS，4 条连接 × 20 并发流 × 3 轮，240 请求，全部缓存命中）：

| 指标 | 上游原值 | 本地补丁 |
|---|---:|---:|
| 总耗时 | 5.35s | 1.45s |
| 吞吐 | 44.8 QPS | **165.0 QPS（约 3.68×）** |
| 批次 P50 | 72.67ms | **6.81ms** |

## 2. DoH3 长连接请求上限（vendor/hickory-server/src/server/h3_handler.rs）

- 上游 `max_requests = 100`，长寿命 DoH3 连接每 100 个请求就被服务端主动关闭，客户端必须重连，破坏连接复用收益。
- 本地补丁改为 **1,000,000**；连接仍有 QUIC 空闲/握手超时保护。
- **空闲等待超时修复（0.1.4）**：原实现用握手超时 `5s` 作为 `connection.accept()` 的等待超时，导致任何 DoH3/隧道连接空闲 5 秒就被强制关闭并 GOAWAY。现改为长等待（1800 秒兜底），实际死连接由 QUIC `max_idle_timeout(30s)` + 客户端 keepalive(25s) 回收；实测 H3 隧道连接空闲 40 秒后仍复用同一 QUIC 会话，无需重新握手。请求体读取仍保留原 `handshake_timeout` 限制。
- 实测：单条 DoH3 连接连续 12 轮 × 12 并发 = **144/144 成功**，无连接关闭、无日志 WARN；96 并发 H3 隧道查询全部成功。

## 3. DoH HTTP/2 非法请求明确返回 HTTP 错误（vendor/hickory-server/src/server/h2_handler.rs）

- 上游收到错误路径、方法、Content-Type/Accept 不满足或畸形小报文时，多数情况直接丢弃 H2 流，客户端只看到 `RST_STREAM (CANCEL)`，难以排障。
- **空闲长连接修复（0.1.4）**：原实现同样用握手超时 5 秒等待 `h2.accept()`，导致 HTTP/2 长连接空闲 5 秒即被服务端 GOAWAY；现改为 1800 秒兜底等待，客户端 HTTP/2 keepalive ping(25s) 维持连接，死连接由 TCP keepalive/客户端关闭回收。隧道 H2 回退连接因此可长期复用，不再每次查询重新 TLS 握手。
- 本地补丁：
  - 对 `h2::message_from` 错误进行分类，返回 `404`（路径）、`405`（方法）、`415`（Content-Type）、`406`（Accept）、`400`（其他坏请求）、`408`（读取超时）；
  - 对小于 12 字节或 QR=1（响应报文）的 DoH body，在进入 hickory 前返回 `400 bad DoH request`；
  - 日志级别由 WARN 降为 DEBUG，避免扫描刷日志；真实发送错误仍返回 HTTP 状态。
- 实测（`realtest/functional.py`，17/17 通过）：
  - 错误路径 → `404 DoH endpoint not found`
  - 畸形 body `b"bad"` → `400 bad DoH request`
  - PUT → `405 method not allowed`
  - 缺少 Content-Type → `415 Content-Type must be application/dns-message`
  - 缺少 Accept 仍按 RFC 8484 拒绝（返回 406）；正常 DoH 客户端必须带 `Content-Type` 与 `Accept: application/dns-message`（或 `*/*`）。
- 安全加固（本轮 P1）：DoH3 也强制校验请求路径：`h3_handler.rs` 将 `POST` 路径与 `doh_path` 比较，不匹配返回 HTTP `404` 并结束流（原先只有 DoH HTTP/2 校验）。未改其他 H3 配额；路径不是认证凭据，仍依赖 ACL。 
- DoH3 `max_requests` 仍为安全前提下的大值（长连接复用），具体值见第 2 节。

## 4. 非行为性的告警抑制（vendor/hickory-net/src/tls.rs）

- 仅给 rustls 0.23.49 的 `crypto::ring::default_provider()` 调用加 `#[allow(deprecated)]`，避免编译时提醒“no post-quantum algorithms”淹没真实告警；加密后端与行为完全不变（仍为 ring）。

## 5. QUIC/DoQ 来源验证与资源上限（P1 加密加固）

- `vendor/hickory-net/src/quic/quic_server.rs`：对未验证来源地址且在可重试窗口内的 QUIC 连接主动 `retry()`，要求客户端证明地址可达后再进入握手，降低伪造源地址/握手 CPU 放大；仍保留 5 秒握手超时。
- `vendor/hickory-net/src/quic/quic_config.rs`：DoQ 每连接并发双向流从默认 100 限制到 16，空闲连接 30 秒超时，单向流为 0、停用 datagram；保留 H3 路径/流上限补丁。
- `vendor/hickory-server/src/server/mod.rs`：DoQ RFC 9250 要求线上 DNS ID=0，`QuicResponseHandle` 会把响应 ID 置 0；原先收到非法非零 ID 的客户端会在 debug 构建触发 `debug_assert_eq!(request_id, response_id)` panic。现仅对非 QUIC 协议断言，DoQ 对非法非零 ID 不发断言崩溃（响应仍按 RFC 置 0），服务存活并继续处理正常请求。
- 未增加按 IP 的 TLS/QUIC 握手频率令牌桶；已有握手超时、并发流/空闲上限、连接/内存上限和服务端 QUIC Retry，真实洪泛建议在云/主机防火墙层限速。

## 升级/同步流程

升级 hickory 版本时：

1. 重新复制新版本 `hickory-net` / `hickory-server` 到 `vendor/`；
2. 按上述各点（性能补丁 + P1 安全补丁）重放补丁（先看上游是否已修复对应限制）；
3. 执行 `cargo test --locked`、`cargo clippy --locked --all-targets`；
4. 在旧 VPS 或测试机执行 `realtest/functional.py`、`protocol_load.py`、`h3_long_conn.py`，确认 DoH3 吞吐、144 请求长连接、DoH 错误状态码均未回退。
