# 网络体检（0.4.2）

面板侧边栏新增「网络体检」页，用来检查当前设置是否已经适合自己的网络。它只读取配置与运行统计，**不会自动改设置**；能确定的优化提供一键修复按钮，其余给出可以照着执行的步骤。支持中英文。

## 检查项与可一键修复

| 检查项 | 触发条件 | 状态 | 一键修复 / 建议 |
| --- | --- | --- | --- |
| 设备是否真的在用 Home | 自本次启动以来实际客户端 DNS 查询数 `queries_total == 0`（启动预热不计入） | 可优化 | 无自动修复；提示 DNS 还指向别处，给出本机 127.0.0.1、其它设备用局域网 IP、路由器 DHCP、OpenWrt `apply/apply-direct`、`nslookup` 验证的步骤与「去概览看接入地址」；有查询时显示查询/缓存命中/回源数 |
| 运营商下发 DNS（由路由器转发，旧称“路由器 DNS”） | 检测到本机默认网关（Windows `route.exe print -4` / Linux `/proc/net/route`），且国内上游没有该网关的 `IP:53` UDP/TCP 上游 | 可优化 | **一键添加运营商下发 DNS**：写入国内分组 UDP 上游。说明：`192.168.1.1:53` 是路由器/光猫的本地 DNS 转发地址，不是公共 DNS；本地跳数低但速度取决于路由器缓存/运营商递归，也可能被劫持，不保证最快 |
| 国内上游延迟与数量 | 国内上游 >2 个、全部有延迟样本，且按 P50 排序后第 3 个超过 `max(2×最快, 最快+60ms)` | 可优化 | **一键保留最快 2 个**：按当前 P50 保留最快两个国内上游、删除其余；列表会先展示保留/移除对象。刚添加、样本不足时只显示为已通过并提示样本还在累积 |
| 乐观缓存 | `[cache].optimistic = false` | 可优化 | **一键开启乐观缓存**：写入 `config.toml` 的 `cache.optimistic=true`；需重启 Home 后生效（页顶出现「等待重启」提示；Windows 可直接点重启） |
| 上游可用性 | 上游熔断、限流、成功为 0 且有失败，或总样本 ≥4 且失败率 ≥50% | 需处理 | 无自动修复；给出「去上游 DNS 页」+ 测试/代理/删除的分步步骤 |
| 国外上游代理 | 国外组有 DoH 未填代理；Windows 系统代理开启时留空会跟随系统代理，不算异常 | 可优化 | 无自动修复；按代理软件给端口预设步骤（v2rayN 10808 / Passwall 1070 / OpenClash 7893 / Clash 7890 / Clash Verge 7897） |
| 系统代理与浏览器 DNS | Windows 的 WinINET `ProxyEnable=1` | 可优化 | 无自动修复；说明浏览器经系统代理的域名由代理解析、不经过 Home DNS；给出 PAC/软路由分流或保持现状的说明 |
| 局域网接入 | 非 OpenWrt 平台且 `[home].listen` 为 `127.0.0.1` / `::1` / `localhost` | 可优化 | 无自动修复；给出改 `0.0.0.0`、防火墙放行 UDP/TCP 53、设备填局域网 IP 的步骤 |
| DNS 端口 | 非 OpenWrt 平台且 `dns_port != 53` | 可优化 | 无自动修复；给出改 53、检查端口占用、重启的步骤 |
| OpenWrt 接入 | 平台为 OpenWrt 且 `nsgogogo-home-setup` 模式未知 | 可优化 | 无自动修复；给出 `apply-direct` / `apply` / `status` / `revert` 命令 |
| 管理员默认密码 | `admin.json` 仍为首次登录默认密码 | 需处理 | 无自动修复；给出「设置 → 修改管理员密码」步骤 |

已通过项折叠在页面底部；所有步骤都直接写在卡片里，不需要跳去文档才能操作。

## 快速上手

