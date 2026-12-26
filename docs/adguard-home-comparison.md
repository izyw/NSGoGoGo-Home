# NSGoGoGo Home 0.1.1 与 AdGuard Home v1.0.3 全面对比

> 历史文档：本文为 0.1.1 轮次记录，当时项目采用 MIT；当前许可为 MITNC-1.0，当前性能见 [`performance-0.2.1.md`](performance-0.2.1.md)。

- 对比日期：2026-12-23
- 对比对象：
  - **NSGoGoGo Home 0.1.1**（Rust，MIT，独立于 NSGoGoGo 的独立产品）
  - **AdGuard Home v1.0.3**（Go，GPL-3.0，2026-12-21 发布）
- 按用户要求，**不对比广告/跟踪过滤**（过滤规则列表、Safe Browsing、家长控制、Blocked services 等过滤生态不参与比较与打分）。
- 性能数据为同一台 4 vCPU ARM64 主机上实测；功能项依据官方文档、官方配置 schema 与项目源码核对。

## 0. 结论摘要

1. **功能广度：AdGuard Home 全面领先。** 它是一套全功能局域网 DNS 套件：内置 DoH/DoT/DoQ/DNSCrypt 服务端、DHCP v4/v6、客户端识别与逐客户端策略、DNS 重写、长期统计与查询日志落盘、35 种界面语言、Windows/macOS/Linux/FreeBSD/MIPS 全平台发布。
2. **家庭加密转发核心：NSGoGoGo Home 够用且更聚焦。** 它把“局域网设备把 DNS 指向本机 → 国内外自动分流 → DoH/DoH3/DoT/DoQ 加密上游”这条主链路做得更直接：内置 107,721 条国内域名后缀表、面板分国内/国外两组管理上游、保存后约 3 秒热重载、OpenWrt 一键 ipk 集成 dnsmasq 并还原真实客户端 IP、中英双语、可无人值守自动更新。
3. **性能：NSGoGoGo Home 在缓存命中热路径明显更快、更省资源。** 同一主机同上游的实测：
   - 缓存命中 UDP：**84,805 QPS vs 38,493 QPS（2.2 倍）**，平均延迟 1.82 ms vs 5.90 ms；
   - 缓存命中 TCP：**145,242 QPS vs 41,867 QPS（3.5 倍）**，平均延迟 1.22 ms vs 4.63 ms；
   - 单客户端缓存命中：P50 **0.060 ms vs 0.181 ms**；
   - 预热后内存：约 **32 MB vs 81 MB**，压测后约 **41 MB vs 136 MB**；
   - 单文件二进制 **9.9 MB vs 33.7 MB**；OpenWrt ipk **4.4 MB vs 10.1 MB**（后者安装后约 30 MB）。
   - 未命中缓存的冷查询基本相当（单客户端 8.1 ms vs 7.0 ms，主要是到 1.1.1.1 的公网 RTT），并发冷查询受公网上游抖动主导，没有稳定倍差。
4. **选型一句话：**
   - 只要“家庭/小局域网加密 DNS 转发 + 国内外分流 + 可视化面板 + 统计日志 + 轻量/高性能/OpenWrt” → **NSGoGoGo Home**。
   - 需要广告过滤（本次不对比）、DHCP、局域网侧 DoH/DoT/DoQ 服务端、逐客户端策略、长期落盘日志与统计、多平台/MIPS、35 语言 → **AdGuard Home**。

---

## 1. 基本定位与版本

| 项目 | NSGoGoGo Home 0.1.1 | AdGuard Home v1.0.3 |
| --- | --- | --- |
| 定位 | 家庭/小局域网加密 DNS 转发网关（NSGoGoGo 高性能内核的独立分支产品） | 全功能网络级 DNS 服务器 + 广告/跟踪过滤（本次不比较过滤） |
| 实现语言 | Rust（tokio、hickory、rustls、mimalloc） | Go |
| 许可证 | MIT | GPL-3.0-only |
| 发布时间/状态 | 2026-12；独立项目、独立二进制/配置/服务/发布包 | 2026-12-21；成熟广泛部署 |
| 默认面板 | `http://<IP>:3000`，默认 `admin/admin` | `http://<IP>:3000`（首次启动安装向导创建账号） |
| 配置方式 | TOML + 面板保存的 `home-settings.json`；部分高级项仅配置文件 | YAML（`AdGuardHome.yaml`）+ 面板/HTTP API |
| 默认 DNS 入口 | 明文 UDP/TCP 53（可配置） | 明文 UDP/TCP 53；可选 DoH/DoT/DoQ/DNSCrypt 服务端 |

