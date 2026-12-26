# 网络体检（0.4.2）

面板侧边栏新增「网络体检」页，用来检查当前设置是否已经适合自己的网络。它只读取配置与运行统计，**不会自动改设置**；能确定的优化提供一键修复按钮，其余给出可以照着执行的步骤。支持中英文。

## 检查项与可一键修复

| 检查项 | 触发条件 | 状态 | 一键修复 / 建议 |
| --- | --- | --- | --- |
| 设备是否真的在用 Home | 自本次启动以来实际客户端 DNS 查询数 `queries_total == 0`（启动预热不计入） | 可优化 | 无自动修复；提示 DNS 还指向别处，给出本机 127.0.0.1、其它设备用局域网 IP、路由器 DHCP、OpenWrt `apply/apply-direct`、`nslookup` 验证的步骤与「去概览看接入地址」；有查询时显示查询/缓存命中/回源数 |
| 路由器 DNS | 检测到本机默认网关（Windows `route.exe print -4` / Linux `/proc/net/route`），且国内上游没有该网关的 `IP:53` UDP/TCP 上游 | 可优化 | **一键添加路由器 DNS**：写入国内分组 UDP 上游。说明：`192.168.1.1:53` 是路由器/光猫的本地 DNS 转发地址，不是公共 DNS；本地跳数低但速度取决于路由器缓存/运营商递归，也可能被劫持，不保证最快 |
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
2. 看到「可一键修复」的按钮（如「一键添加路由器 DNS」「一键保留最快 2 个」「一键开启乐观缓存」）直接点。
3. 需要手动调整的卡片展开步骤照做；卡片底部如果提供「去上游 DNS 页 / 去设置页」按钮可直接跳转。
4. 修改完或重启后再点「重新体检」；需要重启才生效的修复在页顶有「重启 Home」提示（Windows 为按钮，Linux/OpenWrt 给命令/手动方式）。
5. 「复制体检报告」把全部检查结果和步骤复制成纯文本。

## API（均需管理面板登录 + `X-Requested-With: nsgogogo-home` 的写请求）

- `GET /api/network/checkup`：返回 `report{generated_at_ms, platform, version, gateway, system_proxy, summary{total,ok,warn,issue,fixable}, checks[{id,status,category,fix,data}]}`（`clients_using` 数据为 `queries/cache_hits/cache_misses/uptime_secs`）。`status` = `ok | warn | issue`；`fix` 仅是可一键执行的动作 ID。
- `POST /api/network/fix`，body `{ "action": "add_router_dns" | "prune_domestic" | "enable_optimistic" }`：
  - `add_router_dns`：检测默认网关并在国内组添加 UDP 上游（已存在返回 `changed:false`；检测不到默认网关返回 400 `gateway_not_found`）。
  - `prune_domestic`：按当前延迟保留最快 2 个国内上游并删除其余（不可用时返回 400 `nothing_to_prune`）。
  - `enable_optimistic`：保留注释地修改 `config.toml` 的 `[cache].optimistic=true`，返回 `restart_required:true`。
- `GET /api/system/gateway` 额外返回 `system_proxy`（Windows 系统代理开启时的地址；其它平台为 `null`）。上游页快捷预设的文案改为「路由器 DNS · <网关IP>:53」，不再写「本地网关 UDP」「国内最快」等容易误解的说法；其原理与限制在快捷区说明和网络体检卡片里写清。

## 设计依据（0.4.1 真实 Windows 办公电脑实测）

- 路由器 DNS 国内冷解析 6.4–11.1 ms；默认 AliDNS/DNSPod DoH 在系统代理开启时 34–59 ms，修复直连后 17–20 ms；Home 缓存命中 0.3 ms（P95 0.9），直查路由器 7.7 ms。详见 [`docs/experience-check.md`](experience-check.md) 与 [`docs/benchmarks/office-windows-0.4.1.json`](benchmarks/office-windows-0.4.1.json)。
- 路由器 DNS **不是必然最快**：它只是到路由器的本地跳数最短，真实解析速度取决于路由器递归/运营商缓存；也可能返回被劫持结果（实测该办公电脑路由器对 9 个国外域名中的 5 个返回假 IP）。所以网络体检把它作为「可选、可比较」的国内上游建议，由用户点击后自行对比或删除，而不是硬编码为默认。
- 系统代理实测：Windows 系统代理开启时 Chrome 经代理访问的域名 `dns_ms=0`，页面速度由代理节点决定，Home DNS 不参与；网络体检会明确提示这一点，避免把 DNS 正确宣传成浏览器页面一定更快。