1. 点侧边栏「网络体检」，页面会自动读取当前配置与上游统计。
2. 看到「可一键修复」的按钮（如「一键添加运营商下发 DNS」「一键保留最快 2 个」「一键开启乐观缓存」）直接点。
3. 需要手动调整的卡片展开步骤照做；卡片底部如果提供「去上游 DNS 页 / 去设置页」按钮可直接跳转。
4. 修改完或重启后再点「重新体检」；需要重启才生效的修复在页顶有「重启 Home」提示（Windows 为按钮，Linux/OpenWrt 给命令/手动方式）。
5. 「复制体检报告」把全部检查结果和步骤复制成纯文本。

## API（均需管理面板登录 + `X-Requested-With: nsgogogo-home` 的写请求）

- `GET /api/network/checkup`：返回 `report{generated_at_ms, platform, version, gateway, system_proxy, summary{total,ok,warn,issue,fixable}, checks[{id,status,category,fix,data}]}`（`clients_using` 数据为 `queries/cache_hits/cache_misses/uptime_secs`）。`status` = `ok | warn | issue`；`fix` 仅是可一键执行的动作 ID。
- `POST /api/network/fix`，body `{ "action": "add_router_dns" | "prune_domestic" | "enable_optimistic" | "apply_cn_cdn" }`：
  - `add_router_dns`：检测默认网关并在国内组添加 UDP 上游（面板显示为“运营商下发 DNS（由路由器转发）”）（已存在返回 `changed:false`；检测不到默认网关返回 400 `gateway_not_found`）。
  - `prune_domestic`：按当前延迟保留最快 2 个国内上游并删除其余（不可用时返回 400 `nothing_to_prune`）。
  - `enable_optimistic`：保留注释地修改 `config.toml` 的 `[cache].optimistic=true`，返回 `restart_required:true`。
  - `apply_cn_cdn`：把验证过的国内 CDN 域名合并进 `[router_overrides].domestic`（保留其它配置与注释）、校验 TOML、热重载并清空 DNS 缓存；`changed:false` 表示已存在。
- `GET /api/system/gateway` 额外返回 `system_proxy`（Windows 系统代理开启时的地址；其它平台为 `null`）。上游页快捷预设的文案改为「运营商下发 DNS（由路由器转发）· <网关IP>:53」，不再写「本地网关 UDP」「国内最快」等容易误解的说法；其原理与限制在快捷区说明和网络体检卡片里写清。

## 设计依据（0.4.1 真实 Windows 办公电脑实测）

- 路由器 DNS 国内冷解析 6.4–11.1 ms；默认 AliDNS/DNSPod DoH 在系统代理开启时 34–59 ms，修复直连后 17–20 ms；Home 缓存命中 0.3 ms（P95 0.9），直查路由器 7.7 ms。详见 [`docs/experience-check.md`](experience-check.md) 与 [`docs/benchmarks/office-windows-0.4.1.json`](benchmarks/office-windows-0.4.1.json)。
- 路由器 DNS **不是必然最快**：它只是到路由器的本地跳数最短，真实解析速度取决于路由器递归/运营商缓存；也可能返回被劫持结果（实测该办公电脑路由器对 9 个国外域名中的 5 个返回假 IP）。所以网络体检把它作为「可选、可比较」的国内上游建议，由用户点击后自行对比或删除，而不是硬编码为默认。
- 系统代理实测：Windows 系统代理开启时 Chrome 经代理访问的域名 `dns_ms=0`，页面速度由代理节点决定，Home DNS 不参与；网络体检会明确提示这一点，避免把 DNS 正确宣传成浏览器页面一定更快。

## 实现位置