---

## 2. 功能对比

图例：✅ 支持；⚠️ 部分支持/仅配置文件/有限；❌ 不支持。

### 2.1 DNS 入口与协议

| 能力 | NSGoGoGo Home 0.1.1 | AdGuard Home v1.0.3 | 说明 |
| --- | --- | --- | --- |
| 局域网明文 DNS（UDP/TCP） | ✅ 单监听地址，默认 `0.0.0.0:53`，可配 IPv4/IPv6 与端口 | ✅ `bind_hosts` 可列多个 IPv4/IPv6 地址，`port` 可配，可关闭明文 | Home 是单监听地址；AGH 可多地址/双栈 |
| 局域网侧 DoH 服务端 | ❌ | ✅（HTTPS 同端口，含 HTTP/3 可选、DDR、反代可信代理头） | 面向需要加密接入本机的客户端；Home 面向普通设备 53 入口 |
| 局域网侧 DoT / DoQ 服务端 | ❌ | ✅ DoT 853 / DoQ 853 可配 | Home 无入站加密服务 |
| DNSCrypt 服务端 / 上游 | ❌ | ✅ 服务端（配置文件方式）+ 客户端上游（`sdns://`） | AGH 独有 |
| 面板 HTTPS | ❌（HTTP；建议只开在 LAN） | ✅ 复用 TLS 证书，可强制 HTTPS/HSTS | AGH 更安全完整 |
| ANY/AXFR/IXFR 限制 | ✅ 拒绝 ANY/AXFR/IXFR，不支持 TSIG | ✅ `refuse_any` 可拒 ANY | 两者都有反射攻击防护手段 |
| DNS64 | ❌ | ✅（`use_dns64` + 前缀） | AGH 额外功能 |
| AAAA 禁答 | ❌ | ✅ `aaaa_disabled` | AGH 额外功能 |
| DDR（Discovery of Designated Resolvers） | ❌ | ✅ `handle_ddr` | AGH 额外功能 |
| ipset 联动（Linux） | ❌ | ✅ `ipset` / `ipset_file` | AGH 额外功能 |
| hosts / 本地重写 | ⚠️ 配置文件 `[[hosts]]`，面板不可编辑 | ✅ 面板管理 DNS 重写；可读取系统 hosts | AGH 管理与能力更强 |
| 私有反向 DNS / 本地 PTR | ❌ 按普通查询转发 | ✅ `private_networks`、`local_ptr_upstreams`、`use_private_ptr_resolvers` | AGH 对局域网内网 PTR 支持更好 |

### 2.2 上游、分流与缓存

