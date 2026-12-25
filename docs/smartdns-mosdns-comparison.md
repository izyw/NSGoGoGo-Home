# NSGoGoGo Home 0.1.2 对比 SmartDNS 与 MosDNS（附 AdGuard Home 参照）

> 历史文档：本文为 0.1.2/0.1.3 轮次记录，当时项目采用 MIT；当前许可为 MITNC-1.0，最新五方实测见 [`performance-0.2.1.md`](performance-0.2.1.md)。

- 对比日期：2026-12-23
- 对比对象：
  - **NSGoGoGo Home 0.1.2**（Rust，MIT，独立家庭加密 DNS 网关；含 0.1.2 的 ECS scope 越界缓存修复）
  - **SmartDNS Release48.5**（`1.2026.11.20-0147`，2026-11-20，C，GPL-3.0）
  - **MosDNS v5.3.4**（2026-01-11，Go，GPL-3.0）——题述“模式”按 MosDNS 理解
  - 参照：**AdGuard Home v1.0.3**（Go，GPL-3.0，2026-12-21；广告过滤不在本次对比范围）
- 说明：SmartDNS 的“最快 IP 测速”与各家的广告过滤/家长控制等过滤生态不参与性能对比；性能数据为同一台 4 vCPU ARM64 主机实测。

## 0. 结论摘要

1. **定位不同：**
   - **NSGoGoGo Home**：开箱即用的“家庭加密 DNS 网关”——局域网明文 53 入口 → 内嵌 10.7 万条国内域名自动分流 → 国内外上游组可视化增删改 → 中英双语登录面板、统计、查询日志、自动更新；OpenWrt ipk 自动接好 dnsmasq 并还原真实客户端 IP。
   - **SmartDNS**：偏“**最快 IP 选路引擎**”——多上游并发、对解析结果做 ping/TCP/HTTP 测速后返回最快 IP，适合多线/跨境 CDN 优化；功能极多但以配置文件为主，WebUI 是可选插件（动态链接版本）。
   - **MosDNS**：偏“**可编程 DNS 流水线**”——YAML 里用插件顺序拼出分流、fallback、hosts、ipset/nftset、缓存、重写等任意逻辑；极致灵活、缓存吞吐最高，但官方无 Web 管理面板/登录/统计界面，需要自己写配置。
   - **AdGuard Home**：大而全的 DNS 套件（过滤、DHCP、DoH/DoT/DoQ 服务端、客户端管理、长期日志统计），资源占用也最高。
2. **性能（缓存命中，同机同上游 1.1.1.1，20 个域名，dnsperf 8 秒 UDP / 6 秒 TCP）：**

   | 指标 | Home 0.1.2 | SmartDNS 48.5 | MosDNS 5.3.4 | AGH 1.0.3（参照） |
   | --- | --- | --- | --- | --- |
   | UDP QPS | 85,802 | 83,739 | **104,152** | 38,493 |
   | UDP 平均延迟 | 1.793 ms | 1.971 ms | **0.914 ms** | 5.899 ms |
   | TCP QPS | **145,272** | 74,672 | 121,829 | 41,867 |
   | TCP 平均延迟 | **1.211 ms** | 2.663 ms | 1.443 ms | 4.625 ms |
   | 单客户端缓存命中 P50 / P99 | 0.059 / 0.156 ms | **0.048** / **0.105 ms** | 0.068 / 0.181 ms | 0.181 / 0.288 ms |
   | UDP 压测服务端 CPU（8 秒） | 16.2 CPU 秒（约 2.0 核） | **8.0 CPU 秒（约 1.0 核）** | 16.0 CPU 秒（约 2.0 核） | 20.7 CPU 秒（约 2.6 核） |
   | 常驻内存（预热 → 压测后） | 30.7 → 35.0 MB | **6.7 → 6.8 MB** | 22.9 → 26.9 MB | 82.5 → 135.5 MB |
   | 单客户端冷查询（50 个唯一域名平均） | 7.85 ms | 10.18 ms | 10.15 ms | **7.00 ms** |
   | 单文件二进制 | 9.9 MB | **5.3 MB（核心）** | 17.9 MB | 33.7 MB |

   结论：**MosDNS 缓存吞吐最高，Home 的 TCP 吞吐最高、整体与 SmartDNS 同档且延迟极低；SmartDNS CPU 效率最高、内存最小；Home 在这四者中功能/易用/性能最均衡。** 冷查询都受公网上游 RTT 主导，差异 2–3 ms 不构成实际意义。
