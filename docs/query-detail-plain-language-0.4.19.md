# 查询日志详情通俗化（0.4.19）

## 用户反馈

展开查询日志后显示：

`查看技术细节（决策追踪） 规则: filter_aaaa 选择: local_filter Hedge: 关闭 Fallback: 关闭 缓存耗时: 0.00 ms 总耗时: 0.00 ms`

内部字段名和英文标识普通用户看不懂；同时列表里该条 AAAA 记录（本地过滤返回空）被标为「解析来源：上游」，与详情矛盾。

## 改动

1. **详情默认输出通俗说明**
   - 折叠标题：`查看这次查询的说明`（英文 `What happened with this query?`）。
   - 例如截图场景现在显示：
     - 「已按你的设置过滤 IPv6 记录（AAAA），直接返回空结果，没有向外部 DNS 查询」
     - 「耗时：本机直接处理，几乎不耗时」
   - 规则值映射：`filter_aaaa` / `hosts` / `local_forward` / `domestic_suffix` / `override_domestic` / `override_foreign` / `default_domestic` / `default_foreign` / `fallback_domestic` / `cache` / `invalid` → 完整中文句子（英文同样）。
   - 选择值映射：`local_filter` / `local_hosts` / `local_forward` / `cache_hit` / `stale_*` / `singleflight_cache` / `fastest` / `balanced:*` / `prefer_positive:*` / `consensus:*` / `hedge:*` / `primary:*` / `tunnel_fallback:*` → 自然语言；例如 `balanced:positive` = 「多个上游同时查询，采用了最快返回的有效结果」。
   - `Hedge` / `Fallback` 仅在开启时各显示一句「同时查询了备用分组」「主分组失败后使用了备用分组」，关闭时不显示。
   - 耗时只在有意义时显示：过滤/本地处理且总耗时 <0.05ms 显示「本机直接处理，几乎不耗时」；有上游耗时显示「总耗时 X（其中查询上游 Y）」；0.00ms 缓存耗时不显示。
   - 原始 `rule/selection/group/upstream/cache_ms/upstream_ms/total_ms` 折叠到内部二级「查看排查用的原始字段」，不影响普通用户阅读。
2. **修正来源标签**
   - `querylog.rs` 新增 `source_from_trace()`：`filter_aaaa/local_filter`→`local_filter`；`hosts/local_hosts`→`local_hosts`；`local_forward`→`local_forward`；缓存类 selection/rule `cache`→`cache`；其余仍按 `cache_hit ? cache : upstream`。
   - `build_query_entry` 优先使用 `source_from_trace`，再回退 `cache_hit`/`upstream`。列表/详情显示本地过滤/本机记录/本地网络；来源筛选下拉新增三项。
   - 诊断测试 `renderDnsTest` 的来源/规则/分组/选择也改用通俗文案。
3. **i18n**：新增 41 键（`trace_rule_*`、`trace_sel_*`、`trace_plain_*`、`trace_time_*`、`trace_group_*`、`src_local_*`），中英各 559 键无重复。
4. **测试**：`trace_source_classifies_local_and_cache_entries`；`cargo test --locked` **163 passed**；`node --check` 通过；Linux clippy 0。

## 发布

- 0.4.19；三平台构建 + Release 32 资产；办公室 Windows 已升级（保留用户管理员密码/配置）。