| 能力 | NSGoGoGo Home 0.1.1 | AdGuard Home v1.0.3 | 说明 |
| --- | --- | --- | --- |
| 加密上游协议 | ✅ DoH / DoH3 / DoT / DoQ | ✅ DoH / DoH3 / DoT / DoQ + 明文 UDP/TCP + DNSCrypt | Home 设计上**只允许加密上游**；AGH 更通用 |
| 国内 / 国外分开设置 | ✅ 面板分国内组/国外组，自带常用预设，可增删改、测试、重置，热重载 | ⚠️ 只有统一上游列表；需要按域名手动写 `[/domain/]服务器` 语法模拟分流 | **Home 的核心差异化**：开箱即用的国内外分组管理 |
| 内置国内域名分流 | ✅ 内嵌 107,721 条国内域名后缀表，自动国内→国内组、其余→国外组 | ❌ 无内置中国域名表；需手写域名规则或依赖外部方案 | Home 面向中国家庭网络的开箱即用能力 |
| 按域名指定上游 | ⚠️ 配置文件 `router_overrides` / 外部规则文件；面板不可编辑 | ✅ dnsmasq 风格 `[/domain/]server`、`[/*.domain/]`、`#` 默认，支持 `upstream_dns_file` | AGH 更通用；Home 国内后缀表更省心 |
| 多上游选择策略 | ✅ 组内并发/自适应 hedge、EWMA 健康分、失败降权、熔断、跨组回退 | ✅ `load_balance`（按失败率/延迟加权随机）、`parallel`、`fastest_addr`、`fallback_dns` | 两者都有成熟策略，思路不同 |
| Bootstrap | ✅ 每个上游固定 bootstrap（IP:端口），可自动解析一次 | ✅ 全局 `bootstrap_dns` 列表、`bootstrap_prefer_ipv6` | 都有；Home 按上游单独配置 |
| ECS 发送控制 | ✅ 每上游 ECS 开关 + IPv4/IPv6 前缀 + 回退子网；私有来源默认不泄露；按 ECS scope 建缓存键 | ✅ 全局 `edns_client_subnet`（启用/自定义子网） | Home 控制更细；AGH 有 `trusted_proxies` 支持反代真实 IP |
| 把 dnsmasq `add-subnet` ECS 还原为客户端 IP | ✅ `trust_ecs_client`（仅回环 + 完整 /32 或 /128 才信任） | ❌ 官方配置未见该机制；dnsmasq 转发来源通常记为 127.0.0.1 | Home OpenWrt 版专属能力 |
| 缓存容量与淘汰 | ✅ 100,000 条 / 64 MB 上限，可按字节淘汰，TTL 过滤边界，负缓存，可选快照持久化 | ✅ 按字节 `cache_size`（默认 4 MB），`cache_enabled` | 都可配；Home 默认更大，AGH 默认更省内存 |
| TTL 覆盖 | ⚠️ `min_ttl_secs` 是最小可缓存 TTL（小于则不缓存），非强行抬高 | ✅ `cache_ttl_min` / `cache_ttl_max` 可直接覆盖 TTL | AGH 语义更灵活；Home 的命名容易误解 |
| 过期缓存利用 | ✅ stale-while-revalidate（`immediate` 默认，0.2.9 起默认保留过期后 12h、过期应答 TTL 10s，过期条目可跨快照重启保留） | ✅ `cache_optimistic`（过期仍应答同时刷新，默认应答 TTL 10s / 最大年龄 12h，默认关闭） | 0.2.9 起两者语义基本对齐；Home 默认开启且额外支持跨重启持久化 |
| singleflight（同问题合并） | ✅ | ✅ `pending_requests` | 都有 |
| 失败短缓存 / 熔断 | ✅ SERVFAIL 短缓存、上游熔断与健康分 | ✅ 有上游失败降权；未见独立 SERVFAIL 缓存项 | Home 细节更多 |
| DNSSEC | ⚠️ 透传客户端 DO 位；不自行校验（由加密上游递归校验） | ✅ `enable_dnssec` 可为上游设置 DO 位；同样是转发器 | 两者都不是本地 DNSSEC 验证器 |

### 2.3 客户端、访问控制与安全

