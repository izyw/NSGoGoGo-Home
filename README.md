# NSGoGoGo Home

<p align="center">
  <img src="assets/logo.svg" width="96" alt="NSGoGoGo Home 标志">
</p>
<p align="center">
  <a href="https://github.com/izyw/NSGoGoGo-Home/releases/latest"><img src="https://img.shields.io/github/v/release/izyw/NSGoGoGo-Home?label=release" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MITNC--1.0%20(No%20Claude)-red.svg" alt="License: MITNC-1.0"></a>
  <img src="https://img.shields.io/badge/Rust-1.88%2B-orange.svg" alt="Rust 1.88+">
  <img src="https://img.shields.io/badge/platform-Linux%20%7C%20OpenWrt%20%7C%20Windows-lightgrey.svg" alt="Linux / OpenWrt / Windows">
  <img src="https://img.shields.io/badge/tests-163%20passed-brightgreen.svg" alt="163 tests passed">
</p>

面向家庭与小型局域网的 DNS 转发网关：局域网设备把 DNS 指向本机（UDP/TCP 53），
本机按国内 / 国外域名分流，默认通过 **DoH / DoH3 / DoT / DoQ** 加密转发，也支持显式添加 **UDP / TCP** 明文上游（国内运营商 DNS 直连最快），
并提供带账号登录、中英文切换、查询统计、查询日志和自动更新的可视化管理面板。

- 版本：0.4.19
- 可执行文件：`NSGoGoGo-Home`
- 配置文件：`/etc/nsgogogo-home/config.toml`
- 数据目录：`/var/lib/nsgogogo-home`
- 默认面板：Linux/OpenWrt `http://<本机IP>:3000`；Windows `http://127.0.0.1:3000`（占用自动顺延），默认账号 `admin` / `admin`
- Windows x64：`NSGoGoGo-Home.exe`（小型启动窗口 + 全网页管理；`%LOCALAPPDATA%\NSGoGoGo Home\config.toml`；0.4.6 起支持 `--install-service` 注册开机前后台 DNS 服务，登录前也可解析，详见 `docs/windows.md`）
- 发布包：Linux x86_64/aarch64 静态 tar.gz、Windows x64 zip、OpenWrt x86_64/aarch64/armv7 ipk 与 tar.gz
- 0.4.5 重点：首次登录强制改密；Windows 端口被占用自动回退 `127.0.0.1`；设置页「高级工具」折叠、更新页去掉重复清单格式；WSL Ubuntu 24.04（沙箱+systemd）与 OpenWrt 25.12.7 x86_64 用户态覆盖；Windows 真机实测托盘/隐藏恢复/服务重启/0.4.4→0.4.5 自更新。
- 0.4.19 重点：查询日志详情改成通俗中文说明（「查看这次查询的说明」），不再直接显示 filter_aaaa / local_filter / Hedge / Fallback 等内部术语；本地过滤/本机 hosts/本地转发/缓存/上游/失败原因用完整句子解释；隐藏为关闭状态的 Hedge/Fallback 和 0ms 缓存耗时，原始字段折叠到「排查用原始字段」；同时修正本地过滤等记录被误标为「上游」的来源标签（改为「本地过滤」「本机记录」「本地网络」）。
- 0.4.18 重点：修复上游延迟 P50/P95/P99 显示异常（原 19 个稀疏直方图桶直接返回桶上界，50–100ms 样本全显示 100ms、甚至高于平均值）；改为 279 个细粒度桶（2–100ms 1ms 精度、100–500ms 5ms、0.5–2s 25ms、2–5s 100ms，保留亚毫秒缓存桶），P50/P95/P99 恢复真实级别；新增回归单测，162 passed。
- 0.4.17 重点：网络体检页新增「检测到 PassWall：一键接入」卡片：自动把国外 DoH 上游统一设为 `socks5h://127.0.0.1:1070` 并后台切换为 `apply-direct` 直连模式（nft 优先收回 LAN:53），Home 自动重启/页面自动重连；把 OpenWrt + PassWall 配置从多条 SSH 命令缩减为「装完 → 面板点一次按钮 → PassWall 选节点开主开关」。
- 0.4.16 重点：修复 OpenWrt 24.10/23.05 opkg 的 `.ipk` 包格式（由旧 ar 归档改为 OpenWrt 新版 GNU tar.gz 外壳，并修复空 Depends 字段导致 opkg 段错误、Installed-Size 单位），实测 OpenWrt 24.10.4 armsr/armv8 安装成功，并与 PassWall 26.12.26-r1 + Xray 26.12.22 直连模式配合完成局域网 DNS、国内/国外分流和国外 DoH 经 PassWall 1070 代理验证。
- 0.4.15 重点：网络体检新增「一键优化向导」与「全局部署引导」：向导列出当前可自动修复项（可逐项勾选，默认全选可取消）顺序执行并显示每项结果后自动重新体检；全局部署引导按当前平台给出 OpenWrt 路由器部署命令、Windows/Linux 本机作为局域网 DNS 的步骤与防火墙命令、以及 Linux 小主机方案；都在面板体检页，不需要用户自己记命令。
- 0.4.14 重点：新增可选的「热点站点保持热缓存」（默认关闭，设置页手动开关）：对 2 分钟内访问≥3 次的站点在 TTL 最后 5%（至少 2 秒）后台刷新，只返回新鲜结果；办公室 mock 上游实测回访 46ms→1–2ms、32 秒内上游查询 5→6 次。DoH3 完成评估（仅 AliDNS 支持、热查询差异在噪声内，不新增预设/默认切换）。详见 `docs/feature-evaluation-keephot-doh3-0.4.14.md`。
- 0.4.13 重点：网络体检新增「IPv6 连通性 / AAAA 过滤」自动诊断与一键开启 `filter_aaaa`（仅当测试站有 AAAA 且 IPv6 TCP 超时时提示）；「国内 CDN 优化」预设扩充 Apple 子域/静态 CDN 与 download.microsoft.com（办公室真机 A/B 主文档 TTFB 明显下降；tv.apple.com 国内 404 未加入）。
- 0.4.12 重点：更新检查/下载新增自动使用本机代理（v2rayN 10808/10809、Clash 7890/7897、SOCKS 1080 以及 Home 上游里配置的代理端口，仅在端口监听时尝试）；即使 v2rayN「系统代理」未开启，也能走本机 v2rayN 内核访问 GitHub 更新。
- 0.4.11 重点：把「路由器 DNS」统一改名为「运营商下发 DNS（由路由器转发）」，并重写体检卡片说明，让非专业用户能看懂这个本地地址是什么。
- 0.4.10 重点：撤回 0.4.9 的运营商 DNS 硬编码候选与上游候选探测（不把特定用户/地区的地址推荐给其他用户）；保留 v2rayN 指南按要求删除提示句。
- 0.4.8 重点：修正 v2rayN 操作指南（代理端口在「设置 → 参数设置 → Core: 基础设置 → 本地混合监听端口」，不在「DNS 设置」；补充同机/异机要求与「直连 DNS 指向 Home」独立用途说明）。
- 0.4.7 重点：更新检查容错（系统代理/直连双通道、官方清单失败自动回退仓库 raw `latest.json`、失败 15 分钟重试、中文可执行错误提示）；国内 hedge 默认开启与 Windows 开机前后台服务见 0.4.6。
- 0.4.6 重点：国内路由跨组 hedge 默认开启（`[performance].hedge_domestic = true`，可设 false 关闭）；Windows 新增开机前 DNS 后台服务（`--install-service` 计划任务，未登录桌面也可解析，登录后启动器自动附着）；详见 `CHANGELOG.md` 与 `docs/windows.md`。
- 许可：[MIT + NO CLAUDE License (MITNC-1.0)](LICENSE)（`NC = No Claude`，不是“非商业限制”；商业使用仍允许，详见 [`LICENSE`](LICENSE)）

> **0.2.1 五方实测速览（2026-12-25，4 vCPU ARM64 回环、缓存命中，UDP/TCP q1000）**：NSGoGoGo Home **280,246 / 238,646 QPS（均 0 丢包）**；Unbound 1.26.3 254,179 / 235,837；SmartDNS 48.5 82,737※ / 78,044；MosDNS 5.3.4 108,232※ / 140,514；AdGuard Home v1.0.3 38,500※ / 42,469。**※ UDP q1000 饱和丢包**，详见下文「性能实测（0.2.1，五方同轮）」。

> **软件说明**：NSGoGoGo Home 是与 NSGoGoGo 并行的项目与软件 —— 目录、二进制名、
配置/数据目录、 systemd 服务与发布包；不内置在 NSGoGoGo 中，也不依赖 NSGoGoGo 运行。
> 它复用了 NSGoGoGo 已验证的高性能解析内核（上游池、缓存、域名分流、ECS、隐私与统计组件），
> 并按家庭网关的产品形态重构了入口（LAN 明文 53 → 加密上游）、认证与管理面板。

---

## 它解决什么问题