- 后端：`src/netcheck.rs`（纯检查/精简计划/单测）、`src/home_panel.rs`（`/api/network/checkup`、`/api/network/fix`、上游/统计映射）、`src/gateway.rs`（默认网关与 Windows 系统代理读取）、`src/config.rs`（`update_cache_optimistic_toml`）。
- 前端：`assets/home.html` 侧边栏「网络体检」、`#page-network`、`nc*` i18n 与 `loadNetworkCheckup/renderNetworkCheckup/runNetworkFix/copyNetworkReport`。
- 测试：`cargo test --locked` 151 passed；覆盖 `netcheck` 的路由器 DNS 缺失/存在、慢上游精简计划、故障上游、国外代理/系统代理、回环监听/非 53 端口/乐观缓存/默认密码、OpenWrt 跳过与接入模式，以及配置 `optimistic` 写入单测。

## 真实 Windows 验证（0.4.2 发布前）

- 将 0.4.2 Windows x64 测试副本（独立数据目录、DNS 15421 / 面板 13000，未动用户安装）上传到办公室 Windows 11 电脑：
  - `GET /api/system/gateway` 返回 `gateway=192.168.1.1`、`system_proxy=127.0.0.1:10808`（WinINET 注册表读取成功，约 0.7s 含 PowerShell/ssh 隧道往返）。
  - `GET /api/network/checkup`：`router_dns=warn(add_router_dns)`、`optimistic_cache=warn(enable_optimistic)`、`browser_proxy=warn(127.0.0.1:10808)`、`default_password=issue`；`domestic_upstreams`/`upstream_failures` 通过。
  - `POST /api/network/fix {"action":"add_router_dns"}` 成功添加 `192.168.1.1:53` UDP 国内上游，路由项变为 `ok`；随后 `prune_domestic` 保留 `192.168.1.1:53`（P50 10ms）与 AliDNS DoH（100ms）、移除 DNSPod DoH（200ms）。
  - 面板 `/` HTML 含新文案「运营商下发 DNS（由路由器转发）· 」，不再出现「本地网关 UDP」。
- 测试目录、测试进程、NRPT 规则已清理；用户系统代理恢复 `127.0.0.1:10808`；Windows 目标二进制 clippy 零警告、Linux 145 tests passed。

## 0.4.3 补充：接入检查与系统代理解法

- **先确认 Home 真的在解析**：`clients_using` 读取自启动以来的真实客户端查询数（预热不计）。为 0 时给出本机 `127.0.0.1`、其它设备局域网 IP、路由器 DHCP、OpenWrt `apply/apply-direct`、`nslookup` 验证步骤；有查询时显示查询/缓存命中/回源数。本地实测：查询前 `warn(queries=0)`，发送一次 UDP DNS 查询后 `ok(queries=1, cache_misses=1)`。
- **Windows 系统代理开启时并不是死路**：浏览器把域名交给代理软件（例如 v2rayN），如果代理软件自己的「直连 DNS」用的是 AliDNS DoH，则国内直连域名也不会经过 Home。可落地做法（以 v2rayN 7.x 为例，办公室电脑实测配置为 DirectDNS=`https://dns.alidns.com/dns-query`、Wi-Fi DNS=`192.168.1.1`）：
  1. v2rayN「设置 → DNS 设置 → DNS 基础设置/简易 DNS」→ 直连 DNS 填 `127.0.0.1:53`（若只接受预设则选 `localhost`，同时把 Windows IPv4 DNS 设为 `127.0.0.1`）；远程 DNS 保持国外 DoH；保存后重启核心/重启 v2rayN。
  2. **先确认 Home 正在运行且已开机自启**，再把 Windows Wi-Fi/以太网的 IPv4 DNS 改为 `127.0.0.1`（其它设备用 Home 的局域网 IP，不要填 127.0.0.1）。
  3. v2rayN 路由用「绕过大陆/白名单」：国内域名直连并由 Home 解析；国外域名仍经代理，页面速度由代理节点决定，Home 无法加速节点。
  4. 改完打开国内网站，回网络体检点「重新体检」；「设备是否真的在用 Home」查询数应开始增加。若仍为 0，检查 DirectDNS 格式（`127.0.0.1:53` vs `localhost`）并确认核心已重启。