| 能力 | NSGoGoGo Home 0.1.1 | AdGuard Home v1.0.3 | 说明 |
| --- | --- | --- | --- |
| 客户端白名单 ACL | ✅ CIDR 白名单（配置/`allow_file`，热重载）；默认只放行回环/私网/ULA/CGNAT | ✅ `allowed_clients` / `disallowed_clients`（IP/CIDR/ClientID）；`blocked_hosts` | 两者都有；Home 面板暂不能编辑 ACL |
| 限速与动态封禁 | ✅ 每 IP 令牌桶 QPS/burst，前缀感知限速，动态封禁 | ✅ 全局 `ratelimit`（QPS、IPv4/IPv6 子网长度、白名单） | 都有 DDoS 防护；Home 偏个人/家庭 abuse 防误用 |
| 客户端发现与命名 | ❌ 只有 IP/CIDR；OpenWrt 场景靠 ECS 还原 IP | ✅ 运行时客户端来源：ARP/DHCP/hosts/rDNS/WHOIS；面板客户端列表 | AGH 大幅领先 |
| 持久客户端与逐客户端策略 | ⚠️ 配置文件 `views` 可按 CIDR 指定上游组/ECS/限速 | ✅ 面板持久客户端：独立上游、独立缓存、忽略日志/统计、过滤开关等；ClientID（DoH/DoT） | AGH 大幅领先 |
| 查询日志/统计忽略名单 | ❌ | ✅ `querylog.ignored`、`statistics.ignored` | AGH 更细 |
| 管理员账号安全 | 默认 `admin/admin`；PBKDF2-HMAC-SHA256（100,000 次、16 字节盐）存 `admin.json`（0600）；内存会话 Cookie `HttpOnly; SameSite=Lax`；改密使旧会话失效 | 首次安装向导自设账号；bcrypt 存 YAML；`auth_attempts`/`block_auth_min` 登录封禁；多用户配置 | Home 满足“默认 admin/admin”要求但初装弱口令风险更高；AGH 初始更安全 |
| 两步验证 2FA | ❌ | ❌（官方仓库与配置文档均未见 2FA/TOTP；有相关功能请求） | 两者均不支持 |
| 登录节流 | ✅ 10 分钟 5 次失败锁 60 秒 | ✅ 可配 `auth_attempts` 与 `block_auth_min` | 都有 |
| CSRF/响应头 | ✅ 写操作校验 `X-Requested-With`；CSP、X-Frame-Options、nosniff、Referrer-Policy | 未见同类自定义头要求；有 HTTPS/force_https/HSTS | Home 面板 HTTP 场景下额外加固；AGH 用 HTTPS 弥补 |
| 面板 API | ✅ 覆盖健康、登录/会话、概览/历史、查询/CSV、上游增删改测重置、更新、改密；会话 + CSRF 头 | ✅ `/control/*` 完整控制 API（状态、DNS 配置、查询日志、统计、客户端、重写、DHCP、加密等）；HTTP Basic/会话 | AGH API 覆盖面大得多 |
| 配置备份/导出 | ❌ 无内置备份；查询日志可 CSV 导出 | ❌ 无内置备份界面；官方 FAQ 建议手工复制 YAML 与 data/ | 两者都要手动备份配置数据 |

### 2.4 面板、语言、统计日志、更新与部署