普通家用路由器/设备发出的 DNS 查询是明文 UDP 53，容易被劫持或泄露；手动给每台设备配置 DoH 又很麻烦。
NSGoGoGo Home 运行在局域网里的一台常开设备（软路由、NAS、树莓派、小主机或 Docker 宿主机）上：

```
局域网设备（DNS = 本机 IP）
        │  普通 DNS（UDP/TCP 53）
        ▼
  NSGoGoGo Home ── 国内域名后缀表 ──► 国内上游（DoH / DoH3 / DoT / DoQ，或 UDP / TCP 明文直连）
        │             （10 万+ 条）
        └──────── 其余域名 ────────► 国外上游（DoH / DoH3 / DoT / DoQ；DoH 可单独走代理）
```

- 设备侧零配置：只要把 DNS 指向本机 IP（或在路由器 DHCP 里下发本机 IP）。
- 出站协议可选：默认使用 DoH/DoH3/DoT/DoQ，每个加密上游都可以固定引导 IP（bootstrap）；国内可显式添加 UDP/TCP 明文上游（如运营商/公共 DNS），省去 TLS 握手；DoH 上游可单独设置 socks5h/http 代理。
- 可选本地域名条件转发：`[local_forward]` 可把 `.lan`/`home.arpa`/私有 PTR 交给本机 dnsmasq（OpenWrt 直连模式用，见 OpenWrt 文档）。
- 分流可管理：面板里自由添加、编辑、删除国内与国外上游；保存后约 3 秒内热重载，无需重启。
- 面板可观测：查询量、QPS、缓存命中率、延迟、热门域名、客户端排行、查询类型/响应码、最近查询日志与 CSV 导出。

---

## 功能特性