- 不想用系统代理时，也可以让浏览器只代理国外域名（PAC/插件），或把 Home 放 OpenWrt + Passwall/OpenClash 与流量同一套分流。

## 0.4.4 大幅补齐「实际用得上」的检查与优化（2026-12-26，办公室 Windows 11 真机实测）

### 1. 修复「系统代理与浏览器 DNS」提示一直不消失

- 旧逻辑只要检测到 Windows 系统代理就永久报「可优化」，即使用户已经把系统 DNS / 代理 DNS 指向 Home；现在 `browser_proxy` 只在 Home 收到真实查询（`queries_total > 0`）时作为「已通过」显示（说明代理已接通），若 Home 没收到查询则完全交给「设备是否真的在用 Home」统一提示；不再出现“改好以后还挂一条无法消除的可优化”。
- 实测：办公室电脑配置完成后体检显示 `clients_using=ok(queries>0)`、`system_dns=ok`、`browser_proxy=ok`，不再是可优化告警。

### 2. Windows 系统 DNS 检测（IPv4 + IPv6）与 IPv6 DNS 绕过修复

- 真机发现：只把 Windows Wi-Fi 的 IPv4 DNS 设为 `127.0.0.1` 时，`nslookup` 默认服务器仍是路由器 RA 下发的 **IPv6 DNS `fe80::1`**，Windows 优先使用 IPv6 DNS，Home 查询数保持 0。`GetNetworkParams` 只返回 IPv4，会误报“已通过”。
- 0.4.4 改动：
  - `gateway::detect_active_dns_servers` 改用 `GetAdaptersAddresses` 读取活动上网网卡（metric 最小）的 IPv4+IPv6 DNS，无子进程、毫秒级；
  - Home 在主监听为 `127.0.0.1` 时自动额外监听 `[::1]:53`（两个监听同时存在，实测 `Get-NetUDPEndpoint` 显示 `127.0.0.1:53` 与 `::1:53`）；`listen=0.0.0.0` 仍保持单 IPv4 监听；
  - 新检查 `system_dns`：列出当前活动 DNS；若存在非 Home 的 IPv6 DNS（如 `fe80::1`）直接告警并给「Windows IPv4 DNS 改 127.0.0.1 / IPv6 DNS 改 ::1 + ipconfig /flushdns」等步骤，支持复制步骤；
  - 真机把 IPv6 DNS 设为 `::1` 后，`nslookup www.163.com` 默认服务器变为 `::1`，Home 查询数真实增长（10→13），网页访问正常，体检 `system_dns=ok(non_home_ipv6=[])`。

### 3. 浏览器自带「安全 DNS」（DoH）检测

- 真机发现办公室 Chrome 与 Edge 的 `Local State` 都设置了 `dns_over_https={"mode":"secure","templates":"https://dns.alidns.com/dns-query"}`：浏览器直接向 AliDNS 发 DoH，完全绕过 Windows DNS 和 Home。即使系统 DNS 与代理 DNS 都指向 Home，浏览器页面仍不会用 Home 的缓存/分流。
- 新增 `src/browser_dns.rs`（只读 `%LOCALAPPDATA%` 下 Chrome/Edge 的 `User Data\Local State` 与各 `Profile\Preferences`），检查项 `browser_doh`：发现 `mode=secure` 时告警并给 Chrome/Edge/Firefox 关闭步骤（`chrome://settings/security` → 使用您的当前服务提供商；`edge://settings/privacy` → 安全性 → 关闭安全 DNS）。不会修改浏览器配置。
- 真机体检已正确识别 Chrome + Edge 两处 AliDNS 安全 DNS；这也解释了为什么“改完 v2rayN DNS 后浏览器体验仍可能没变”。

### 4. 国内 CDN 优化（一键应用）

