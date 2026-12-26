# 打开网页体验体检（0.3.7–0.4.0）

服务端 QPS、缓存命中耗时只能说明「NSGoGoGo Home 自己接得住请求」，不能说明用户打开网页、建立连接快不快。0.3.7 新增「设置 → 打开网页体验体检」，把测量对象前移到用户真正经历的路径：

> 冷 DNS 解析 → 返回的 IPv4 候选 → TCP 连接 → HTTPS/TLS 首字节（TTFB）→ IPv6 连通性

这是一个**手动触发**的诊断工具，不改变任何默认解析、缓存或上游选择行为，也不在后台自动运行。

## 测量内容

面板「设置 → 打开网页体验体检」留空时测 8 个常用站点（国内：百度、淘宝、B 站、京东；国外：微软、Apple、Cloudflare、Amazon），也可以输入最多 12 个自定义域名（逗号或空白分隔；支持粘贴完整 `https://` URL，会自动取主机名）。

每个站点并发测量：

| 项目 | 方法 | 说明 |
| --- | --- | --- |
| 冷 DNS | 复用 `Resolver::diagnose` 的 `auto` 模式，A 与 AAAA 并发 | 走当前真实分流规则（hosts / 条件转发 / 国内国外组 / hedge / fallback），**不读不写缓存、不写查询日志**；与真实业务查询一样更新上游健康统计 |
| IPv4 候选 | 取 A 应答中的公网 IPv4，最多 4 个 | 跳过私网/回环/链路本地等非公网地址，避免把体检变成内网探测 |
| TCP 连接 | 直连 IP:443，超时 1.5 s | 不含 DNS、不含 TLS，仅测 TCP 建连 |
| HTTPS 首字节 | `reqwest` 直连该 IP，SNI/Host 为原域名，`no_proxy`、不跟随重定向，3.5 s 超时；取响应头返回时间 | 首字节包含 TCP + TLS 握手 + 服务端首包，不是完整页面加载；HTTP 301/403 等有响应头都算网络可达并显示状态码 |
| IPv6 | 从 AAAA 取最多 2 个公网 IPv6，直连 443 端口，1.2 s 超时 | 只测 TCP 连通性；用于发现「AAAA 存在但 IPv6 不通/超时」 |
| 整页资源近似（0.3.8，可选） | 请求体 `full_page: true` 或面板勾选「附加：测首页与同源静态资源加载」；在最快 IPv4 上读取首页 HTML（最多 512KB），解析同源 `<script src>` / `<link rel=stylesheet href>` / `<img src>`（最多 8 个），并发读取每个资源（最多 256KB，4 s 超时） | 记录 `html_ms`、`page_ms`、`resources_ok/total/failed`、`resource_bytes`、`truncated`；**不执行 JavaScript、不渲染页面、不跟随重定向、不测跨域 CDN 资源**，只是服务器侧近似整页指标；真实浏览器整页测速见 `scripts/experience-browser.mjs` |

> 说明：HTTPS 探测从运行 NSGoGoGo Home 的设备**直连**目标站点，不走代理（也不能代表浏览器里的代理/TUN 路径）。需要客户端代理才能访问的国外站点显示连接失败是正常现象；它测的是「Home 所在设备经当前出口直连目标站点」的真实表现。

## 结果与建议

- 每个站点显示：规则来源、分组、上游、冷 DNS 耗时、最快 IP、每个候选 IP 的 TCP / 首字节 / HTTP 状态、IPv6 状态、建议徽章。
- 汇总显示：测试站点数、DNS 成功数、网页首字节成功数、DNS P50、首字节 P50、总用时。
- 顶部结论根据建议汇总：未发现明显瓶颈、有站点直连/HTTPS 失败、IPv6 连接超时、DNS 冷解析偏慢、首字节 P50 偏慢。
- 建议代码与阈值（`src/experience.rs`）：

| 代码 | 触发条件 |
| --- | --- |
| `dns_failed` | DNS 查询失败或返回非 NOERROR；失败站点耗时不计入 DNS P50 |
| `dns_slow` | DNS 冷解析 ≥ 300 ms |
| `no_ipv4` | DNS 成功但没有公网 IPv4 候选 |
| `connect_failed` | 所有 IPv4 候选 TCP 连接失败/超时 |
| `https_failed` | 至少一个候选 TCP 连接成功，但没有任何候选拿到 HTTPS 响应头（TLS/证书/HTTP 失败） |
| `ttfb_slow` | 最佳首字节 ≥ 1500 ms |
| `ipv6_issue` | AAAA 存在，且 IPv6 TCP 连接**超时**（1.2 s）；立刻「网络不可达」只显示灰色「IPv6 不可达」，不误报为问题 |
| `timeout` | 单站点整个探测超过 15 s 被兜底终止 |