## 实现位置

- 后端：`src/netcheck.rs`（纯检查/精简计划/单测）、`src/home_panel.rs`（`/api/network/checkup`、`/api/network/fix`、上游/统计映射）、`src/gateway.rs`（默认网关与 Windows 系统代理读取）、`src/config.rs`（`update_cache_optimistic_toml`）。
- 前端：`assets/home.html` 侧边栏「网络体检」、`#page-network`、`nc*` i18n 与 `loadNetworkCheckup/renderNetworkCheckup/runNetworkFix/copyNetworkReport`。
- 测试：`cargo test --locked` 146 passed；覆盖 `netcheck` 的路由器 DNS 缺失/存在、慢上游精简计划、故障上游、国外代理/系统代理、回环监听/非 53 端口/乐观缓存/默认密码、OpenWrt 跳过与接入模式，以及配置 `optimistic` 写入单测。

## 真实 Windows 验证（0.4.2 发布前）

- 将 0.4.2 Windows x64 测试副本（独立数据目录、DNS 15421 / 面板 13000，未动用户安装）上传到办公室 Windows 11 电脑：
  - `GET /api/system/gateway` 返回 `gateway=192.168.1.1`、`system_proxy=127.0.0.1:10808`（WinINET 注册表读取成功，约 0.7s 含 PowerShell/ssh 隧道往返）。
  - `GET /api/network/checkup`：`router_dns=warn(add_router_dns)`、`optimistic_cache=warn(enable_optimistic)`、`browser_proxy=warn(127.0.0.1:10808)`、`default_password=issue`；`domestic_upstreams`/`upstream_failures` 通过。
  - `POST /api/network/fix {"action":"add_router_dns"}` 成功添加 `192.168.1.1:53` UDP 国内上游，路由项变为 `ok`；随后 `prune_domestic` 保留 `192.168.1.1:53`（P50 10ms）与 AliDNS DoH（100ms）、移除 DNSPod DoH（200ms）。
  - 面板 `/` HTML 含新文案「路由器 DNS · 」，不再出现「本地网关 UDP」。
- 测试目录、测试进程、NRPT 规则已清理；用户系统代理恢复 `127.0.0.1:10808`；Windows 目标二进制 clippy 零警告、Linux 145 tests passed。

## 0.4.3 补充：接入检查与系统代理解法

- **先确认 Home 真的在解析**：`clients_using` 读取自启动以来的真实客户端查询数（预热不计）。为 0 时给出本机 `127.0.0.1`、其它设备局域网 IP、路由器 DHCP、OpenWrt `apply/apply-direct`、`nslookup` 验证步骤；有查询时显示查询/缓存命中/回源数。本地实测：查询前 `warn(queries=0)`，发送一次 UDP DNS 查询后 `ok(queries=1, cache_misses=1)`。
- **Windows 系统代理开启时并不是死路**：浏览器把域名交给代理软件（例如 v2rayN），如果代理软件自己的「直连 DNS」用的是 AliDNS DoH，则国内直连域名也不会经过 Home。可落地做法（以 v2rayN 7.x 为例，办公室电脑实测配置为 DirectDNS=`https://dns.alidns.com/dns-query`、Wi-Fi DNS=`192.168.1.1`）：
  1. v2rayN「设置 → DNS 设置 → DNS 基础设置/简易 DNS」→ 直连 DNS 填 `127.0.0.1:53`（若只接受预设则选 `localhost`，同时把 Windows IPv4 DNS 设为 `127.0.0.1`）；远程 DNS 保持国外 DoH；保存后重启核心/重启 v2rayN。
  2. **先确认 Home 正在运行且已开机自启**，再把 Windows Wi-Fi/以太网的 IPv4 DNS 改为 `127.0.0.1`（其它设备用 Home 的局域网 IP，不要填 127.0.0.1）。
  3. v2rayN 路由用「绕过大陆/白名单」：国内域名直连并由 Home 解析；国外域名仍经代理，页面速度由代理节点决定，Home 无法加速节点。
  4. 改完打开国内网站，回网络体检点「重新体检」；「设备是否真的在用 Home」查询数应开始增加。若仍为 0，检查 DirectDNS 格式（`127.0.0.1:53` vs `localhost`）并确认核心已重启。
- 不想用系统代理时，也可以让浏览器只代理国外域名（PAC/插件），或把 Home 放 OpenWrt + Passwall/OpenClash 与流量同一套分流。