- 新检查 `china_cdn`：以下 4 个有国内 CDN 的国外域名当前若按国外 DoH 解析会落到海外 CDN：`www.apple.com`、`support.apple.com`、`www.icloud.com`、`www.bing.com`。
- 一键修复 `apply_cn_cdn`：把 4 个域名合并进 `[router_overrides].domestic`，保留注释、完整校验 TOML、热重载并清空缓存；其它国外域名不受影响。
- 真机直连浏览器 A/B（Windows 11，Home 为系统 DNS，Headless Chrome，每次清空 DNS 缓存，无系统代理；`scripts/experience-browser.mjs` + `--no-proxy-server` 变体）：

| 页面 | 默认（国外 DoH）load | 国内 CDN 覆盖后 load | TTFB 变化 |
| --- | ---: | ---: | --- |
| https://www.apple.com/ | 3706.5 ms | **1234.0 ms** | 1073 → 49 ms |
| https://support.apple.com/ | 5852.8 ms | **1528.8 ms** | 1350 → 259 ms |
| https://www.icloud.com/ | 5223.9 ms | **3023.6 ms** | 1280 → 192 ms |
| https://www.bing.com/ | 1527.0 ms | **432.1 ms** | 1339 → 246 ms |

  - `www.hp.com` 首页在覆盖后等待 `Page.loadEventFired` 超时（默认 12.1s），未纳入预设；`www.sony.com`、`www.nvidia.com`、`www.microsoft.com` 等实测无稳定收益，也未纳入。
  - 注意：浏览器必须使用系统 DNS（关闭浏览器安全 DNS）且在代理场景中代理的直连 DNS/路由规则配合，CDN 覆盖才会影响浏览器实际拿到的 IP。
- 本地实例 API 验证：`china_cdn=warn(apply_cn_cdn)` → POST fix 返回 `added` 4 个域名、`restart_required=false` → 1 秒后复检 `china_cdn=ok`，配置文件 `[router_overrides].domestic` 写入 4 项并热重载 `overrides=4`；重复调用返回 `changed:false`。

### 5. TUN 模式检测

- 新增 `gateway::detect_tun_adapters`（读取活动网卡描述中的 Wintun/TAP-Windows/WireGuard/OpenVPN/sing-box/Clash 等）；命中时显示 `tun_mode` 提示，说明 TUN 接管 DNS 时需确认代理软件 DNS/直连 DNS 指向 Home，或改用系统代理/软路由分流。办公室电脑未启用 TUN，体检未触发。

### 6. 真机当前性能复测（安装 0.4.4 + 系统 DNS 指向 Home 后，25 个域名直查 Home 127.0.0.1）

| 场景 | 成功 | 中位 | P95 |
| --- | ---: | ---: | ---: |
| 冷解析 · 16 个国内域名 | 16/16 | 8.1 ms | 20.2 ms |
| 冷解析 · 9 个国外域名 | 9/9 | 62.4 ms | 65.3 ms |
| 缓存命中 · 25 个域名 | 25/25 | 0.3 ms | 0.5–0.7 ms |

  - 国内 2 个上游（路由器 UDP + AliDNS DoH）由 `upstream_max_parallel=2` 并发竞速，这套配置下未再出现 0.4.1 时单路由器冷缓存的 126ms 长尾；若手动加了很多慢上游，网络体检的「国内上游延迟与数量」会提示一键保留最快 2 个。
  - 不再把最快 IP 探测当作优化方向：0.3.9 / 0.4.0 的真实浏览器 A/B 已证实 `probe=https` 明显拖慢整页（已移除），`probe=tcp` 也无稳定 TTFB/load 收益且增加 DNS 耗时；`fastest_ip` 仅保留为默认关闭的旧可选项，不推荐、不再扩展。0.4.6 起国内路由也默认启用跨组 hedge（`[performance].hedge_domestic = true`，仅在主组超过自适应延迟仍未返回时启动国外备用组，正常国内应答不受影响；可在配置中设 `hedge_domestic = false` 关闭）；同组最快 2 个上游并发仍保留。

