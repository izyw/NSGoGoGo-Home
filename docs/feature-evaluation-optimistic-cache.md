# 乐观缓存（Optimistic Cache）调研与实现（0.2.9 实现，0.3.0 改为手动开关）

日期：2026-12-26。对标 AdGuard Home 的 `cache_optimistic`，在 NSGoGoGo Home 既有 `stale_policy`/`stale_secs` 基础上补齐真正差距。

## 1. AdGuard Home 的乐观缓存到底是什么

据 AdGuard Home Wiki（Configuration → DNS cache settings）与 dnsproxy 默认值、公开 issue #8596/#7131/#8435：

- `cache_optimistic`（v0.107.0 起）：缓存条目 TTL 过期后仍从缓存直接返回旧答案，并在后台向真实上游刷新；默认关闭。
- 过期命中返回的答案 TTL 默认 **10 秒**（`cache_optimistic_answer_ttl`，v0.108.0-b.5 起；此前 60 秒）。
- 过期条目的最长保留时间默认 **12 小时**（`cache_optimistic_max_age = 12h`，dnsproxy `DefaultOptimisticMaxAge`）。
- 每次过期命中由 dnsproxy 的 short flighter/singleflight 触发一次后台刷新；刷新结果覆盖缓存，刷新失败仍可继续返回旧值直到 12 小时窗口结束。
- **没有主动扫描缓存**：只有客户端再次查询过期条目才触发刷新；未命中的过期条目会一直保留到被替换/淘汰/超过 max age，不主动回源。

## 2. NSGoGoGo Home 0.2.8 已有的能力与差距

| 能力 | AdGuard Home 乐观缓存 | Home 0.2.8（旧） |
|---|---|---|
| 过期立即应答 + 后台刷新 | ✅ `cache_optimistic` | ✅ `stale_policy=immediate`（0.1.4 起默认） |
| 后台刷新去重 | ✅ singleflight | ✅ 每键 5 秒最小刷新间隔 + 刷新并发信号量 |
| 过期条目最长保留 | **过期后 12 小时** | **过期后仅 10 分钟**（`stale_secs=600`） |
| 过期应答 TTL | **10 秒** | 30 秒 |
| 重启后过期条目 | 不持久化（内存） | 快照只存新鲜条目，过期条目重启即丢 |
| 主动刷新 | 无 | 新鲜期尾段预取（可选） |

**关键差距不是“过期仍应答”本身，而是“过期后还能保留多久”与“跨重启是否耐用”**：

- 家庭常见域名 TTL 只有 60–300 秒。若两次访问相隔 1 小时，Home 旧默认下条目在过期 10 分钟时已被 Moka 清除，下次查询只能冷回源等待上游；AGH 12 小时保留则直接 0.x ms 返回旧值并后台刷新。
- 上游故障/断网/重启时，旧快照丢弃过期条目，重启后只能 SERVFAIL 或等超时；乐观快照可在重启后立即给出最后一次已知答案并后台重试。
- 过期应答 TTL 30 秒会让下游客户端/应用把旧记录再缓存 30 秒；10 秒与 AGH 一致，降低陈旧风险。

## 3. 实现（0.3.0 修正为默认关闭的手动开关）

**0.3.0 修正**：0.2.9 曾把 12 小时/10 秒默认值直接启用，未提供总开关，不符合 AdGuard Home 默认关闭的语义。0.3.0 新增 `[cache].optimistic`（默认 `false`），并在面板「配置与调试 → DNS 缓存 / 乐观缓存」提供开关与保留小时数/应答 TTL 设置。关闭时有效 stale 窗口为 0：过期条目不再应答、不写入快照；开启后才使用下文能力。测试与性能数据基于开启乐观缓存对比；0.3.0 E2E 额外验证关闭时过期 + 上游故障返回 SERVFAIL，开启时返回 NOERROR 旧答案。

不改热路径结构（新鲜命中仍走既有 wire 模板快路径，0 分配拷贝/TTL 修补不变）：

1. 手动开关与默认值：`cache.optimistic` 默认 false；开启后 `stale_secs` 默认 43200、`stale_reply_ttl_secs` 默认 10。`stale_policy=immediate`；用户配置里显式写的值不会被覆盖。
2. 快照格式 `NSGGOC02` → **`NSGGOC03`**：每条写入 `ttl` 与 `elapsed_secs`（已过去时间），加载时用 `Instant::now() - elapsed` 恢复真实年龄；仍在 `ttl + stale_secs` 内的过期条目原样恢复为乐观条目（立即 miss fresh、hit stale 并后台刷新）。旧 `NSGGOC01` 仍忽略，`NSGGOC02` 按旧语义兼容加载。
3. Moka 过期时间 `EntryExpiry::remaining` 改为 `ttl + stale_secs - 已过去年龄`：从快照恢复的条目不会因为“插入时刻重置”而多占容量。
4. 模板 `config/home.toml.example`、`openwrt/config.toml` 同步；OpenWrt 仍不写 flash（无 persist_path），但内存乐观窗口同样 12 小时。
5. **边界/权衡**：
   - 过期条目现在会在有界缓存（100,000 条 / 64 MiB）里多留最多 12 小时，高基数场景下会更早触发 LRU 淘汰；如果内存/缓存容量很紧，可把 `stale_secs` 调回较小值（如 3600）。
   - 快照文件可能包含窗口内过期条目（Linux 默认启用 `persist_path`；OpenWrt 不启用），体积受 `max_entries`/`max_bytes` 限制；`persist_interval_secs` 默认 60 秒。
   - 过期答案本质上是旧数据；`stale_reply_ttl_secs=10` 缩短客户端暴露时间；若偏好新鲜度可用 `stale_policy=verify`。