**关于 IPv6**：很多家庭宽带的 IPv6 DNS 由路由器 RA/DHCPv6 单独下发，设备可能绕过 Home 直接用运营商 IPv6 DNS，表现为部分网站慢或结果不一致。看到「IPv6 超时」时，先在路由器/系统确认 IPv6 DNS 也指向运行 Home 的设备，或关闭不需要的 IPv6 DNS。本版本只做**检测与建议**，没有提供强制过滤 AAAA 的开关——过滤 AAAA 需要同时处理 HTTPS/SVCB 的 `ipv6hint` 与 DNSSEC 语义，需在真实 IPv6 环境验证后再决定是否做。

## API 与安全

- `POST /api/experience/check`，需要已登录会话且携带 `X-Requested-With: nsgogogo-home`。
- 请求体：`{}`（默认 8 站点）或 `{"domains":["example.com", ...], "full_page": false}`；`domains` 可包含逗号/空白分隔的字符串，自动去重、规范化为小写，最多 12 个；`full_page` 默认 `false`，为 `true` 时返回每个站点的 `page` 对象。
- 成功返回 `{"ok":true,"report":{...}}`；非法域名或超过 12 个返回 400 `invalid_domains`。
- 校验域名：最长 253 字符、每段 1–63、只允许 ASCII 字母数字 `-` `_`、必须含点号、拒绝直接填 IP。HTTP 探针只连接解析出的公网 IP，跳过私网/回环等地址。
- 结果不写入查询日志或缓存，只保存在当前页面内存中；页面「复制报告」生成纯文本复制。`generated_at_ms` 为 UTC 毫秒时间戳。

## 上游健康卡片增强

上游 DNS 页每张上游卡片新增一行紧凑指标，直接展示后端已有的延迟直方图与统计（只读展示，不新增写路径）：

`P50 · P95 · P99 · 失败率%（失败 / (成功 + 失败)） · 样本数`

其中延迟样本是上游实际响应耗时（包含握手等），可以直观看到冷查询 P95 与失败率，而不只是 EWMA 与成功/失败总数。

## IPv6 优化：过滤 AAAA（0.3.8，默认关闭，手动开关）

入口：**设置 → IPv6 优化 / AAAA 过滤**；配置项 `[performance].filter_aaaa`（默认 `false`）。适合「宽带/路由器 IPv6 不通或抖动，浏览器查询 AAAA 后等待超时，导致网页打开慢」的场景。

开启后的解析行为（无需重启，保存后约 3 秒热重载）：

- **AAAA 查询**：在进入 hosts/条件转发/缓存/上游之前直接返回合成 NODATA 应答（`NOERROR`、空 answer，保留问题段与客户端 EDNS 基本字段，AD=0），**不询问上游、不写查询日志以外的状态**；查询日志显示 `filter_aaaa` / `local_filter`。快速路径收到 AAAA 时会主动回退慢路径，因此开启前已缓存的旧 AAAA 也不会被返回；关闭后立即恢复原缓存/上游行为（缓存本身从未被改写）。
- **HTTPS / SVCB 查询**：正常向上游查询，但在返回给客户端之前（含缓存命中和面板测试）移除应答与附加记录中的 `ipv6hint`（SVCB key 6），保留 `alpn`、`ipv4hint` 等其他参数；有任何修改时清除 AD 位。缓存里保存的仍是上游原始应答，开关切换即时生效。
- **其他类型与路由器转发**：A/AAAA 之外的查询、PTR、MX 等保持不变；本地条件转发 `.lan`/私有 PTR 的 AAAA 也会被过滤（如果内网设备只用 IPv4 名称解析，这符合预期；如内网有纯 IPv6 服务请不要开启）。
- **DNSSEC 注意**：过滤后的应答不再带完整 RRSIG/NSEC 证明，严格 DNSSEC 校验的客户端可能校验失败；面板开关帮助与文档均提示「DNSSEC 严格校验的客户端请勿开启」。诊断工具箱不应用该过滤，方便排查上游真实应答。

E2E 验证（0.3.8 测试实例，真实 UDP DNS 查询，dnspython 解码）：