| 模块 | 实现 |
| --- | --- |
| 局域网 DNS 入口 | UDP + TCP 监听（默认 `0.0.0.0:53`，可配），普通 DNS 请求直接进入转发处理器；不提供递归查询；支持方法二直连模式（直接监听局域网 53） |
| 上游协议 | DoH / DoH3 / DoT / DoQ 加密上游 + **UDP / TCP 明文上游**（填 `IP:端口`，UDP 收到 TC 自动回退 TCP）；每组可配置多个上游，组内并发竞选（`fastest` / `balanced` / `prefer_positive` / `consensus` 响应语义选择，默认 `balanced`）、EWMA 健康分、失败降权、熔断、跨组回退与自适应 hedge |
| 每个上游独立代理 | DoH 上游支持 `proxy`（`socks5h://` / `socks5://` / `http://` / `https://`，如 `socks5h://127.0.0.1:1070`）；代理失败不回退直连；UDP/TCP/DoT/DoQ 走直连。0.4.1 起国内单组 DoH 在 `proxy` 留空时**真正直连**（不再读取 Windows 系统代理）；`proxy = "direct"` / `"system"` 可显式指定；详见 [`docs/experience-check.md`](docs/experience-check.md) |
| 本地域名条件转发 | `[local_forward]`：`enabled=true` 时把 `zones` 后缀（默认 `.lan`、`home.arpa`、`local`、私网反向 PTR）转发到本机 `address`（如 `127.0.0.1:53` dnsmasq）；不写入缓存，公网域名路径不变 |
| 国内外分流 | 二进制内嵌约 10.7 万条国内域名后缀表（开箱即用）；也支持外部规则文件 + `router_overrides` 强制指定；国内 → `domestic` 组，其余 → `foreign` 组 |
| 国内规则更新 | 「更新」页显示当前规则数量与来源；规则来源下拉可选官方仓库、dnsmasq-china-list（社区高频更新）、Loyalsoldier 每日构建（china-list）或自定义 URL，点「更新规则」下载校验后写回配置并热重载；也支持每行一个域名、dnsmasq `server=/…` 与 `domain:…` 文本格式 |
| 上游管理 | 面板自由增删改国内/国外上游：协议（DoH/DoH3/DoT/DoQ/UDP/TCP）、地址、引导 IP（可自动解析一次；UDP/TCP 不需要）、ECS 开关、DoH 独立代理、常用预设、在线测试连接；原子写入并热重载。0.4.2 起「一键添加推荐上游」自动检测本机默认网关并显示「运营商下发 DNS（由路由器转发）· <网关IP>:53」快捷预设（Windows/Linux），点击即可加到国内组；它是路由器/光猫本地 DNS 地址（路由器把查询转给运营商 DNS），不是公共 DNS，也不保证最快，实测数据见 [`docs/experience-check.md`](docs/experience-check.md) |
| 缓存 | 内存缓存（默认 100,000 条 / 64 MB），TTL 与负缓存；**乐观缓存（0.3.0 起，手动开关，默认关闭，对齐 AdGuard Home）**：可在「设置 → DNS 缓存 / 乐观缓存」开启；开启后新鲜 TTL 过期仍默认保留 **12 小时**（`stale_secs=43200`），命中立即回旧值（TTL 10 秒）并后台刷新，后台刷新同键 5 秒去重；可选 `verify`/`failure`；TTL 尾段预取、失败短缓存；**0.3.1 起面板显示缓存条目/内存占用并可一键清空缓存**；快照持久化保存乐观窗口内的过期条目（重启后仍可秒回，旧 C02 快照兼容）；0.1.7 起 A/AAAA 命中走 **wire 模板快路径**；0.1.8 起 UDP 为 **共享阻塞 socket + OS 线程 + recvmmsg/sendmmsg 批 16**；0.1.9 起 TCP 为 **阻塞连接线程 + BufReader + TCP_NODELAY**；**0.2.0 起缓存 wire-only 存储** |
| 高级 DNS 诊断 | 「设置 → 高级 DNS 诊断工具箱」：A/AAAA/HTTPS/TXT/MX/CNAME/SVCB/NS/SOA/SRV/CAA/PTR（PTR 可直接填 IP）；「按当前分流（不读缓存）」、用 Tokio `JoinSet` **并发对比路由分组的全部上游**、或指定单个上游；对比/指定模式走只读诊断通道，不改变上游健康统计、不读不写缓存、不写查询日志；逐上游显示 RCODE/耗时/最快标记/应答，可复制结果；API `POST /api/dns/diagnose` 返回 JSON；详见 [`docs/diagnostics-and-cache.md`](docs/diagnostics-and-cache.md) |
| 缓存条目管理 | 0.3.5 起「设置 → 缓存条目管理」支持按域名搜索、记录类型筛选、分页加载；显示 TTL/已存时间/命中次数/近似大小/ECS/View/负缓存/乐观过期状态；可**按精确缓存键删除单条**（同时清失败短缓存），下一次查询重新回源；列表不逐条解码 wire，服务端一次遍历筛选排序 |
| 打开网页体验体检 | 0.3.7 起「设置 → 打开网页体验体检」手动触发：从本机直连测默认 8 个（最多 12 个自定义）站点的冷 DNS（真实分流、不读缓存）、IPv4 TCP 连接、HTTPS 首字节 TTFB、HTTP 状态与 IPv6 连通性；给出 DNS P50 / 首字节 P50、逐 IP 明细与 IPv6/DNS/连接建议，可复制报告；不写缓存/日志，不改变默认行为；上游卡片同时显示 P50/P95/P99/失败率/样本数；详见 [`docs/experience-check.md`](docs/experience-check.md) |
| IPv6 优化 / AAAA 过滤 | 0.3.8 起「设置 → IPv6 优化 / AAAA 过滤」手动开关（默认关闭，`[performance].filter_aaaa`）：开启后 AAAA 查询直接返回 NOERROR 空应答（不查上游，旧缓存也不返回），HTTPS/SVCB 应答移除 `ipv6hint` 并清除 AD；缓存原应答不改写，热重载立即生效/关闭恢复；DNSSEC 严格校验客户端请勿开启 |
| 网络体检 | 0.4.2 起侧边栏「网络体检」：只读检查是否真的有客户端在用 Home、Windows 系统 DNS（IPv4+IPv6）、Chrome/Edge 安全 DNS、TUN 模式、运营商下发 DNS（由路由器转发）、国内上游延迟与数量、上游可用性、国外上游代理、Windows 系统代理、国内 CDN 优化、局域网监听、DNS 端口、OpenWrt 接入、乐观缓存与默认密码；能确定的优化提供一键修复（添加运营商下发 DNS / 保留最快 2 个国内上游 / 开启乐观缓存 / 启用国内 CDN 优化，写入需重启的会提示），其余卡片给出可执行的分步建议与「复制步骤」，可复制整份报告；详见 [`docs/network-checkup.md`](docs/network-checkup.md) |
| IPv6 / 浏览器 DNS / 国内 CDN | 0.4.4：Windows 系统 DNS 检测覆盖 IPv4+IPv6（发现路由器 RA 的 IPv6 DNS 如 fe80::1 会抢在 127.0.0.1 前面，导致 Home 收不到查询）；`listen=127.0.0.1` 时 Home 自动同时监听 `[::1]:53`；检测 Chrome/Edge 的 `dns_over_https` 安全 DNS 并给出关闭步骤；「国内 CDN 优化」一键把 `www.apple.com / support.apple.com / www.icloud.com / www.bing.com` 加入 `router_overrides.domestic` 并清缓存（办公室 Windows 11 真机 Headless Chrome 直连 A/B：3.7s→1.2s、5.9s→1.5s、5.2s→3.0s、1.5s→0.4s）；检测活动 TUN 虚拟网卡；详见 [`docs/network-checkup.md`](docs/network-checkup.md) |
| 账号登录 | 默认 `admin` / `admin`，PBKDF2-HMAC-SHA256 加盐哈希（100,000 次迭代）存于 `admin.json`（0600）；HttpOnly + SameSite=Lax 会话 Cookie（内存会话，重启失效）；登录失败节流；修改密码后其他会话失效 |
| 面板安全 | 所有写操作要求 `X-Requested-With: nsgogogo-home` 头（CSRF 防护）；CSP、X-Frame-Options、nosniff 等响应头；面板与 DNS 端口分离 |
| 中英文切换 | 登录页与整个管理面板均支持简体中文 / English，随时切换并记忆在浏览器；登录页默认语言可由 `home.language` 指定 |
| 外观 | 浅色 / 深色 / 跟随系统主题 |
| 统计与分析 | 累计查询量、当前 QPS、缓存命中率、平均延迟、P50/P95/P99、查询速率与命中率曲线（15 秒采样、保留 24 小时）；最近 2000 条查询的热门域名、客户端、查询类型、响应码、来源分布 |
| 查询日志 | 内存环形缓冲（默认 2000 条，可配 10–5000），按域名/客户端/类型/响应码/来源筛选，行内展开应答详情（CNAME/A/AAAA/TTL/可选地理位置）与**决策追踪**（规则/分组/上游/选择语义/hedge/fallback/缓存·上游·总耗时），CSV 导出含追踪列；不落盘 |
| 自动更新 | 面板支持检查并一键安装新版本（Linux / OpenWrt / Windows；Windows 由启动器下载校验、替换 exe 并重启）；默认使用官方 GitHub Release 清单，也可配置自建清单地址 |
| 防护 | 默认 ACL 仅放行回环、RFC1918 私网、链路本地、ULA 与 CGNAT 网段；每 IP 令牌桶限速；前缀感知限速 + 动态封禁；拒绝 ANY/AXFR/IXFR；ACL 可配 |
| 隐私 | 私有来源 IP 默认不向上游发送 ECS（避免泄露内网地址）；查询日志不写磁盘；关闭 `home` 内嵌地理位置查询（默认 `geo_enabled=false`） |
| 本地 hosts | 兼容配置中的 `[[hosts]]` 静态 A/AAAA 记录（面板暂不提供编辑） |
| 最快 IP 选路（可选） | `[fastest_ip] enabled=true`（默认关闭）：对多个 A/AAAA 候选并发 TCP 建连，最快（最先连通）IP 移到首位（reorder），其余候选保留；仅冷查询/后台刷新生效，缓存命中不探测。0.3.9 的 HTTPS TTFB 探测经真实 Chromium 通过 Home A/B 证实会显著拖慢整页，已在 0.4.0 移除；详见 `docs/experience-check.md` 与 `docs/feature-evaluation-fastest-ip-lazy-cache.md` |
| 热重载 | 配置、`home-settings.json`、ACL allow_file、域名规则文件约 3 秒自动检测；面板保存立即触发；`SIGHUP` 立即重载；监听/端口/面板账号等启动项需重启 |
| 跨架构 | x86_64 / aarch64 静态 musl 发布包，不依赖目标机 glibc；另提供 OpenWrt 版（`.ipk` / tar.gz，支持 x86_64、aarch64、armv7） |
| OpenWrt 集成 |  `openwrt/` 打包：procd 服务、dnsmasq 自动转发与还原、真实客户端 IP 还原（`add-subnet` ECS）、OpenWrt 默认配置；详见 [`openwrt/README.openwrt.md`](openwrt/README.openwrt.md) |
| Windows 版 | 单 exe：默认打开 580×448 现代卡片式 Win32 小型启动窗口（状态、网页地址/打开网页、网页端口默认 `127.0.0.1:3000` 占用自动顺延、开机自启、启动时隐藏到托盘、重启服务）；后台无窗口子进程跑 DNS/面板；网页端口可在小窗口或网页「设置」修改并双向同步，开机自启写入 Run 项 + 启动文件夹备用脚本；其余全部在网页配置；详见 [`docs/windows.md`](docs/windows.md) |
| 设置页（全平台统一） | 所有版本共用网页面板：启动与访问（网页端口、开机自启与 Windows 自启自检）、运行诊断、账号与语言外观、DNS 缓存/乐观缓存（统计/清空/容量/**缓存条目搜索与单条删除**）、测试域名解析、**高级 DNS 诊断工具箱**、**打开网页体验体检**（可附加整页同源资源加载近似）、**IPv6 优化 / AAAA 过滤**、实时日志、高级完整 `config.toml`；页面版本变化自动刷新；真实浏览器整页测速脚本 `scripts/experience-browser.mjs`（Node 22+）随包提供；详见 [`docs/unified-config-panel.md`](docs/unified-config-panel.md)、[`docs/diagnostics-and-cache.md`](docs/diagnostics-and-cache.md) 与 [`docs/experience-check.md`](docs/experience-check.md) |

## 性能实测（0.2.1，五方同轮）

> **统一口径（2026-12-25）**：4 vCPU ARM64（Neoverse-N1 @ 2.0 GHz）/ 24 GiB / Debian 13 / Linux 6.12，本机回环；`dnsperf 2.14.0` 客户端与服务端共享同一 4 vCPU。19 个 A 记录域名，**每轮开始前重新预热两遍**（个别域名实时 TTL 仅约 14–35 s，避免中途回源），保证热缓存命中。NSGoGoGo Home 开启查询日志（内存 2000 条）+ 统计 + ECS、`edns_padding=false`、缓存 10 万条 / 64 MiB；Unbound 走 DoT，其余走 DoH，上游均为 `1.1.1.1`（热缓存路径不访问上游）。宿主为共享环境，压测期间 loadavg 约 1.9–11.8；每项 3 轮取均值。**以下为合成热缓存上限，不代表公网冷查询或真实业务承诺。**

### 五方吞吐与平均延迟（QPS / ms，3 轮均值）

| 场景（dnsperf） | 指标 | **NSGoGoGo Home 0.2.1** | Unbound 1.26.3 | SmartDNS 48.5 | MosDNS 5.3.4 | AdGuard Home 1.0.3 |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| UDP `q100 -c50 -T2 -l5` | QPS | **253,955** | 201,285 | 81,938 | 108,513 | 40,166 |
| 〃 | 平均延迟 | **0.168** | 0.266 | 1.192 | 0.804 | 2.318 |
| UDP `q1000 -c50 -T2 -l6` | QPS | **280,246** | 254,179 | 82,737※ | 108,232※ | 38,500※ |
| 〃 | 平均延迟 | **1.304** | 2.207 | 1.997※ | 0.865※ | 5.442※ |
| TCP `q20 -c20 -T2 -l6` | QPS | **107,549** | 83,757 | 61,264 | 69,782 | 35,944 |
| 〃 | 平均延迟 | **0.085** | 0.171 | 0.316 | 0.162 | 0.365 |
| TCP `q200 -c20 -T2 -l6` | QPS | **199,876** | 175,380 | 73,948 | 118,906 | 43,278 |
| 〃 | 平均延迟 | **0.317** | 0.798 | 2.689 | 1.498 | 4.482 |
| TCP `q1000 -c20 -T2 -l6` | QPS | **238,646** | 235,837 | 78,044 | 140,514 | 42,469 |
| 〃 | 平均延迟 | **1.025** | 3.006 | 12.751 | 6.743 | 23.278 |

> **※ UDP q1000 饱和丢包**：SmartDNS / MosDNS / AdGuard Home 在 `-q 1000 -c 50` 下达到默认配置瓶颈，3 轮累计 `lost` 与 `Udp.RcvbufErrors` 均为 **4,992**（约 1,664/轮）、**5,364**（约 1,788/轮）、**4,694**（约 1,565/轮）；其平均延迟不含超时/丢失查询，**不能与 0 丢包延迟直接比较**（例如 MosDNS 的 0.865 ms 低于 NSGoGoGo Home 的 1.304 ms，但前者每轮丢约 1,788 条）。NSGoGoGo Home 与 Unbound 全部档位、五方所有 TCP 档位及 UDP q100 均 **0 丢包**；完成的查询全部 100% NOERROR，NSGoGoGo Home 全部轮次 0 失败/0 限流/0 SERVFAIL。

### 配置、内存与 CPU（同轮对照）

| 程序（版本） | 配置要点（均为 1.1.1.1 上游） | 预热 RSS → 压测峰值 | 服务端 CPU 秒/轮（UDP q1000 / TCP q200 / TCP q1000） | 响应大小 |
| --- | --- | ---: | ---: | ---: |
| **NSGoGoGo Home 0.2.1** | 内存日志 2000 + 统计 + ECS；缓存 10 万/64 MiB；`edns_padding=false` | 38.0 → 42–58 MiB | 12.3 / 13.9 / 13.8 | 77 B |
| Unbound 1.26.3 | 4 线程 `so-reuseport`、4 MiB rcvbuf；msg/rrset 64/128 MiB；DoT | 31.5 → 31.5 MiB | 11.2 / 12.1 / 14.2 | 77 B |
| SmartDNS 48.5 | 最小配置；cache 32768；关闭测速；无 UI/查询日志 | 6.6 → 6.8 MiB | 6.0 / 6.0 / 6.0 | 77 B |
| MosDNS 5.3.4 | 最小 cache 32768 + forward（并发 1）；无 metrics/查询日志 | 24.3 → 33.5 MiB | 12.2 / 15.1 / 15.4 | 108 B |
| AdGuard Home 1.0.3 | 关闭 protection/filtering/safe_search；`ratelimit=0`；4 MiB cache；内存日志 + 统计 | 51.3 → 74.9 MiB | 15.2 / 16.3 / 16.2 | 77 B |

- **NSGoGoGo Home vs Unbound（五档全胜）**：QPS 分别 **+26.2% / +10.3% / +28.4% / +14.0% / +1.2%**（按 UDP q100、UDP q1000、TCP q20、q200、q1000 顺序），0 丢包平均延迟 **-36.8% / -40.9% / -50.3% / -60.3% / -65.9%**；UDP q1000 与 TCP q1000 差距较小，属同档竞争。NSGoGoGo Home 比 Unbound 多 6–26 MiB 内存，换来内置日志/统计/ECS/面板；Unbound 仍是更省内存的成熟递归解析器。
- **NSGoGoGo Home vs SmartDNS**：NSGoGoGo Home 吞吐约 **1.8–3.4×**；SmartDNS 以 **6.6–6.8 MiB 内存、约 1 核 CPU** 显著领先资源占用，适合极低内存路由器，但只有最小纯转发核心。
- **NSGoGoGo Home vs MosDNS**：NSGoGoGo Home 吞吐约 **1.5–2.6×**；MosDNS 无内置面板/查询统计/查询日志，UDP q1000 同样有约 1,788 条/轮丢包，单条响应 108 B 偏大；适合需要插件链的高级玩家。
- **NSGoGoGo Home vs AdGuard Home**：NSGoGoGo Home 吞吐约 **3.0–7.3×**，平均延迟约为其 **1/4–1/23**；AGH 热身 RSS 51.3 MiB、峰值 74.9 MiB，强项是完整功能套件（过滤、DHCP、入站加密 DNS、重写、长期落盘统计等），不是纯缓存转发定位。

> 完整测试条件、逐轮 qps/延迟范围、CPU/内存/丢包原始值、分项解读与复现命令：[`docs/performance-0.2.1.md`](docs/performance-0.2.1.md) · [`docs/benchmarks/five-way-cache-hit-0.2.1.json`](docs/benchmarks/five-way-cache-hit-0.2.1.json)。**本文不宣称所有场景“最强”**：数据只覆盖上述主机、配置、缓存命中与合成查询集。

### 缓存内存布局（0.2.0 引入、0.2.1 沿用）

`alloc-probe` 同夹具（12,000 条合成流量、单线程，计数分配器有额外开销）：

| 指标 | 0.1.9 parsed 缓存 | 0.2.x wire-only | 变化 |
| --- | ---: | ---: | ---: |
| 单条保留内存（普通命中前） | 2,482.0 B | **732.6 B** | **-70.5%** |
| EDNS 条目派生无 EDNS 模板后 | 2,482.0 B | **832.8 B** | **-66.4%** |
| 插入分配次数/条 | 63.29 | **21.64** | -65.8% |
| 插入吞吐（条/秒） | 144,856 | **321,464** | **+121.9%** |
| 缓存命中查询延迟 | 739.1 ns | **605.2 ns** | -18.1% |

> 数据面演进报告：[0.2.0 wire-only 缓存](docs/performance-cache-wire-0.2.0.md) · [0.1.9 TCP](docs/performance-tcp-blocking-fastpath.md) · [0.1.8 UDP](docs/performance-udp-blocking-batch.md) · [0.1.7 快路径](docs/performance-fastpath.md)。

---

## 与 AdGuard Home 的定位对照（截至 0.2.1）

| 维度 | **NSGoGoGo Home 0.2.1** | AdGuard Home v1.0.3 |
| --- | --- | --- |
| 核心定位 | 家庭/小局域网**加密 DNS 转发网关**：LAN 53 → 国内/国外分流 → DoH/DoH3/DoT/DoQ 上游 | 全功能网络 DNS 套件：广告/跟踪过滤、DHCP、入站加密 DNS、重写、长期统计等 |
| 上游与分流 | 内置 107,721 条国内域名后缀；国内/国外两组上游自由管理；支持 `router_overrides` / 外部规则 | 通用上游 + 手写域名规则/逐域名上游；无内置中国域名表 |
| 客户端入口 | 局域网 UDP/TCP 53 单监听；不做入站 DoH/DoT/DHCP | 入站 DoH/DoT/DoQ/DNSCrypt 服务端、DHCP v4/v6、逐客户端策略 |
| 面板与运维 | 中英双语、浅/深/跟随系统；Linux/OpenWrt/Windows 统一“配置与调试”页；全平台自动更新（Windows 由启动器替换 exe 并重启） | 多语言全功能面板、安装向导、过滤生态、长期落盘统计/日志、客户端/重写管理 |
| 平台与体积 | Linux x86_64/aarch64 静态 musl、Windows x64 zip、OpenWrt ipk/tar；0.2.1 二进制 9.6 MB，OpenWrt ipk 约 4 MB 级 | Windows/macOS/Linux/FreeBSD/Docker 等 27 种发布；v1.0.3 arm64 二进制 33.7 MB、OpenWrt 24.10 官方 ipk 10.1 MB |
| 缓存命中性能（2026-12-25 同轮） | **UDP 280,246 / TCP 238,646 QPS（q1000，0 丢包）**；UDP q100 为 AGH 的 6.3×、TCP q1000 为 5.6× | 38,500※ / 42,469 QPS（q1000；UDP 饱和丢包，详见上文五方表）；强项是功能广度而非纯缓存吞吐 |

> 说明：NSGoGoGo Home 的“转发”由受信任的加密上游完成递归与 DNSSEC 校验，本程序负责入口、分流、缓存、ECS、加密出站与管理面板；它不运行明文 53 递归解析。
> 逐项功能对照（基于 0.1.1 轮次调研 + 0.2.1 新增能力补注）、选型建议与更多对手见 [`docs/adguard-home-comparison.md`](docs/adguard-home-comparison.md)、[`docs/smartdns-mosdns-comparison.md`](docs/smartdns-mosdns-comparison.md)、[`docs/dnsmasq-unbound-comparison.md`](docs/dnsmasq-unbound-comparison.md)。

---

## 快速开始

> 发布包下载与 SHA-256 校验文件见 [GitHub Releases](https://github.com/izyw/NSGoGoGo-Home/releases)。

### 方式一：一键在线安装（推荐）

**Linux（x86_64 / aarch64）**：

```bash
curl -fsSL https://raw.githubusercontent.com/izyw/NSGoGoGo-Home/main/scripts/install-online.sh | sudo bash
```

自定义端口时可透传安装参数，例如：

```bash
curl -fsSL https://raw.githubusercontent.com/izyw/NSGoGoGo-Home/main/scripts/install-online.sh | \
  sudo bash -s -- --dns-port 5353 --panel-port 3000
```

> 若服务器只有 `wget`，把 `curl -fsSL` 换成 `wget -qO-` 即可。

**OpenWrt（x86_64 / aarch64 / armv7）**：

```sh
wget -qO- https://raw.githubusercontent.com/izyw/NSGoGoGo-Home/main/openwrt/install-online.sh | sh
```

> 若 `wget` 不可用，可把 `wget -qO-` 换成 `curl -fsSL` 或 `uclient-fetch -qO-`。

一键脚本会自动识别架构、下载最新发布包并校验 SHA-256；Linux 随后执行发布包内安装脚本，OpenWrt 会自动优先使用 opkg 安装 ipk（无 opkg 或架构不匹配时使用通用 tar.gz），保留已有配置与数据。

### 方式二：手动下载发布包安装

```bash
# 按 CPU 架构选择：x86_64 或 aarch64
tar xzf NSGoGoGo-Home-0.2.1-linux-x86_64.tar.gz
cd NSGoGoGo-Home-0.2.1-linux-x86_64
sudo ./install.sh
```

安装脚本会：

1. 安装二进制到 `/usr/local/bin/NSGoGoGo-Home`；
2. 首次安装时生成 `/etc/nsgogogo-home/config.toml`（已存在则保留），创建 `/var/lib/nsgogogo-home`；
3. 写入并启用 systemd 服务 `nsgogogo-home.service`（授予 `CAP_NET_BIND_SERVICE` 绑定 53，不降低系统安全性）；
4. 启动服务并打印面板地址与局域网 DNS 设置提示。

可选参数：`./install.sh --dns-port 5353 --panel-port 3000 --no-start`，详见 `./install.sh --help`。

其他平台同页下载 Release 附件即可：

- **Windows x64**：`NSGoGoGo-Home-0.2.1-windows-x86_64.zip`，解压后双击 `NSGoGoGo-Home.exe`（或 `install-windows.cmd`）；配置/日志在 `%LOCALAPPDATA%\NSGoGoGo Home\`，详见下文及 [`docs/windows.md`](docs/windows.md)。
- **OpenWrt**：`nsgogogo-home_0.2.1-1_<OpenWrt 架构，如 x86_64 / aarch64_cortex-a53>.ipk` 或 `NSGoGoGo-Home-0.2.1-openwrt-<arch>.tar.gz`（`x86_64` / `aarch64` / `armv7`）；安装时自动配置 dnsmasq 转发与客户端 IP 还原，详见 [`openwrt/README.openwrt.md`](openwrt/README.openwrt.md)。

**如果 53 端口被 `systemd-resolved` 占用**（Debian/Ubuntu 常见）：安装脚本会给出警告。可以二选一：

```bash
# 方案 A：关闭 resolved 的 stub listener（保留系统解析，需要重启 resolved）
sudo sed -i 's/^#\?DNSStubListener=.*/DNSStubListener=no/' /etc/systemd/resolved.conf
sudo systemctl restart systemd-resolved
# 方案 B：改用非标准端口（然后需要把设备 DNS 指向本机时无法指定端口——不推荐，除非配合路由器端口转发）
```

### 首次使用

1. 浏览器打开 `http://<本机局域网IP>:3000`，使用默认账号 **admin / admin** 登录；
2. 按页面顶部提示到「设置」修改默认密码（至少 6 位）；
3. 到「上游 DNS」确认/添加国内、国外上游（内置默认：AliDNS + DNSPod；Cloudflare + Google）；
4. 把局域网设备的 DNS 设置为面板首页显示的**本机局域网 IP**（或在路由器 DHCP 的 DNS 选项中下发该 IP）；
5. 到「查询日志」确认能看到设备查询记录与应答。