### 7. 办公室电脑安装状态（供后续复测）

- 安装路径：`%LOCALAPPDATA%\Programs\NSGoGoGo Home\NSGoGoGo-Home.exe`；配置/数据：`%LOCALAPPDATA%\NSGoGoGo Home\`；开机自启 HKCU Run `NSGoGoGoHome`（登录后启动小窗口）。
- 当前监听 `127.0.0.1:53` + `[::1]:53` 与面板 `127.0.0.1:3000`（0.0.0.0:53 被 Windows ICS 的 svchost 占用，故本机采用回环监听；只在本机使用）。Windows Wi-Fi DNS：IPv4 `127.0.0.1, 192.168.1.1`，IPv6 `::1`。
- 上游：国内 `router`（192.168.1.1:53 UDP）+ `alidns` DoH；国外 `cloudflare` / `google` DoH 走 `socks5h://127.0.0.1:10808`。`router_overrides.domestic` 已含 4 个 CDN 域名。
- 注意：该机 v2rayN 的直连 DNS 仍是 AliDNS DoH、Chrome/Edge 安全 DNS 仍是 AliDNS；若要让浏览器经代理直连的域名也走 Home，需要在 v2rayN 把「直连 DNS」改 Home（远程 DNS 保持国外 DoH），并在 Chrome/Edge 关闭安全 DNS。


## 0.4.5 网络体检变化（2026-12-26）

- 移除「默认密码」检查项（改为首次登录强制改密，见 CHANGELOG 0.4.5）。
- `lan_listen`：`listen` 为回环地址（`127.0.0.1`/`::1`）时状态为 `ok`，正文说明“只在本机使用；手机/其它设备要用时再改监听地址”，不再产生可点“改为 0.0.0.0”的警告（避免用户为了消告警而把 DNS 暴露到局域网）。
- `system_dns` 步骤含 Windows 设置路径、IPv6 `::1`、v2rayN 直连 DNS、其它设备/路由器 DHCP、管理员 PowerShell 一行命令；卡片支持复制步骤，页面新增「复制待办步骤」一次复制全部待办步骤。
- `browser_doh` / `clients_using` 文案精简；`browser_proxy` 仅在 Home 收到查询时展示为 ok，否则由 `clients_using` 统一提示。
- 办公室真机 0.4.5 体检结果：**10 项通过、1 项待办**（`browser_doh` 仍检测到 Chrome/Edge secure DNS；按卡片步骤关闭后复检）。本机结果随浏览器设置变化，不固定为 1 项。
- 本地 e2e（`nc-e2e5`，DNS 15451 / 面板 18451，`listen=127.0.0.1`）：`GET /api/overview` 改密前 403、改密后 200；`POST /api/network/fix apply_cn_cdn` 等沿用 0.4.4 验证。


## 0.4.13 新增：IPv6 连通性 / AAAA 过滤自动诊断

- 体检流程先读当前配置 `performance.filter_aaaa`：
  - 已开启：直接显示「已开启 AAAA 过滤」，状态 `ok`；
  - 未开启：对 `www.baidu.com`、`www.qq.com`、`www.taobao.com` 并发查 AAAA（走当前真实分流）并对返回的 IPv6 地址尝试 TCP 443（超时 1.2s）。