| 阶段 | `cloudflare.com AAAA` | `cloudflare.com HTTPS`（截取） |
| --- | --- | --- |
| 关闭（缓存已有旧 AAAA/HTTPS） | 2 条 AAAA（`2606:4700::6810:84e5` 等） | `alpn="h3,h2" ipv4hint=... ipv6hint="2606:4700::6810:84e5,..."` |
| 开启 `filter_aaaa=true` 热重载后 | `NOERROR`、0 条应答（旧缓存未返回）；A 查询仍正常返回 2 条 | `alpn="h3,h2" ipv4hint="104.16.132.229,104.16.133.229"`（`ipv6hint` 已移除） |
| 再关闭热重载后 | 2 条 AAAA 恢复 | 原始 HTTPS 记录恢复 |

## 真实浏览器整页加载测速（0.3.8 配套脚本）

服务器侧 `full_page` 不执行 JS、不测跨域 CDN；真实整页速度需要浏览器。发布包新增 `scripts/experience-browser.mjs`（Node 22+，零 npm 依赖，自带 CDP 客户端，启动本机无头 Chromium/Chrome/Edge）：

```bash
# 在“系统 DNS 已指向 NSGoGoGo Home”的客户端电脑上运行
node scripts/experience-browser.mjs https://www.baidu.com/ https://www.cloudflare.com/
node scripts/experience-browser.mjs --chrome=/path/to/chrome --json https://example.com/
```

脚本为每个 URL 新建页面、禁用 HTTP 缓存后导航，读取浏览器 Navigation Timing / Resource Timing，输出 DNS / TCP / TLS / TTFB / DOMContentLoaded / load / 总墙钟、资源数量与传输字节、最慢 3 个资源；`--json` 输出结构化结果。它测的是**运行脚本的客户端**（系统 DNS、系统代理、真实 TLS/浏览器）的体验；只有客户端 DNS 指向 Home 才代表经过 Home 的解析。浏览器 DNS 缓存可能使重复 URL 的 DNS 耗时为 0，首次冷启动或系统 DNS 未缓存时更有参考价值。

本机示例（Chromium 156，无头，`--disable-gpu`，非真实客户端宽带，仅证明脚本可运行）：

| 站点 | DNS | TCP | TLS | TTFB | DOMContentLoaded | load | 资源 | 传输 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| baidu.com | 0 ms（浏览器/系统缓存） | 66.3 ms | 62.6 ms | 159.3 ms | 2791.4 ms | 4227.4 ms | 51 | 890.3 KB |
| cloudflare.com | 0.2 ms | 8.8 ms | 8.6 ms | 19.5 ms | 979.3 ms | 1129.5 ms | 141 | 1577.7 KB |

## 真实浏览器 A/B：为何 0.4.0 移除了 `fastest_ip.probe = "https"`

0.3.9 曾加入可选的 `[fastest_ip].probe = "https"`（并发请求候选 IP 的 HTTPS 首字节后重排）。0.4.0 已**移除该探测方式**，`fastest_ip` 恢复为仅 TCP 建连探测、默认关闭；0.3.9 的 `probe = "https"` 配置在新版本会被忽略（未知字段），不会报错。

移除依据：把客户端系统 DNS 临时指向运行 Home 的本机（Home 监听 `127.0.0.1:53`，`/etc/resolv.conf` → `127.0.0.1`），用 `scripts/experience-browser.mjs` 启动真实无头 Chromium 通过 Home 解析并打开页面；每个变体前清空 Home 缓存、每次使用新 Chrome profile 并禁用 HTTP 缓存；3 个变体 ×2 轮（off / tcp / https）。原始数据：`docs/benchmarks/browser-through-home-0.3.9.json`。

| 站点 | 指标（两轮中位） | `fastest_ip` 关闭 | `probe="tcp"` | `probe="https"` |
| --- | --- | ---: | ---: | ---: |
| www.cloudflare.com | DNS / TTFB / load | 2.0 / 25.9 / 1641.9 ms | 7.2 / 35.2 / 1623.4 ms | **59.5 / 80.1 / 5044.1 ms** |
| www.baidu.com | DNS / TTFB / load | 5.3 / 154.7 / 4842.4 ms | 8.4 / 159.9 / 2784.7 ms | **164.4 / 320.0 / 4458.3 ms** |
| www.taobao.com | DNS / TTFB / load | 6.0 / 21.9 / 12589.0 ms | 7.6 / 21.2 / 5868.2 ms | **23.4 / 39.3 / 21480.7 ms** |