> 确保系统防火墙放行 `53/udp` 与 `53/tcp`（局域网侧）以及 `3000/tcp`（面板侧，仅建议局域网可访问）。

### 方式三：源码构建 / 开发运行

```bash
cargo build --release
./target/release/NSGoGoGo-Home --config ./config/home.toml.example --check
# 开发/非 root 测试时可复制示例配置并把 dns_port 改成高位端口（如 15353）
./target/release/NSGoGoGo-Home --config /path/to/config.toml
```

首次启动会在数据目录生成：

- `admin.json`：管理员账号（0600）；
- `home-settings.json`：面板保存的国内外上游等设置（0640）；
- `cache.bin`：缓存快照（如配置了 `cache.persist_path`）。

---

## 管理面板

| 页面 | 内容 |
| --- | --- |
| **概览** | 统计卡片（总查询量 / 当前 QPS / 缓存命中率 / 平均延迟）、局域网 DNS 设置提示（自动探测本机 IP，点击复制）、QPS 与缓存命中率曲线、热门域名、客户端排行、查询类型与响应码分布、上游健康状态 |
| **查询日志** | 域名 / 客户端 / 类型 / 响应码 / 来源筛选；自动刷新；点击行展开应答详情（类型、值、TTL、可选地理位置）；导出 CSV |
| **上游 DNS** | 国内上游、国外上游两栏；每张卡片展示协议、地址、引导 IP、ECS、健康度与最近成功/失败/延迟；支持添加（含常用预设与在线测试）、编辑、删除、恢复默认 |
| **更新** | 当前版本、检查新版本、更新说明、自动更新设置与一键安装入口（Windows 同样可用，由启动器替换 exe 并重启） |
| **设置** | 修改管理员密码；界面语言（中文 / English）；主题（跟随系统 / 浅色 / 深色）；系统信息（版本、架构、运行时长、DNS 与面板监听、局域网 IP、数据/配置/设置文件路径、规则数、上游数、查询日志状态） |