| 能力 | NSGoGoGo Home 0.1.1 | AdGuard Home v1.0.3 | 说明 |
| --- | --- | --- | --- |
| 界面语言 | ✅ 简体中文 / English 实时切换并记忆；默认语言可配 | ✅ 35 种语言（含 zh-cn、zh-tw） | AGH 语言数量压倒性；Home 覆盖中英核心需求 |
| 主题 | ✅ 浅色 / 深色 / 跟随系统 | ✅ auto / dark / light | 都有 |
| 面板页面 | 5 页：概览、查询日志、上游 DNS、更新、设置（语言/主题/改密） | 非常全：安装向导、仪表盘、查询日志、统计、DNS 设置、过滤、客户端、DHCP、重写、加密、访问设置、通用设置、设置指南等 | AGH 是完整管理套件；Home 聚焦核心链路 |
| 安装向导 / 设备配置指南 | ⚠️ 登录后直接使用 + README 说明，无向导/设备引导 | ✅ 首次安装向导；Setup Guide（DNS Stamp、iOS 描述文件、各平台指引） | AGH 上手更完善 |
| 统计指标 | ✅ 累计查询量、当前 QPS、缓存命中率、平均延迟、P50/P95/P99、速率/命中率曲线（15 秒采样，保留 24 小时）、Top 域名/客户端/查询类型/响应码/来源 | ✅ 持久化统计数据库：Top 客户端/域名/查询类型/响应码、平均处理时间、忽略名单、客户端 IP 匿名化；保留间隔 1 小时–1 年 | AGH 适合长期分析；Home 是轻量内存统计（重启清空） |
| 查询日志 | ✅ 内存环形（默认 2000，可配 10–5000），按域名/客户端/类型/响应码/来源筛选、行内展开应答、CSV 导出、3 秒自动刷新；**不落盘** | ✅ 内存缓冲 + 可选落盘文件（`file_enabled`）、轮转 1 小时–1 年、忽略域名（AdBlock 语法）、API 查询 | AGH 更完整；Home 隐私优先/不写盘 |
| 自动更新 | ✅ manifest 检查（默认每 24 小时）、手动检查/立即更新、可开启 `auto_install` 无人值守、SHA-256 校验、tar 解包、旧文件备份 `.previous`、原子替换并 re-exec；清单 URL 可自建 | ✅ 检查更新并在面板弹通知 + 点击 Update Now 自替换并保留备份；CLI `--update`；Docker/Snap/包管理版通常禁用自更新；未见无人值守自动安装开关 | Home 支持可自托管的清单与自动安装开关；AGH 以官方更新通道+点击更新为主 |
| 配置热重载 | ✅ 配置文件/设置文件约 3 秒检测；面板保存立即触发；`SIGHUP` 立即重载；监听/端口需重启 | ✅ 面板/API 保存后即时生效；手工改 YAML 一般需重启（证书可 SIGHUP/文件变化重载） | Home 文件级热重载更明确 |
| 官方平台 | Linux x86_64 / aarch64 独立静态 musl 包；OpenWrt x86_64 / aarch64 / armv7 的 ipk 与 tar.gz；无 Windows/macOS/FreeBSD/Docker/MIPS | 27 个官方发布包：Windows、macOS、Linux、FreeBSD（x86/ARM/MIPS/MIPS64 等），Docker 镜像，OpenWrt 软件源 | AGH 平台覆盖全面；Home 聚焦 Linux 路由器/小主机 |
| OpenWrt 集成 | ✅ ipk 4.2–4.6 MB；postinst 自动建目录、注册 procd、备份并配置 dnsmasq 转发、`add-subnet=32,128` 发 ECS、卸载自动恢复；独立 `nsgogogo-home-setup revert`；保留 dnsmasq 的 53/DHCP/本地域名 | ✅ OpenWrt 24.10 官方软件源有 `adguardhome_0.107.57-r1`（aarch64_cortex-a53 ipk 10.1 MB，安装约 30.1 MB，版本滞后于 1.0.3）；需按 OpenWrt 方式自行协调 dnsmasq/DHCP 与 53 端口 | Home 在 OpenWrt 上更“开箱即用”且体积小；AGH 可升级性受官方源版本影响 |
| 架构限制 | ❌ 不提供 MIPS/MIPSel（`ring` 不可用）；armv7 仅 OpenWrt 版（独立版仅 x86_64/aarch64） | ✅ 提供 MIPS/MIPSle/MIPS64、ARMv5/6/7、ARM64 等 | 老 MIPS 路由器只能选 AGH 或在别的设备跑 Home |
| 许可证 | MIT | GPL-3.0-only | 分发/二次开发注意 GPL 义务 |

### 2.5 按用户要求不参与对比的过滤能力（仅列出以示范围）

AdGuard Home 还包含广告/跟踪过滤规则、Safe Search、家长控制、Safe Browsing、Blocked Services、自定义过滤规则等完整过滤体系；NSGoGoGo Home 当前版本不包含这些功能。本次按要求**不计分、不展开比较**。

---

## 3. 性能实测

### 3.1 测试环境与方法

- 主机：同一容器内，4 vCPU **ARMv8 Neoverse-N1 @ 2.0 GHz**，可用内存约 23 GB，Debian 13，内核 6.12.122+deb13-arm64；回环网络（127.0.0.1）。
- 被测版本：
  - NSGoGoGo Home 0.1.1，官方 aarch64 静态 musl 发布二进制（9,861,568 字节）；
  - AdGuard Home v1.0.3，官方 `AdGuardHome_linux_arm64.tar.gz`（二进制 33,685,664 字节）。