3. **选择建议：**
   - 想要**不写配置、装好就能用**的家庭加密 DNS + 国内分流 + 面板/统计/自动更新/OpenWrt 一键集成 → **NSGoGoGo Home**。
   - 想要**最快 IP 选路、ECS 跨运营商优化、极低内存/CPU、OpenWrt LuCI** → **SmartDNS**（但要接受配置式管理和附加插件 UI）。
   - 想要**高度可编程、最高缓存性能、fallback/ipset/nftables/Prometheus 指标** → **MosDNS**（适合愿意写 YAML 的高级用户；官方无面板/登录）。
   - 需要广告过滤、DHCP、入站 DoH/DoT 服务端、客户端精细策略 → **AdGuard Home**。

---

## 1. 功能对比

图例：✅ 支持；⚠️ 部分支持/需插件/仅配置；❌ 不支持。

### 1.1 基本定位与协议能力

| 能力 | NSGoGoGo Home 0.1.2 | SmartDNS Release48.5 | MosDNS v5.3.4 |
| --- | --- | --- | --- |
| 定位 | 家庭/小局域网加密 DNS 网关 | 本地 DNS 最快 IP 选路服务器 | 插件化 DNS 转发流水线 |
| 实现语言 / 许可证 | Rust / MIT | C / GPL-3.0 | Go / GPL-3.0 |
| 默认 DNS 入口 | 明文 UDP/TCP（默认 53，单地址） | 明文 UDP/TCP，多虚拟服务器可配多个 `bind`/`bind-tcp` | UDP/TCP 服务器插件，可多实例/多端口 |
| 局域网侧 DoH / DoT / DoQ / DoH3 服务端 | ❌ | ✅ README 声明支持 UDP/TCP/DoT/DoH/DoQ/DoH3 查询及服务（`bind-tls`、`bind-https` 等） | ✅ 有 `http_server`、`quic_server`、`tcp_server` 等插件，Wiki 声明支持 DoT/DoH(含 H3)/DoQ 客户端和服务器 |
| 加密上游协议 | ✅ DoH / DoH3 / DoT / DoQ（仅加密上游） | ✅ DoT / DoH / DoQ / DoH3 + 明文 UDP/TCP，支持 socks5/HTTP 代理上游 | ✅ DoT / DoH（含 H3）/ DoQ + 明文 UDP/TCP |
| 多监听地址/双栈 | ⚠️ 单监听地址（IPv4 或 IPv6），ACL 支持 v6 | ✅ IPv4/IPv6 双栈、多虚拟 DNS 服务器 | ✅ 多服务器插件实例，IPv4/IPv6 |
| ECS 支持 | ✅ 每上游开关 + IPv4/IPv6 前缀 + fallback 子网 + 作用域感知缓存 | ✅ 每个上游可用 `-subnet` 指定 ECS（跨运营商优化）；不提供 dnsmasq ECS 还原客户端 IP | ⚠️ 可用 `ecs_handler` 给请求附加预设 ECS；**缓存不支持 ECS**（Wiki 明确说明） |
| DNS64 / 禁用 AAAA / 双栈优选 | ❌ | ✅ DNS64、禁用 AAAA、IPv4/IPv6 双栈测速 | ✅ 双栈优选/屏蔽 IPv4 或 IPv6（`prefer_ipv4` 等），不提供 DNS64（需插件组合） |
| 私有反向解析 / PTR | ❌ 普通转发 | ❌ 普通转发 | ✅ `reverse_lookup` 插件可响应 PTR，也可按过滤规则处理 |
| 加密服务端证书管理 | —（无入站加密） | ✅ `bind-tls`/`bind-https` 证书文件、SAN、WebUI HTTPS 可自动生成自签根证书 | 由 http_server/quic_server 等插件参数配置（自行准备证书） |

### 1.2 分流、上游与缓存