- `probe="https"` 让每个冷查询的子域名都额外等待 HTTPS 探测；浏览器一页会解析几十个子域，DNS 耗时从 2–6 ms 涨到几十至 164 ms，百度首字节从 155 ms 涨到 320 ms，Cloudflare 整页 load 从 1.6 s 涨到 5.0 s。**这是明确的用户侧退步，因此不应保留为“优化选项”。**
- `tcp` 模式仅增加少量 TCP 探测（DNS 3.5–10.9 ms），TTFB 无稳定改善、load 波动大（淘宝一次加载事件超时未计入）；继续保持默认关闭、可用 TCP 旧行为。
- 同一轮实验也验证了“真实浏览器确实经过 Home”：测试前计数 0，Cloudflare+百度一次运行后 Home `queries=68`（cache_hits=12 / cache_misses=56）。

## 0.3.7 同机实测记录（2026-12-26，测试实例）## 0.3.7 同机实测记录（2026-12-26，测试实例）

环境：当前开发容器（4 vCPU ARM64），测试实例 `exp-037`，上游为 AliDNS / DNSPod DoH（国内）+ Cloudflare / Google DoH（国外），ECS 开（回环来源默认不发 ECS）。

默认 8 站点一次体检耗时约 **0.4–0.7 s**，8/8 DNS 成功、8/8 首字节成功。例：

- 百度：DNS 4.4 ms，候选 IP 98.98.225.192（TCP 4.2 ms / TTFB 145.6 ms / HTTP 200）、164.52.120.52（TCP 4.1 ms / TTFB 138.5 ms / HTTP 200），最佳 TTFB 138.5 ms。
- 淘宝：DNS 4.5 ms，TTFB 13.2 ms；AAAA 存在但当前容器无 IPv6 路由（立即不可达，显示「IPv6 不可达」而非告警）。
- B 站：DNS 4.5 ms，4 个候选 IP 的 TTFB 290.7–325.5 ms，最佳 290.7 ms。

### 国内 DoH vs 直连 UDP 的小样本 A/B（同机、仅 2 轮）

将国内组临时换为 `223.5.5.5:53` / `119.29.29.29:53`（UDP 直连），其余不变，连续调用体验体检接口：

| 轮次 | 国内上游 | DNS P50 | 首字节 P50 | 8 站点总耗时 |
| --- | --- | --- | --- | --- |
| DoH 1 | AliDNS/DNSPod DoH | 11.1 ms | 35.1 ms | 0.45 s |
| DoH 2 | 同上 | 4.3 ms | 92.8 ms | 0.40 s |
| UDP 1 | 223.5.5.5 / 119.29.29.29 | 4.7 ms | 104.7 ms | 0.83 s |
| UDP 2 | 同上 | 3.9 ms | 92.2 ms | 0.45 s |

两轮波动大于两者差异，**不能据此判定 UDP 或 DoH 哪个更快**；因此没有改变默认上游或默认策略。真实国内运营商 DNS / ECS 对 CDN 节点的影响，需要在用户所在网络用局域网客户端实测后再决定。

0.3.8 整页资源近似实测（`full_page:true`）：

| 站点 | 首页首字节 | HTML 完成 | 全部同源资源完成 | 同源资源 | 资源字节 | 备注 |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| www.baidu.com | 138.3 ms | 144.5 ms | 213.4 ms | 1/1 | 14.7 KB | HTML 17.1 KB |
| www.cloudflare.com | 42.8 ms | 63.1 ms | 96.0 ms | 8/8 | 323.7 KB | HTML 达到 512KB 上限（truncated=true） |
| www.apple.com | 54.7 ms | 25.0 ms | 55.0 ms | 8/8 | 801.5 KB | 首页请求与资源并发计时口径见上 |

局限：没有真实 OpenWrt 路由器与物理 Windows 机器；`full_page` 是服务器侧近似（不执行 JS、只测同源资源），真实浏览器指标由 `scripts/experience-browser.mjs` 提供（需在客户端运行）；国外站点直连探测在需要代理的网络会失败（面板说明已注明）；ECS 对国内 CDN 的影响因回环来源默认不发 ECS 而无法在本测试机验证；AAAA 过滤只验证了本机 UDP 查询与上游 HTTPS 记录，未在真实 IPv6 运营商网络验证。
