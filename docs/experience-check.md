# 打开网页体验体检（0.3.7–0.4.1）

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


## Windows 真机实测（2026-12-26，0.4.0 → 0.4.1）

此前所有数据都来自容器回环。这一轮在用户的真实 Windows 办公电脑上做了 DNS 与浏览器两层测试，并据此修改了 0.4.1。

### 环境与测试方法

- 物理 Windows 11 x64；Wi-Fi 地址 `192.168.1.3`，默认网关 / DHCP DNS 为路由器 `192.168.1.1`（另有 IPv6 DNS `fe80::1`）；代理软件 v2rayN/xray 监听 `127.0.0.1:10808`（HTTP + SOCKS），系统代理开启；Chrome 159；Node 22.23.4。
- 在 `C:\Users\lenovo\nsgg-test` 运行发布包 exe 的独立测试副本（不写开始菜单、不改系统 DNS）：DNS 监听 `127.0.0.1:53`，面板 `127.0.0.1:13000`，独立 `home-settings.json`。
- DNS 基准：`scripts/dns-latency-bench.mjs`（Node 内置 `dns.Resolver`，指定服务器，串行查询 16 个国内 + 9 个国外域名，单位 ms；每轮开始前清空 Home 缓存；两轮取中位数/ P95）。
- 浏览器基准：`scripts/experience-browser.mjs`（Chrome 159 无头模式、独立 profile、禁用 HTTP 缓存、每个站点新开标签），分别测了系统代理开启（与用户日常一致）和不走代理（`--no-proxy-server` 临时副本）两条链路。
- 用 Windows NRPT 规则只把测试域名的解析指向 `127.0.0.1`（不动 Wi-Fi DNS、不影响 SSH 隧道）；测试后删除全部规则。为验证“系统代理是否误伤国内 DoH”，曾临时把 `ProxyEnable` 置 0 再恢复 1（最终已恢复），未改用户的 v2rayN 配置。
- 原始数据：[`docs/benchmarks/office-windows-0.4.1.json`](benchmarks/office-windows-0.4.1.json)。

### 1. DNS 冷查询与缓存：真实 Windows 网络

表格为 25 个域名的冷查询中位数（两轮）；“国内”= 16 个国内站点，“国外”= 9 个国外站点。Home 测试时缓存均先清空。

| 配置（同一台 Windows PC） | 国内 轮1 / 轮2 | 国外 轮1 / 轮2 | 说明 |
| --- | ---: | ---: | --- |
| 直查路由器 DNS（绕过 Home） | 7.7 / 7.7 ms（P95 15.9） | 7.6 ms | 速度快，但 9 个国外域名中 5 个被污染（见下表） |
| Home 0.4.0，国内 AliDNS/DNSPod DoH，系统代理开启 | 59.2 / 34.0 ms（P95 135.5 / 62.2） | 64.0 / 67.6 ms | 国内 DoH 被 Windows 系统代理带进代理链路，慢 4–7 倍 |
| Home 0.4.1，国内 DoH 留空代理（修复后直连），系统代理开启 | **20.1 / 16.9 ms**（P95 27.4 / 23.4） | 68.3 / 69.6 ms | 同一配置下国内 DoH 冷解析约快 2 倍，且不再走系统代理 |
| Home + 国内公共 UDP（223.5.5.5 / 119.29.29.29） | 18.5 / 17.2 ms（P95 37.5 / 42.0） | 62.9 / 61.5 ms | 明文 UDP 直连与直连 DoH 接近 |
| Home + 本地网关 UDP（192.168.1.1:53，单上游） | **11.1 / 6.4 ms**（P95 18.7 / 13.0） | 67.0 / 66.2 ms | 国内热路径与路由器几乎一样，已含 Home 自身开销 |
| Home 0.4.1 默认国内 DoH + 面板“+”添加本地网关 UDP | **8.4 / 5.7 ms**（P95 19.4 / 7.0） | 63.8 / 65.7 ms | 一键添加后，最快上游自动赢得竞速；16/16 成功 |
| Home 缓存命中（紧接上一轮再查） | **0.3 ms**（P95 0.9） | **0.3 ms**（个别 TTL 过期回源 69–74 ms） | 命中缓存比直查路由器快约 20 倍 |

说明：直查路由器两轮中位相同是因为同一份单次数据（路由器本身很快）；Home 的冷查询多 1 次本机回环转发，但“本地网关 UDP + Home 缓存”在冷/热两种情况下都追平或超过直查路由器。

**路由器 DNS 污染实测**（同一台 Windows PC，`Resolve-DnsName -Server 192.168.1.1`）：

| 域名 | 路由器 DNS 返回 | Home 国外 DoH（经 v2rayN）返回 |
| --- | --- | --- |
| github.com | `127.0.0.1` | `20.27.163.208` |
| www.google.com | `185.45.5.35` | `142.251.151.119` |
| www.youtube.com | `157.240.7.20` | `142.251.151.4` |
| x.com | `127.0.0.1` | `172.66.0.227` |
| www.wikipedia.org | `31.13.94.10` | `103.102.166.224` |

