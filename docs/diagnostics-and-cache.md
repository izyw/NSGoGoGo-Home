# 高级 DNS 诊断与缓存条目管理（0.3.5+）

两项功能都在网页面板的「设置」页，按需使用、默认不改变任何解析设置。

## 高级 DNS 诊断工具箱

位置：「设置 → 高级 DNS 诊断工具箱」（可折叠，位于「测试域名解析」下方）。

### 支持的查询

- 记录类型：`A / AAAA / HTTPS / TXT / MX / CNAME / SVCB / NS / SOA / SRV / CAA / PTR`
- `PTR` 可直接输入 IPv4 / IPv6 地址，自动转换为 `in-addr.arpa` / `ip6.arpa` 反向名。
- 输入域名只允许 ASCII 字母、数字、连字符、下划线与点，最长 253 字符。

### 三种查询方式

| 方式 | 行为 | 对缓存/日志/健康统计的影响 |
| --- | --- | --- |
| 按当前分流（不读缓存） | 按当前规则选定国内/国外分组，走正常的响应选择（balanced/fastest/prefer_positive/consensus）、hedge、fallback；本机 `hosts` 与 `[local_forward]` 也会按真实优先级处理 | 不读/不写 DNS 缓存，不写查询日志；作为一次真实上游查询，会更新上游正常成功/失败统计（与业务查询一致） |
| 并发对比对应分组的全部上游 | 按域名路由到的分组，同时查询组内每个上游（最多 64 个），结果显示顺序固定为配置顺序，并标记最快的可用上游 | **只读诊断通道**：不更新 successes/failures、EWMA、熔断器或延迟直方图；不读/不写缓存，不写查询日志 |
| 指定一个上游 | 只查询选定的上游，适合验证某个上游/代理是否可用 | 同上，只读诊断通道 |

### 结果内容

- 规则、分组、选择语义、是否使用 hedge/fallback、总耗时
- 每个上游：协议、RCODE、耗时、错误信息、应答记录（最多显示前 64 条，`answers_total` 保留总数）
- 单条诊断结果可一键复制为纯文本
- 诊断 API 返回结构化 JSON（`POST /api/dns/diagnose`），不用 HTML 拼接；对比并发任务使用 Tokio `JoinSet`，任一上游慢不阻塞其它上游结果，整体等待最慢的可用超时

### 请求/响应示例

```json
POST /api/dns/diagnose
{"name":"example.com","type":"A","mode":"compare"}
```

```json
{
  "ok": true,
  "name": "example.com",
  "type": "A",
  "mode": "compare",
  "report": {
    "mode": "compare",
    "rule": "default_foreign",
    "group": "foreign",
    "selection": "compare_all",
    "attempts": [
      {"upstream":"cloudflare","protocol":"doh","ok":true,"rcode":"NOERROR","latency_ms":5.1,
       "answers":[{"name":"example.com.","type":"A","ttl":300,"value":"104.20.23.154"}],"answers_total":1}
    ],
    "total_ms": 5.2
  }
}
```

错误码：`invalid_domain`、`invalid_type`、`invalid_mode`、`invalid_upstream` 返回 400；双机隧道转发的分组无法逐上游对比时返回 400 `diagnose_unavailable`。

## 缓存条目管理

位置：「设置 → DNS 缓存 / 乐观缓存 → 缓存条目管理（搜索 / 查看 / 删除单条）」。

- 默认显示按**命中次数降序**、域名升序排列的条目（每次 50 条，可「加载更多」到 200 条/页上限）；支持按域名子串搜索和按记录类型筛选
- 每行显示：域名、类型、状态（有效 / 已过期但仍在乐观窗口）、DNSSEC OK、ECS 子网、View、剩余 TTL / 原始 TTL、已存时间、命中次数、近似内存大小、负缓存标记
- **删除单条**：按精确缓存键（域名 + 类型 + 类 + DNSSEC OK + ECS + View）删除；只删这一条，不影响同域名其它类型/ECS 分片；同时清除该键对应的失败短缓存；下一次查询会重新访问上游
- 列表只读取已存 wire 的元数据，不逐条解码 DNS 报文；筛选、排序、分页在服务端一次遍历完成
- API：
  - `GET /api/cache?list=1&search=example&type=A&limit=50&offset=0`（`list=1` 时才附带 `items/matched/limit/offset/has_more`；原有 `/api/cache` 统计字段完全保留）
  - `POST /api/cache/delete` body：`{"key": <列表返回的 key 对象>}`；返回 `{"ok":true,"removed":true|false}`

两项接口都要求已登录的网页会话与 `X-Requested-With: nsgogogo-home` 请求头，沿用现有鉴权与 CSRF 防护。