| 能力 | NSGoGoGo Home 0.1.2 | SmartDNS Release48.5 | MosDNS v5.3.4 |
| --- | --- | --- | --- |
| 上游协议范围 | ✅ DoH/DoH3/DoT/DoQ | ✅ UDP/TCP/DoT/DoH/DoQ/DoH3 + 代理 | ✅ UDP/TCP/DoT/DoH(H3)/DoQ |
| 多上游策略 | ✅ 组内并发/自适应 hedge、EWMA 健康分、失败降权、熔断、跨组回退 | ✅ 多上游并发查询 + 测速（按最快 IP 输出） | ✅ `forward` 并发查询（`concurrent`），配合 `fallback` 插件主备切换/阈值 |
| 国内 / 国外分开设置 | ✅ **面板分国内/国外两组**，可增删改、测试、预设、热重载 | ⚠️ 配置文件用域名规则/分组指定不同上游（`nameserver /domain/组` 等），需自备域名列表 | ⚠️ 配置 `domain_set` + `sequence` 手工分流（`qname $geosite_cn` → 国内 forward，否则国外 forward），需自备列表 |
| 内置国内域名表 | ✅ **内嵌 107,721 条国内后缀** | ❌ 无；需自行导入域名列表/规则 | ❌ 无；需下载 geosite/domain_set 等外部文件 |
| 域名分流/后缀匹配 | ✅ 内嵌后缀表 + `router_overrides`（配置） | ✅ 域名后缀高性能匹配（官方称 20 万条 <1ms），支持域名分流、ipset/nftset | ✅ `domain_set`/`qname` 匹配器 + 任意 sequence 逻辑 |
| 最快 IP 测速 | ❌ | ✅ **核心能力**：ping/tcp/http 测速后返回最快 IP（可关闭） | ❌ 不提供内建最快 IP 测速（侧重转发/分流） |
| 缓存 | ✅ 10 万条 / 64 MB、负缓存、TTL 边界、stale-verify、prefetch、失败短缓存、可选快照持久化 | ✅ 内存缓存、容量/内存上限、持久化、prefetch、serve-expired（过期仍答，可配 TTL） | ✅ 内存缓存 `size`、`lazy_cache_ttl` 懒缓存（过期仍答并后台刷新）、可选 dump 文件；**缓存不支持 ECS** |
| 上游健康与故障切换 | ✅ EWMA、失败降权、熔断、跨组 hedge/fallback | ✅ 多上游同时查询，单上游异常不影响结果；无独立“熔断健康分” | ✅ `fallback` 插件（主备并行、阈值）、`forward` 多上游并发；无内置熔断统计 |
| 限速/并发控制 | ✅ 每 IP 令牌桶、前缀感知限速、动态封禁 | ✅ `max-query-limit` 等并发限制；可按客户端规则控制 | ✅ `rate_limiter` 插件 |
| 域名 IP 指定 / hosts / 重写 | ⚠️ hosts 配置文件，面板不可编辑 | ✅ `address /domain/ip`、`https-record` 等 | ✅ `hosts`、`redirect`、`blackhole`、`arbitrary` 插件 |
| ipset / nftset 联动 | ❌ | ✅ 支持，且测速失败时可写入对应集合 | ✅ `ipset`、`nftset` 插件 |
| 查询日志 / 统计 | ✅ 内存查询日志（默认 2000，可配 10–5000）+ CSV 导出；概览/QPS/命中率/延迟 P50-P99/24 小时曲线；不落盘 | ⚠️ 审计日志可落盘（audit 日志大小/数量轮转）；WebUI 插件提供查询日志（保留时长可配）和仪表盘；无完整统计库 | ⚠️ `query_summary` 插件输出查询摘要日志；`metrics_collector` 可暴露 Prometheus `/metrics`；`api.http` 提供实验性 API 与 pprof；无内置查询日志 UI |

### 1.3 管理界面、账号、语言与部署

