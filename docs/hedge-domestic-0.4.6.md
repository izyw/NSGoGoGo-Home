# 国内路由 hedge（0.4.6）

## 行为

- 配置项：`[performance].hedge_domestic = true`（默认开启）；`[performance].hedge_delay_ms = 300`（默认）。
- 国内域名请求先由国内主组处理（默认最多 2 个上游并发，EWMA 健康排序）。
- 当主组超过自适应延迟（`2 × EWMA + 50ms`，夹在 `[100ms, hedge_delay_ms]` 内；主组无样本时为 `hedge_delay_ms`）仍未返回时，才并发启动国外备用组；先返回有效结果的一方胜出。
- 主组快速返回（一般国内冷查询 5–60ms）时不会启动备用组，行为与之前一致。
- 关闭：`[performance]` 中设 `hedge_domestic = false`，恢复“国内主组失败后才 fallback”的严格模式。
- 追踪/日志：`selection` 显示 `hedge:primary:*` / `hedge:secondary:*`，`hedge=true`；若备用组多次抢先，主组上游累计 hedge 失败并计入熔断，避免每次都等 hedge 延迟。

## 风险与边界

- 备用组是国外组（走国外上游/代理），国内域名长尾时可能拿到与国内组不同的 CDN 结果（通常两者都通达，但极端情况可能返回海外 CDN IP）；对 CDN 敏感的用户可关闭 `hedge_domestic`。
- 开机前（Windows 后台服务、未登录桌面）时 v2rayN 等代理未启动，国外备用组可能不可用；不影响国内主组正常应答。

## 真机 A/B（2026-12-26，办公室 Windows 11）

用独立 Home 0.4.6 测试实例（`127.0.0.1:15361`，面板 18461，独立数据目录，不影响生产），本地 Node UDP Mock 上游：

| 变体 | 国内主组 | 国外备用组 | 10 个冷查询 `*.baidu.com` |
|---|---|---|---|
| `hedge_domestic=false` | UDP 延迟 600ms | UDP 0ms | p50 606.6ms / p95 624.5ms，10/10 NOERROR |
| `hedge_domestic=true` | UDP 延迟 600ms | UDP 0ms | 前 3 条 336.1 / 321.2 / 327.4ms，随后主组 3 次 hedge 失败熔断，余下 2.8–15.5ms；p50 14.6ms / p95 336.1ms，10/10 NOERROR |

（前 3 条耗时 ≈ 300ms hedge 延迟 + 快备用组 20–35ms；熔断后国内组直接失败回退备用组，故余下 2–15ms。此测试验证 hedge 路径与熔断，不代表正常国内网络每次都需 300ms；正常国内上游快速返回时不触发备用组。）