语言切换与主题保存在浏览器 `localStorage`。会话 Cookie 为 `HttpOnly; SameSite=Lax`，仅保存在内存，
服务重启后需重新登录。

---

## 配置说明

完整示例见 [`config/home.toml.example`](config/home.toml.example)。常用项：

```toml
[home]
listen = "0.0.0.0"         # 局域网 DNS 监听地址
dns_port = 53              # 局域网 DNS 端口（UDP + TCP）
panel_listen = "0.0.0.0"
panel_port = 3000          # 管理面板端口（HTTP）
data_dir = "/var/lib/nsgogogo-home"
language = "zh-CN"         # 登录页默认语言：zh-CN / en

[acl]
allow = ["127.0.0.0/8", "::1/128", "10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "169.254.0.0/16", "100.64.0.0/10", "fc00::/7", "fe80::/10"]
# 留空 = 不限制来源。若局域网使用其他网段（或公网 IPv6 SLAAC），请把对应网段加入 allow。

[router]
# domestic_files 留空 = 使用内嵌的 10 万+ 国内域名后缀表
# domestic_files = ["/etc/nsgogogo-home/domestic-domains.txt"]
default_route = "foreign"
fallback = true

[query_log]
enabled = true
max_entries = 2000
geo_enabled = false
```

### 面板设置文件与热重载优先级

- 面板保存的国内/国外上游列表写入 `data_dir/home-settings.json`。
- 启动/热重载时，`Config::load` 先读取 `config.toml`，再应用 `home-settings.json`：
  **设置文件中的 `upstreams` 优先于 `config.toml` 中对应字段**。
- 首次启动时若 `home-settings.json` 不存在，会用 `config.toml` 中的上游（或内置四个默认上游）生成该文件。
- 修改 `hosts`、`router_overrides`、`acl`、`cache`、`ecs` 等非面板项请编辑 `config.toml`（约 3 秒热重载；监听端口、`data_dir`、`query_log.enabled` 等启动项需重启）。

### 上游地址格式

- **DoH / DoH3**：填写完整 `https://...` 地址，或只填主机名（自动补全 `https://<host>/dns-query`）；不允许 `http://`。
- **DoT / DoQ**：填写主机名（如 `dns.alidns.com`、`cloudflare-dns.com`），真实连接地址由 `bootstrap` 决定。
- **UDP / TCP**：填写 `IP` 或 `IP:端口`（默认端口 53），例如 `223.5.5.5`、`223.5.5.5:53`；不需要 bootstrap，按 IP 直连；仅支持直连，不支持代理。
- **代理怎么选（仅 DoH 上游显示）**：

| 你的情况 | 在「代理方式」里选 |
| --- | --- |
| 国内上游，或同一台机器没有代理软件 | **不用代理（直连）** |
| OpenWrt 上运行 Passwall / Passwall2 | **用 Passwall（本机 1070 端口）** |
| OpenWrt 上运行 OpenClash | **用 OpenClash（本机 7893 端口）** |
| 同一台机器运行 Clash / Mihomo / FlClash / CMFA | **用 Clash / Mihomo / FlClash / CMFA（本机 7890 端口）** |
| 同一台机器运行 Clash Verge / Clash Verge Rev | **用 Clash Verge（本机 7897 端口）** |
| 同一台机器运行 v2rayN | **用 v2rayN（本机 10808 端口）** |
| 改过代理端口、其他软件或代理在另一台设备 | **自定义代理地址…**，填 `socks5h://127.0.0.1:端口` 或 `socks5h://代理IP:端口` |

  选预设后会自动填入地址，不需要手写；选「不用代理」就是直连。配置了代理的 DoH 上游只走该代理，代理失败不会回退直连；留空时 Windows 使用系统代理、Linux/OpenWrt 直连。DoT/DoQ 暂不支持单独代理，受限网络请改用 DoH；同一台机器跑代理时推荐用上面的显式代理预设，不依赖「系统代理」开关。

### 代理搭配分步指南（按界面操作）

先记住两点：①「国内上游」保持直连，不要设置代理；②只有「国外分组」里的 **DoH** 上游能单独设置代理（DoT/DoQ 暂不支持，受限网络请改用 DoH）。Home 要和代理软件在同一台设备上，或能访问到代理软件的局域网 IP。

#### 一、OpenWrt 软路由用户（Passwall 或 OpenClash，二选一开启）

Home 和代理插件装在同一台 OpenWrt 路由器上；Passwall 与 OpenClash 不要同时启用。

**通用准备（两种方案都要做）**