- 上游：两者都只配置 `https://1.1.1.1/dns-query`（DoH，IP 直连，避免 bootstrap 与出口差异）；
- 配置对齐：
  - Home：`127.0.0.1:15358`；缓存 100,000 条 / 64 MB 上限；查询日志 2000 条（内存）；统计开启；`edns_padding=false`；ACL 仅回环；限速阈值调大、abuse 关闭；国内外两个上游条目都指向同一 1.1.1.1 DoH。
  - AGH：`127.0.0.1:15357`；`cache_size=4 MiB`（默认值，另测 64 MiB 内存对照）；`cache_ttl_min/max=0`；`cache_optimistic=false`（默认）；查询日志开启但 `file_enabled=false`（与 Home 一样不写盘）；统计开启；**protection_enabled=false、filtering_enabled=false、safe_search 关闭、ratelimit=0**；上游 `https://1.1.1.1/dns-query`。
  - 这样对比的是“**纯 DNS 转发/缓存/日志统计热路径**”；AGH 的过滤引擎未启用，因此不计入其过滤开销。
- 压力工具：`dnsperf 2.14.0`，同一台 4 vCPU 主机同时运行客户端与服务端（客户端也会占用 CPU，结果用于相对比较）。
  - UDP 缓存命中：`-m udp -c 50 -T 2 -q 1000 -l 8`；
  - TCP 缓存命中：`-m tcp -c 20 -T 2 -q 200 -l 6`；
  - 缓存内容：20 个可解析域名（A 记录），先逐个查询预热，再开始计时；
  - 单客户端缓存命中延迟：Python UDP socket 顺序发 3,000 次（轮询 20 个域名），记录端到端耗时并统计分位（包含 Python 客户端开销，两侧完全相同）。
- 冷查询（未命中缓存）：
  - 单客户端顺序冷查询：50 个随机唯一子域名（`cold...example.com`），两侧交替发送；
  - 并发冷查询：60 个唯一名字 × 10 并发（`-c 10 -T 2 -q 200 -n 1`）重复 3 轮取中位数；另做过 150 个唯一名字 × 20 并发的波动观察。
- 内存：读取 `/proc/<pid>/status` 的 `VmRSS` / `VmHWM`。

### 3.2 缓存命中：吞吐与延迟

| 指标（8 秒 UDP / 6 秒 TCP，缓存命中） | NSGoGoGo Home 0.1.1 | AdGuard Home v1.0.3 | 对比 |
| --- | --- | --- | --- |
| UDP 缓存命中 QPS | **84,805** | **38,493** | Home **2.20×** |
| UDP 平均延迟 | **1.818 ms**（最小 0.037 / 最大 9.218） | **5.899 ms**（最小 0.054 / 最大 94.389） | Home 约为 AGH 的 31% |
| UDP 丢包（压满时） | 1,663 / 680,521（0.24%） | 1,584 / 309,669（0.51%） | 两侧均为 dnsperf 过载丢包；响应 100% NOERROR |
| TCP 缓存命中 QPS | **145,242** | **41,867** | Home **3.47×** |
| TCP 平均延迟 | **1.218 ms**（最小 0.027 / 最大 46.662） | **4.625 ms**（最小 0.044 / 最大 33.222） | Home 约为 AGH 的 26% |
| TCP 丢包 | 0 | 0 | 响应 100% NOERROR |
| 单客户端缓存命中：平均 / P50 / P95 / P99 | **0.063 / 0.060 / 0.084 / 0.130 ms** | **0.186 / 0.181 / 0.255 / 0.288 ms** | Home P50 约为 AGH 的 33%（约 3 倍更低的延迟） |
| 压测期间服务端 CPU 时间（8 秒 UDP 测试） | 16.04 CPU 秒（约 2.0 核持续） | 20.73 CPU 秒（约 2.6 核持续） | Home 用更少 CPU 处理了 2.2 倍 QPS |
| 粗略单核吞吐（QPS / 服务端 CPU 核秒） | 约 42,000 QPS/核 | 约 14,900 QPS/核 | Home 约 2.8× |