- 判定（只报确定会拖慢浏览器的场景）：至少一个站点有 AAAA、没有任何站点 IPv6 连接成功、且存在 TCP 超时 → `ipv6_optimization` = `warn`，`fix=enable_filter_aaaa`，面板显示「一键开启 AAAA 过滤」；健康、无 AAAA、或无路由立即失败（浏览器会快速回退 IPv4）都视为 `ok`。
- 一键修复 `POST /api/network/fix {"action":"enable_filter_aaaa"}`：调用 `update_filter_aaaa_toml` 把 `[performance].filter_aaaa = true` 写入当前配置（保留注释与其它项、校验后原子写入），触发热重载并清空 DNS 缓存；`restart_required=false`。恢复时到「设置 → IPv6 优化」关闭即可，DNSSEC 严格校验客户端请勿开启。
- 实测（办公室 Windows 11，IPv6 正常）：体检项 ok（baidu/qq/taobao AAAA 连接 39.5/39.8/39.9ms）；本机防火墙直接丢弃会得到 WSAEACCES(10013) 立即错误，按设计归为 ok（浏览器会立即失败/快速回退，不告警）。
- 故障模拟（办公室 0.4.13，临时在 `[[hosts]]` 给 www.baidu.com/www.qq.com/www.taobao.com 同时加真实 A 与黑洞 AAAA `2408:871a:ffff:ffff::1`，测完恢复）：体检返回 `warn`、`fix=enable_filter_aaaa`、3 个域名 `timeout_domains`、连接约 1204.9ms 超时；`POST /api/network/fix` 返回 `changed=true, cleared=481, restart_required=false`，配置写入 `filter_aaaa = true`，再次体检为 `ok`（`filter_aaaa=true`），对 Home 查询 AAAA 返回 ENODATA、A 正常。
- 模拟故障下的 Headless Chrome 同环境 A/B（`--no-proxy-server`，15s 超时，单轮）：www.baidu.com load 1537→1178ms、www.taobao.com 3714→2867ms、www.qq.com 4432→4628ms（噪声）；本次只模拟 3 个主域 AAAA 黑洞，且 Chrome Happy Eyeballs 约 300ms 回退，真实 IPv6 故障影响所有 AAAA 域名，节省的等待会更广。

## 0.4.13 国内 CDN 预设扩充（真机 A/B）

新增 `apps.apple.com`、`itunes.apple.com`、`music.apple.com`、`books.apple.com`、`podcasts.apple.com`、`maps.apple.com`、`xp.apple.com`、`mzstatic.com`（覆盖 is1–5-ssl.mzstatic.com 等子资源）、`download.microsoft.com`。

- 办公室 Windows 11：Home 国外路由 vs AliDNS 国内解析（IPv4 首个地址）对比：apps.apple.com 151.101.67.6→221.204.17.7；itunes.apple.com 23.217.180.28→221.204.17.7；music.apple.com 23.217.180.28→125.39.194.64；books.apple.com 23.217.180.28→60.26.220.91；podcasts.apple.com 23.217.180.28→221.11.58.100；maps.apple.com 23.217.139.140→60.25.102.66；download.microsoft.com 184.27.209.196→42.101.27.130；is1-ssl.mzstatic.com 17.253.69.206→125.39.194.7；amp-api.apps.apple.com 151.101.131.6→221.204.17.7。
- curl --resolve 3 轮中位主文档 TTFB / TLS：apps 1310/1230→337/55ms；itunes 1852/1277→310/40ms；music 1922/1345→338/58ms；books 1830/1364→616/67ms；podcasts 1651/1263→977/75ms；maps 1089/668→79/62ms；download.microsoft.com 1471/1110→348/91ms。
- Headless Chrome（Home 系统 DNS、清缓存、`--no-proxy-server`）整页 load 多轮范围：apps 2.0–11.2s→1.2–4.1s；books 2.9–7.7s→2.5–6.6s；maps 9.1–11.3s→1.6–14.4s；podcasts 2.9–6.3s→2.4–10.5s；music 2.6–3.6s→2.9–4.3s。整页受动态 JS/资源影响波动很大（只覆盖主域、未覆盖 mzstatic/amp 子域时 podcasts/maps 出现 10.5s/14.4s 慢轮；把 mzstatic.com 加入预设后的单轮 podcasts 3.1s、maps 1.6s）；样本少，整页只作参考，主文档 TTFB/TLS 稳定改善。`tv.apple.com` 国内根路径 404 未加入。


