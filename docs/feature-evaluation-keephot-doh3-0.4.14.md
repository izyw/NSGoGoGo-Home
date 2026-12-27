# 0.4.14 评估：热点站点保持热缓存（keep-hot）与 DoH3 国内上游

## 结论

- **keep-hot：采纳为默认关闭的手动开关**（Settings → 缓存设置卡片，`[performance].keep_hot`）。办公室 Windows 11 上以 mock 上游做同环境实测：近 TTL 回访时把 4 次冷解析等待（每次约 46ms）变为 1–2ms 命中，32 秒窗口内上游查询只从 5 次增加到 6 次；访问间隔远大于 TTL 时刷新次数占比会上升，因此不默认开启，且加入「停止访问约 2 个 TTL 后停止刷新」与最多 64 个热 key 的上限。
- **DoH3：不新增一键预设、不改变默认**。办公室隔离实例实测 AliDNS DoH3 可用，但热查询中位延迟与 AliDNS DoH（HTTP/2）相差约 0–3.6ms（在抖动内），冷首查也不稳定；DNSPod / 360 在测试网络下 DoH3 超时或拒绝连接；且 UDP 443 在部分网络被封。保留已有 `protocol="doh3"` 供进阶用户手动配置。

## 1. keep-hot 设计与参数

- 配置（`PerformanceConfig`，全部热重载）：
  - `keep_hot = false`（默认关闭；手动在面板设置页「热点站点保持热缓存（进阶）」开关）
  - `keep_hot_window_secs = 120`（判定时间窗，默认 2 分钟；范围 1–86400）
  - `keep_hot_min_hits = 3`（窗口内访问/命中达到 3 次才进入热缓存；含首次未命中；范围 1–100）
  - `keep_hot_min_ttl_secs = 30`（原始 TTL 小于该值不保持热缓存；避免极短 TTL 放大上游）
  - `keep_hot_max_keys = 64`（最多同时保持的热 key 数，1–1024；超出按最久未访问淘汰）
- 行为：只对已经进入缓存且最近被访问过的 key 工作；在 TTL 最后 5%（`(ttl/20).clamp(2,10)` 秒，至少 2 秒）由 1 秒 tick 的后台任务调用 `spawn_refresh(..., RefreshReason::KeepHot)`。刷新成功后写回新鲜缓存；**不返回过期答案**（与乐观缓存无关），父请求路径不阻塞。若距离上次访问超过约 2 个原始 TTL，停止后台刷新；窗口结束后命中数清零；关闭开关时清空 tracker。复用现有 `refresh_attempts` 5 秒去重、`refresh_limiter` 32 并发与 `background_refresh_preferred` 策略。
- 实现位置：`src/resolver.rs`（`KeepHotState`/`HotEntry`、`record_keep_hot_query`、`touch_keep_hot`、`spawn_keep_hot_loop`、`run_keep_hot_tick`、`keep_hot_lead`）、`src/cache.rs::peek_fresh_meta_scoped`、`src/config.rs`、`src/main.rs`、`assets/home.html`（`#cfgKeepHotCard` 与 TOML 行编辑）、`config/home.toml.example`。
- 单元测试：`keep_hot_defaults_false_and_validates_ranges`、`keep_hot_lead_is_5_percent_between_2_and_10_seconds`、`peek_fresh_meta_does_not_count_hits_or_decode`；总数 **160 passed**。

### 办公室同环境实测（mock 上游）

目的：把 TTL 缩短避免等待数分钟，其余路径与真实部署一致。Windows 11 上两个隔离 Home 实例（同版本候选 exe，`--server` 高 ports 15361/15362），共同指向本机 mock UDP 上游 `127.0.0.1:15355`：每次上游查询延迟 35ms、应答 A `1.2.3.4`、TTL=7s；`prefetch=false`；测试实例配置 `keep_hot_window_secs=30, keep_hot_min_hits=3, keep_hot_min_ttl_secs=2, keep_hot_max_keys=8`（缩放到 7s TTL 以便 32 秒完成；算法与默认参数一致）。客户端按时刻 0 / 1.2 / 2.4 / 8 / 16 / 24 / 32 秒访问同一域名。