说明：缓存命中测试中个别域名 TTL 较短，在 8 秒测试窗口内可能触发少量回源；三轮重复测试 Home UDP 稳定在 84.5–84.8k QPS，AGH 稳定在 37.4–38.5k QPS，结论可重复。UDP 丢包来自 `dnsperf` 达到 `-q 1000` 并发上限时客户端侧超时，两侧响应均为 100% NOERROR。

### 3.3 内存与体积

| 项目 | NSGoGoGo Home 0.1.1 | AdGuard Home v1.0.3 |
| --- | --- | --- |
| 预热后常驻内存（VmRSS） | **32 MB** | **81 MB**（`cache_size=4 MiB`，AGH 默认）；`cache_size=64 MiB` 时约 **128 MB** |
| 压测后常驻内存 / 峰值（VmRSS / VmHWM） | **41 MB / 41 MB** | **136 MB / 141 MB**（4 MiB 缓存）；64 MiB 缓存时约 123 MB / 峰值 143 MB |
| 线程数 | 5 | 9–11 |
| 二进制大小 | **9.9 MB** | **33.7 MB**（约 3.4 倍） |
| 独立发布压缩包（aarch64） | **4.9 MB**（tar.gz） | **11.7 MB**（tar.gz） |
| OpenWrt ipk（aarch64_cortex-a53） | **4.4 MB**（跨架构 4.2–4.6 MB） | **10.1 MB**（官方 24.10 源 `adguardhome_0.107.57-r1`，Installed-Size 30.1 MB） |

说明：Home 的 64 MB 是缓存上限，按实际条目惰性分配，压测后仅 20 个域名时 RSS 仍约 41 MB；AGH 的 `cache_size` 会显著影响常驻内存（4 MiB→64 MiB 预热内存 +47 MB）。两者测试期间查询日志均保持在内存（AGH `file_enabled=false`），统计均开启。

### 3.4 未命中缓存（转发到公网上游）

| 指标 | NSGoGoGo Home 0.1.1 | AdGuard Home v1.0.3 | 结论 |
| --- | --- | --- | --- |
| 单客户端顺序冷查询 50 个唯一域名：平均 / P50 / P95 / P99 | **8.13 / 7.96 / 10.04 / 11.97 ms** | **7.00 / 6.95 / 8.81 / 10.22 ms** | 同一 1.1.1.1 上游 RTT 约 7 ms，AGH 约快 1 ms，两者都在上游延迟量级 |
| 60 域名 × 10 并发，3 轮中位数（QPS / 平均延迟） | 约 **1,021 QPS / 34.3 ms** | 约 **1,047 QPS / 31.9 ms** | 基本相当（AGH 单轮曾出现 122 ms 抖动） |
| 150 域名 × 20 并发（多次） | 438–1,479 QPS 波动 | 700–1,338 QPS 波动 | 公网上游抖动主导，无法得出稳定倍差 |
| 响应码 | 100% NOERROR | 100% NOERROR | 两侧无错误 |

**解读：** 冷查询路径上，两者都要等待 1.1.1.1 的 DoH 往返（约 7–35 ms），本地处理开销占比很小，AGH 在单客户端顺序测试中略快约 1 ms（不同轮次 0.7–1.1 ms），并发冷查询差异被公网上游噪声淹没。真正稳定且可重复的差异在**缓存命中热路径**：Home 吞吐约为 AGH 的 2.2 倍（UDP）/3.5 倍（TCP），延迟约为其 1/3，内存约为其 1/2.5–1/4，CPU 效率约为其 2.8 倍。

### 3.5 为什么会有这样的性能差异

- NSGoGoGo Home 复用 NSGoGoGo 0.2.x 内核的优化：Rust + `mimalloc` 全局分配器、缓存命中零 clone 的 EDNS Padding 测长优化、hickory 底层处理，热路径只做哈希查表与响应编码。
- AdGuard Home 用 Go 实现，并且本次对比的二进制同时包含过滤引擎、DHCP、加密服务端、Web 面板、统计/日志等全部子系统；即使关闭过滤，Go 运行时、HTTP/面板与统计代码的常驻内存也明显更高。这是功能广度与资源占用之间的取舍，并非说 AGH 性能差：3.8 万 QPS（UDP 缓存命中）对家庭场景已远超需求（家庭网络通常每秒几十到几百次查询）。
- 对**路由器/OpenWrt 设备**而言，Home 的低内存、低 CPU、小体积优势更有实际意义；对**x86 小主机/NAS 且需要全套功能**而言，AGH 的功能收益更大。
- 本次测试是单机回环合成基准，未包含真实无线/有线 LAN 抖动、上游丢包、过滤规则匹配、DoH 入站 TLS 等；数值用于横向对比参考，不代表任何场景下的绝对性能承诺。