## 0.4.15 新增：一键优化向导与全局部署引导（面板体检页）

- **一键优化向导**：体检页主按钮显示当前可自动修复项数量（最多 5 类现有修复：运营商下发 DNS、保留最快 2 个国内上游、国内 CDN 预设、IPv6 AAAA 过滤、乐观缓存）。点击后弹出向导，列出每项标题、说明与将执行的动作，逐项复选框默认全选（可取消，尤其是可选的乐观缓存）；点「开始优化」后前端按顺序调用既有 `POST /api/network/fix`，逐行显示处理中/已完成/失败/需重启，全部完成后自动重新体检并在结果中汇总成功/失败/需重启数量；不新增后端接口，复用既有修复动作及其校验/热重载/清缓存逻辑。向导不包含「热点保持热缓存」（在设置页单独开关）。
- **全局部署引导**：体检页新增「全屋设备覆盖」卡片和「全局部署引导」按钮，读取 `/api/system`（平台、监听、地址、`openwrt_setup.mode`）与当前体检报告，给出可复制的步骤：
  - 非 OpenWrt（Windows/Linux）：方案 A 部署 OpenWrt 路由器（一键在线安装命令、面板首次登录、`apply`/`apply-direct` 模式、DHCP DNS 与设备重连验证、架构限制）；方案 B 把当前电脑设为局域网 DNS（若当前监听回环，提示把 `[home] listen` 改为 `0.0.0.0` 并重启；Windows 给出 UDP/TCP 53 防火墙命令；给出当前本机地址；把路由器 DHCP DNS 改成该地址；代理/安全 DNS 绕过提示）；方案 C Linux 小主机/NAS/软路由。
  - OpenWrt：显示当前模式（`dnsmasq` / `direct` / `unknown`）与对应说明；`unknown` 时给出 apply/apply-direct 命令及 status/logread 排查命令；统一提示 DHCP DNS 与重连验证。
  - 所有命令/地址用 `data-copy` 复制按钮；不自动修改系统防火墙/路由器/DHCP，避免越权改网络。
- 面板静态检查：JS `node --check` 通过；中英 i18n 键各 503、无重复、向导/引导用键两端齐全。真实页面验收与发布状态见 0.4.15 更新日志。


## 0.4.17 新增：OpenWrt PassWall 一键接入卡片

当 `/api/system.platform == "openwrt"` 且 `/etc/init.d/passwall` 存在时，体检页显示 `#ncPasswallCard`：
- 描述状态：非直连（`dnsmasq`/`unknown`）、直连但国外 DoH 代理未配齐、或已接入；按钮在已接入或执行中禁用。
- 点击 `#ncPasswallBtn` 调用 `POST /api/network/fix {"action":"openwrt_passwall_oneclick"}`：后端把 `settings.upstreams` 中 `group=foreign && protocol=doh` 的项全部写为 `proxy=socks5h://127.0.0.1:1070` 并保存（热重载）；若 `nsgg-dns-preempt.nft` 尚不存在，则后台 `sh -c "(sleep 1; nsgogogo-home-setup apply-direct) > /tmp/nsgogogo-home-passwall-oneclick.log 2>&1"` 并返回 `restart_required=true`。
- 前端收到 `restart_required=true` 后显示 `正在切换并重启 Home…`，轮询 `/api/health`：检测到服务中断后再恢复即 `location.reload()`（最长 18 秒兜底）；不重启（已直连）则提示设置的 DoH 数量并刷新体检。
- 已直连且代理齐全时不再允许误点；单向只配置国外 DoH，国内与非 DoH 上游保持不变。相关单测：`passwall_oneclick_sets_only_foreign_doh_proxies`；i18n `nc_pw_*` 中英各 15 键齐全（总数 518/518）。