| 变体 | 各次访问客户端耗时 (ms) | 上游查询总数（32s） | 说明 |
|---|---|---:|---|
| 保持热缓存 ON | 43, 2, 1, 2, 0, 1, 0 | 6 | 首次 43ms 冷查询；其后 4 次间隔 8s 的回访全部命中 0–2ms（首轮 48ms 构建为 49,2,2,2,1,1,1，模式一致） |
| 保持热缓存 OFF | 42, 1, 0, 46, 48, 46, 48 | 5 | 每次超过 7s TTL 后回访都需回源，等待约 46–48ms（首轮 45,1,1,46,47,46,47） |

- 获益：后 4 次回访共消掉约 **180ms** 客户端等待（每次约 44–46ms）。代价：多 1 次后台上游查询（+20%），因为它仅在 TTL 将尽时刷新，且 8s 回访略大于 7s TTL。
- 边界：如果访问间隔远大于 TTL，后台刷新次数相对实际访问次数会变多；所以默认关闭、UI 明示「会产生额外上游查询」，并限制 TTL<30s 不刷新、无访问约 2×TTL 停止、最多 64 热 key。若访客几乎不再回访，窗口内最多浪费少量后台查询后自动停止。
- 与乐观缓存区别：keep-hot 从不返回过期应答（严格新鲜）；若用户想要「过期也秒回」应改用已有的乐观缓存开关（默认也关闭）。

## 2. DoH3 国内上游评估

办公室隔离实例（0.4.13）分别配置 `ali_h3`（`protocol="doh3"`）与 `ali_h2`（`protocol="doh"`）指向同一 `https://dns.alidns.com/dns-query`，通过本机 UDP 发唯一 NXDOMAIN 域名触发真实上游查询（避免缓存命中干扰），每个变体多轮、每轮 1 次冷启动首查 + 15 次热查询；所有查询成功（rcode=3、0 回答）。

| 轮次 | AliDNS DoH3 首查 / 热查询中位 | AliDNS DoH(H2) 首查 / 热查询中位 |
|---|---:|---:|
| 第 1 轮（6 次） | 63.5ms / — | 96.2ms / — |
| 第 2 轮（15 次） | 66.6ms / 38.4ms | 80.9ms / 38.3ms |
| 第 3 轮（15 次） | 56.7ms / 35.2ms | 58.4ms / 38.8ms |

- 热查询中位差 0.1–3.6ms，属于网络抖动范围；首查（含 QUIC 握手预热）差异不稳定（H3 先慢后快、H2 首轮 96ms 但后续 58–81ms），且 Home 默认启动 `prewarm` 会提前建立连接。
- 支持性（Docker 开发容器 curl --http3-only 测网；办公室实例测试 AliDNS 可用）：AliDNS DoH3 可用；DNSPod `doh.pub`、360 `doh.360.cn`/`1.12.12.12` 在测试网络 DoH3 超时/拒绝；并非所有国内公共 DNS 支持 HTTP/3。
- 风险与结论：UDP 443 在部分公司/校园/运营商网络会被封，若设为默认/推荐可能失败；现有 Home 已支持手动 `protocol="doh3"`，不新增快捷候选、不把任何域名切换为 DoH3。若未来国内 DoH3 普遍支持且在更多网络实测有稳定 >5ms 收益，再评估只作为「可选」候选。

## 复测方法

- keep-hot：准备 mock UDP 上游（35ms 延迟、TTL 7s）+ 两个隔离 Home 配置（`prefetch=false`，一个 `keep_hot=true` 一个 `false`，`keep_hot_min_ttl_secs=2`、`keep_hot_window_secs=30`），客户端固定时刻发 UDP DNS 查询并统计上游收到的查询数和各次耗时；测完删除隔离进程/任务。真实浏览器整页不需要做 A/B：keep-hot 只改变重复回访的 DNS 等待，不做缓存命中热路径/CDN 选择改动。
- DoH3：两个隔离 Home 实例同一上游 URL 但协议 doh3 vs doh，客户端发唯一名字（避免缓存），对比首查/热查询；同时用 `curl --http3-only --data-binary @query.bin https://<endpoint>/dns-query` 检查支持性。注意测试后清理临时任务与数据目录。