1. 把 NSGoGoGo Home 装到 OpenWrt（发布页下载对应 CPU 架构的 `.ipk`，或使用在线安装脚本），装好后自动启动。
2. 浏览器打开 `http://路由器IP:3000`，默认账号 `admin` / `admin`，先修改管理员密码。
3. 确认 OpenWrt 的 LAN DHCP 下发给设备的 DNS 是路由器自己的局域网 IP（默认就是；在「网络 → 接口 → LAN → DHCP 服务器 → 高级设置 → DHCP 选项」不要填 `6,外部DNS`）。手机/电脑重新连一次 Wi-Fi。
4. 按你用的代理插件选方案 A（Passwall，配 Home 直连模式）或方案 B（OpenClash，配 Home 默认 dnsmasq 转发模式）。

**方案 A：Passwall / Passwall2（Home 直连模式）**

1. `服务 → Passwall → 节点列表`：导入/添加节点；进入「基本设置 → 主要」，打开「主开关」，在「代理节点」选中可用节点。
2. 仍在「基本设置 → 主要」：确认「节点 Socks 监听端口」保持默认 `1070`，建议保持「节点 Socks 本机监听」勾选（只允许本机访问，Home 够用）。
3. 「基本设置 → 模式」：「代理模式」选「中国列表以外（大陆白名单，推荐）」（不同版本可能显示为「大陆白名单 / 非中国大陆 IP」，不要选 GFW 列表）；确认勾选「路由器本机代理」（默认已勾选）。点页面底部「保存并应用」。
4. 「基本设置 → DNS」：**保持「DNS 重定向」勾选（默认已勾选，不要取消）**——Home 直连模式的 nft 规则 `priority -2` 会先于 Passwall 接管局域网 53；取消反而会让 Passwall 改写系统 dnsmasq。点「保存并应用」。
5. 在路由器 SSH 执行 `nsgogogo-home-setup apply-direct`，再执行 `nsgogogo-home-setup status`，确认显示直连模式生效。之后如果「基本设置 → DNS」里能看到可编辑的「直连 DNS」「远程 DNS」，把两者都填成 `路由器局域网IP:53` 并保存并应用（把路由器本机漏到 Passwall 的查询也送回 Home）；看不到这两个输入框就跳过。
6. 回到面板 → 上游 DNS → 国外分组 → 编辑任一 DoH 上游 → 代理方式选「用 Passwall（本机 1070 端口）」→ 点「测试连接」成功 → 保存并生效；其他国外 DoH 上游同样改。
7. 验证：设置 → 测试域名解析，`baidu.com` 走国内分组、`example.org` 走国外分组。若节点服务器本身是域名，先在 Home 的 `hosts` 或路由器 `/etc/hosts` 写死节点 IP（或改用 IP 节点），避免解析节点域名时绕圈。

**方案 B：OpenClash（Home 默认 dnsmasq 转发模式）**

1. `服务 → OpenClash → 配置文件`：导入/选择可用配置并点「应用配置」；确认 OpenClash 运行状态为已启动、节点能代理上网。
2. 「插件设置 → 模式设置」：如果当前页面是 Fake-IP 模式（底部有「切换页面到 Redir-Host 模式」），先点它并确认重启；页面刷新后把「运行模式」选为「Redir-Host（兼容）模式」（不要选 TUN 模式）。点「保存配置」→「应用配置」。
3. 「插件设置 → 流量控制」：把「实验性：绕过指定区域 IP」设为「绕过中国大陆」，点「保存配置」→「应用配置」。
4. 「插件设置 → DNS 设置」：把「本地 DNS 劫持」改成「禁用（Disable）」，点「保存配置」→「应用配置」（OpenClash 重启后不再抢局域网 53 端口，也不再改写 dnsmasq）。
5. 「覆写设置 → 常规设置」：找到「HTTP(S)&SOCKS5 混合代理端口（Mixed Port）」，设为 `7893`（默认就是 7893；HTTP `7890` / SOCKS5 `7891` 不是混合端口），点「保存配置」→「应用配置」。
6. 在路由器 SSH 执行 `nsgogogo-home-setup apply`（注意是 `apply`，不是 `apply-direct`），再执行 `nsgogogo-home-setup status` 确认是 dnsmasq 转发模式。如果之前执行过 `apply-direct`，先 `nsgogogo-home-setup revert-direct` 再 `apply`。之后如果重启过 OpenClash 或 DNS 不通，重新执行一次 `nsgogogo-home-setup apply`。
7. 回到面板 → 上游 DNS → 国外分组 → 编辑任一 DoH 上游 → 代理方式选「用 OpenClash（本机 7893 端口）」→ 点「测试连接」成功 → 保存并生效。
8. 验证：设置 → 测试域名解析，`baidu.com` 走国内分组、`example.org` 走国外分组；再用手机/电脑访问国外网站确认 OpenClash 代理正常。

#### 二、Windows 用户（v2rayN / Clash Verge / FlClash / CMFA 等）

代理软件和 Home 在同一台 Windows 上填 `127.0.0.1`；代理在手机或另一台电脑上时，在 Home 选「自定义代理地址」，填那台设备的局域网 IP:端口，并在代理软件里开启「允许局域网连接」。

1. 双击 `NSGoGoGo-Home.exe` 启动：会弹出小启动窗口并显示网页地址（默认 `http://127.0.0.1:3000`，端口被占用会自动往后顺延）。保持它运行；所有设置都在网页里。
2. Windows 防火墙弹窗时选「允许专用网络」；并在 Windows 网络设置里把当前 Wi-Fi/以太网设为「专用网络」。
3. 如果手机或其他设备要拿这台电脑当 DNS：以管理员身份打开 PowerShell，各执行一次（已放行可跳过）：
   ```powershell
   New-NetFirewallRule -DisplayName "NSGoGoGo Home DNS UDP" -Direction Inbound -Action Allow -Protocol UDP -LocalPort 53 -Profile Private
   New-NetFirewallRule -DisplayName "NSGoGoGo Home DNS TCP" -Direction Inbound -Action Allow -Protocol TCP -LocalPort 53 -Profile Private
   ```
4. 启动你的代理软件并选中可用节点（保持运行），然后按下面对应的软件设置。Home 直接连代理软件的本地端口，不依赖「系统代理」开关。

**v2rayN（v2ray 客户端）**

1. 打开 v2rayN，导入订阅/添加节点，选中节点并启动内核；主界面底部状态栏会显示 `本地:[mixed:10808]`。
2. 查看/修改端口：设置 → 参数设置 → 第一个页签「Core: 基础设置」→「本地混合监听端口」，默认 `10808`（同时监听 HTTP 和 SOCKS5）。
3. 面板国外 DoH 上游 → 代理方式选「用 v2rayN（本机 10808 端口）」→ 点「测试连接」成功 → 保存。端口改过就选「自定义代理地址」，填 `socks5h://127.0.0.1:实际端口`。
   - 前提：v2rayN 与 Home 在同一台电脑；Home 在别的设备时把 `127.0.0.1` 换成那台电脑的局域网 IP，并在 v2rayN 打开「允许来自局域网的连接」。
   - 这一步**不需要**改 v2rayN 的「DNS 设置」；「直连 DNS」指向 Home 是另一个用途（让经 v2rayN 直连的浏览器域名也走 Home 解析）。
4. 想让经 v2rayN 的直连域名也走 Home：另在「设置 → DNS 设置 → DNS 基础设置」把「直连 DNS」填 `127.0.0.1:53`（字段只接受预设时选 `localhost`，并确认 Windows 系统 DNS 已设为 `127.0.0.1`，IPv6 为 `::1`）；「远程 DNS」保持 `1.1.1.1` 或国外 DoH 都可以；不要启用「v2ray 自定义 DNS / sing-box 自定义 DNS」页签。

**Clash Verge / Clash Verge Rev**

1. 打开 Clash Verge，导入订阅并启用配置，选一个可用节点，确认 Clash 内核正在运行。
2. 设置 → Clash 设置 → 端口设置：在弹窗里「混合代理端口」保持默认 `7897`（保存后关闭弹窗）。不需要打开「系统代理」或「TUN 模式」，Home 会直接使用这个本地混合端口。
3. 面板国外 DoH 上游 → 代理方式选「用 Clash Verge（本机 7897 端口）」→ 点「测试连接」成功 → 保存。

**FlClash**

1. 打开 FlClash，导入订阅并启用，选好可用节点，保持 FlClash 运行。
2. FlClash 设置 → 常规 → 端口：在弹窗里「混合端口」保持默认 `7890`（改了就以界面显示为准）。
3. 面板国外 DoH 上游 → 代理方式选「用 Clash / Mihomo / FlClash / CMFA（本机 7890 端口）」→ 点「测试连接」成功 → 保存。

**CMFA（Clash Meta for Android，安卓手机 / 模拟器）**