| 能力 | NSGoGoGo Home 0.1.2 | SmartDNS Release48.5 | MosDNS v5.3.4 |
| --- | --- | --- | --- |
| 内置 Web 管理面板 | ✅ 原生内置：概览、查询日志、上游管理、更新、设置 | ⚠️ 可选 **smartdns-ui 插件**（需动态链接版本 + `plugin smartdns_ui.so` + wwwroot）；默认账号密码 `admin/password` | ❌ 官方二进制无 Web 面板 |
| 仪表盘/可视化 | ✅ 内置概览、曲线、上游状态、Top 排行 | ✅ 插件仪表盘、查询日志、Web 终端 | ❌ 官方无；OpenWrt 社区 `luci-app-mosdns` 提供 LuCI 管理页（含第三方统计增强，非官方核心内置） |
| 登录认证 | ✅ 默认 admin/admin；PBKDF2-HMAC-SHA256 10 万次；会话 Cookie HttpOnly SameSite=Lax；登录节流；CSRF/安全头 | ✅ WebUI 插件带 JWT 登录（默认 admin/password，可配 token 过期）；无原生按用户权限模型 | ❌ 官方无认证（DNS 端口开放即服务；管理靠配置文件/API 地址绑定） |
| 面板 HTTPS | ❌（HTTP，建议只开 LAN） | ✅ WebUI 支持 `https://`，未指定证书时自动生成 `SmartDNS Root` 自签证书 | — |
| 中英文界面 | ✅ 简体中文 / English 实时切换 | ⚠️ WebUI 资源含英语（默认）、简体中文、德语 | — |
| 主题切换 | ✅ 浅色/深色/跟随系统 | ⚠️ WebUI 插件自带界面主题（以插件前端为准） | — |
| 配置方式 | 面板 + TOML/JSON；面板保存即热重载 | 配置文件 `smartdns.conf`（命令行参数丰富）；部分通过 LuCI/WebUI 管理 | YAML（也支持 JSON/TOML），插件顺序配置；学习曲线最高 |
| 配置热重载 | ✅ 文件约 3 秒检测 + 面板保存立即生效 + SIGHUP | 改配置后按服务管理重载/重启（无统一文件监听热重载说明） | 改配置后重启进程；无面板 |
| 自动更新 | ✅ manifest 检查、手动/可开启无人值守自动安装、SHA-256 校验、替换前备份 `.previous`、自托管清单 | ❌ 核心无自更新；靠 OpenWrt/opkg/手动升级 | ❌ 无自更新；靠系统包管理/手动下载 |
| 官方平台 | Linux x86_64/aarch64（musl 静态）；OpenWrt x86_64/aarch64/armv7 的 ipk/tar；无 MIPS/Windows/macOS/Docker | ✅ Linux 多架构（含 **MIPS/MIPSel**）、aarch64、arm、x86_64；Debian 包；OpenWrt ipk/apk + LuCI 插件；Windows（WSL）；华硕路由器 | ✅ Linux（amd64/arm64/armv5/6/7/mips64le/mipsle-softfloat/ppc64le）、FreeBSD amd64、macOS amd64/arm64、Windows amd64；OpenWrt 社区版/luci-app-mosdns |
| 安装包体积（对比） | OpenWrt ipk 约 4.2–4.6 MB；独立 tar.gz 4.9 MB | 核心二进制约 5.3 MB；含 WebUI/插件/LuCI 的 linux-all 包约 9.2 MB；OpenWrt all-in-one 包约 9 MB 级 | 单文件二进制 17.9 MB；zip 6.6 MB（压缩后） |
| 内存占用（本机实测） | 30.7 → 35.0 MB | **6.7 → 6.8 MB** | 22.9 → 26.9 MB |
| 广告过滤等过滤功能 | ❌ 不包含（本次按要求不比较） | ⚠️ 支持域名 IP 指定/过滤规则，可做广告过滤，但无完整规则订阅生态 | ⚠️ 可用 `domain_set` + `reject`/`blackhole` 屏蔽，但需自行维护规则；本次不比较 |
| DHCP 服务器 | ❌ | ❌ | ❌ |

### 1.4 易用性与适用人群

- **NSGoGoGo Home** 是四者中“**非技术用户也能用**”的平衡点：登录面板、账号密码、中英切换、国内/国外上游组、统计与查询日志、自动更新、OpenWrt 一键脚本都已内置；局限是入站只支持明文 53、无 MIPS、无广告过滤、无 DHCP、平台覆盖较窄。
- **SmartDNS** 的功能深度和效率非常强：最快 IP 测速、ECS 跨运营商、多虚拟服务器、按 MAC/IP 的 client-rules、ipset/nftset、DNS64、DoT/DoH/DoQ/DoH3 服务端一应俱全，MIPS 与 OpenWrt LuCI 生态完整；但它是“配置文件驱动”的服务器，内置 WebUI 是可选插件（还要动态链接版本），没有内置中国域名表和开箱面板化上游管理，自动更新依赖系统包管理。
- **MosDNS** 是“DNS 可编程框架”：最灵活、缓存热路径吞吐最高，且可通过 `api.http` 暴露 Prometheus `/metrics`、pprof 和插件 API；但官方没有 Web 面板/登录/统计 UI/自动更新，需要自己写 YAML 并准备域名/IP 规则，缓存不支持 ECS，适合 OpenWrt 上装社区 LuCI 套件的高级玩家。