---

## 4. 选型建议

### 选 NSGoGoGo Home，如果你：
- 目标就是“家庭/小局域网设备的 DNS 指向本机/路由器 → 自动加密转发”；
- 需要**中国网络环境开箱即用的国内/国外分流**（内置 10.7 万条国内后缀、国内外上游组分别管理）；
- 主要部署在 **OpenWrt 路由器**，希望一个 ipk 安装后自动接好 dnsmasq、保留 DHCP/本地域名、卸载能还原、日志能看到真实局域网客户端 IP；
- 看重**面板中英双语、默认 admin/admin、轻量（4 MB 级安装包、几十 MB 内存）、高缓存 QPS 和自动更新**；
- 不需要广告过滤，也不需要 DHCP/入站 DoH-DoT 服务端。

### 选 AdGuard Home，如果你：
- 需要完整功能：广告过滤（虽然本次不比较）、入站 DoH/DoT/DoQ/DNSCrypt 服务端、DHCP v4/v6、客户端识别与逐客户端策略、DNS 重写、长期落盘统计/查询日志、35 种语言；
- 需要 Windows/macOS/FreeBSD/Docker 或 **MIPS/MIPSel 老路由器**；
- 需要成熟的 HTTP API、社区生态与长期运维资料。

### 两者不能简单替代的地方
- Home 当前版本**没有**入站加密 DNS 服务端、DHCP、客户端管理、长期落盘日志、MIPS 支持；如果需要这些，只能选 AGH 或在 Home 上继续迭代。
- AGH 当前版本**没有**内置中国域名表、国内/国外上游分组界面、OpenWrt dnsmasq 自动集成+客户端 ECS 还原、以及可自托管清单的无人值守自动安装；这些是 Home 的针对性优势。

### 若希望 Home 向 AGH 补齐（按家庭价值排序的建议）
1. 保存/恢复配置包（备份/导出）与面板 HTTPS 提醒；
2. 查询日志/统计落盘（可关闭 + 匿名化/忽略域名 + 保留期），保留当前内存模式为默认；
3. 面板可编辑 ACL/本地 hosts/域名重写、按客户端（CIDR）策略；
4. 双栈多地址监听与 IPv6 支持完善；
5. 入站 DoH/DoT（家庭内网可选）与 DHCP 选项；
6. MIPS 架构支持评估（替换加密后端或单独构建）；更多界面语言。

---

## 5. 参考来源与原始数据

- AdGuard Home v1.0.3 Release：https://github.com/AdguardTeam/AdGuardHome/releases/tag/v1.0.3
- AdGuard Home 配置文档（schema v35 字段）：https://adguard-dns.io/kb/adguard-home/configuration/
- AdGuard Home 加密文档（DoH/DoT/DoQ/DNSCrypt）：https://adguard-dns.io/kb/adguard-home/encryption/
- AdGuard Home 入门/FAQ（更新与备份说明）：https://adguard-dns.io/kb/adguard-home/getting-started/ 、https://adguard-dns.io/kb/adguard-home/faq/
- OpenWrt 24.10 软件源包索引 `adguardhome_0.107.57-r1_aarch64_cortex-a53.ipk`（Size 10,097,675，Installed-Size 30,115,840）
- 原始基准结果：`docs/benchmarks/adguard-home-vs-home-0.1.1.json`
- 复现环境：2026-12-23，4 vCPU ARM64 Neoverse-N1，Linux 6.12.122+deb13-arm64；Home 0.1.1 aarch64 release、AGH v1.0.3 linux_arm64；配置与命令见 3.1。