1. 在安卓设备打开 CMFA，导入订阅并启用，选好节点；设置 → 覆写 → 常规：把「复合端口」设为 `7890`，并打开「允许来自局域网的连接」。
2. CMFA 在手机/另一台设备上时，记下它的局域网 IP；在 Home 的国外 DoH 上游选「自定义代理地址」，填 `socks5h://手机IP:7890`，并保证手机和 Windows 在同一局域网。
3. 若 CMFA 跑在这台 Windows 的安卓子系统/模拟器里，填 `socks5h://127.0.0.1:7890`；模拟器网络隔离导致连不上时，改用模拟器可访问的宿主机地址，或直接在 Windows 上装 FlClash / Clash Verge。点「测试连接」成功 → 保存。

#### 最后：让手机和电脑真正用上 Home

1. 在「设置 → 测试域名解析」分别测试 `baidu.com`（应走国内分组）和 `example.org`（应走国外分组）；都返回 NOERROR 就说明上游分流与代理通了。
2. 让设备把 DNS 指向运行 Home 的设备：OpenWrt 方案默认由路由器 DHCP 下发；Windows 方案在手机/电脑的 Wi-Fi DNS 里填 Windows 的局域网 IP（其他设备不能填 127.0.0.1）。本机自己也可用该局域网 IP。
3. 验证：手机/电脑访问国内网站与国外网站正常，并在面板「查询」页看到国内/国外分组记录。
4. 如果失败：确认代理软件在运行且节点可用；端口改过就选「自定义代理地址」；国外上游必须是 DoH；跨设备代理要开「允许局域网连接」并放行防火墙；OpenClash 要确认运行模式为 Redir-Host（兼容）且本地 DNS 劫持为禁用；Passwall 要确认 DNS 重定向仍然勾选且执行过 `apply-direct`。

- **bootstrap**：`IP` 或 `IP:端口`（DoH 默认 443，DoT/DoQ 默认 853）。留空时由面板在保存前用系统 DNS 解析一次并写入固定 IP；当本机系统 DNS 不可用或上游域名特殊时，请手动填写。
- 面板「测试连接」会对 `example.com` 发起 A 查询，返回 RCODE、延迟与应答。

---

## Windows 版本（x64）

Windows 版没有传统软件主界面，只有一个**小型启动窗口** + 全网页管理（详见 [`docs/windows.md`](docs/windows.md)）：

1. 下载 `NSGoGoGo-Home-<版本>-windows-x86_64.zip` 并解压；直接双击 `NSGoGoGo-Home.exe` 可便携运行；或双击 `install-windows.cmd` 安装到 `%LOCALAPPDATA%\Programs\NSGoGoGo Home` 并建开始菜单快捷方式（均无需管理员权限）。
2. 现代卡片式小窗口显示网页管理地址（默认 `http://127.0.0.1:3000`；**3000 被占用会从 3000 向后自动顺延**并显示实际端口）、“打开网页”、“网页端口 + 应用”、“开机自启（登录 Windows 后自动启动）”、“启动时隐藏到托盘（后台运行，不显示窗口）”、“重启服务”。网页端口也可直接在网页「设置 → 启动与访问」修改，两处共用 `config.toml` 并双向同步（网页修改后自动重启并跳转新地址）。点击右上角 X 隐藏到系统托盘（DNS 服务继续运行）；托盘左键单击/双击恢复窗口，右键菜单可显示主窗口、打开网页面板或退出；再次双击程序也会唤起已有窗口。
3. 网页首次登录 `admin` / `admin`，立即改密（默认密码提示可点「不再提示」关闭）；左侧 **“设置”** 页集中账号/外观、缓存与解析测试、运行诊断、日志与高级配置；小程序升级后页面自动刷新，无需强制刷新缓存。
4. 局域网设备把 DNS 指向这台 Windows 电脑的局域网 IP（程序默认监听 `0.0.0.0:53`，UDP/TCP）；概览页 DNS 地址卡片优先显示本机 `127.0.0.1`（标注“本机”），再显示局域网地址（标注“其他设备”）。首次启动如弹出 Windows 防火墙提示请允许“专用网络”，否则需手动放行 UDP/TCP 53 入站。管理面板只监听 `127.0.0.1`。
5. **国外上游与代理**：每个 DoH 上游可选「代理方式」预设（v2rayN `10808`、Clash Verge `7897`、Clash / Mihomo / FlClash / CMFA `7890`、Passwall `1070`、OpenClash `7893` 或自定义 `socks5h://…`）；推荐使用显式代理预设，Home 直接连接代理软件本地端口，不依赖「系统代理」开关，代理失败不回退直连。DoT/DoQ/UDP/TCP 暂不支持单独代理（受限网络请改用 DoH）。上游编辑框的“引导 IP”留空或失效时，测试/保存会自动在预设与系统解析的候选 IP 中实测并修正（UDP/TCP 不需要引导 IP）。
6. 配置文件、管理员账号、上游/更新设置、启动器偏好与缓存快照都在 `%LOCALAPPDATA%\NSGoGoGo Home\`（`config.toml`、`launcher.json`、`data\`、`logs\server.log`、`logs\launcher.log`）；入口目录与程序目录分离，替换 exe 不会丢数据。开机自启同时写入当前用户 `HKCU\…\Run` 注册表项和启动文件夹 `NSGoGoGoHome.vbs` 备用脚本（均已带 `--config` / `--hidden`），程序升级或路径变化后打开设置页会自动修复；设置页「开机自启自检」可查看注册表命令、备用脚本状态和最近启动器日志。无需管理员权限。
7. **升级**：在网页“更新”页检查并点击更新即可（默认使用官方 GitHub Release 清单，也支持自建清单）；Windows 由启动器下载校验并暂存新 exe，服务退出后替换安装目录 exe（旧文件保留为 `.previous`）并自动重新启动，配置与数据保留。也可手动替换 exe。

构建/打包：`CARGO_TARGET_DIR=… CARGO_NET_OFFLINE=true ./scripts/build-windows.sh`（需要 Rust `x86_64-pc-windows-gnu` 目标与 `x86_64-w64-mingw32-gcc`），产物 `dist/NSGoGoGo-Home-<版本>-windows-x86_64.zip` + `.sha256` + JSON。

## 配置与调试页（全平台统一）

0.2.1 起，Windows/Linux/OpenWrt 共用同一个网页面板（`assets/home.html` 单文件，内嵌进二进制）：

- 左侧“配置与调试”：统一配置中心横幅（平台、管理地址、Windows 重启服务）、快捷入口（上游 DNS / 查询日志 / 自动更新 / 账号与外观）、启动与访问（平台、DNS 监听、运行方式、开机自启开关/状态）、运行诊断（版本、架构、时长、上游数、规则数、日志、配置路径、一键复制）、实时日志（内存环形缓冲，刷新/复制）、完整 `config.toml`（在线 TOML+业务校验、错误行号、改动提示、保存原子写回 0600、热重载、需要重启的字段提示）。
- 新 API 与平台差异、重启/自启行为、测试记录见 [`docs/unified-config-panel.md`](docs/unified-config-panel.md)。
- Linux/OpenWrt 不提供网页内重启（沿用 systemd/procd）和开机自启开关（由系统服务管理）；配置编辑器仍可修改监听/端口并提示重启。OpenWrt 重打包自动带上该页面。

## OpenWrt 版本

同一内核另有 OpenWrt 专用打包（x86_64 / aarch64 / armv7），见 [`openwrt/README.openwrt.md`](openwrt/README.openwrt.md)：

- 一键在线安装：`wget -qO- https://raw.githubusercontent.com/izyw/NSGoGoGo-Home/main/openwrt/install-online.sh | sh`（自动识别架构并保留已有配置）；
- 安装包：`dist/openwrt/nsgogogo-home_<版本>-1_<OpenWrt架构>.ipk`（opkg）与 `NSGoGoGo-Home-<版本>-openwrt-<arch>.tar.gz`（apk 版 OpenWrt 25+ / 手动安装）；
- 集成方式：dnsmasq 继续监听 LAN 53 并负责 DHCP/本地域名，把上游查询转发到 `127.0.0.1:5335`；`nsgogogo-home-setup apply` 自动备份并配置 dnsmasq，卸载时恢复；
- 真实客户端 IP：dnsmasq `add-subnet=32,128` 附带完整 ECS，程序在 `home.trust_ecs_client=true` 且来源为回环时还原真实客户端 IP，用于 ACL/限速/查询日志；
- 默认监听 `127.0.0.1:5335`、面板 `:3000`、数据 `/etc/nsgogogo-home/data`、缓存 2 万条 / 16 MB、不写 flash；
- 暂不支持 MIPS/MIPSel 路由器（`ring` 无 MIPS 后端）；不提供 LuCI 应用（直接使用 Web 面板）。

构建：`./openwrt/build-openwrt.sh [x86_64] [aarch64] [armv7]`（armv7 需要 `/opt/musl-cross/armv7l-linux-musleabihf-cross` 交叉工具链）。

## 性能与对比数据