Home 国外组 9/9 均为真实公网 IP、两轮稳定返回，耗时约 60–75 ms（走代理 DoH；路由器要 7 ms 但 5 个结果是假的）。

### 2. 浏览器整页：系统代理开启时 DNS 不由 Home 决定

- Chrome 以用户日常方式（系统代理 `127.0.0.1:10808`）访问百度、淘宝、Cloudflare、GitHub、Google、Apple：Chrome 的 Navigation Timing `dns_ms` 全部为 0（HTTP 代理直接拿域名连代理，不做本地 DNS），页面 TTFB/load 由代理节点和网络决定。本轮 Home 查询计数从 254 → 286（+32），说明 v2rayN 内部直连/路由判断仍会用到系统 DNS，但浏览器指标不体现 Home DNS 命中。
- 因此：`exp_help` 增加了“Windows 系统代理开启时，浏览器经代理访问的域名由代理解析，不经过 Home；Home 的加速主要是直连站点、其他应用和缓存”的提示；不会把“DNS 更快”说成“开系统代理的浏览器一定更快”。

### 3. 浏览器直连（不走代理）时，Home 的分流也有边界

用 `--no-proxy-server` 和 NRPT 让浏览器 DNS 走 Home（国内网关 UDP、国外 DoH 经代理），与路由器 DNS 直连对比：

| 站点 | 基线路由器 DNS（TTFB / load，两轮） | Home DNS（TTFB / load，两轮） | 观察 |
| --- | --- | --- | --- |
| www.baidu.com | 96.6–101.2 / 0.92–1.94 s | 96.7–103.1 / 0.87–0.95 s | 基本持平，Home 未增加页面延迟 |
| www.taobao.com | 84.9–90.1 / 2.35–2.37 s | 73.5–76.0 / 2.32–2.35 s | 基本持平 |
| github.com | 立即 `chrome-error`（被污染到 127.0.0.1） | 20 s 超时后 `chrome-error`（真实 IP 直连仍被网络阻断） | DNS 污染已修正，但单纯换 DNS 不能翻越网络阻断；有代理时浏览器走代理不受影响 |
| www.apple.com | 53.5–54.6 / 1.15–1.95 s | **1308–1663 / 9.6–11.8 s** | Apple 被分到国外组后拿到海外 Akamai IP；直连设备上反而比路由器给的国内 CDN `221.204.17.7` 慢很多 |
| www.cloudflare.com | 445–540 / 2.06–2.34 s | 691–720 / 2.99–4.51 s | 直连 Cloudflare 时 DNS 的 60 ms 与出口路由差异使页面更慢；正常用户走代理时不走这条路径 |

结论：**Home 的“国内直连 + 国外走代理 DoH”默认分流，在“客户端流量也按同规则走代理”的拓扑（Passwall/OpenClash/TUN 等）才完整体现价值**；单独把一台 Windows 电脑的 DNS 指向 Home、浏览器却直连国外站点时，Apple 等有国内 CDN 的国外站点可能变慢。针对这类站点，应把对应域名加入 `router_overrides.domestic`（或后续可做“国内 CDN 国外站点”预设）；GitHub 这类被阻断站点仍必须由流量代理处理，DNS 无法单独解决。这里如实记录，不把“DNS 正确”冒充“网页更快”。

### 4. 由此产生的 0.4.1 改动

1. **修复国内 DoH 被 Windows 系统代理误伤**：上游池知道分组后，国内单组上游在 `proxy` 留空时调用 `.no_proxy()` 强制直连；国外单组留空保持系统代理兼容行为；`proxy` 新增 `direct` / `system` 显式值（仅 DoH）。同机同代理设置下，国内 DoH 冷解析 59.2/34.0 → 20.1/16.9 ms。
2. **面板快捷上游新增“本地网关 UDP”**：后端 `GET /api/system/gateway`（Windows 解析 `route print -4`，Linux 解析 `/proc/net/route`；不缓存、不查询 DNS），面板在「一键添加推荐上游」首位显示“本地网关 UDP · 192.168.1.1（国内最快）”，点一下即可添加到国内组。实测在保留默认 AliDNS/DNSPod DoH 的同时添加它，16 国内域名冷解析中位 8.4/5.7 ms、P95 19.4/7.0 ms，自动选中最快上游。
3. **缓存命中的真实速度**：同一 Windows 主机上，Home 缓存命中 0.3 ms（P95 0.9 ms），直查路由器 7.7 ms；重复查询/多设备共享缓存时 Home 明显更快。
4. **新增 `scripts/dns-latency-bench.mjs`**：零依赖 Node DNS 延迟对照脚本（`--server=... --type=A 域名...` 输出 JSON），可复现本报告的 DNS 表。
5. **体验体检帮助文案**补充 Windows 系统代理与浏览器的关系。

局限：单台 Windows、单一 Wi-Fi/代理环境、DNS 两轮；浏览器页面加载受代理节点波动影响大，只做定性观察；未在真实 OpenWrt/Passwall 或 IPv6 丢包网络重复本轮；`router_overrides.domestic` 对 Apple 等国内 CDN 国外站点的优化尚未做成自动预设，作为下一步。