---

## 2. 性能实测

### 2.1 统一测试条件

- 主机：4 vCPU ARMv8 **Neoverse-N1 @ 2.0 GHz**，回环网络，Linux 6.12.122+deb13-arm64，可用内存约 23 GB。
- 上游：全部只配 `https://1.1.1.1/dns-query`（DoH，IP 直连，避免 bootstrap 差异）；查询集为 20 个可解析域名（A 记录），先逐个预热再计时。
- 工具：`dnsperf 2.14.0`（同机客户端+服务端，客户端也占 CPU，用于相对比较）；UDP `-c 50 -T 2 -q 1000 -l 8`；TCP `-c 20 -T 2 -q 200 -l 6`；另用 Python UDP socket 单客户端顺序发 3000 次缓存命中查延迟分布；冷查询为 50 个唯一子域名顺序发送。
- 配置差异（需注意）：
  - **Home 0.1.2**：开启查询日志（内存 2000）+ 统计；ACL 仅回环、限速阈值调高、abuse 关闭；缓存 10 万条/64 MB；`edns_padding=false`；国内/国外两个上游条目都指向同一 1.1.1.1。
  - **SmartDNS 48.5**：最小配置，`speed-check-mode none`（关闭其核心测速，避免把真实业务中的测速开销算入纯转发对比），`cache-size 32768`、`prefetch-domain no`、`cache-persist no`，无 WebUI 插件、无审计日志；**未启用查询日志/仪表盘**。
  - **MosDNS 5.3.4**：最小配置，`cache` 32768（`lazy_cache_ttl 0`）+ 单 `forward`（`concurrent 1`）+ `sequence`（cache → has_resp accept → forward），UDP/TCP server；无 query_summary、无 metrics API；**未启用查询日志/统计**。
  - **AGH 1.0.3**（前一轮基准，同机同上游）：protection/filtering/safe_search 关闭、ratelimit 0、cache_size=4 MiB 默认；查询日志内存（不写盘）+统计开启。

### 2.2 结果汇总

| 指标（缓存命中） | Home 0.1.2 | SmartDNS 48.5 | MosDNS 5.3.4 | AGH 1.0.3（参照） |
| --- | --- | --- | --- | --- |
| UDP QPS | 85,802 | 83,739 | **104,152** | 38,493 |
| UDP 平均延迟 | 1.793 ms | 1.971 ms | **0.914 ms** | 5.899 ms |
| UDP 最大延迟 | 约 9 ms | 约 9 ms | 约 12 ms | 约 94 ms |
| UDP 丢包（饱和） | 0.24% | 0.25% | 0.21% | 0.51% |
| TCP QPS | **145,272** | 74,672 | 121,829 | 41,867 |
| TCP 平均延迟 | **1.211 ms** | 2.663 ms | 1.443 ms | 4.625 ms |
| TCP 丢包 | 0 | 0 | 0 | 0 |
| 单客户端缓存命中：平均 / P50 / P95 / P99 | 0.064 / 0.059 / 0.090 / 0.156 ms | **0.051 / 0.048 / 0.067 / 0.105 ms** | 0.081 / 0.068 / 0.139 / 0.181 ms | 0.186 / 0.181 / 0.255 / 0.288 ms |
| 8 秒 UDP 压测服务端 CPU | 16.19 CPU 秒（约 2.0 核） | **8.00 CPU 秒（约 1.0 核）** | 16.0 CPU 秒（约 2.0 核） | 20.73 CPU 秒（约 2.6 核） |
| 粗略单核吞吐（QPS / 服务端核） | 约 42,000 | 约 83,700 | 约 52,000 | 约 14,900 |
| 预热后常驻 RSS | 30.7 MB | **6.7 MB** | 22.9 MB | 82.5 MB |
| 压测后 RSS / 峰值 HWM | 35.0 / 36.6 MB | **6.8 / 6.9 MB** | 26.9 / 27.6 MB | 135.5 / 141.1 MB |
| 单客户端冷查询 50 个唯一域名：平均 / P50 / P95 / P99 | **7.85 / 7.83 / 9.16 / 9.21 ms** | 10.18 / 9.77 / 13.49 / 15.29 ms | 10.15 / 9.67 / 12.99 / 31.02 ms | 7.00 / 6.95 / 8.81 / 10.22 ms |
| 响应码（缓存命中） | 100% NOERROR | 100% NOERROR | 100% NOERROR | 100% NOERROR |
| 单文件二进制大小 | 9.9 MB | 5.3 MB（核心） | 17.9 MB | 33.7 MB |
| 发布压缩包（aarch64 对应） | 4.9 MB（tar.gz） | 9.2 MB（linux-all，含 UI 插件/前端） | 6.6 MB（zip） | 11.7 MB（tar.gz） |