- **0.2.1 最新五方实测报告（NSGoGoGo Home / Unbound / SmartDNS / MosDNS / AdGuard Home）**：[`docs/performance-0.2.1.md`](docs/performance-0.2.1.md) · 原始逐轮数据 [`docs/benchmarks/five-way-cache-hit-0.2.1.json`](docs/benchmarks/five-way-cache-hit-0.2.1.json)
- **早期轮次与选型参考**：[SmartDNS / MosDNS 0.1.3 轮次](docs/smartdns-mosdns-comparison.md)、[AdGuard Home 0.1.1 轮次](docs/adguard-home-comparison.md)、[dnsmasq / Unbound 0.1.6 轮次](docs/dnsmasq-unbound-comparison.md)；这些旧轮次与本轮不是同日同配置，不用于当前表格。
- **数据面演进报告**：[0.2.0 wire-only 缓存与内存布局](docs/performance-cache-wire-0.2.0.md)、[0.1.9 TCP 阻塞数据面](docs/performance-tcp-blocking-fastpath.md)、[0.1.8 UDP 阻塞批处理](docs/performance-udp-blocking-batch.md)、[0.1.7 UDP 快路径](docs/performance-fastpath.md)
- **对比口径提醒**：同上文与 `docs/performance-0.2.1.md` 第 1、2 节；UDP q1000 的 SmartDNS/MosDNS/AGH 有饱和丢包（表中 ※），不能只比较平均延迟。

## 安全与隐私

- **默认密码**：`admin` / `admin`，首次登录后请立即在「设置」修改；面板会持续提示直到修改。
- **面板暴露面**：默认 HTTP 监听 `0.0.0.0:3000`，仅建议在家庭内网使用；不要在不可信网络直接暴露 3000，可结合防火墙、反向代理（HTTPS + 更强认证）或 VPN 使用。
- **DNS ACL**：默认仅允许私网/回环/链路本地/CGNAT 来源，避免变成开放解析器；若你的设备使用其他网段（例如公网 IPv6），请按需在 `[acl] allow` 中追加，或设置 `allow = []` 放开（会同时放开限速与 abuse 兜底）。
- **ECS**：默认私有来源 IP 不会向上游发送 ECS；如你需要固定 ECS（例如运营商/CDN 调度），在 `[ecs] fallback_subnet` 中配置公网子网。`home.trust_ecs_client`（默认 false，仅 OpenWrt 模板开启）只信任回环来源的完整 ECS（/32、/128）用于还原客户端 IP，客户端 ECS 仍会被剥离后重新生成。
- **查询日志**：仅在内存中保存最近 2000 条（可配），不写磁盘；地理位置查询默认关闭（开启后会向 `geo_endpoint` 发送应答 IP）。极端高 QPS 压测下日志线程会自动 shedding（丢弃/抽样）以保护 DNS 延迟，家庭正常流量完整记录。
- **下载来源**：建议仅从官方 GitHub Releases 获取发布包。

---

## 架构与代码结构

```
NSGoGoGo-Home/
├── Cargo.toml / Cargo.lock      #  crate：nsgogogo-home，二进制 NSGoGoGo-Home
├── src/
│   ├── main.rs                  # 启动：明文 DNS 入口 + 面板 + 热重载编排
│   ├── home_dns.rs              # 局域网 UDP/TCP 53：共享阻塞 UDP + 每连接阻塞 TCP 线程，慢路径回 hickory
│   ├── home_panel.rs            # 管理面板 HTTP 服务、会话/登录节流、全部 /api/*、统计采集
│   ├── home_settings.rs         # home-settings.json 模型、校验、bootstrap 解析、配置合并
│   ├── auth.rs                  # admin.json：PBKDF2 密码哈希、默认账号、改密
│   ├── util.rs                  # hex / sha256 / 时间
│   ├── upstream.rs / resolver.rs / cache.rs / router.rs / ecs.rs / hosts.rs / views.rs / metrics.rs / querylog.rs / acl.rs / privacy.rs / secure.rs
│   │                            # 复用自 NSGoGoGo 的高性能解析内核与安全组件（本项目内自带源码）
│   └── ...（保留的兼容模块：tunnel/acme/旧 panel/health 等，当前 NSGoGoGo Home 启动路径未启用）
├── assets/home.html             # 单文件面板（内联 CSS/JS，无外部依赖，支持中英文）
├── assets/logo.svg
├── config/home.toml.example     # 示例配置
├── rules/domestic-domains.txt   # 国内域名后缀表（同时编译进二进制作为默认）
├── scripts/
│   ├── install.sh               # 发布包安装脚本（二进制/systemd/配置）
│   ├── install-online.sh        # Linux 一键在线安装脚本
│   ├── build-release.sh         # 双架构静态 musl 打包
│   ├── build-windows.sh         # Windows x64 打包（zip + sha256 + JSON）
│   └── release-next.sh          # 升版本 + 测试 + clippy + 打包
├── systemd/nsgogogo-home.service
├── docs/design.md               # 设计说明、API 列表与热重载细节
└── vendor/                      # hickory 本地最小补丁（DoH3 并发/HTTP 错误处理）
```

**复用**：NSGoGoGo Home 项目内包含所需的解析内核源码（非路径依赖 NSGoGoGo），可单独构建、发布、安装与升级；
NSGoGoGo 项目的改动不会自动进入 NSGoGoGo Home，反之亦然。二者的版本号、配置文件、端口与发布物互不共享。

### 数据流

1. 设备 → 本机 `:53`（UDP/TCP）→ `ForwardHandler`（ACL / 限速 / 协议校验）→ `Resolver`。
2. `Resolver` 计算缓存键（含 View/ECS 语义）、查缓存；命中且新鲜直接返回；即将过期按策略预取或 stale verify。
3. 未命中 → 按域名路由（`router_overrides` > 国内后缀表 > 默认 `foreign`）→ 对应上游组（`domestic` / `foreign`）。
4. 上游组内并发/加权竞选（默认最多 2 个并发）、熔断与降权、跨组回退（`router.fallback`）；ECS 按私有/公网来源处理。
5. 响应写回缓存与查询日志（内存）并返回设备；内置 `[[hosts]]` 命中时直接应答不发上游。

更细的设计、全部管理 API 与状态机见 [`docs/design.md`](docs/design.md)。

---

## 测试与验证

```bash
cargo test --locked                # 100 项单元测试
cargo clippy --all-targets -- -D warnings
```

开发/发布验证包括：

- 单元测试：认证（默认账号/改密/拒绝弱密码）、设置校验与 bootstrap 解析、
  路由/缓存/ECS/ACL/查询日志/面板会话与限流等；
- 端到端（本机高位端口）：
  - UDP/TCP 明文 DNS 查询 → 加密上游（DoH）解析成功，国内外域名分别命中对应上游组；
  - 面板登录（默认账号/错误密码/CSRF/登录节流）、会话、修改密码；
  - 上游新增（自动解析 bootstrap）、非法地址拒绝、删除保护、恢复默认、测试连接、热重载后新上游产生成功统计；
  - 查询日志筛选、应答详情、CSV 导出；
  - 面板更新页的检查与升级流程；
  - 浏览器验证登录、中英文切换、各页面与弹窗、添加/删除上游、查询展开、深色主题。

- 0.2.1 新增验证：Windows x64 启动器（Wine 下端口 3000 占用→3001 顺延、HKCU 开机自启开关、网页端口修改与重启、子进程 `--server`）；Linux/OpenWrt/Windows 共用“配置与调试”页（配置读取/校验/保存/热重载/日志环）；详见 [`docs/windows.md`](docs/windows.md)、[`docs/unified-config-panel.md`](docs/unified-config-panel.md)。
- 完整回归、端到端与模块验证见 [`docs/verification.md`](docs/verification.md)；性能复测见 [`docs/performance-0.2.1.md`](docs/performance-0.2.1.md)。

---

## 已知限制

- 当前版本（0.2.1）不包含广告/跟踪过滤、家长控制、DHCP 服务、局域网侧 DoH/DoT/DoQ 入站服务端、面板 HTTPS、持久化查询日志与统计落盘；OpenWrt 版暂不支持 MIPS/MIPSel 路由器且不提供 LuCI 应用（直接使用内置 Web 面板）；全平台支持在线自动更新（Windows 由启动器替换 exe 并重启，配置/数据保留）。
- 面板默认按 HTTP 明文提供（与 AdGuard Home 初始安装类似），请仅在可信局域网使用，或放在 HTTPS 反代/VPN 之后。
- 查询日志与图表采样仅在内存中，重启后清空。
- 绝大多数家用/小型局域网场景可直接使用；若局域网大量使用公网 IPv6，请记得把该网段加入 `[acl] allow`。

## License

本项目原创代码、文档与基准数据采用 **MIT + NO CLAUDE License (MITNC-1.0)**，见 [`LICENSE`](LICENSE)。
`NC` 表示 **No Claude**（不是“非商业限制”）：商业使用、修改、再分发仍按 MIT 风格条款允许，但排除
Anthropic, PBC 及其关联方、Claude / Claude Code / ClaudeBot 等（详见 LICENSE 第 2 节）。
第三方 `vendor/` 组件保留其各自的 MIT/Apache-2.0 许可证；在切换本许可证之前发布的快照仍按当时的 MIT 许可。