## 4. 验证

### 4.1 单元测试

`cargo test --locked`：**118 passed**。新增 `optimistic_stale_served_and_persisted_across_restart`：
- 构造 TTL=100s、已过去 150s 的条目（过期 50s）→ 新鲜命中为空、`get_stale` 命中且应答 TTL=10；
- 保存 NSGGOC03 快照并加载到新 `DnsCache` → `loaded=1`，仍可 stale 命中且 TTL=10。

### 4.2 端到端 A/B（真实 Home 进程 + mock 上游；结果 `docs/benchmarks/optimistic-cache-e2e-0.2.9.json`）

测试中使用 TTL=1s、`stale_reply_ttl_secs=7` 以便秒级复现（窗口 1s vs 10s 为缩放模型，对应生产旧 600s vs 新 43200s）；0.3.0 中 `optimistic=false` 时即使 `stale_secs=10` 也不返回旧值：

| 场景 | 结果 |
|---|---|
| 0.3.0 `optimistic=false`，`stale_secs=10`，预热后等 2.3s、上游故障 | **SERVFAIL**（关闭时窗口为 0） |
| `optimistic=true, stale_secs=1`（短窗口），同条件 | **SERVFAIL**（2.06ms），旧条目已超出短窗口 |
| `optimistic=true, stale_secs=10`（乐观窗口），同条件 | **NOERROR 203.0.113.88，TTL=7，1.3ms**（旧条目秒回） |
| 旧 0.2.8：过期 1.3s 后 SIGTERM 快照 → 上游故障重启 | `cache.bin` 仅 12B（0 条），重启 `loaded=0`，查询 **SERVFAIL** |
| 新 0.2.9：同条件 | `cache.bin` 121B（1 条），重启 `loaded=1`，查询 **NOERROR 203.0.113.88，TTL=7，1.1ms** |

### 4.3 性能对照（0.2.8 vs 0.2.9 正式包，4 vCPU ARM64 回环，本机 mock 上游，2 轮交替）

| 指标 | 0.2.8 | 0.2.9 | 说明 |
|---|---:|---:|---|
| 新鲜命中 UDP q1000 QPS（3s 两轮） | 289,865 / 283,791（均值 286,828） | 283,192 / 288,824（均值 286,008） | 差异 -0.3%，在噪声内；均为 0 丢包、上游查询 21→21（无额外回源） |
| 新鲜命中 TCP q200 QPS | 259,995 / 251,073（均值 255,534） | 261,766 / 248,009（均值 254,888） | 差异 -0.25%，在噪声内；均 0 丢包 |
| 过期命中（上游故障，100 次顺序） | P50 0.263ms / P95 0.598ms / 平均 0.442ms | P50 0.252ms / P95 0.335ms / 平均 0.273ms | 均返回 NOERROR 旧答案；过期命中走慢路径，耗时同量级，无回退 |

结论：新鲜命中热路径与 0.2.8 相同（缓存保留窗口/持久化格式改动不触及 fast path），吞吐在测量噪声内一致；过期命中在 0.25ms 级响应，相比短窗口冷回源（0.2.8 重启场景实测 SERVFAIL / 公网冷查询数十至数百 ms）显著提升可用性与速度。原始数据见 `docs/benchmarks/optimistic-cache-perf-0.2.9.json`，完整说明见 `docs/performance-optimistic-cache-0.2.9.md`。

## 5. 结论

- **值得加入，已加入并改为默认关闭的手动开关（0.3.0）**。Home 原本已有 `immediate` 语义；0.2.9 把保留窗口、过期 TTL、跨重启持久化三点对齐 AGH，0.3.0 补齐 AGH 同样默认关闭的总开关与面板设置入口，真实提升开启后的“隔一段时间再访问”命中速度与断网/重启耐用性，且不增加新鲜命中热路径开销。
- 不建议照搬 AGH 的“缓存条目无限保留直到被替换”语义；Home 保留有界窗口 + 容量上限，避免过期条目无限占用内存。