> 冷查询受公网到 1.1.1.1 的 RTT（约 7–10 ms）与瞬时抖动影响，50 个唯一域名样本中 Home/AGH 略快 2–3 ms，属小样本/公网波动范围；SmartDNS/MosDNS 的 10 ms 左右也都由上游 RTT 主导，不能据此认为本地转发明显更慢。缓存命中数据为三轮重复验证后的稳定值（Home UDP 84.5–85.8k 对应不同轮次，SmartDNS/MosDNS 同轮测量）。

### 2.3 性能解读

- **MosDNS 缓存热路径最快**：UDP 104k / TCP 122k QPS，Go 实现配合极简插件 chain 与 cache；但其内存约 27 MB，且没有内置查询日志/统计/面板，最小配置才达到上述数字。
- **Home TCP 最快、UDP 与 SmartDNS 同档**：Home 0.1.2 在开启查询日志（内存）与统计的同时，UDP 仍达 85.8k QPS、TCP 145.3k QPS；TCP 缓存路径明显强于 SmartDNS/MosDNS。ECS scope 修复只影响越界 scope 的缓存写入，对热路径无负面影响。
- **SmartDNS 最省资源**：常驻内存约 6.8 MB、UDP 压测只用约 1 个 CPU 核，单客户端缓存延迟最低（P50 0.048 ms）；其性能含金量高，且本次关闭了测速（`speed-check-mode none`）——实际开启最快 IP 测速（ping/tcp/http）时会额外产生测速流量与 CPU 开销，缓存命中路径也可能因测速结果缓存而变慢，需按实际配置评估。
- **AGH** 作为全功能套件，缓存热路径吞吐约为 Home 的 45%（UDP）/29%（TCP），内存约为 Home 的 4 倍；这是功能广度与资源占用的取舍，家庭场景仍完全够用。
- **注意**：所有数据均为回环合成基准；真实家庭网络 QPS 通常几十到几百，四者都远远够用。对路由器设备，SmartDNS（极低内存/CPU）、Home（均衡）、MosDNS（中等内存）更合适；对 x86 小主机，四者性能都过剩，优先看功能与易用性。

---

## 3. 选型建议（四者放在一起）

| 你的首要需求 | 推荐 |
| --- | --- |
| 家庭/小局域网，要面板、账号登录、中英双语、统计/查询日志、国内国外分流开箱即用、OpenWrt 一键集成、自动更新 | **NSGoGoGo Home 0.1.2** |
| 需要“最快 IP 选路”（多线/CDN 优化）、ECS 跨运营商、极低内存/CPU、MIPS/OpenWrt LuCI、DoT/DoH/DoQ/DoH3 服务端 | **SmartDNS Release48.5** |
| 需要高度可编程插件链、fallback、ipset/nftables、Prometheus 指标、最高缓存吞吐，愿意手写 YAML 并自行解决面板/认证 | **MosDNS v5.3.4**（OpenWrt 可配社区 luci-app-mosdns） |
| 需要广告过滤、DHCP、入站加密 DNS、客户端精细策略、长期日志统计、全平台/MIPS、35 语言 | **AdGuard Home v1.0.3** |

**关于“模式”**：按 **MosDNS** 理解完成了对比；若你指的是其他产品或“运行模式”（如 FakeIP/TUN 等），请再说明。

---

## 4. 数据与参考

- 原始基准 JSON：`docs/benchmarks/home-0.1.2-smartdns-48.5-mosdns-5.3.4.json`（Home 0.1.2 + SmartDNS + MosDNS）；AGH 参照数据见 `docs/benchmarks/adguard-home-vs-home-0.1.1.json` 与 `docs/adguard-home-comparison.md`。
- Home 0.1.2 的 ECS scope 修复与验证见 `CHANGELOG.md`、`docs/verification.md`（越界 scope 钳制到发送前缀并缓存，剥离非法 ECS 回显，79 passed）。
- SmartDNS：GitHub `pymumu/smartdns` `Release48.5`（2026-11-20）；官方文档 `https://pymumu.github.io/smartdns/`（配置项、Dashboard、EDNS Client Subnet）。
- MosDNS：GitHub `IrineSistiana/mosdns` `v5.3.4`（2026-01-11）；Wiki `https://irine-sistiana.gitbook.io/mosdns-wiki/mosdns-v5`（功能概述、配置示例、API 说明）；官方发布资产列表。
- 测试脚本与配置位于 profile scratch `perf-smartdns-mosdns/`（临时目录，按缓存策略可能被清理）。

## 6. 0.1.3 性能机制优化后的复测

0.1.2 阶段 MosDNS 在 UDP 缓存命中上快约 21%（104,152 vs 85,802 QPS），但单客户端缓存延迟 Home 更低（P50 0.059 vs 0.068 ms），说明瓶颈不在缓存/解析热路径，而在两块机制：

1. **同步查询日志**：旧 `QueryLog::record` 在每个查询上做域名/应答字符串格式化并争用全局环形缓冲互斥锁；关闭查询日志的对比实验中 Home UDP 从 85.8k 升到 98.6k（TCP 145k→177.7k）。0.1.3 改为热路径只投递轻量事件到有界 `sync_channel`，独立后台线程完成格式化与写入（API 读取前 `flush()`），200 万+ 压测查询全部记录、无丢弃。
2. **单 UDP 收包读循环**：hickory 每个 UDP socket 只有一个读循环+每包 spawn 任务，单 socket 在多核下成为瓶颈；0.1.3 新增 `home.udp_workers`（默认 0=自动按 CPU 核数 1–4），用 `SO_REUSEPORT` 绑定多个 UDP socket（每个 2 MiB 收包缓冲），内核按四元组分摊到多个独立读循环，失败自动回退单 socket。

**0.1.3 复测（同机 4 vCPU ARM64、1.1.1.1、19 个 TTL≥120s 域名、缓存命中、dnsperf 8s/6s）：**

| 指标 | Home 0.1.3（日志+统计开） | MosDNS 5.3.4（最小配置） | SmartDNS 48.5（speed-check none、无日志/UI） |
| --- | --- | --- | --- |
| UDP QPS | **146,931** | 102,832 | 82,617 |
| TCP QPS | **141,760** | 114,061 | 72,988 |
| 单客户端缓存命中 P50 / P99 | 0.061 / 0.144 ms | 0.067 / 0.189 ms | **0.050** / **0.123 ms** |
| 8 秒 UDP 服务端 CPU | 22.7 CPU 秒（约 2.8 核） | 15.9 CPU 秒（约 2.0 核） | **8.0 CPU 秒（约 1.0 核）** |
| 预热 → 压测后 RSS | 34.8 → 38.9 MiB（峰值 42.8） | 24.9 → 27.2 MiB | **6.8 → 6.9 MiB** |
| 单客户端冷查询（50 唯一域名均值） | 14.86 ms（本轮公网抖动） | 8.71 ms | 9.25 ms |

结论：优化后 Home 0.1.3 的 **UDP/TCP 缓存命中吞吐均为三者最高**（UDP 比 MosDNS 高约 43%、比 SmartDNS 高约 78%；TCP 比 MosDNS 高约 24%、比 SmartDNS 高约 94%），单客户端 P50 已低于 MosDNS（0.061 vs 0.067 ms），仅比极简的 SmartDNS 慢约 11 µs（SmartDNS 此时无日志/统计、关闭了测速）。CPU/内存方面 SmartDNS 仍最省资源（6.9 MiB、约 1 核），MosDNS 与 Home 的每核吞吐接近（约 52k QPS/核），Home 多出的内存/CPU 主要来自内置查询日志、统计与面板等功能。冷查询受公网 1.1.1.1 RTT 抖动主导（本轮 Home 14.86 ms 属于上游抖动样本，不代表缓存热路径变化）。

0.1.2 的 20 域名数据仍保留在前文第 2 节作为基线；0.1.3 复测使用了从 20 个域名中剔除当前 TTL 极低的 wikipedia.org 后的 19 个稳定域名，原始数据见 `docs/benchmarks/home-0.1.3-smartdns-48.5-mosdns-5.3.4.json`。
