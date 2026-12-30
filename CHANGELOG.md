## 0.4.19 - 2026-12-30

- **查询日志详情通俗化**：原「查看技术细节（决策追踪）」直接暴露 `规则: filter_aaaa 选择: local_filter Hedge: 关闭 Fallback: 关闭 缓存耗时: 0.00 ms 总耗时: 0.00 ms`。现改为「查看这次查询的说明」：用完整中文句子说明处理原因（如「已按你的设置过滤 IPv6 记录（AAAA），直接返回空结果，没有向外部 DNS 查询」），并将内部规则/选择值映射为国内/国外/本机/缓存/多上游/备用线路等自然语言；仅在开启时显示 Hedge/Fallback，仅在非零时显示耗时；原始内部字段折叠在「查看排查用的原始字段」中供排查。
- **修正查询来源标签**：本地过滤（AAAA 过滤）、本机 hosts、本地转发及缓存兜底记录原被统一归类为 `upstream`（截图里显示「上游」）；`QueryLog` 现按 trace 分类 `local_filter`/`local_hosts`/`local_forward`/`cache`，面板分别显示「本地过滤」「本机记录」「本地网络」，来源筛选也新增对应选项。
- 诊断测试结果同样使用通俗规则/来源说明；新增 `trace_source_classifies_local_and_cache_entries` 单测（**163 passed**）；中英 i18n 各 559 键（新增 41 键，无重复）；Linux clippy 0。
- 文档：`docs/query-detail-plain-language-0.4.19.md`；版本 0.4.19；三平台发布包与 Release 同步更新。

## 0.4.18 - 2026-12-30

- **修复上游/全局延迟 P50/P95/P99 量化异常**：原 `LatencyHistogram` 只有 19 个稀疏桶（...50、100、200、500…ms），`quantile_ms` 直接返回命中的桶上界，导致 50–100ms 的样本 P50/P95/P99 全显示 100ms（如成功 2 次平均 68.7ms 却 P50=P95=P99=100ms），看起来都是 50 的整数倍，甚至分位数高于均值。
- 直方图改为 **279 个细粒度桶**（`LazyLock` 构建）：亚毫秒保留 0.01/0.02/0.05/0.1/0.2/0.3/0.5/0.75/1ms；2–100ms 每 1ms 一桶；105–500ms 每 5ms；525–2000ms 每 25ms；2100–5000ms 每 100ms；10s 兜底桶。内存开销每个直方图约 2.2KB（上游统计与全局指标合计可忽略）。
- 新增单测 `histogram_has_fine_resolution_in_typical_upstream_range`（67.2/70.4ms → P50/P95/P99 落在 68–71ms，不再出现 100ms；60.3ms → 61ms）；`cargo test --locked` **162 passed**；Linux clippy 0。文档 `docs/latency-percentile-fix-0.4.18.md`。

## 0.4.17 - 2026-12-30

- **OpenWrt + PassWall 一键接入**：网络体检页在检测到 OpenWrt 已安装 PassWall 时显示「检测到 PassWall：一键接入」卡片。点击后后端 `POST /api/network/fix {"action":"openwrt_passwall_oneclick"}`：
  - 将该 Home 设置中所有 `foreign` 且协议为 `doh` 的上游统一设为 `proxy = "socks5h://127.0.0.1:1070"`（仅改 DoH，不碰国内上游/非 DoH 上游）；
  - 若尚未启用直连模式，后台延迟 1 秒执行 `nsgogogo-home-setup apply-direct`（Home 改为监听 LAN:53、dnsmasq 只监听 127.0.0.1:53、加载 `nsgg_dns_preempt` nft 优先链）；前端显示「正在切换并重启 Home」，通过轮询 `/api/health` 等 Home 重启完成后自动刷新（需重新登录一次，账号密码不变）；
  - 若已是直连模式则只保存代理设置并热重载，不重启；全部完成后面板显示「已接入 PassWall」并禁用按钮。
- 全局部署引导 OpenWrt 分支检测到 PassWall 时新增提示：优先使用一键接入按钮，手动命令仅作后备。
- `/api/system.openwrt_setup` 增加 `passwall_installed` 与 `passwall_proxy_ready` 字段；新增单测 `passwall_oneclick_sets_only_foreign_doh_proxies`（160 → **161 passed**）；中英 i18n 各新增 15 键（503 → 518/518）。
- 实测：OpenWrt 24.10.4 + `luci-app-passwall 26.12.26-r1` 环境浏览器点击一键接入通过（卡片→重启→重登→mode=direct/proxy_ready=true、国外 DoH 1070、国内不变、LAN DNS 正常→卡片「已接入」）。
- 文档：新增 `docs/openwrt-passwall-oneclick-0.4.17.md`；`openwrt/README.openwrt.md` 增加「最简三步」；`docs/network-checkup.md` 补充说明。

## 0.4.16 - 2026-12-30

- **修复 OpenWrt `.ipk` 安装包格式（严重）**：`openwrt/mk-ipk.py` 原先输出 Debian 风格 ar 归档，OpenWrt 23.05/24.10 的 opkg 直接报 `Malformed package file`，无法安装；改为官方使用的 GNU tar.gz 外壳（`./debian-binary`、`./data.tar.gz`、`./control.tar.gz`，根目录项与顺序对齐官方包），并从 control 中移除空的 `Depends:` 字段（实测 OpenWrt 24.10 opkg 解析空 Depends 会段错误）、`Installed-Size` 改为字节。
- **OpenWrt 24.10.4 + PassWall 实测**：在 armsr/armv8 aarch64_generic 上安装 `nsgogogo-home_0.4.16-1_aarch64_generic.ipk` 成功（procd 运行、面板 :3000、dnsmasq 转发 127.0.0.1#5335、ECS 还原真实客户端 IP）。与 PassWall 26.12.26-r1 + Xray 26.12.22 同机运行：默认 `apply` 时 PassWall 会把 LAN:53 重定向到自己的 dnsmasq/ChinaDNS-NG，并自动把系统 dnsmasq 的上游 `127.0.0.1#5335` 作为直连 DNS（Home 仍可收到带 ECS 的查询）；按推荐执行 `apply-direct` 后 Home 经 nft priority -2 接管 LAN:53，Home 直接按国内/国外分流解析，PassWall 仍正常代理 LAN TCP（SOCKS 节点测试命中）且 Home 国外 DoH（Cloudflare）配置 `socks5h://127.0.0.1:1070` 后成功经 PassWall 节点转发；`revert-direct` / 再次 `apply-direct` 均正常。测试环境缺少 kmod-nft-tproxy/kmod-nft-socket，PassWall UDP TPROXY 未能验证（TCP REDIRECT/代理和 DNS 正常）。
- Release 0.4.16 在线安装脚本在同一环境复测：识别 `aarch64_generic`、下载 ipk、SHA-256 校验、opkg 安装成功；重新 `apply-direct` 后 DNS / PassWall TCP / Home DoH 经代理 1070 正常。
- 文档新增 `docs/openwrt-passwall-test-0.4.16.md`；OpenWrt 文档补充实测说明；Rust 单测仍 160（本次仅改打包脚本和文档）；版本号 0.4.16。

## 0.4.15 - 2026-12-27

- **网络体检页新增「一键优化向导」**：主按钮显示可自动修复项数量；弹窗列出体检可修复项（标题、说明、动作，复选框默认全选可取消），按顺序调用既有 `/api/network/fix` 执行（单步失败自动重试一次）并逐项显示处理中/完成/失败/需重启；完成后自动重新体检并汇总结果。不新增后端接口，复用 5 个既有修复动作（运营商下发 DNS、保留最快 2 个国内上游、国内 CDN 预设、IPv6 AAAA 过滤、乐观缓存），乐观缓存可取消勾选；热点缓存仍在设置页单独开关。
- **网络体检页新增「全局部署引导」**：新增全屋覆盖摘要卡和部署引导弹窗，按平台/监听/OpenWrt 模式给出可复制步骤：OpenWrt 显示当前 `dnsmasq`/`direct`/`unknown` 模式及 `apply`/`apply-direct`/`status`/`logread` 命令；Windows/Linux 给出部署到 OpenWrt 路由器的在线安装命令、本机作为局域网 DNS 的 `listen`/防火墙/DHCP DNS 步骤与当前本机 IP、以及 Linux 小主机方案；命令块均可一键复制。引导只读 `/api/system`，不自动改防火墙或路由器。
- 中英文 i18n 各新增 62 个键（总数 503/503，无重复）；JS `node --check` 通过；Rust 代码未改（160 passed）；版本号 0.4.15，三平台构建与 Release 资产按流程更新；文档 `docs/one-click-wizard-deploy-guide-0.4.15.md`、`docs/network-checkup.md` 同步。

## 0.4.14 - 2026-12-27

- **新增「热点站点保持热缓存」（keep-hot，默认关闭、面板「设置 → 缓存设置」手动开关）**：
  - `PerformanceConfig` 新增 `keep_hot=false`、`keep_hot_window_secs=120`、`keep_hot_min_hits=3`、`keep_hot_min_ttl_secs=30`、`keep_hot_max_keys=64`（全部热重载并校验范围）；模板与 README 同步。
  - `src/resolver.rs` 新增有界 `KeepHotState/HotEntry`：在慢路径记录最近访问/首次计划，快路径命中只做一次轻量计数；每秒后台 tick 只检查热 key，在原始 TTL 最后 5%（2–10 秒）调用现有 `spawn_refresh(..., RefreshReason::KeepHot)` 写回新鲜缓存，不返回旧数据、不阻塞客户端；停止访问超过约 2×原始 TTL 即停止刷新，窗口结束仍无新访问则不计热；复用 5 秒刷新去重、32 并发信号量与现有 profile 后台刷新策略；关闭开关清空 tracker。`cache::peek_fresh_meta_scoped` 只读元数据、不计命中不解码。
  - 面板新增 `#cfgKeepHotCard` 开关与保存按钮（中英 i18n、TOML 行级编辑保留注释、3 秒热重载）。
  - 办公室 Windows 11 mock 上游同环境实测（TTL=7s、上游延迟 35ms、访问 0/1.2/2.4/8/16/24/32s）：keep-hot ON 客户端 43/2/1/2/0/1/0ms、上游 6 次；OFF 42/1/0/46/48/46/48ms、上游 5 次（两轮结果模式一致）——4 次回访省约 180ms 等待，代价多 1 次后台查询。测试 **160 passed**（新增配置/缓存/窗口函数 3 单测）；Linux/Windows clippy 零警告。报告 `docs/feature-evaluation-keephot-doh3-0.4.14.md`。
- **DoH3 国内上游完成评估：不新增预设/默认不变**：办公室隔离实例同上游 AliDNS `doh3` vs `doh` 对比，多轮热查询中位 35.2–38.4ms vs 38.3–38.8ms（差 0–3.6ms 属抖动），首查不稳定；DNSPod/360 在测试网络 DoH3 超时/拒绝；UDP 443 可能被封；保留现有 `protocol="doh3"` 手动能力，详见评估文档。

## 0.4.13 - 2026-12-27

- **网络体检新增「IPv6 连通性 / AAAA 过滤」自动诊断与一键修复**：
  - `NetcheckInput` 新增 `filter_aaaa` / `ipv6_probes`；`experience::probe_ipv6_health` 对 `www.baidu.com`、`www.qq.com`、`www.taobao.com` 并发查 AAAA 并尝试 IPv6 TCP 443（1.2s 超时，复用真实分流与 AAAA 解析、不写缓存/日志）。
  - 只有在「至少一个站点返回 AAAA、没有任何站点 IPv6 成功、且存在连接超时」时出 `warn`，修复动作 `enable_filter_aaaa`；IPv6 正常/无 AAAA/立即不可达（会快速回退 IPv4）均 ok；已开启 AAAA 过滤直接 ok 显示已开启。
  - 新修复动作 `POST /api/network/fix {"action":"enable_filter_aaaa"}`：`update_filter_aaaa_toml` 写入 `[performance].filter_aaaa = true`（校验+原子写入），触发热重载并清空缓存，无需重启；面板新增中英文文案/按钮/说明，提示 DNSSEC 限制以及 IPv6 修好后如何关闭。
  - 办公室 IPv6 正常环境实测：体检项 ok（探测 baidu/qq/taobao AAAA 连接 39.5/39.8/39.9ms）；本机防火墙 `Block` 返回 WSAEACCES(10013) 立即错误，按设计不告警；单元测试覆盖超时/正常/过滤/立即失败四种判定。
  - 办公室故障模拟（临时 `[[hosts]]` 给 3 个测试域加真实 A + 黑洞 AAAA `2408:871a:ffff:ffff::1`，测完恢复）：体检 `warn` + `fix=enable_filter_aaaa`、3 个域名 1204.9ms 超时；一键修复 `changed=true, cleared=481, restart_required=false` 写入 `filter_aaaa = true`，再次体检 `ok`（过滤态），Home AAAA 查询 ENODATA、A 正常；Headless Chrome 单轮 load：baidu 1537→1178ms、taobao 3714→2867ms、qq 4432→4628ms（噪声，本次只模拟 3 个主域）。
- **「国内 CDN 优化」预设扩充（办公室真机 DNS + curl + Headless Chrome A/B）**：
  - 预设从 4 个扩为 13 个：新增 `apps.apple.com`、`itunes.apple.com`、`music.apple.com`、`books.apple.com`、`podcasts.apple.com`、`maps.apple.com`、`xp.apple.com`、`mzstatic.com`（覆盖 `is1–5-ssl.mzstatic.com` 等子资源）、`download.microsoft.com`；`tv.apple.com` 国内根路径实测 404 未加入。
  - 实测（办公室 Windows 11，Home 国外路由 vs AliDNS 国内解析）：apps/itunes/music/books/podcasts/maps/download.microsoft.com/mzstatic 均从海外 CDN IP 变为国内 IP；curl `--resolve` 3 轮中位主文档 TTFB/TLS：apps 1310/1230→337/55ms、itunes 1852/1277→310/40ms、music 1922/1345→338/58ms、books 1830/1364→616/67ms、podcasts 1651/1263→977/75ms、maps 1089/668→79/62ms、download.microsoft.com 1471/1110→348/91ms。
  - Headless Chrome 整页（清缓存、`--no-proxy-server`）：apps load 2.0–11.2s→1.2–4.1s、books 2.9–7.7s→2.5–6.6s、maps 9.1–11.3s→1.6–14.4s、podcasts 2.9–6.3s→2.4–10.5s、music 2.6–3.6s→2.9–4.3s（整页受动态 JS/CDN 资源影响波动大：仅覆盖主域时 podcasts/maps 各出现一次 10.5s/14.4s 慢轮，加入 mzstatic.com 后单轮为 3.1s/1.6s；样本少只作参考，主文档 TTFB/TLS 稳定改善）。预设文案同步更新。
  - 测试：`cargo test --locked` **157 passed**（新增 `update_filter_aaaa_toggles_and_preserves_other_settings`、`warns_broken_ipv6_and_offers_aaaa_filter`、扩展 CN CDN 预设覆盖断言）；Linux/Windows clippy 零警告。

## 0.4.12 - 2026-12-26

- **修复「系统代理未开启但 v2rayN/Clash 本机代理在运行」时更新检查/下载失败**：
  - 现象（用户 0.4.8 截图）：更新页显示 `无法连接更新服务器（GitHub）…已尝试系统代理、直连与备用清单`，实际本机 v2rayN 内核在 10808 监听但系统代理开关未开，GitHub 直连也不通。
  - `UpdateManager::network_clients()` 改为按顺序尝试：**系统代理 → Home 上游配置的代理地址 → 本机实际在监听的常见代理端口 → 直连**（`fetch_manifest` 与 `download_package` 共用）。
    - 配置代理来自 `home-settings.json` 中 `upstreams[].proxy`（例如 `socks5h://127.0.0.1:10808`、`http://127.0.0.1:10809` 或自定义端口），去重后构造独立 reqwest 代理客户端；
    - 本机常见代理仅在 TCP 端口探测监听中时才尝试：v2rayN 混合/SOCKS `10808`（同时尝试 `socks5h://` 与 `http://`）、旧版 HTTP `10809`、Clash 混合 `7890`/`7897`、通用 SOCKS `1080`；
    - 不读任何地区/用户信息、不写死运营商地址；本机端口探测最多 150ms/端口，无监听时直接跳过。
  - 错误文案改为「已尝试系统代理、本机代理、直连与备用清单」/「已尝试系统代理、配置/本机代理与直连」；备用 raw 清单与自定义清单逻辑不变。
  - 说明：已安装的 0.4.8 还没有本机代理通道，首次可临时打开 v2rayN「系统代理」后点「立即更新到 v0.4.12」，或手动替换 exe 升到 0.4.12；升级后即使不开系统代理也能自动走本机 10808 等代理检查/下载更新。
- 验证：`cargo test --locked` **155 passed**（新增 `network_clients_include_configured_upstream_proxy_between_system_and_direct` 校验通道顺序与配置代理读取）；Linux 全目标 clippy、Windows 目标 `--bin` clippy 零警告；办公室实测 v2rayN `http://127.0.0.1:10808` 可访问 raw.githubusercontent.com（HTTP 200）。

## 0.4.11 - 2026-12-26

- **文案更易懂：把「路由器 DNS」统一改名为「运营商下发 DNS（由路由器转发）」**：
  - 上游页「一键添加推荐 DNS」chip：`运营商下发 DNS（由路由器转发）· <网关IP>:53`（英文 `ISP-issued DNS (forwarded by router) · ...`）；快捷区说明补充“路由器/光猫本地 DNS 地址，由路由器把查询转给宽带运营商 DNS，不是公共 DNS，不保证最快”。
  - 网络体检：卡片标题改为「运营商下发 DNS（由路由器转发）」，按钮改为「一键添加运营商下发 DNS」；原先误留英文的 `nc_router_dns_warn` / `nc_router_dns_ok` 一并翻译为中文并解释原理与限制；检测/修复标识 `router_dns` / `add_router_dns` 保持不变。
  - README、docs/network-checkup.md 同步称谓；日志文案同步；中文/英文 i18n 与静态 HTML 兜底均更新。
- 验证：`cargo test --locked` 154 passed；Linux 全目标 clippy、Windows 目标 `--bin` clippy 零警告；三平台打包。

## 0.4.10 - 2026-12-26

- **撤回 0.4.9 的运营商 DNS 硬编码候选与上游候选探测功能**：
  - 0.4.9 曾把用户告知的两枚地区运营商 DNS 地址写死为「一键添加推荐 DNS」候选；这不适合作为面向所有用户的公共推荐（其他网络可能不可达/很慢），且并非 Home 自动从网络读取到的路由器真实上游配置。
  - 0.4.10 已完整移除 `/api/system/upstream-candidates` 接口、路由器 whoami 上游探测代码、`operator` 候选列表及面板动态候选 chips；上游页回到原有「路由器 DNS（网关:53）+ 通用公共 DNS（AliDNS / DNSPod / Cloudflare / Google）」推荐，不再出现任何特定地区的运营商地址。
  - 说明：路由器 WAN 上游 DNS 属于路由器内部状态，LAN 侧标准 DNS 协议无法可靠读取（实测网关 whoami 返回 127.0.0.1 / TXT 超时、UPnP 无响应）；按「不能由程序自己可靠获取就不采用」的原则不提供该候选功能。
  - 保留 0.4.8 的 v2rayN 指南修正（其中按要求删除了「注意：截图里的 DNS 设置是配置 DNS 的窗口，不是设置代理端口的地方」提示句）。
- 验证：`cargo test --locked` **154 passed**；Linux 全目标 clippy、Windows 目标 `--bin` clippy 零警告；三平台打包并发布；源码/面板/文档/清单中不再包含上述两枚运营商 IP。

## 0.4.8 - 2026-12-26

- **修正 v2rayN 分步指南（面板「分步操作指南」中英文 + README）**：用户反馈原步骤把代理端口设置和 v2rayN 的「DNS 设置」窗口混在一起，且缺少同机/异机前提。
  - 明确「本地混合监听端口」在 **设置 → 参数设置 → 第一个页签「Core: 基础设置」**，默认 `10808`（同时监听 HTTP 与 SOCKS5）；v2rayN 7.x 主界面底部状态栏显示 `本地:[mixed:10808]` 可核对。
  - 明确截图里的 **「DNS 设置」窗口（DNS 基础设置 / DNS 进阶设置 / v2ray 自定义 DNS / sing-box 自定义 DNS）不是设置代理端口的地方**，Home 的国外 DoH 上游用 v2rayN 代理这一步不需要改 v2rayN 的 DNS 设置。
  - 补充前提：`127.0.0.1:10808` 仅在 v2rayN 与 Home 同一台电脑时有效；Home 在其它设备要填那台电脑的局域网 IP 并在 v2rayN 打开「允许来自局域网的连接」。
  - 新增第 4 条/单独段落：若要让经 v2rayN 直连的域名也走 Home，另在「设置 → DNS 设置 → DNS 基础设置」把「直连 DNS」设为 `127.0.0.1:53`（或只接受预设时选 `localhost`，且 Windows 系统 DNS 已设为 `127.0.0.1`、IPv6 `::1`）；「远程 DNS」保持 `1.1.1.1` 或国外 DoH 均可；不要启用两个「自定义 DNS」页签。
  - i18n 新增 `up_guide_v2rayn_4`（zh-CN / en 各 429 键，无重复）；静态 HTML 兜底文案同步。
- 仅文档/面板指南修订，无核心逻辑变化；`cargo test --locked` 154 passed、Linux/Windows clippy 零警告、三平台打包与 office 部署验证同 0.4.7。

## 0.4.7 - 2026-12-26

- **修复自动更新检查频繁报错/一直显示失败（针对截图里的 `请求更新清单失败: error sending request for url (...latest.json)`）**：
  - `UpdateManager` 新增双网络通道：默认客户端（遵循 Windows 系统代理）失败后自动尝试**直连客户端**（`.no_proxy()`）；清单请求与更新包下载都走双通道。解决了系统代理开启但代理软件未启动/端口未监听时更新检查必然失败的问题；反过来直连被墙但系统代理可用时仍优先代理。
  - 官方 GitHub Release 清单地址失败后，自动回退到仓库 `main` 根目录的 `latest.json`（`https://raw.githubusercontent.com/izyw/NSGoGoGo-Home/main/latest.json`），每次发布同步更新仓库根 `latest.json`；自定义 `manifest_url` 只请求用户自己的地址，不强制回退官方。
  - 调度器：一次更新检查失败后不再等 24 小时才重试，而是 **15 分钟**后自动重试（成功会清除错误）。
  - 错误信息改为可执行中文提示：`无法连接更新服务器（GitHub），请检查网络或确认代理软件已启动（已尝试系统代理、直连与备用清单）。详情：...`；下载失败也说明已尝试系统代理与直连；不再只给原始 reqwest 英文。
  - 面板更新页在从未成功检查且最近一次检查失败时，顶部徽章显示「检查失败」（中英 i18n `upd_check_failed_badge`），不再显示容易误解的「尚未检查」。
  - 本地实测（0.4.7 aarch64 实例，高位端口）：自定义不可达清单 `http://127.0.0.1:1/latest.json` → `/api/update/check` 返回 `last_error` 以 `无法连接更新服务器（GitHub）` 开头且包含详情，无原始英文裸报错；恢复官方清单地址 → `/api/update/check` 成功、`last_error=null`、`latest_version=0.4.6`（发布前官方最新）。`cargo test --locked` **154 passed**（新增 `manifest_candidates_adds_raw_fallback_only_for_official_url`）；Linux 全目标与 Windows `--bin` clippy 零警告。
- 说明：截图中的版本是 **0.4.3**，不是办公室电脑当前的 0.4.6；如该旧版在另一台电脑运行，首次需要手动替换为 0.4.7（或先经可用代理打开 GitHub Release 下载），旧版本身没有双通道/回退逻辑，无法远程自动修复它的检查失败。

## 0.4.6 - 2026-12-26

- **国内路由默认开启跨组 hedge（`[performance].hedge_domestic`，默认 `true`）**：
  - `PerformanceConfig` 新增 `hedge_domestic: bool`（serde default=true，旧配置无需修改即生效）；`hedge_delay_ms` 默认 300ms 写入 `config/home.toml.example` 与 `openwrt/config.toml`（`hedge_delay_ms = 300`）。
  - 国内请求先走国内主组（默认 2 个上游并发）；仅当主组超过自适应 hedge 延迟（`2×EWMA+50ms` 夹在 100–300ms）仍未返回时，才并发询问国外备用组；谁先返回正向结果用谁；正常快速国内应答不受影响。日志/查询追踪的 `selection` 会显示 `hedge:primary:*` / `hedge:secondary:*`，`hedge=true`。
  - 关闭方式：`config.toml` 的 `[performance]` 设 `hedge_domestic = false`（恢复“国内严格只用主组结果，失败后才 fallback”）。
  - 办公室真机 A/B（Windows 11，独立测试实例 127.0.0.1:15361；Mock：国内主组 UDP 延迟 600ms，国外备用 UDP 0ms；10 个国内冷域名 `*.baidu.com`）：关闭 hedge 时 p50 **606.6ms** / p95 **624.5ms**（10/10 NOERROR）；开启时前 3 条 **321.2–336.1ms**（300ms hedge 延迟 + 20–35ms），随后主组 3 次 hedge 失败触发熔断，余下 **2.8–15.5ms**，p50 14.6ms / p95 336.1ms（10/10 NOERROR）。同一实例 `--check` 配置有效。测试配置/临时目录已清理，生产配置未受影响。
- **Windows 开机前 DNS 后台服务（解决“系统 DNS=127.0.0.1 时重启/未登录无法解析”）**：
  - 新增 `--service` 无窗口后台服务监管模式：作为计划任务在用户登录前启动，拉起 `--server` 子进程；子进程异常退出自动重启；网页重启（退出码 75）自动拉起新子进程；更新时复用更新助手并在替换 exe 后以 `--service --config` 重新拉起服务（新增 `NSGG_UPDATE_SERVICE=1` 环境变量路径）。
  - 新增 `--install-service` / `--uninstall-service`（需管理员）：生成 S4U（不保存密码）计划任务 `NSGoGoGoHomeService`（BootTrigger 延迟 5 秒，按当前用户 SID，无执行时间限制）。`windows/install-windows.ps1` 在管理员运行时自动注册，并提示非管理员手动命令；`windows/README-Windows.txt` 新增说明。
  - 启动器新增后台服务检测与附着：启动时探测 `http://127.0.0.1:<panel_port>/api/health`，若后台服务已在运行则不再启动第二个服务、不改写配置端口，窗口/托盘作为界面壳（状态“服务运行中（后台）”）；退出启动器不停止后台 DNS；若后台服务持续 6 秒不可用则自动回退为启动器托管子进程。附着模式点击「重启服务」/修改网页端口通过本机回环接口 `POST /api/system/restart-local`（仅 Windows + 回环来源 + `X-NSGG-Launcher: 1` + `X-Requested-With`）请求后台服务退出并由服务监管重启。
  - 办公室 Windows 11 真机验证：
    - `--install-service` 返回 0；任务 Principal=`lenovo`、LogonType=`S4U`、RunLevel=`Limited`、Trigger=`MSFT_TaskBootTrigger:True`、Action=`"...\NSGoGoGo-Home.exe" --service --config "...\config.toml"`。
    - 触发任务：service supervisor + `--server` 子进程均运行在 **Session 0**；`/api/health` 返回 0.4.6；0.4.5 端口 3000 监听正常。
    - 交互会话启动启动器：日志 `existing background service detected on port 3000; attaching launcher UI`，仅存在 1 个 `--server` 进程；托盘添加成功，面板健康；结束启动器进程后健康接口继续 200。
    - 本机重启接口：`POST /api/system/restart-local` 返回 200，服务监管日志 `child exited code=75` → 拉起新子进程（pid 改变），健康恢复。
    - 后台服务模式自动更新：本地 HTTP 清单（version 0.4.7，指向同内容 exe，SHA 校验）→ apply `updated=true,restart_required=true` → `update helper spawned ... service=true` → `update helper installed and relaunched ... (service mode)` → 新 `--service` 监管与新 `--server` 子进程启动，`/api/health` 正常。
    - 卸载与回退：`--uninstall-service` 返回 0 且计划任务删除；无后台服务时启动器正常进入托管模式（`--server --managed`），托盘/服务/面板正常；重新 `--install-service` 后后台服务与附着均恢复。最终办公室状态：`NSGoGoGoHomeService` 运行中（Session 0：service supervisor + `--server`），交互启动器附着（Session 1，仅有 1 个 `--server` 进程），面板 3000/health 0.4.6；`nslookup www.baidu.com 127.0.0.1` 正常返回 A/AAAA；admin 已还原默认 admin/admin（`must_change_password=true`）。
    - 托盘体验：附着模式托盘退出项显示「退出启动窗口（后台 DNS 继续）」，确认框说明退出后后台服务继续运行；托管模式仍是「退出 NSGoGoGo Home」并提示会停止 DNS。
  - 限制与注意：未执行真实重启/登录界面测试（测试通过 `Start-ScheduledTask` 触发 Boot 计划任务模拟；任务为 S4U BootTrigger，登录前不依赖桌面会话）；开机前 v2rayN 等代理软件尚未启动，需要代理的国外上游在未登录阶段可能不可用，国内直连上游正常；如国外上游全部依赖代理，建议把国外组保留至少一个可直连 DoH 或在登录前仅依赖国内解析。
- **测试**：`cargo test --locked` **153 passed**；Linux 全目标 clippy、Windows 目标 `--bin` clippy 零警告；新增配置单测 `hedge_domestic_defaults_true_and_roundtrips_false`（旧配置无该字段默认 true、设 false 生效）、Resolver 单测 `domestic_hedge_defaults_on_and_can_be_disabled`。

## 0.4.5 - 2026-12-26

- **首次登录强制改密**：新建实例仍初始化为 `admin/admin`（`must_change_password=true`），登录后后端只放行 `/api/session`、`/api/password`、`/api/health`、`/api/login`（`/api/logout` 可选），其余 `/api/*` 返回 403 `password_change_required`；面板显示不可关闭弹窗（当前密码＋新密码＋确认），改密成功后直接进入。本地实测：改密前 `/api/overview` 403，改密后 200；办公室 0.4.5 升级后同样进入强制改密流程。网络体检移除 `default_password` 项（不再有“默认密码”告警）。
- **网络体检文案再精简（当前 11 项检查）**：
  - 「DNS 监听范围」在 `127.0.0.1` 时视作已通过并说明“只在本机使用，手机/其它设备要用再改监听地址”，不再出现误报警告。
  - 「系统 DNS 是否指向 Home」步骤重写为 Windows 设置路径、IPv6 `::1`、v2rayN 直连 DNS、其它设备/路由器 DHCP、管理员 PowerShell 一行命令；新增「复制待办步骤」按钮（把所有未通过项的步骤合并复制）。
  - 「浏览器安全 DNS」「有没有设备真的在用 Home」步骤精简为可执行清单；本机实测 10 项通过、仅浏览器 DoH 1 项待办（Chrome/Edge 仍为 secure 模式，按提示关掉即可）。
- **面板简化（减少需要用户理解的概念）**：
  - 设置页把「IPv6 过滤 / 诊断 / 实时日志 / 完整 config.toml」收进折叠的「高级工具（一般不用动）」，默认只显示启动方式、登录密码、外观、DNS 缓存和折叠项；调试卡+日志卡去掉半宽空白。
  - 更新页删除重复的「版本清单格式」与长说明，只保留「更新包会先用 SHA-256 校验；校验失败不会安装，替换前自动保留上一版」；「国内网站直连规则」从更新页迁到「DNS 线路」页并折叠。
  - 术语与按钮简化：导航/页面「上游 DNS」→「DNS 线路」、页面说明与「添加 DNS / 恢复默认 DNS / DNS 状态」；DNS 线路页说明不再让用户理解“上游”概念。
- **Windows 端口冲突自动回退 `127.0.0.1`**：启动时若配置 `listen = "0.0.0.0"` 且 53 端口绑定失败（Windows 上 `0.0.0.0:53` 常被 ICS 占用），自动改用 `127.0.0.1` 重试，成功后将 `listen` 写回配置（保留其余内容）并记录日志；真机验证：`0.0.0.0` → 日志提示自动改回 → 配置为 `127.0.0.1`、UDP 监听 `127.0.0.1:53` + `[::1]:53`、`/api/health` 正常。
- **Windows 真机全链路（办公室 Windows 11 + WSL）**：
  - 启动器在交互式用户会话中启动：托盘图标添加成功、`--config` 启动子进程、面板 3000 就绪；`WM_CLOSE` 关闭主窗口后隐藏到托盘、子进程与 DNS 继续运行；再次启动同一 exe 会显示已存在的主窗口。`POST /api/system/restart` 后子进程退出并被启动器重启、面板恢复。
  - **自动更新实测 0.4.4 → 0.4.5**：0.4.4 面板把清单指向本机 HTTP 更新源；检查→下载→SHA-256 校验→替换（生成 `NSGoGoGo-Home.exe.previous`）→启动器拉起 0.4.5，日志记录 helper 安装并 relaunch，健康检查版本变为 0.4.5，配置/监听/开机自启均保留。
  - **WSL Ubuntu 24.04（Linux）**：x86_64 静态包解包运行、沙箱安装 `--no-systemd`（health/DNS 国内外均 NOERROR）、真实 systemd `nsgogogo-home.service` `enable --now` 启动并验证 DNS/健康接口，随后清理。
  - **OpenWrt 25.12.7 x86_64 用户态覆盖**：下载官方 x86/64 rootfs 解到 chroot，安装 OpenWrt x86_64 二进制/配置/init/setup，chroot 中运行 `--check`、启动服务验证 health 与 DNS 国内外 NOERROR、`nsgogogo-home-setup status`、init/setup `sh -n`、ipk 结构 `debian-binary/control.tar.gz/data.tar.gz` 检查；不是在真实路由器内核上运行，作为用户态/包结构覆盖记录在 `docs/wsl-linux-openwrt-test.md`。
  - 未做/限制：无交互密码的 Windows 控制台自动登录，因此没有实际重启/注销再登录；Windows 版仍是用户登录后由启动项启动（非登录前服务），系统 DNS 指向 127.0.0.1 时请在重启后先登录 Windows，或改用 OpenWrt/Linux 常驻；详见 `docs/windows.md`。
- **测试**：`cargo test --locked` **152 passed**；Linux `clippy --all-targets -D warnings` 零警告、Windows 目标 `--bin` clippy 零警告；面板 JS `node --check` 通过、中英 i18n 各 427 个键无重复；本地 e2e 强制改密、待办步骤复制、页面折叠/迁移检查通过。

## 0.4.4 - 2026-12-26

- **修复「系统代理与浏览器 DNS」永久提示**：`browser_proxy` 不再只要系统代理开启就报“可优化”；Home 收到真实查询（`queries_total > 0`）时作为已通过显示，未收到查询则由第一项「设备是否真的在用 Home」统一提示，改好后不会再残留无法消除的告警。
- **Windows 系统 DNS 检测（IPv4+IPv6）+ IPv6 回环双监听**：
  - 办公室 Windows 11 真机实测发现：只改 IPv4 DNS=127.0.0.1 时，Windows 仍优先使用路由器 RA 下发的 IPv6 DNS `fe80::1`，Home 查询数保持 0；原 `GetNetworkParams` 只看 IPv4 会误判。
  - `gateway::detect_active_dns_servers` 改用 `GetAdaptersAddresses` 读取活动上网网卡（metric 最小）的 IPv4+IPv6 DNS；Home 在主监听为 `127.0.0.1` 时自动同时监听 `[::1]:53`；新检查 `system_dns` 会指出非 Home 的 IPv6 DNS 并给出 IPv4/IPv6 DNS 与 `ipconfig /flushdns` 步骤；支持卡片内「复制步骤」。真机设置 IPv6 DNS=::1 后 `nslookup` 默认服务器变为 ::1，Home 查询数 10→13，网页访问正常。
- **浏览器安全 DNS（DoH）检测**：新增 `src/browser_dns.rs`，只读 `%LOCALAPPDATA%` 下 Chrome/Edge 的 `Local State` 与各 profile `Preferences`。办公室真机发现 Chrome 与 Edge 的 `dns_over_https` 均为 `mode=secure` + `https://dns.alidns.com/dns-query`，会绕过系统 DNS 与 Home；新检查 `browser_doh` 给出 Chrome/Edge/Firefox 关闭步骤与复制按钮。
- **国内 CDN 优化检查 + 一键应用**：
  - 新检查 `china_cdn` 与修复动作 `apply_cn_cdn`：将 `www.apple.com`、`support.apple.com`、`www.icloud.com`、`www.bing.com` 合并写入 `[router_overrides].domestic`，保留注释/校验 TOML/热重载并清空缓存；其它国外域名不变，重复调用返回 `changed:false`。
  - 办公室真机 Headless Chrome 直连 A/B（清空缓存、无系统代理、Home 为系统 DNS）：Apple 3706→1234ms、support Apple 5853→1529ms、iCloud 5224→3024ms、Bing 1527→432ms；HP 首页超时未纳入，Sony/NVIDIA/Microsoft 无稳定收益未纳入。
  - 同步更新 `docs/network-checkup.md` 真机数据与表格；修复检查读到的 `router_overrides` 改为读取当前配置文件（热重载后即时反映）。
- **TUN 模式提示**：`gateway::detect_tun_adapters` 检测活动 Wintun/TAP-WireGuard 等虚拟网卡；有 TUN 时 `tun_mode` 给出代理 DNS/直连 DNS 指向 Home 或改用系统代理/软路由的步骤；真机未启用 TUN 未触发。
- **真机验证与安装**：在办公室 Windows 11 电脑安装 0.4.4（`%LOCALAPPDATA%\Programs\NSGoGoGo Home`、配置/数据 `%LOCALAPPDATA%\NSGoGoGo Home`、HKCU Run 开机自启），监听 `127.0.0.1:53` + `[::1]:53`、面板 3000；Wi-Fi IPv4 DNS `127.0.0.1, 192.168.1.1`、IPv6 DNS `::1`；25 域名直查 Home 冷解析国内 8.1ms/P95 20.2ms（16/16）、国外 62.4/P95 65.3（9/9）、缓存 0.3ms（P95 0.5–0.7）。上游为路由器 UDP + AliDNS DoH、国外 Cloudflare/Google DoH 走 10808。
- 测试：`cargo test --locked` **151 passed**；Linux clippy 零警告、Windows 目标二进制 clippy 零警告；本地实例 API 实测 `apply_cn_cdn` 写入/热重载/复检通过。

## 0.4.3 - 2026-12-26

- **网络体检新增「设备是否真的在用 Home」检查（`clients_using`）**：之前网络体检只检查 Home 自己的配置是否最优，没有检查客户端是否真的把 DNS 指到 Home；如果设备和路由器 DNS 仍指向路由器/别处，上游和缓存调得再好也不会让用户变快。现在：
  - `NetcheckInput` 增加 `queries_total/cache_hits/cache_misses/uptime_secs`，`GET /api/network/checkup` 从运行指标与启动时间取值；网络体检第一项检查自本次启动以来的实际 DNS 查询数（启动预热查询不计入）。
  - 查询数为 0 时提示「Home 没有收到 DNS 查询，DNS 还指向别处」，给出可执行步骤：本机用 `127.0.0.1`、其它设备用 Home 局域网 IP（附「去概览看接入地址」按钮）、Windows/手机 DNS 设置、路由器 DHCP DNS、OpenWrt `nsgogogo-home-setup apply/apply-direct`，以及 `nslookup www.baidu.com` 验证；有查询时显示已处理查询、缓存命中、回源次数。
  - 中英文 i18n 与文档同步；新增单测覆盖无查询/有查询两种状态，`cargo test --locked` **146 passed**。
  - 本地实例验证：未向 Home 发查询时 `clients_using=warn(queries=0)`；发送一次真实 UDP DNS 查询后变为 `ok(queries=1, cache_misses=1)`。
- **把「系统代理与浏览器 DNS」检查改得可落地**：原提示只说浏览器经过代理、Home 不参与，用户不知道下一步。现明确代理软件内部的 Direct DNS 也可能不是 Home（实测办公室电脑 v2rayN 7.20.2 的 Direct DNS 为 `https://dns.alidns.com/dns-query`、Windows Wi-Fi DNS 为 `192.168.1.1`）；给出 v2rayN 示例步骤：「设置 → DNS 设置 → 直连 DNS 改为 `127.0.0.1:53`（或 `localhost` + Windows IPv4 DNS 设为 `127.0.0.1`，前提 Home 已运行并开机自启）→ 远程 DNS 不动 → 保存并重启核心 → 路由选绕过大陆 → 回体检看「设备是否真的在用 Home」查询数」；并说明经代理的国外页面速度由代理节点决定、Home 不能加速节点。
## 0.4.2 - 2026-12-26

- **新增侧边栏「网络体检」页（只读检查 + 一键修复 + 分步建议）**：
  - 新增 `src/netcheck.rs`、`GET /api/network/checkup`、`POST /api/network/fix`；检查路由器 DNS、国内上游延迟/数量、上游故障、国外上游代理、Windows 系统代理、局域网监听、DNS 端口、OpenWrt 接入、乐观缓存、默认管理员密码。
  - 一键修复：`add_router_dns`（把默认网关 `IP:53` 的 UDP 上游加入国内组，复用上游规范化/保存/热重载）、`prune_domestic`（按当前 P50 只保留最快 2 个国内上游并删除其余，详情先列出保留/删除对象）、`enable_optimistic`（保留注释地修改 `[cache].optimistic=true`，返回需重启并在页顶提示/Windows 提供重启按钮）。其余给出可执行分步步骤与「去上游 DNS 页 / 去设置页 / 去修改密码」入口；可复制纯文本体检报告。
  - 新增 `src/gateway.rs::detect_system_proxy`（Windows 读取 WinINET `ProxyEnable/ProxyServer`；其它平台 null），`/api/system/gateway` 同时返回 `system_proxy`；`src/config.rs` 新增 `update_cache_optimistic_toml` 并保留注释/校验配置。
  - 测试：`cargo test --locked` **145 passed**，Linux clippy 零警告，Windows 目标 `cargo check`/release 构建通过；本地实例 + 无头 Chromium 实测体检页、一键添加路由器 DNS、一键精简慢上游、乐观缓存待重启提示、复制/导航、390px 无横向溢出。
- **修正「本地网关 UDP · 国内最快」的误导文案**：上游快捷预设改为 **「路由器 DNS · 192.168.1.1:53」**，快捷区说明与网络体检解释「它是路由器/光猫的本地 DNS 转发地址，不是公共 DNS，不保证最快，实际取决于路由器缓存/运营商递归且可能被劫持」；不再把「本地网关」与「国内最快」绑定。
- **真实 Windows 验证**：0.4.2 测试副本在办公室 Windows 11 电脑上返回 `gateway=192.168.1.1`、`system_proxy=127.0.0.1:10808`；`add_router_dns` 成功加入 `192.168.1.1:53`，`prune_domestic` 保留网关 UDP（P50 10ms）与 AliDNS DoH、移除较慢 DNSPod；新文案已进入二进制（旧「本地网关 UDP」不再出现）；测试目录/进程/NRPT 已清理、系统代理已恢复。
- **文档**：新增 [`docs/network-checkup.md`](network-checkup.md)（检查项、API、依据与限制）；发布包内加入该文档与 `scripts/dns-latency-bench.mjs`。

## 0.4.1 - 2026-12-26

- **修复国内 DoH 被 Windows 系统代理误带入代理链路**：
  - 上游池按分组区分默认直连策略：仅在国内组（且不在国外组）的 DoH 上游、`proxy` 留空时调用 `.no_proxy()` 强制直连，不再自动读取 Windows 系统代理；国外组留空保持原系统代理行为以兼容旧配置。
  - `proxy` 字段新增显式值 `direct`（强制直连）与 `system`（跟随系统代理），仅 DoH 接受；模板与文档补充说明。面板「不用代理（直连）」在国内上游上的行为与文案从此一致。
  - **真实 Windows 办公电脑 A/B**：同一台 PC（Wi-Fi → 192.168.1.1 路由器、v2rayN 系统代理 127.0.0.1:10808）上，0.4.0 国内 AliDNS/DNSPod DoH 冷解析中位 59.2 / 34.0 ms（P95 135.5 / 62.2）；0.4.1 修复后同一配置 **20.1 / 16.9 ms（P95 27.4 / 23.4）**，约快 2 倍。原始数据 `docs/benchmarks/office-windows-0.4.1.json`，完整分析见 `docs/experience-check.md`。
- **面板快捷上游新增「本地网关 UDP · 国内最快」**：
  - 新增 `GET /api/system/gateway`（Windows 用 `route.exe print -4` 解析默认网关，Linux 解析 `/proc/net/route`；只读本机路由表、不发 DNS 查询、无缓存）；面板进入上游页后在「一键添加推荐上游」首位显示网关 UDP 预设（例如 `192.168.1.1:53`），点击即可添加到国内组，自动去重；响应式显示，非 Windows/Linux 或检测失败时不显示。
  - **真机实测**：单用本地网关 UDP 做国内上游冷解析 11.1 / 6.4 ms（P95 18.7 / 13.0）；保留默认 AliDNS/DNSPod DoH 再通过一键添加网关 UDP，16 个国内域名冷解析 **8.4 / 5.7 ms（P95 19.4 / 7.0）**，全部成功。缓存命中 0.3 ms（P95 0.9），对比直查路由器 7.7 ms。国外组经 v2rayN 的 DoH 解析 9/9 正确（路由器 DNS 有 5/9 被污染），约 60–75 ms；冷/热数据与浏览器观察均记录在文档。
- **体验体检帮助文案**：补充「Windows 系统代理开启时，浏览器经代理访问的域名由代理解析、不经过 Home；Home 的加速主要是直连站点、其他应用和缓存」；同时文档记录浏览器直连时国外 DoH 可能把 Apple 等有国内 CDN 的站点解析到海外 IP 的陷阱，明确不把 DNS 正确等同于网页更快。
- **新增 `scripts/dns-latency-bench.mjs`**：零依赖 Node DNS 延迟对照脚本（`--server=<ip> --type=A <域名...>` 输出 JSON），供真机/回归对照复现；`cargo test --locked` **138 passed**（新增网关路由表解析、代理策略、`direct`/`system` 规范单测），Linux clippy 零警告；验证 `setup`/面板 JS 语法通过。
- **发布**：版本升至 0.4.1；Linux x86_64/aarch64、Windows x64、OpenWrt x86_64/aarch64/armv7 全部重建，32 个资产与线上清单校验。

# NSGoGoGo Home 更新日志

## 0.4.0 - 2026-12-26

- **移除 0.3.9 的 `[fastest_ip].probe = "https"`（HTTPS 首字节选路）**：恢复 `fastest_ip` 为仅 TCP 建连探测（默认仍关闭）；0.3.9 遗留的 `probe = "https"` 配置项被忽略而不报错。删除 `FastestIpProbe`、`probe_fastest_candidate_https` 及相关模板/单测/日志字段。
  - **移除依据（真实用户链路 A/B，而非只看服务器数据）**：客户端 `/etc/resolv.conf` 临时指向监听 `127.0.0.1:53` 的 Home，用 `scripts/experience-browser.mjs` 启动真实无头 Chromium 通过 Home 解析并访问站点；每个变体前清空 Home 缓存、独立 Chrome profile、禁用 HTTP 缓存；off/tcp/https 各 2 轮。两轮中位：Cloudflare DNS 2.0→（https）59.5 ms、TTFB 25.9→80.1 ms、load 1641.9→5044.1 ms；百度 DNS 5.3→164.4 ms、TTFB 154.7→320.0 ms；淘宝 DNS 6.0→23.4 ms、TTFB 21.9→39.3 ms、load 12589→21480.7 ms。`tcp` 模式 DNS 3.5–10.9 ms、TTFB 无稳定改善、load 波动大，继续默认关闭。浏览器运行期间 Home 计数 0→68（cache_hits=12/cache_misses=56），确认走 Home 解析。原始数据 `docs/benchmarks/browser-through-home-0.3.9.json`，详细表见 `docs/experience-check.md`。
  - 其余 0.3.8 功能（默认关闭的 AAAA 过滤、整页资源近似、浏览器整页测速脚本）保留不变。
- **验证**：`cargo test --locked` **134 passed**（移除 probe 单测），Linux clippy 零警告；Linux/Windows/OpenWrt 全量重建并校验；下一轮继续以“真实浏览器通过 Home”的 A/B 作为默认值/功能去留依据，避免堆砌只会增加延迟的“优化”。

## 0.3.9 - 2026-12-26

- **`[fastest_ip].probe = "tcp" | "https"`（默认 `tcp`，`fastest_ip.enabled` 仍默认关闭）**：
  - 新增 `FastestIpProbe` 枚举；`https` 模式对冷查询/后台刷新的多个公网 A/AAAA 候选并发请求 `https://域名/`（直连该 IP、`no_proxy`、不跟随重定向、SNI 为原域名），以收到响应头的时间作为 TTFB，最快者置前 reorder，其余候选保留；预算内无成功则原样返回。`https` 模式预算至少 1000ms（配置 `timeout_ms` 上限仍 2–2000 校验/默认 300）。缓存命中不探测；`tcp` 模式完全保持原行为。
  - 配置模板补充 `probe = "tcp"` 与注释；新增序列化/解析单测；`fastest-ip selected` debug 日志带 `probe=?`。
  - 本机实测 `probe="https"`：www.baidu.com 164.3ms（2 候选→98.98.225.192）、www.bilibili.com 348.1ms（4→103.151.151.133）、www.cloudflare.com 75.7ms、www.taobao.com 44.6ms、www.jd.com 20.4ms，日志均 `probe=Https`；耗时含探测开销。
- **验证**：`cargo test --locked` **135 passed**，Linux clippy 零警告；文档 `docs/experience-check.md` 增加 HTTPS 首字节选路说明与实测表；Linux/Windows/OpenWrt 包与 SHA-256 校验通过；仍未有真实 OpenWrt/Windows 硬件与运营商 IPv6/ISP 验证。

## 0.3.8 - 2026-12-26

- **IPv6 优化 / AAAA 过滤（默认关闭，面板手动开关）**：
  - 新增 `[performance].filter_aaaa`（默认 `false`）与面板「设置 → IPv6 优化 / AAAA 过滤」开关，保存后约 3 秒热重载，无需重启。
  - 开启后：AAAA 查询在 hosts/本地转发/缓存/上游之前直接返回合成 NODATA（NOERROR、空应答、保留问题段与 EDNS 基本字段、AD=0），不查上游；快路径对 AAAA 主动回退慢路径，开启前缓存的旧 AAAA 也不会漏出。HTTPS/SVCB 应答（含缓存命中与面板测试）移除 `ipv6hint`（SVCB key 6）并清除 AD，保留 `alpn`/`ipv4hint` 等参数；缓存的原始应答不被改写，关闭开关立即恢复。
  - 面板帮助与文档明确提示：DNSSEC 严格校验客户端请勿开启；诊断工具箱保持展示上游原始应答。配置模板（Linux/OpenWrt/Windows 共用）与热重载测试同步。
- **体验体检新增「整页资源近似」（可选，`full_page=true`）**：
  - 面板体验体检新增复选框「附加：测首页与同源静态资源加载（不执行 JS，最多 8 个资源）」；在最快 IPv4 上读取首页 HTML（上限 512KB），解析同源 `<script src>`/`<link rel=stylesheet>`/`<img src>`，并发读取（每个上限 256KB、4 秒超时），返回 `html_ms`、`page_ms`、同源资源成功/失败/字节数、截断标记与 HTTP 状态；单站点兜底超时提升至 15 秒。
  - 面板结果卡片、复制报告与中英 i18n 显示整页近似行；新增提取器单测覆盖同源/跨域过滤、`data:` 与 rel 过滤。
- **真实浏览器整页测速配套脚本**：新增 `scripts/experience-browser.mjs`（Node 22+、零 npm 依赖、内置 CDP 客户端），在 DNS 指向 Home 的客户端上启动无头 Chromium/Chrome/Edge，测 DNS/TCP/TLS/TTFB/DCL/load、资源数与传输字节、最慢资源，支持 `--json`；已加入 Linux 发布包 `scripts/`。Chromium 156 实测 baidu/cloudflare 脚本运行正常（数据见 `docs/experience-check.md`）。
- **验证**：`cargo test --locked` **134 passed**（新增 AAAA 合成应答、HTTPS/SVCB 移除 ipv6hint、同源资源提取、`filter_aaaa` 模板默认/解析测试）；Linux clippy 零警告；真实二进制 UDP 实测：开启过滤后 `cloudflare.com AAAA` 空应答（已有旧缓存也过滤）、A 正常、`HTTPS` 保留 alpn+ipv4hint 且移除 ipv6hint，关闭后恢复；`full_page` 实测 baidu/cloudflare/apple 返回资源加载指标；浏览器面板实测 IPv6 开关（44×25）保存、体检整页行显示、0 JS 错误。仍未有真实 OpenWrt/Windows 硬件与真实运营商 IPv6/ISP 环境。

## 0.3.7 - 2026-12-26

- **新增「打开网页体验体检」**（「设置 → 打开网页体验体检」，手动触发，不改变默认解析/缓存/上游行为）：
  - 从运行 NSGoGoGo Home 的设备直连测量常用站点（默认 8 个，支持最多 12 个自定义域名）的完整用户感知路径：真实分流下的冷 DNS（A/AAAA，不读缓存、不写日志）、返回 IPv4 的 TCP 连接、HTTPS/TLS 首字节（TTFB，取响应头时间）、HTTP 状态码、IPv6 连通性。
  - 逐站点显示规则、分组、上游、最快 IP、每个候选 IP 的 TCP/首字节/HTTP 结果与建议徽章；汇总显示 DNS 成功数、首字节成功数、DNS P50、首字节 P50、总用时，并根据失败/IPv6 超时/DNS 慢/首字节慢给出总体结论。
  - 新增 `src/experience.rs` 与 `POST /api/experience/check`：域名校验与去重（拒绝 IP、非法字符、>12 个返回 400 `invalid_domains`）；HTTP 探针只连接解析出的公网 IP，跳过私网/回环地址；单站点 9 秒兜底超时；HTTPS 探针 `no_proxy`、不跟随重定向，避免改状态或读取整页；面板支持复制纯文本报告。
  - AAAA 存在但 IPv6 TCP 连接超时时提示「IPv6 超时」并给出检查 IPv6 DNS/关闭不需要 IPv6 的建议；立刻网络不可达只显示灰色「IPv6 不可达」，避免无 IPv6 网络被误报为异常；本版只做检测与建议，不提供强制过滤 AAAA 的开关。
- **上游健康卡片显示延迟分布**：每张上游卡片新增 `P50 · P95 · P99 · 失败率 · 样本数` 一行（复用后端已有延迟直方图与失败统计，无新增写路径）。
- **实测与文档**：`cargo test --locked` **130 passed**、Linux `clippy -D warnings` 零警告；真实测试实例上默认 8 站点体检约 0.4–0.7 s，8/8 DNS 成功、8/8 首字节成功；同机两轮国内 DoH vs 直连 UDP 小样本波动大于差异，未改默认上游；详见 [`docs/experience-check.md`](docs/experience-check.md)。仍无真实 OpenWrt 路由器/物理 Windows 验证，未测试真实浏览器完整页面加载。

## 0.3.6 - 2026-12-26

- **修复开关状态不可见（上游编辑 → 高级选项 →「向上游发送 ECS（客户端子网）」）**：
  - 根因是面板 CSS 中有两套 `.switch` 定义，后定义的 44×25 开关样式覆盖了使用 `.track` 的开关，而 `.track` 是行内元素、宽高塌成 0，只剩 `::after` 白色圆点，无法分辨开启还是关闭；同一问题也影响「更新 → 自动更新设置」里的两个开关。
  - `.track` 改为块级盒子，并把 44×25 的设置页大开关样式收窄到 `.cfg-switch-row`；工具栏、更新页、上游弹窗里的开关恢复完整轨道与滑块。
  - ECS 这一行改为整行可点击，右侧增加「已开启 / 未开启」文字状态，并补充一句说明（开启后由本上游按全局 ECS 设置附带子网，私有来源默认不发送）；中英文同步。
- **验证**：`node --check`；headless Chromium 实测三个受影响开关的轨道尺寸/位置、点击切换后的 `checked` 与文字状态、保存后回显；Linux 与 Windows 目标 clippy 及 `cargo test --locked` **126 passed**。

## 0.3.5 - 2026-12-26

- **高级 DNS 诊断工具箱**（「设置 → 高级 DNS 诊断工具箱」，按需使用，默认不改变任何解析行为）：
  - 支持 `A / AAAA / HTTPS / TXT / MX / CNAME / SVCB / NS / SOA / SRV / CAA / PTR`；PTR 可直接填 IPv4/IPv6，自动转为 `in-addr.arpa`/`ip6.arpa`。
  - 三种方式：「按当前分流（不读缓存）」走真实路由/响应选择（含 hosts、本地条件转发、hedge、fallback；不读不写缓存、不写查询日志）；「并发对比对应分组的全部上游」（Tokio `JoinSet` 并发查询各上游，最多 64 个，按配置顺序展示并标记最快）和「指定一个上游」。
  - 对比/指定模式走新增只读诊断通道 `Upstream::diagnose`：真实传输/代理/ECS/超时/响应校验，**不更新 successes/failures、EWMA、熔断器或延迟直方图**，不读不写缓存，不写查询日志。
  - 结构化 JSON API `POST /api/dns/diagnose`，应答最多返回前 64 条并在 `answers_total` 保留总数；错误码 400（`invalid_domain`/`invalid_type`/`invalid_mode`/`invalid_upstream`/`diagnose_unavailable`）；面板逐上游显示 RCODE/耗时/应答并支持复制纯文本结果。
- **缓存条目单条管理**（「设置 → DNS 缓存 / 乐观缓存 → 缓存条目管理」）：
  - 面板按域名搜索、记录类型筛选、每页 50 条并可「加载更多」（单页上限 200）；显示域名/类型/有效或乐观过期状态/DNSSEC OK/ECS/View/剩余 TTL/已存时间/命中次数/近似字节数/负缓存标记。
  - 服务端 `DnsCache::list_entries` 一次遍历完成筛选与排序（命中次数降序、域名升序），**不逐条解码 wire**；分页返回 JSON。
  - `POST /api/cache/delete` 按精确缓存键（域名+qtype+qclass+DO+ECS+View）删除单条并清对应失败短缓存；同域名其它类型/ECS 分片不受影响，下次查询重新回源。
  - `GET /api/cache` 原统计字段保持不变；仅当 `list=1` 时附带 `items/matched/limit/offset/has_more`。
- **文档**：新增 `docs/diagnostics-and-cache.md`；README 功能表与设置页说明同步（徽章 tests 126）。
- **验证**：`cargo test --locked` **126 passed**（新增缓存列表/筛选/分页/单条删除、乐观过期状态分类、`Upstream::diagnose` 不改健康计数、记录类型/PTR 转换测试）；Linux clippy `-D warnings` 零警告。真实进程 E2E：诊断 auto 不产生缓存条目、compare 并发返回 2 个国外上游且 successes/failures 不变、指定上游 HTTPS/PTR 正常、非法输入返回 400；缓存列表/搜索/过滤/单条删除/重复删除/非法 key 400 均符合预期；headless Chromium 验证中文/英文界面、缓存列表与删除、高级诊断三种模式、复制按钮、0 JS 错误；390px 手机宽度无页面横向溢出（`scrollWidth=390`）。真实 OpenWrt/Windows 真机仍非本机验证范围。

## 0.3.4 - 2026-12-26

- **按实际插件源码逐项校正代理操作指南（修正 0.3.3 的界面路径/按钮错误）**：
  - Passwall（核对 `openwrt-passwall` 26.12 源码/中文翻译）：节点在「节点列表」；主开关/代理节点/「节点 Socks 监听端口」在「基本设置 → 主要」；「代理模式」和「路由器本机代理」在「基本设置 → 模式」，选项精确为「中国列表以外（大陆白名单，推荐）」；「DNS 重定向」在「基本设置 → DNS」且默认/要求保持勾选；各页需点「保存并应用」；SSH `apply-direct` 后可选把「直连 DNS / 远程 DNS」设为 `路由器局域网IP:53`。
  - OpenClash（核对 26.x 源码/中文翻译）：切换到 `Redir-Host（兼容）模式`（Fake-IP 页面底部有「切换页面到 Redir-Host 模式」）；「流量控制 → 实验性：绕过指定区域 IP → 绕过中国大陆」；「DNS 设置 → 本地 DNS 劫持 → 禁用」；混合端口在「覆写设置 → 常规设置 → HTTP(S)&SOCKS5 混合代理端口（Mixed Port）」（不是不存在的「端口设置」页），默认 `7893`；使用「保存配置 → 应用配置」按钮；随后 SSH `nsgogogo-home-setup apply`。
  - Clash Verge Rev：精确为「设置 → Clash 设置 → 端口设置 → 混合代理端口」默认 `7897`；v2rayN：新版字段为「本地混合监听端口」默认 `10808`（旧版本地监听/SOCKS 端口）；FlClash：「设置 → 常规 → 端口 → 混合端口」`7890`；CMFA：「设置 → 覆写 → 常规 → 复合端口」设为 `7890` 并开启允许局域网连接。
  - Windows 跨设备使用补充：把网络配置设为「专用网络」，并给出管理员 PowerShell 两条 `New-NetFirewallRule` 命令放行 UDP/TCP 53 入站；明确 Home 显式代理不依赖代理软件的「系统代理」开关。
  - 同步重写面板 `#proxyGuideBody`、编辑弹窗及 `README.md`、`openwrt/README.openwrt.md`、`windows/README-Windows.txt`。
- **验证**：`cargo test --locked` **122 passed**；clippy Linux/Windows 零警告；headless Chromium 实测指南渲染与弹窗 OpenClash 预设；本机用 mock SOCKS 对 1070/7893/7890/7897/10808 预设链路复测；真实 OpenWrt 路由器与 Windows 真机仍需按操作指南验收（本机无这两类真机环境）。

## 0.3.3 - 2026-12-26

- **国内域名规则支持多来源与自定义**：
  - 「更新 → 国内网站直连规则」新增「规则来源」下拉：官方仓库、`felixonmars/dnsmasq-china-list` 的 `accelerated-domains.china.conf`（社区多个每日更新，10.76 万条）、`Loyalsoldier/v2ray-rules-dat` 的 `china-list.txt`（每日构建，10.76 万条）以及「自定义 URL」；选中后显示来源说明，自定义 URL 才显示输入框。
  - 后端 `POST /api/rules/update` 接受 `{url}`，校验 http(s) 地址后下载并校验文本（支持纯域名、dnsmasq `server=/…`、`domain:…`），下载与格式校验都通过后通过 `update_rules_url_toml` 把 `[update].rules_url` 写回 `config.toml`（保留注释与其他配置）并热重载规则，不再需要手动重启。
  - `GET /api/update` 的规则地址改为读取磁盘 `config.toml` 当前值，保存来源后无需重启即可回显；新增单测覆盖 TOML 原地改写与缺少 `[update]` 段的补写。
- **代理搭配说明重写为分步操作指南**：
  - 面板上游页「不会设置代理软件？」改为完整操作指南，分「一、OpenWrt 软路由用户」（Passwall/Passwall2 用 Home 直连模式、OpenClash 用 Home 默认 dnsmasq 转发模式）与「二、Windows 用户」（v2rayN、Clash Verge/Rev、FlClash、CMFA），包含安装、DNS 指向、端口、要关闭/保留的 DNS 劫持项、测试与失败排查。
  - 修正并核实各软件默认值：Passwall Socks `1070`（保持 DNS 重定向开启 + `apply-direct`，不要关闭）；OpenClash 混合端口 `7893`（关闭「本地 DNS 劫持」+ `apply` 默认转发）；Clash Verge `7897`；v2rayN `10808`；FlClash / CMFA 混合/复合端口 `7890`。代理下拉新增「用 OpenClash（本机 7893 端口）」预设，Clash 选项合并标注 FlClash / CMFA；弹窗内按所选预设显示对应步骤。
  - README 与 `openwrt/README.openwrt.md` 同步重写搭配步骤，修正旧文“关闭 Passwall DNS 重定向 / OpenClash 混合端口 7890”等不准确说法。
- **根治 Windows 打开软件/网页时的 cmd 闪窗**：
  - 根因：概览接口 `/api/overview` 每 3 秒刷新都会调用 `local_addresses()`，旧实现执行外部命令 `hostname -I`；Windows 下每次都会启动控制台程序 `hostname.exe`，导致打开网页/启动器期间反复闪出 cmd 窗口。
  - 改为进程内获取网卡地址：Unix 使用 `libc::getifaddrs`；Windows 等非 Unix 平台使用不发送数据包的 UDP connect 获取默认出口网卡 IP（纯标准库、不创建子进程），完全不调用 external command。
  - `update.rs` 在 Windows 上仅允许 exe 更新包，拒绝走 tar 解包路径（避免任何控制台子进程）；审计客户端路径不再有 `Command::new`。另修正 `HKCU\...\Run` + 启动文件夹 VBS 自启与托盘验证逻辑沿用 0.3.2 的加固。
- **验证**：`cargo test --locked` **122 passed**；Linux clippy 零警告；Windows 目标 `cargo check`/clippy 通过；接口与面板实测规则来源写入/热重载、规则来源回显、OpenClash 预设与指南渲染。真实 Windows 真机上的闪窗与托盘自启行为仍需在 Windows 上最终确认（本机无 Windows 运行环境）。

## 0.3.2 - 2026-12-26

- **「国内网站直连规则」卡片回到「更新」页**：位于自动更新设置/说明下方，不再放在「上游 DNS」页；上游页保留一键添加推荐上游与上游编辑。
- **页面随程序更新自动刷新（无需 Ctrl+F5）**：面板 HTML 响应头改为 `Cache-Control: no-store, no-cache, must-revalidate, max-age=0` + `Pragma: no-cache` + `Expires: 0`，并在页面注入 `nsgg-version`；前端每 5 秒及窗口重新聚焦时请求 `/api/health` 比对版本，发现服务已升级就自动带 `?v=<新版本>` 刷新页面；网页内点击更新后的重启轮询也改为带缓存破坏参数跳转。0.3.2 起后续升级全程自动，不再需要手动强刷。
- **Windows 开机自启加固**：
  - 除 `HKCU\...\Run` 注册表项外，额外写入启动文件夹备用脚本 `NSGoGoGoHome.vbs`（UTF-16LE + BOM，`WScript.Shell.Run ..., 0, False` 无窗口启动），两种机制互为保险；重复触发的 `--hidden` 启动由单实例逻辑静默退出，不再弹“已经在运行”或误唤窗口。
  - 已启用自启时，启动器启动或打开设置页会自动检查 Run 命令是否与当前程序路径/配置路径/隐藏偏好一致，不一致时自动重写并清理 `StartupApproved\Run` 禁用标记；面板「设置 → 启动与访问」新增 Windows 自检折叠区，显示注册表启动命令、备用脚本状态和最近启动器日志。
  - 托盘图标：初始注册后每 1.5 秒验证一次（最多 40 次、约 60 秒），失败则持续重试并最终回退显示主窗口；`launcher.log` 增加毫秒时间戳，便于确认开机是否启动、托盘是否注册。
- **网页内修改网页端口（两处互通）**：
  - 新增 `POST /api/system/panel-port` 与「设置 → 启动与访问 → 网页端口」输入框/保存按钮；端口校验 1–65535、不能等于 DNS 端口、绑定测试未被占用；直接读写 `config.toml` 的 `home.panel_port`，与 Windows 小窗口使用同一配置。
  - Windows：写入后服务子进程退出码 75，启动器重新读取配置、同步更新小窗口端口与 URL 并拉起新端口；网页约 3.3 秒后自动跳转到新地址并重新登录。
  - Linux/OpenWrt：保存后显示新地址及中文重启提示（重启服务后生效）。
  - 启动窗口修改端口后，`sync_port_from_config_locked` 在子进程重启时同步端口，网页与新窗口不再各说各话。
- **默认密码提示可关闭**：横幅新增「不再提示」按钮，点击后用 `localStorage` 记住，该浏览器不再显示（换浏览器/清站点数据才会重新出现）；成功修改密码仍会立即隐藏。
- **验证**：`cargo test --locked` **119 passed**（新增 VBS 命令行转义单测）；Linux 与 Windows 交叉 clippy 零警告；接口实测端口校验（0、70000、与 DNS 同端口、当前端口、被占用端口）及 Linux 保存/重启提示；headless Chromium 实测规则卡片位于更新页、上游页无规则卡、密码提示关闭持久化、版本不一致时自动跳到 `/?v=…`。Windows 真机重启自启/托盘与网页改端口自动重启仍仅完成交叉编译与源码逻辑验证，需在 Windows 上确认。

## 0.3.1 - 2026-12-26

- **面板易用性整体改版（按用户体验检视逐项优化）**：
  - **合并「配置与调试」与「设置」为单一「设置」页**（侧边栏 5 项）：移除重复的快捷入口卡片；把管理员密码、语言与外观合并进设置页；合并「运行诊断」与「系统信息」为一处；完整 `config.toml` 编辑器收进默认折叠的「高级：完整配置」。
  - **全平台重启指引**：Linux 显示可一键复制的 `sudo systemctl restart nsgogogo-home`，OpenWrt 显示 `/etc/init.d/nsgogogo-home restart`；Windows 保留网页重启按钮；「需要重启才能生效」的字段名改为中文标签（如「DNS 缓存设置」），保存后自动滚动到重启提示。
  - **新增「测试域名解析」卡片**：输入域名直接走正常 Routing/缓存/上游路径，返回 rcode、耗时、来源（缓存/上游）、命中规则/分组/上游以及应答记录，不写入查询日志；新增 `POST /api/dns/test` 与 `Resolver::resolve_panel_test`。
  - **缓存中心补齐**：新增 `GET /api/cache`（条目数、内存估算）与 `POST /api/cache/clear`（立即清空缓存与失败短缓存）；缓存卡片显示当前条目/占用，新增「清空缓存」确认操作，并可在「高级：缓存容量与 TTL 范围」修改 `max_entries` / `min_ttl_secs` / `max_ttl_secs`。
  - **查询日志改进**：新增「清空筛选」；「导出 CSV」改为**导出当前筛选结果**（后端 `/api/queries/export` 支持 search/client/type/rcode/source 参数，修复原先忽略筛选条件的 bug）；新增「加载更多」从 200 条逐次加载到最多 2000 条；展开详情时暂停自动刷新；决策追踪收进可展开的「技术细节」；筛选标签改为「响应码 / 解析来源」。
  - **上游 DNS 简化**：页面新增「一键添加推荐上游」（AliDNS/DNSPod UDP 与 DoH、Cloudflare/Google DoH），已有自动跳过；编辑弹窗把引导 IP 与 ECS 收进「高级选项」；上游卡片不再常驻显示 bootstrap/ECS 技术字段；「国内网站直连规则」卡片从更新页移到上游 DNS 页。
  - **更新页瘦身**：`manifest_url` 与「版本清单格式」收进「高级：自定义更新源」，「自动更新如何工作」改为折叠说明并改写为普通用户语言；移除规则更新卡片（移到上游页）；版本号加载前不再显示占位 `v0.1.0`。
  - **全局默认密码提醒**：默认密码警告从概览页移到页面顶部，所有页面可见；新增管理员密码「显示密码」勾选；默认语言说明指向高级配置。
  - **配置备份与恢复**：高级配置卡片新增「下载配置备份」「导入配置备份」（导入后载入编辑器并提示检查保存）。
  - **OpenWrt 接入方式卡片**：`/api/system` 返回 `openwrt_setup.mode`（direct/dnsmasq/unknown），设置页展示当前模式与可复制的 `nsgogogo-home-setup` 命令。
  - 概览页精简：LAN 卡片不再重复 ECS/命中率（统计卡已有），上游状态只突出延迟与异常状态；总览与上游页信息不再堆叠全部指标。
- **验证**：`cargo test --locked` **118 passed**；clippy 零警告；浏览器实测（headless Chromium 登录本地实例）：设置页 0 JS 错误、缓存统计/清空/乐观缓存保存与中文重启提示正常、DNS 测试返回 NOERROR/延迟/分流追踪、查询筛选与导出过滤正确（`?search=baidu` 仅导出 baidu 记录）、上游一键添加成功并热重载、规则卡片显示在页上游页。

## 0.3.0 - 2026-12-26

- **修正 0.2.9 把乐观缓存默认开启的问题，改为手动开关（对齐 AdGuard Home 默认关闭）**：
  - 新增 `[cache].optimistic` 开关，默认 **`false`**。关闭时有效 stale 窗口为 0：过期条目不再应答、不写入缓存快照，到期即回源；只有开启后才启用 `stale_secs` 保留窗口（默认 12 小时）与 `stale_reply_ttl_secs`（默认 10 秒）并后台刷新。
  - 面板「配置与调试」新增 **「DNS 缓存 / 乐观缓存」** 卡片：可手动勾选启用/关闭，并设置「过期后最长保留（小时）」(0.1–168) 与「过期应答 TTL（秒）」(1–3600)，保存写入 `config.toml`；缓存项需重启服务后生效（保存后按现有提示点击「重启服务」或由 systemd/procd 重启）。中英文文案同步。
  - `config/home.toml.example`、`openwrt/config.toml` 增加 `optimistic = false` 及中文说明。旧配置没有该字段时同样默认关闭；需要开启请在面板开关或手动写 `optimistic = true` 后重启。
- **验证**：`cargo test --locked` **118 passed**；clippy 零警告；E2E：`optimistic=false` 过期满后上游故障返回 SERVFAIL，`optimistic=true` 同条件返回 NOERROR 旧答案 TTL=7（约 1.3ms），重启后仍可从快照恢复；`node --check` 与面板 JS 语法检查通过。

## 0.2.9 - 2026-12-26

- **乐观缓存对齐 AdGuard Home**：
  - 默认 `cache.stale_secs` 从 600 秒（10 分钟）提升为 **43200 秒（12 小时）**（与 AdGuard Home `cache_optimistic_max_age` 默认值一致）；过期条目在窗口内命中时立即返回旧值，同时后台刷新（沿用 `stale_policy=immediate` 与同键 5 秒刷新去重、并发信号量）。
  - 默认 `cache.stale_reply_ttl_secs` 从 30 秒降为 **10 秒**（与 AdGuard Home 乐观缓存应答 TTL 默认值一致），避免客户端长期缓存旧记录。
  - **快照持久化升级为 NSGGOC03**：缓存快照保存条目原始 TTL 与已过去秒数，加载时恢复真实年龄；重启后仍在乐观窗口内的过期条目可立即秒回旧值并后台刷新（旧 NSGGOC02 快照兼容加载）。Moka 过期时间会扣除恢复条目的年龄，避免过期条目长期占容量。
  - 配置模板 `config/home.toml.example`、`openwrt/config.toml` 同步默认值及中文注释；新安装/未显式配置时自动采用新默认。**旧版安装的 config.toml 通常显式写有 `stale_secs = 600`，升级不会覆盖用户配置；要启用 12 小时窗口请把它改为 `43200`（或删除该行使用默认值）。**
- **验证**：`cargo test --locked` **118 passed**（新增 `optimistic_stale_served_and_persisted_across_restart`、`persist_load_accepts_nsggoc02_snapshot`）；clippy 零警告；E2E 与性能对照见 `docs/feature-evaluation-optimistic-cache.md`。

## 0.2.8 - 2026-12-26

- **修复 Windows 开机自启与隐藏到托盘不生效**：
  - 开机自启改为直接调用 Windows 注册表 API（`RegSetKeyValueW` 写 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`，`RegGetValueW` 校验），不再依赖 `reg.exe` 命令行转义；写入后自动清除 `Explorer\StartupApproved\Run` 中可能残留的禁用标记。
  - 登录自启命令行附加 `--hidden` 标志（`"<exe>" --config "<config>" --hidden`），启动器无需读取 `launcher.json` 也能隐藏；切换「启动时隐藏到托盘」时会同步更新已开启的 Run 键命令行。
  - 登录自启可能在任务栏就绪前运行：隐藏启动时后台每 1.5 秒重试注册托盘图标（最多 8 次），全部失败才显示主窗口，避免「无窗口且无托盘」找不到程序；`launcher.log` 记录启动参数、自启写入/刷新和托盘重试过程。
  - 开机自启设置会校验程序文件存在与注册表写入结果，失败时明确提示。
- **上游代理傻瓜式引导**：
  - 上游 DNS 页面新增可展开的「不会设置代理软件？点这里看步骤」说明，分别给出 OpenWrt Passwall、Clash / Mihomo / OpenClash、v2rayN 的逐条设置步骤（端口、关闭 DNS 劫持/重定向、测试连接）以及失败排查。
  - 在「添加/编辑上游」弹窗选择代理方式后，会即时显示该方式对应的 Passwall / Clash / v2rayN / 自定义代理设置步骤，选「不用代理」则提示直接测试即可。
- **验证**：`cargo test --locked` **116 passed**；Linux clippy 零警告；Windows 目标 `cargo check --target x86_64-pc-windows-gnu` 通过（注册表 API 与 `--hidden` 逻辑编译验证；真机登录自启/托盘需在 Windows 上最终确认）。

## 0.2.7 - 2026-12-26

- **「更新」页新增国内域名规则手动更新**：页面显示「规则：国内 N 条后缀」、当前规则来源（内置 / 已手动更新 / 配置文件指定）和上次更新时间；点击「手动更新规则」后，后端从 `[update].rules_url`（默认 `https://raw.githubusercontent.com/izyw/NSGoGoGo-Home/main/rules/domestic-domains.txt`）下载最新规则。
  - 下载限制 8 MB / 45 秒超时；校验 UTF-8 与规则格式，有效后缀必须为 1000–1,000,000 条（避免把 HTML 错误页写入）；原子写入 `data_dir/domestic-domains.txt`（若配置了 `[router].domestic_files` 则写入第一个文件），随后立即触发热重载，无需重启。
  - 新 API：`GET /api/update` 增加 `rules` 信息（count/source/url/path/updated_ms）；`POST /api/rules/update` 执行手动更新（会话与 CSRF 头保护）。
  - 配置 `[update]` 新增 `rules_url`（默认官方 raw 地址，可改自建镜像）；中英文界面文案与错误提示齐全。
- **全平台品牌图标更换为三色层叠圆**：去掉原来的三个 “go” 文字和右侧盾牌图形；新图标为深蓝渐变圆角方块 + 红 `#ff5f57`、蓝 `#4f8cff`、绿 `#34d399` 三个带深色描边的层叠圆形。同步替换：`assets/logo.svg`、登录页与侧边栏内嵌 SVG、`/favicon.ico`（直接返回新 ICO）、Windows exe/窗口/托盘多尺寸 `.ico`。
- **「代理」设置改为易用下拉（0.2.6 的改进一并纳入）**：DoH 上游的代理改为「代理方式」下拉：不用代理（直连）/ 用 Passwall（自动填 `socks5h://127.0.0.1:1070`）/ Clash or Mihomo（7890）/ Clash Verge（7897）/ v2rayN（10808）/ 自定义代理地址；只有选「自定义」才显示输入框，帮助文字改为「没装代理就选不用代理」。
- **验证**：`cargo test --locked` **115 passed**；`clippy --locked --all-targets -- -D warnings` 零警告；真实进程 E2E：登录后 `GET /api/update` 返回 `rules.count=107721, source=embedded`，`POST /api/rules/update` 返回 200 并下载 1.3 MB 规则写入 `data/domestic-domains.txt`（0600 权限），随后 `GET /api/update` 显示 `source=manual`、`updated_ms` 非 0；`/logo.svg`（1052 字节）与 `/favicon.ico`（62466 字节，新 ICO）正常返回；规则文件过短/HTML 错误页校验失败路径有单测覆盖。

## 0.2.6 - 2026-12-26

- **面板「代理」操作简化**：把原来需要手写 `socks5h://...` 的输入框改为下拉选择「代理方式」：不用代理（直连）、用 Passwall（本机 1070）、用 Clash / Mihomo（本机 7890）、用 Clash Verge（本机 7897）、用 v2rayN（本机 10808）、自定义代理地址；选中预设后自动填入对应地址并隐藏输入框，只有选「自定义」才显示地址输入。帮助文字改为「没装代理就选不用代理」等直白提示。
- README 增加「怎么选」简表；功能逻辑与服务端校验不变（仍仅 DoH 支持独立代理，代理失败不回退直连）。

## 0.2.5 - 2026-12-26

- **上游新增明文 UDP / TCP DNS**：`protocol` 支持 `udp`、`tcp`，国内上游可填写运营商或公共 DNS（如 `223.5.5.5:53`、`223.5.5.5` 默认 53），省去 TLS 握手，适合国内域名直连最快路径。
  - UDP 上游单次超时内收发；收到 TC 截断响应时自动改用 TCP 重试；TCP 使用 2 字节长度前缀。
  - 配置校验：`host` 必须是 `IP:port`（或 IP 自动补 53），拒绝未指定/组播地址；明文上游不需要 bootstrap。
  - Web 面板上游弹窗新增 UDP / TCP 项和预设（AliDNS/DNSPod UDP），选择明文协议时自动隐藏 bootstrap 与代理输入；「测试连接」/保存/热重载均支持。
- **每个上游独立代理（DoH）**：`UpstreamConfig` / `HomeUpstream` 新增可选 `proxy`（面板字段「代理（可选）」），支持 `socks5h://`、`socks5://`、`http://`、`https://`（必须写端口）。配置后该上游只走指定代理，关闭自动系统代理，不会回退直连；代理目前仅支持 DoH，其它协议填写会返回 `invalid_proxy`。面板卡片显示代理标识。
- **本地域名条件转发 `[local_forward]`**：新增配置段（默认关闭）：`enabled`、`address`（默认 `127.0.0.1:53`）、`timeout_ms`（默认 1500）、`zones`（默认 `.lan`、`home.arpa`、`local`、私网 IPv4/ULA 反向 PTR）。命中后缀的查询直接转发给本机 dnsmasq，不写入缓存，公网域名路径不变；快路径只增加一次无分配的 `Name::zone_of` 判断；UDP 截断同样自动回退 TCP。
- **OpenWrt 方法二（Home 直接监听 LAN:53，配合 Passwall / Clash Meta）**：`openwrt/nsgogogo-home-setup` 新增 `apply-direct` / `revert-direct`（`apply` 在已启用直连模式时自动沿用，`revert` 自动恢复）。脚本会：
  - 将 `[home] listen` 改为路由器局域网 IP、`dns_port = 53`，并写入 `[local_forward]` 指向 `127.0.0.1:53`；
  - 让 dnsmasq 只监听 `127.0.0.1:53`（保留 DHCP）、上游设为 `<LAN_IP>#53`，并加 `local=/lan/` 等防止本地域名回环；
  - 安装两条 `priority -2` 的 nftables 规则（LAN `dport 53` redirect to :53；本机 `oif lo dport 53` redirect to :53），抢在 Passwall 的 DNS 重定向/本机输出劫持之前，并写入 fw4 include 保证防火墙重载后仍生效；
  - README 增补方法二架构、脚本用法与 Passwall 配合要点（关闭 DNS 重定向、开启本机代理、TCP/UDP 走代理等）。
  - 注：脚本语法、生成的 nft 规则（`nft -c -f`）、配置 TOML（`--check`）与 `local_forward` 转发逻辑已在本机验证；真实 OpenWrt + Passwall 路由器上的实机联调仍需在路由器上确认。
- **所有平台网页面板默认端口统一为 3000**：Linux、OpenWrt、Windows 默认均为 `:3000`（Windows 启动器保留占用时从 3000 向后顺延的机制）；同步更新 `config/home.toml.example`、`openwrt/config.toml`、Rust 默认值、`scripts/install.sh`、在线安装/OpenWrt 安装脚本与文档。Linux 安装脚本与 OpenWrt `nsgogogo-home-setup` 在升级时会把仍为旧默认值 `8080` 的现有配置自动迁移为 `3000`（如仍需 8080 可手动改回并重启）。
- **验证**：`cargo test --locked` **114 passed**（新增 UDP/TCP 上游查询与 TC 回退、DoH 代理拒绝非 DoH/接受合法代理、本地转发后缀匹配与 UDP/TCP 回退、UDP/TCP 规范化与代理校验等单测）；`cargo clippy --locked --all-targets -- -D warnings` 通过（修复 `local_forward` 的 `unwrap_or_default` 警告）；真实进程 + mock 端到端：国内 `www.baidu.com` 经 UDP 上游、国外 `example.net` 经 TCP 上游、`nas.lan` 两次均走本地转发且不缓存、`host.evil-lan` 不误匹配、DoH 经 `socks5h://127.0.0.1:11080` 代理返回真实应答（SOCKS 日志 `CONNECT dns.alidns.com:443`）、代理不可达时返回 SERVFAIL 且无直连回退；面板 API 实测 UDP/TCP 测试连接、保存新上游、代理错误码 `invalid_proxy`、DoH 代理测试连接成功；旧配置 `panel_port = 8080` 迁移与默认 `3000` 生成已测试。

## 0.2.4 - 2026-12-26

- **并发上游响应语义选择（借鉴 OxiDNS forward 思路）**：在 `[performance]` 新增 `upstream_selection`（`fastest` / `balanced` / `prefer_positive` / `consensus`，默认 `balanced`）、`upstream_selection_wait_ms`（默认 200ms，范围 0–3000）与 `upstream_consensus_votes`（默认 2，范围 1–4）。
  - `fastest`：保留原行为，第一个有效响应获胜。
  - `balanced`：正向应答立即返回；NXDOMAIN/NODATA/CNAME 不完整等负向候选最多等待窗口，若同时有正向应答则采用正向。
  - `prefer_positive`：更耐心等待正向应答，窗口结束才回负向候选。
  - `consensus`：正向立即返回；负向应答需同一类别（NXDOMAIN/NODATA/不完整/其它）达到票数门槛，否则窗口结束回退已收到的最早负向候选，避免单个异常上游误报 NXDOMAIN。
  - 响应分类会区分正向、NXDOMAIN、NODATA、仅 CNAME 的不完整应答和其它 RCODE；选择同时作用于分组内并发与跨组 hedge/fallback，并在隧道回退路径中保留决策信息。
- **查询日志决策追踪**：`QueryEntry` 新增可选 `trace` 字段，记录 `rule`（domestic_suffix / override_* / default_* / fallback_domestic / hosts / cache 等）、`group`、`upstream`、`selection`（如 `balanced:positive`、`balanced:negative_wait`、`consensus:negative_quorum`、`hedge:secondary:*`）、`hedge`、`fallback`、`cache_ms`、`upstream_ms`、`total_ms`。
  - 面板查询日志展开详情新增“决策追踪”区块，中英文 i18n 同步；CSV 导出追加 `rule,group,upstream,selection,hedge,fallback,cache_ms,upstream_ms,total_ms` 9 列。
  - 快路径缓存命中记录 `trace.rule=cache / selection=cache_hit`；单飞等待命中记录 `singleflight_cache`；过期缓存/服务失败回退/隧道回退等也标注对应选择结果。
- **测试与验证**：`cargo test --locked` **109 passed**（新增响应分类、配置默认值、路由规则追踪、查询日志 trace、以及 balanced/prefer_positive/consensus/fastest 的 mock 竞速单测）；clippy `-D warnings` 零警告。真实进程 E2E：`example.com` 记录 `rule=default_foreign / group=foreign / upstream=google / selection=primary:balanced:positive / upstream_ms≈4.9`；`www.baidu.com` 记录 `rule=domestic_suffix / group=domestic / upstream=alidns / selection=balanced:positive`；命中缓存记录 `rule=cache / selection=cache_hit`。

## 0.2.3 - 2026-12-25

- **修复 Windows 网页端口每次启动自动 +1**：面板监听改用地址复用（`SO_REUSEADDR`），端口探测先检测活跃监听者并允许复用 TIME_WAIT 端口；点击“应用”时先停止旧服务再探测，输入当前端口不再被自己的监听误判占用而顺延；Wine 实测重复应用 3000 与重启进程后 `panel_port` 始终为 3000。
- **修复最小化/隐藏后窗口闪动**：最小化或隐藏到托盘期间停止 TCP 状态探测、状态更新不触发重绘、`WM_PAINT` 在最小化时直接返回、恢复/最大化时仅整体刷新一次；TCP 探测连续失败两次才切换状态，避免偶发超时让状态胶囊来回跳变。
- **Windows 启动器界面修复**：自绘按钮先用卡片底色铺满整块矩形并处理 `WM_CTLCOLORBTN`，消除圆角外的系统灰色方块；“应用”改为浅蓝描边按钮；“重启服务”改成中性浅灰按钮并增加右边距，不再贴住卡片边缘；端口说明移至独立一行；窗口调整为 580×448 逻辑像素。
- **修复上游编辑/测试连接失败**：对 `doh.pub`、阿里/DNSPod/360、Cloudflare/Google/Quad9/AdGuard 等内置预设域名使用推荐引导 IP；新增/编辑/测试时会按“用户填写 → 预设 → 系统解析”逐个实测真实 DNS 查询，自动改用可用引导 IP（如 `doh.pub` 的 `119.29.29.29:443` 自动修正为 `1.12.12.12:443`），测试成功时自动回填弹窗中的引导 IP；保存时也会自动修正并记录日志；失败信息保留底层原因。
- **国外上游可用性**：reqwest 启用 `system-proxy`，所有 DoH 上游自动使用 Windows 系统代理（Clash / v2rayN 等开启“系统代理”即可）；Wine 实测设置系统代理后 Cloudflare/Google/Quad9/AdGuard DoH 测试全部通过，代理日志出现 `CONNECT cloudflare-dns.com:443` 等请求；国外快捷预设改为 Cloudflare/Google/Quad9/AdGuard 四个 DoH，并提示 DoT/DoQ 不走系统代理。
- **验证**：`cargo test --locked` **102 passed**；Linux/Windows clippy 通过；Wine 实测启动窗口截图无方块/重叠、重复应用同一端口不递增、重启保持固定端口、预设引导 IP 自动修正与保存、国外 DoH 经系统代理测试成功。

## 0.2.2 - 2026-12-25

自 0.2.1 首个发布快照以来的累积更新汇总发布（Linux / Windows / OpenWrt 同步重建）：

- **Windows 启动器全面重做**：580×438 逻辑像素现代卡片式界面（深色品牌顶栏、状态胶囊、两张圆角卡片、蓝色主按钮与浅色次按钮），内嵌 Common Controls v6 + PerMonitorV2 应用清单与图标；离屏双缓冲绘制、`WS_CLIPCHILDREN`、`WM_ERASEBKGND` 不刷背景、状态仅在变化时重绘，修复窗口/状态闪烁。
- **Windows 启动与托盘体验**：托盘图标（左键恢复、右键菜单“显示主窗口/打开网页面板/退出”）、点击窗口 X 隐藏到托盘并保持 DNS 服务运行、再次运行 exe 唤起已有窗口；新增“启动时隐藏到托盘（后台运行，不显示窗口）”选项（保存于 `launcher.json`，开机自启同样生效，托盘注册失败自动回退显示窗口）。
- **全平台版本更新修复**：默认清单地址回退官方 GitHub Release `latest.json`（配置留空也可检查/更新）；按平台选择清单项并重新生成含 `linux-*`、`windows-x86_64`、`openwrt-*`（兼容旧键）的真实下载地址统一清单；Windows 支持网页检查更新、SHA-256/PE 校验、暂存新 exe、服务退出后由启动器拉起更新助手替换 exe（保留 `.previous`）并自动重启；Linux/OpenWrt 保持原替换二进制并重启流程。
- **网页面板修复**：查询日志“自动刷新”开关不再被设置页 `.switch` 样式压成 44px 导致文字遮挡/挤压，工具栏操作按钮不收缩、窄屏自动换行；概览页 DNS 地址卡片优先显示本机 `127.0.0.1`（本机），其次显示局域网地址（其他设备），DNS 仅监听回环时不显示不可达的局域网地址；`/api/overview` 返回 `dns.client_addresses`。
- **构建与发布**：新增 `scripts/update-manifest.py` 汇总各平台产物生成统一 `latest.json`；`build-release.sh`、`build-windows.sh`、`openwrt/build-openwrt.sh` 默认 GitHub Release URL；Windows 额外发布单文件 exe + `.sha256` 供自动更新直接下载；安装/升级文档同步。
- **验证**：`cargo test --locked` 101 passed；Linux 与 Windows 目标 `clippy -D warnings` 通过；Wine 10 实测现代启动器界面、隐藏启动/二次唤起、界面改端口 13000→13001、关闭隐藏与托盘恢复、`WM_CLOSE` 行为；本地 0.2.2 清单在旧版触发 check→apply→退出 75→helper 替换→重启 API 200 的完整 Windows 更新链路；三架构二进制与全部发布包校验通过。

## Windows 启动器体验与版本更新修复 - 2026-12-25

- **Windows 启动器界面重做**：580×438 逻辑像素现代卡片式界面（深色品牌顶栏、状态胶囊、两张圆角卡片、自绘蓝色主按钮与次级按钮），内嵌 Common Controls v6 + PerMonitorV2 应用清单；双缓冲离屏绘制、`WS_CLIPCHILDREN`、`WM_ERASEBKGND` 返回 1、状态文本仅在变化时重绘，修复窗口/状态闪烁。
- **新增“启动时隐藏到托盘（后台运行，不显示窗口）”选项**：持久化到 `launcher.json`；隐藏启动仍注册托盘与定时器，需要时点击托盘图标或再次运行 exe 唤起窗口；托盘注册失败时自动回退显示窗口。
- **查询日志排版修复**：修复“自动刷新”开关被后定义的全局 `.switch` 样式压成 44px 导致文字被遮挡/挤压的问题；筛选区操作按钮固定不收缩、窄屏自动换行。
- **版本更新修复**：默认清单地址回退官方 GitHub Release `latest.json`（配置留空也可用）；按平台选择清单项（`linux-*` / `windows-x86_64` / `openwrt-*`）；重新生成含真实 GitHub 资产 URL 的统一清单。Windows 网页更新支持检查、下载校验并暂存 exe；服务以退出码 75 退出后，启动器拉起新 exe 作为更新助手，等待旧启动器退出后替换安装目录 exe（保留 `.previous`）并重新拉起；更新页不再隐藏按钮或显示“不支持”。
- **实测（Wine 10 amd64 + Xvfb）**：现代启动器界面中文字体渲染正常；勾选隐藏后重启无可见窗口但 API 200、托盘存在；二次启动唤起窗口；界面修改端口 13000→13001 重启生效；`WM_CLOSE` 隐藏、托盘回调恢复；本地 0.2.2 清单完成 check→apply→退出 75→helper→替换→重启，日志与 `.previous` 均验证通过。

## 概览页 DNS 地址优先级 - 2026-12-25

- 概览页 DNS 地址卡片优先显示本机地址（默认 `127.0.0.1`，标注“本机 / This device”），其次显示供手机、电视等其他设备使用的局域网地址（标注“其他设备 / Other devices”）；当 DNS 仅监听回环时不再显示不可达的局域网地址；OpenWrt 仍只显示经 dnsmasq 对外服务的路由器局域网地址。`/api/overview` 的 `dns.client_addresses` 同步返回 `local` / `lan` 分组。

## Windows 托盘与关闭修复 - 2026-12-25

- Windows 启动窗口新增系统托盘图标与菜单（显示主窗口 / 打开网页面板 / 退出），内置应用图标（窗口、任务栏、托盘与 exe 共用，资源加载失败时从内嵌 ICO 直接创建并 `WM_SETICON` 兜底）；点击右上角 X 改为隐藏到托盘并保持 DNS 服务运行；再次启动 exe 唤起已有窗口；资源管理器重启后自动重建托盘图标。

## 一键在线安装 - 2026-12-25

- 新增 `scripts/install-online.sh`（Linux）与 `openwrt/install-online.sh`（OpenWrt）：自动识别架构、从 GitHub Release 下载最新发布包、校验 SHA-256 并调用安装流程；Linux 透传安装参数，OpenWrt 优先 opkg/ipk、无匹配 ipk 时回退通用 tar.gz，保留已有配置与数据。

## 许可证变更 - 2026-12-25

- 项目原创代码、文档与基准数据切换为 **MIT + NO CLAUDE License (MITNC-1.0)**，见 `LICENSE`；`NC = No Claude`（不是“非商业限制”），商业使用仍允许，但排除 Anthropic, PBC 及其关联方与 Claude / Claude Code 等（第 2 节）。`Cargo.toml` 改为 `license-file = "LICENSE"`，OpenWrt 包元数据同步更新。
- 第三方 `vendor/` 组件保留各自 MIT/Apache-2.0 许可；在此前发布的 0.2.1 快照仍按发布时的 MIT 许可。

## 0.2.1 - 2026-12-25

新增 **Windows x64 版**（桌面小型启动窗口 + 全网页配置），并把“配置与调试”做成所有版本共用的统一网页面板（OpenWrt 重打包后同样生效）。

- **Windows 版（`src/windows_app.rs`、`src/autostart.rs`）**：单 exe 两形态——默认打开 580×438 现代卡片式 Win32 小型启动窗口；随后以 `--server --managed --config …` 拉起无窗口后台子进程（`CREATE_NO_WINDOW`、stdout/stderr 追加 `logs\server.log`、stdin 管道控制生命周期）。小窗口提供：服务状态、`http://127.0.0.1:<port>` 只读地址+“打开网页”、网页端口输入+“应用”、开机自启勾选、启动时隐藏到托盘、重启服务；点击 X 隐藏到托盘，退出通过托盘菜单并优雅停止子进程保存缓存。所有 DNS/上游/缓存/ECS/日志/调试/完整配置均在网页完成。
- **默认 127.0.0.1:3000 + 占用自动顺延**：首次启动在 `%LOCALAPPDATA%\NSGoGoGo Home\` 生成 `config.toml`（`panel_listen="127.0.0.1"`、`panel_port=3000`、Windows 路径 `data_dir`/`persist_path`）；启动与应用端口时从目标端口起探测可用 TCP 端口（跳过 DNS 端口），把实际端口写回 `[home].panel_port`（`update_home_panel_toml` 保留注释/其他配置）；网页完整配置编辑器拒绝改 `panel_listen/panel_port`（`panel_managed_by_window`），统一由小窗口管理。开机自启写入当前用户 `HKCU\…\Run`（`reg.exe`，无管理员权限；登录 Windows 后自动启动小窗口）。
- **Windows 数据面**：`home_dns.rs` 新增可移植阻塞 UDP worker 线程（`recv_from` + `fast_udp_reply_into` 命中直回 / 慢路径 Tokio `handle_udp_to_bytes` 同 socket 回包），Windows 默认启用；Linux 设 `NSGG_PORTABLE_UDP=1` 可强制同路径回归；Linux/OpenWrt 默认仍为共享 socket + `recvmmsg/sendmmsg`。TCP 沿用每连接阻塞线程+wire 快路径。日志通过 `logbuf::LogWriter` 同时写 stdout（Windows 重定向到 `server.log`）与 384 KiB/1500 行内存环，全平台共用。
- **全平台统一“配置与调试”页（`assets/home.html` + `home_panel.rs`）**：左侧导航新增页面，含统一配置中心横幅（平台徽章/管理地址/Windows 重启服务）、4 个快捷入口（上游/查询日志/更新/账号与外观）、启动与访问（平台、DNS 监听、运行方式、开机自启状态/开关）、运行诊断（版本/架构/运行时长/上游/规则/日志/更新/配置路径，一键复制）、实时日志（刷新/复制）、完整 `config.toml` 编辑器（200 KiB 限制、TOML+业务校验、错误行号、改 dirty 确认、原子写 0600、保存后热重载、`restart_required_fields` 黄色提示）。中英双语、浅色/深色/跟随系统、响应式。
- **新 API**：`GET/POST /api/config`、`GET /api/logs?lines=N`、`GET/POST /api/system/autostart`、`POST /api/system/restart`（仅 Windows，子进程退出码 75 由启动器重新拉起）；`/api/system` 增 `platform/autostart/panel_managed_by_launcher/config_path`；`/api/update` 增 `platform`。Windows 与 Linux/OpenWrt 均可通过网页“更新”页检查并一键更新（Windows 由启动器下载暂存 exe、退出后替换并重启）。保持原有会话、CSRF `X-Requested-With`、CSP 与 API 认证。
- **跨平台补丁**：沿用 0.2.0 跨平台 `write_atomic/replace_file`；`windows-sys 0.61` 仅 `cfg(windows)` 依赖；Release 为 Windows GUI 子系统；`cargo test --locked` **101 passed**，Linux 与 Windows 目标 `clippy -D warnings` 均通过。
- **Windows 打包**：新增 `scripts/build-windows.sh`（x86_64-pc-windows-gnu release 构建、`dist/NSGoGoGo-Home-<ver>-windows-x86_64.zip` + `.sha256` + JSON 记录），zip 含 exe、`install-windows.cmd`/`install-windows.ps1`（复制到 `%LOCALAPPDATA%\Programs\NSGoGoGo Home`、建开始菜单快捷方式、启动小窗口，无需管理员）、`README-Windows.txt`、`LICENSE.txt`；文档 `docs/windows.md`、`docs/unified-config-panel.md`。
- **验证**：Linux API/浏览器/单测/回归；Windows 发布构建在 **Wine 10(amd64)+qemu-x86_64+Xvfb** 实测：首次启动 3000 被占 → 自动 3001；窗口 580×438；`portable_udp=true`；UDP/TCP 53 与网页 API 正常；配置热保存/拒绝改网页端口/非法 TOML；小窗口实际输入 3002 重启生效，再输入被占用的 3000 自动顺延 3001；小窗口与 API 开关开机自启成功；网页 `/api/system/restart` 退出码 75 重启并加载缓存快照。Wine 缺中文字体仅影响截图显示；物理 Windows 真机字体/DPI/防火墙/关机快照未验证（见 `docs/windows.md`）。

## 0.2.0 - 2026-12-24

缓存改为 **wire-only 存储 + 惰性日志摘要**（借鉴 Cloudflare 1.1.1.1 2026-08 的 DNS 缓存内存优化），单条缓存内存约降 70%，插入吞吐翻倍、命中延迟继续下降；DNS 协议与性能无回退。

- **wire-only 缓存（`src/cache.rs`）**：`CachedEntry` 删除常驻解析 `Message` 与预构建 `LogSummary`，只保存 canonical wire（`StoredWire::Template`，异常布局回退 `Raw`）。慢路径/过期/peek/持久化/权重按需 `Message::from_vec` 解码；无 EDNS 模板改为 `OnceLock` 首次遇到无 EDNS 客户端时派生并复用；持久化仍写 wire 字节、格式兼容旧快照。
- **紧凑 `WireTemplate`（`src/fastpath.rs`）**：TTL 偏移 `Box<[(usize,u32)]>` → `Box<[(u16,u32)]>`（每偏移 16→8B），`question_end: u16`，拒绝 >65535 字节报文；`from_wire_boxed` 复用已分配缓冲区避免插入时 clone；新增 `bytes()/decode_message()/without_edns()`。
- **日志摘要惰性化（`src/querylog.rs`）**：删除 `LogSummary`/`summarize_response`；命中快路径只向日志队列传 `Arc<WireTemplate>`，后台线程真正记录命中时才解码 wire、扣减 TTL、格式化；不开日志时零摘要内存。`FastCacheHit` 不再携带摘要。
- **分配测量工具（仅测试特性）**：新增 `alloc-probe` Cargo 特性与 `src/alloc_probe.rs` 计数分配器、`src/cache_bench.rs` 合成流量基准（56% A / 25% AAAA / 19% TXT、1–4 记录、50% EDNS）；默认构建零开销。
- **微基准（12,000 条，同机 release 测试构建，单线程）**：每条内存 **2,482.0→732.6B（-70.5%）**；EDNS 条目全部派生无 EDNS 模板后 **832.8B（-66.4%）**；插入分配次数 **63.29→21.64/条（-65.8%）**；插入吞吐 **144,856→321,464 条/秒（+121.9%）**；缓存命中延迟 **739.1→605.2ns（-18.1%）**。
- **实际 DNS 命中性能（4 vCPU ARM64，19 域名，3 轮均值，Home 默认日志+统计+ECS，全部 0 丢包）**：UDP q100 **251,034 QPS / 0.167ms**、q1000 **272,199 / 1.385ms**（Unbound4 4MiB：193,619/0.293、259,360/2.132 → QPS +29.7%/+5.0%，延迟 -43.0%/-35.0%）；TCP q20 **105,804 / 0.085ms**、q200 **201,255 / 0.331ms**、q1000 **241,619 / 0.977ms**（Unbound4：80,872/0.178、163,076/0.821、222,398/3.406 → QPS +30.8%/+23.4%/+8.6%，延迟 -52.2%/-59.7%/-71.3%）。
- **验证**：`cargo test --locked` **92 passed**；默认与 `alloc-probe` 特性下 clippy 均无警告。真实服务差分：A/AAAA/CNAME/MX、负应答、EDNS DO、混合大小写、跨 EDNS 有无模板（AR/OPT 正确）、ECS/ACL、TCP pipelined/慢路径、协议边界、SIGTERM 快照（133B）与重启命中、面板日志与 TTL 全部通过。报告 `docs/performance-cache-wire-0.2.0.md`；数据 `docs/benchmarks/home-cache-wire-*.json`。

## 0.1.9 - 2026-12-24

TCP 数据面改用阻塞连接线程 + wire 快路径，低并发与饱和吞吐/延迟全面反超 Unbound 4 线程。

- **TCP 阻塞数据面（`src/home_dns.rs`）**：Tokio `TcpListener` 只负责 accept；每连接转换为阻塞 `std::net::TcpStream` 并设置 `TCP_NODELAY`、4 MiB 收发缓冲、读超时 5s/写超时 10s 后启动独立线程（`MAX_TCP_CONNECTIONS=256`、512 KiB 栈、非法源/超限拒绝、accept 错误 10ms 退避）；连接线程用 16 KiB `BufReader` 读取 2 字节长度+报文，复用 query/reply/frame 缓冲区；命中直接写 2 字节长度+wire 响应（单次 write），保持 pipelined 顺序。
- **TCP 缓存命中 wire 快路径**：`Resolver::fast_tcp_reply[_into]` 复用 UDP `try_fast_reply_into`（视图/hosts/隧道/EDNS padding/ECS/预取/ACL/限速/日志/指标一致）；`fastpath::build_fast_reply_into_limit` 支持 TCP 65535 上限（UDP 保持 512/EDNS 限制）；命中零堆分配（除既有 CacheKey/Arc）。
- **慢路径完整保留**：vendor hickory 新增 `Server::capture_handle() -> RequestCapture<T>` 与 `RequestCapture::handle_tcp_to_bytes`（调用原 `ServerContext::handle_request` + 带 protocol 的 `CaptureResponseHandler`，TCP 编码）、`RequestHandler::fast_tcp_response[_into]` 及 `handle_tcp` hook；Home 连接线程慢查询投递 Tokio 处理并按顺序写回，畸形容错/FORMERR/REFUSED/ACL/日志/Resolver/EDNS 语义不变。
- **实测（4 vCPU ARM64 空闲环境，19 域名缓存命中，1.1.1.1，`dnsperf -m tcp -c20 -T2 -l6`，3 轮均值）**：Home 默认 **q20 93,617 QPS / 0.100ms、q200 197,338 QPS / 0.367ms、q1000 237,942 QPS / 1.073ms**（全部 0 丢包）；Unbound 4 线程 73,997/0.197ms、156,178/0.890ms、214,635/3.689ms → Home QPS **+26.5%/+26.4%/+10.9%**，延迟 **-49.2%/-58.8%/-70.9%**。较 0.1.8 旧 TCP（36,781/0.393、104,503/1.674、183,165/4.964）q20/q200/q1000 QPS +154.5%/+88.8%/+29.9%。UDP 同机构建复测 q1000 281,723 QPS / 1.392ms / 0 lost（无回退）。
- **验证**：`cargo test --locked` **87 passed**；clippy 无警告。TCP 冷/热、AAAA、CNAME、MX 慢路径、负响应、EDNS DO、混合大小写、ANY REFUSED、截断 FORMERR、12 条 pipelined 顺序、OpenWrt trust ECS + ACL 10.0.0.88/32 全部通过；面板查询日志记录 TCP client_ip/source cache；SIGTERM exit 0 + cache.bin 133B。报告 `docs/performance-tcp-blocking-fastpath.md`；数据 `docs/benchmarks/home-tcp-blocking-*.json`。

## 0.1.8 - 2026-12-24

UDP 数据面从 Tokio 异步 socket 改为共享阻塞 socket + OS 线程 + recvmmsg/sendmmsg，追平并全面反超 Unbound 4 线程（含饱和延迟）。

- **数据面重构**：Home 仅绑定一个阻塞式 UDP socket（4 MiB 收/发缓冲），`home.udp_workers`（默认自动 1–4，可配 1–8）个独立 OS 线程共享同一 socket 阻塞收包；内核按到达实时唤醒等待线程，消除 SO_REUSEPORT 固定四元组哈希导致的 worker 冷热不均与 Tokio 异步调度/唤醒延迟。
- **批量收发**：每线程 `recvmmsg(MSG_WAITFORONE)` 最多批收 16 包 → 同步快路径 `fast_udp_response_into` 写入线程复用输出缓冲（命中零分配）→ `sendmmsg` 批量回包；系统调用次数大幅下降。
- **慢路径零语义变化**：快路径返回 None（缓存未命中/AAAA 以外类型/Views/hosts/隧道/EDNS padding/混合 ECS/异常报文/拒绝等）时，原始报文交回 Tokio 运行时，经 hickory 原有 `ServerContext::handle_request` 完整解码/ACL/日志/解析/错误响应流水线，新增 `CaptureResponseHandler` 捕获 `MessageResponse::encode(Protocol::Udp)` 字节后从同一个 socket 发回。TCP 仍走原 hickory listener。
- **实测（4 vCPU ARM64 回环、19 域名 TTL≥120s 预热命中、1.1.1.1 上游、`dnsperf -m udp -c50 -T2`）**：
  - **q100：Home 默认（查询日志+统计+ECS）平均 249,578 QPS / avg 0.167 ms**（3 轮范围 245,192–254,187 QPS、0.164–0.171 ms，0 丢包）；Unbound4 默认 193,866 QPS / 0.288 ms；Unbound4 4 MiB rcvbuf 200,093 QPS / 0.278 ms。Home 较 Unbound4 默认 +28.8% QPS、延迟 -42%。
  - **q1000：Home 默认平均 280,032 QPS / avg 1.217 ms**（278,290–282,570 QPS、1.117–1.272 ms，0 lost，`UdpRcvbufErrors=0`）；Unbound4 4 MiB rcvbuf（0 丢包）平均 257,298 QPS / avg 2.158 ms → Home **+8.8% QPS、延迟 -43.6%**。
  - **Unbound 默认配置的“低延迟”来源确认**：q1000 下 Unbound 平均 214,296 QPS / 0.562 ms，但 3 轮分别丢 1,586/1,610/1,608 包（0.12%，5s 超时，wall 10.6–10.9 s），与内核 `UdpRcvbufErrors` 增量逐次完全一致；即 212 KiB 默认接收缓冲溢出丢弃导致队列变短。给 Unbound 配 4 MiB rcvbuf 后丢包为 0、avg 延迟升至 2.158 ms。同 0 丢包条件下 Home 吞吐更高且延迟更低。
- **验证**：`cargo test --locked` **87 passed**；`cargo clippy --locked --all-targets -- -D warnings` 无警告。协议/语义：冷热 A/AAAA/CNAME/MX（慢路径）/负响应/EDNS DO 一致、混合大小写 question 原样；OpenWrt trust_ecs_client + ACL 10.0.0.88/32：完整 ECS 冷 3.98ms/热 0.21ms NOERROR，无 ECS/部分 ECS REFUSED(rcode 5)，面板日志 client_ip=10.0.0.88、source=cache；畸形报文 FORMERR/静默、QR=1 忽略、ANY REFUSED、TCP 正常、SIGTERM 退出码 0 且缓存快照 133B 落盘。报告 `docs/performance-udp-blocking-batch.md`；原始数据 `docs/benchmarks/home-blocking-udp-*.json`、`home-udp-batch-scaling-0.1.8.json`。

## 0.1.7 - 2026-12-24

UDP 缓存命中快路径 P0–P3：紧凑日志、wire 模板缓存、同步 UDP 直发与命中路径去克隆。

- **P0 查询日志零整包 clone**：`LogEvent::Query` 改为紧凑 `(rcode, CompactAnswer{Name, RecordType, ttl, RData})`，后台线程格式化；缓存命中日志使用缓存条目预构建的 `LogSummary`（`Arc<[QueryAnswer]>`）共享投递；过载时日志线程自动 shedding（批量积压 ≥64 或队列满 → 丢弃积压/短时丢弃新日志，热路径仅一次 `AtomicBool` 读取），避免极端压测下日志格式化抢占 DNS CPU；家庭正常流量完整记录。
- **P1 wire 模板缓存**：`CachedEntry` 预编码无 EDNS / 带 EDNS 两份 wire 模板（含 TTL 偏移表）与日志摘要；命中时只复制模板并修补 ID、flags、客户端 question 原始字节与 TTL，不再 clone `Message`/遍历扣 TTL/重新编码；不满足条件（非 A/AAAA、EDNS padding、预取、View/hosts/隧道、ECS 混合分组、异常模板等）自动回退原路径。
- **P2 UDP 同步快路径**：vendored `hickory-server` 的 `RequestHandler` 新增 `fast_udp_response` 默认方法，`handle_udp` 在收包后先同步调用；命中通过新增 `UdpStream::send_raw` 直接发送，跳过每包 Tokio spawn 与 hickory 解码/重建/编码。ACL、限速、指标、查询日志、trust_ecs_client 完整 ECS（/32、/128）均在快路径内保留；限速阈值达到“有效无限”（qps/burst ≥ 5,000,000 且无 abuse）时跳过令牌桶锁。
- **P3 热路径细节**：qname 在栈缓冲区小写并零堆分配解析，Name 移入 CacheKey 不 clone；`now_ms()` 延后到日志入队后；日志线程/条目命中计数已统一。
- **实测（4 vCPU ARM64 回环，19 域名缓存命中，1.1.1.1 上游）**：Home 0.1.7 默认（日志+统计+ECS）**UDP 218,420 QPS / TCP 158,685 QPS**（0 lost，100% NOERROR）；0.1.6 旧版 140,188 / 138,807（UDP +55.8%、TCP +14.3%）。同机对照：Unbound 4 线程 UDP 213,763 / TCP 169,746，Unbound 1 线程 UDP 174,641 / TCP 73,261，dnsmasq 106,556 / 41,245。Home 0.1.7 精简版 TCP 173,453 略高于 Unbound 4 线程；UDP 默认已超过 Unbound 4 线程约 2.2%、Unbound 1 线程约 25%。
- **正确性**：`cargo test --locked` **86 passed**；clippy 无警告；冷/热响应语义对照覆盖 A/AAAA/CNAME/MX/负缓存/EDNS/DO/混合大小写；OpenWrt trust_ecs_client + ACL 仅允许 10.0.0.88/32：完整 ECS 冷 3.61ms / 命中 0.20ms NOERROR、无 ECS REFUSED，面板日志 client_ip=10.0.0.88、source=cache。报告 `docs/performance-fastpath.md`，原始数据 `docs/benchmarks/home-fastpath-*.json`。

## 0.1.6 - 2026-12-23

按实测结论精简最快 IP 选路：**移除 `only` 与 `top2` 模式，固定只保留 `reorder`**。

- 移除配置字段 `[fastest_ip] mode` 及 `FastestIpMode` 枚举；`fastest_ip.enabled=true` 时行为固定为：并发 TCP 建连测速选最先成功 IP，**移到 A/AAAA 首位，其余候选全部保留**（CNAME 等记录也保留）。
- 删除只保留单个 IP（only）和只保留最快两个 IP（top2）的分支、相关单测与文档配置项；`probe_fastest_candidate` 恢复单结果实现，`apply_fastest_to_answers` 只做 reorder。
- 兼容性：TOML 默认忽略未知字段，旧配置中残留的 `mode = "top2"`/`mode = "only"` 不会导致启动失败，但会被忽略并一律按 `reorder` 执行；模板已移除 `mode` 行，建议顺手删除。
- 测试：`cargo test --locked` **81 passed**（移除 only 1 个、top2 2 个模式单测；保留 reorder 与未知 IP 单测）；`cargo clippy --locked --all-targets -- -D warnings` 无警告；旧 0.1.5 `mode="top2"` 配置实测可正常启动并按 reorder 返回完整候选（4 个 baidu IP，最快置首）。

## 0.1.5 - 2026-12-23

最快 IP 选路新增 `top2` 冗余模式并设为启用该功能时的默认方式（回应“返回两个 IP、留冗余”的设计）。

- **`mode = "top2"`（新默认）**：按 TCP 建连完成顺序取**最快 2 个不同 IP**（最快在前、第二个作为备份），只保留这 2 个 A/AAAA 记录；若预算内只测通 1 个，则按上游原顺序补足第 2 个；探测不足/全失败保持原应答。探测会等到第 2 个成功 IP 或 `timeout_ms` 预算耗尽；随后结果随 DNS 缓存复用（命中不探测）。`reorder`（全部保留仅置前）与 `only`（仅留最快）仍可选，但 `only` 仍不建议。
- **实测（上游 223.5.5.5，0.1.5 候选）**：
  - `baidu.com`：返回 `111.63.65.103, 111.63.65.247`（仅保留 2 个最快握手 IP，剔除 `124.237.177.164`/`110.242.74.102` 两个约 180ms 的跨网慢 IP），冷查询 **84.2 ms**，缓存命中 **0.28 ms**；
  - `www.bilibili.com`：第一返回 `164.52.44.50`、第二 `164.52.47.54`（7 个候选中的两个最快握手 IP），冷查询 **51.0 ms**；
  - `www.jd.com`：两个快 IP，冷查询 11.6 ms；`www.taobao.com` 两个 IP，冷查询 6.0 ms；`www.163.com` 两个 IP，冷查询 5.8 ms。
- **冗余的实际作用与边界**：返回两个 IP 解决的是**可用性冗余**——首选 IP 挂了/超时，客户端还能试第二个；但它**不解决“握手快 ≠ 实际首字节/吞吐快”**：本次实测 `baidu.com` 的 `.103` TCP 握手 63.8ms 最快但 TTFB 352.6ms（`.247` 握手 65.8ms、TTFB 277.7ms），top2 仍把 `.103` 排第一；如果客户端只用第一个且它虽慢但未超时，不会自动切到第二个。要更准确只能做 TLS/HTTP TTFB 级探测（代价是冷查询从约 80ms 涨到 200ms+ 且消耗更多连接），暂不做；因此整个 `[fastest_ip]` 仍默认关闭。
- 测试：`cargo test --locked` **84 passed**（新增 top2 两个单测：保留两个最快并保留 CNAME、仅测通 1 个时按原顺序补足）；`cargo clippy --locked --all-targets -- -D warnings` 无警告；`config/home.toml.example` 与 `openwrt/config.toml` 的 `mode` 改为 `"top2"` 并更新注释。

## 0.1.4 - 2026-12-23

基于实测新增“最快 IP 选路”（可选）并强化过期缓存策略；两项功能均先做对照测试再决定。

- **新增可选最快 IP 选路 `[fastest_ip]`（默认关闭）**：受 SmartDNS `speed-check` 启发，对上游返回的多个同类型 A/AAAA 候选并发 TCP 连接探测（默认端口 `[443, 80]`、总预算 300 ms、最多 8 个候选），**最先成功建连的 IP 胜出**（等价最低 TCP 建连延迟），超时/全部失败则不修改应答；支持 `mode = "reorder"`（最快 IP 置前、保留其余，默认）与 `"only"`（只保留最快 IP，类似 SmartDNS）。仅作用于上游新鲜应答与后台刷新结果，命中缓存不再探测；探测结果随 DNS 缓存复用；跳过私有/保留地址；面板暂不提供开关（配置文件开启，热重载生效）。
  - 实测（本机 4 vCPU ARM64，上游阿里 DoH）：`baidu.com` 原始顺序首 IP 的 TCP/443 约 170 ms，最快候选约 61–65 ms；开启后 reorder 把 `111.63.65.103` 排到首位（冷查询 85.6 ms，缓存命中 0.27 ms），only 返回 `111.63.65.247`（冷查询 82.3 ms，缓存命中 0.26 ms）；`www.taobao.com` 同质 IP 场景仅增加约 2–3 ms 冷查询开销。另测 SmartDNS Release48.5：`tcp:443`/`ping` 同样能从 `baidu.com` 的 4 个 IP（60–174 ms）中选出 60–65 ms 的 IP（`bilibili.com` 选中最快 40 ms，其余场景收益小），证明机制有效但对同质 IP 场景收益有限，故默认关闭、按需开启。
- **过期缓存秒回（lazy cache）评估与采用**：Home 已有 `stale_policy`（immediate/failure/verify）+ `stale_secs` + 后台刷新，MosDNS 的 `lazy_cache_ttl` 等价于 Home 的 `stale_policy="immediate"`。实测（TTL=1s 强制过期 + 上游改为不可达）：旧默认 `verify` 在过期查询上等待 **201.5 ms** 才回旧值，`immediate` 仅 **0.41 ms** 返回旧值且后台刷新（TTL=30）；MosDNS v5.3.4 lazy cache 为 0.2–0.4 ms。故把 Home 默认 `stale_policy` 从 `verify` 改为 **`immediate`**（仍可显式配回 `verify` 优先新鲜度），模板同步更新。
- **缓存快照（cache dump）评估与补强**：Home 已有 `cache.persist_path` 周期快照（独立版示例默认开启、OpenWrt 默认关闭避免写 flash）；实测停服重启后在上游不可达时仍 0.23 ms 命中缓存。发现并修复缺口：Home 原先只处理 Ctrl-C、收到 **SIGTERM**（systemd/procd 停止）不会落盘；现在增加 SIGTERM 优雅退出，立即保存缓存快照并以退出码 0 结束，实测重启后上游不可达仍 0.26 ms 命中；与 MosDNS 在 SIGTERM 时保存 dump 的行为对齐（MosDNS 实测 lazy 过期条目也可随 dump 恢复，Home 仅持久化未过期条目，符合其“重启后仍是新鲜缓存”定位）。
- **测试**：`cargo test --locked` **82 passed**（新增最快 IP reorder/only/未知 IP 三个单测）；`cargo clippy --locked --all-targets -- -D warnings` 无警告；配置校验覆盖 `fastest_ip` 端口/超时/候选数；E2E 验证最快 IP、默认 immediate 过期秒回、SIGTERM 快照重启命中。
- **文档**：新增 `docs/feature-evaluation-fastest-ip-lazy-cache.md`（测试方法、数据、决策）；原始数据在 `docs/benchmarks/fastest-ip-*.json` 与 `docs/benchmarks/cache-lazy-*.json`；配置模板 `config/home.toml.example`、`openwrt/config.toml` 增加 `[fastest_ip]` 与 `stale_policy = "immediate"`。

## 0.1.3 - 2026-12-23

性能机制优化：UDP 多 socket 收包分片 + 查询日志异步化，并补齐 SmartDNS/MosDNS 对比结论。

- **UDP SO_REUSEPORT 多 worker（`home.udp_workers`，默认 `0`=自动按 CPU 核数取 1–4）**：`home_dns.rs` 为局域网明文 UDP 绑定多个 `SO_REUSEPORT` socket（每个 2 MiB 收包缓冲，受内核上限限制），由 hickory 为每个 socket 启动独立读循环，按四元组分摊收包，消除单 UDP 读循环瓶颈；绑定失败自动回退单 socket。TCP 保持单监听。
- **查询日志异步化**：热路径不再做字符串格式化、应答字段序列化、全局互斥锁写入，只把轻量事件（查询名/类型、应答克隆、来源、耗时）`try_send` 到有界队列，由独立 `nsgg-qlog` 后台线程完成字段格式化与环形缓冲写入；队列满时丢弃新日志并计数（正常家庭流量为 0）；API 读取前 `flush()` 保证最新记录可见。实测 200 万+ 压测查询全部入队，`newest_id` 与查询总数一致、无丢弃。
- **实测提升（4 vCPU ARM64 Neoverse-N1 同机回环，同一上游 1.1.1.1，19 个域名，cache 命中，dnsperf 8s UDP / 6s TCP，查询日志和统计保持开启）**：
  - Home 0.1.3：**UDP 146,931 QPS / TCP 141,760 QPS**；单客户端 P50 0.061 ms；RSS 约 35→39 MB；100% NOERROR、0 丢包；
  - 对比同轮：MosDNS v5.3.4 UDP 102,832 / TCP 114,061 QPS；SmartDNS 48.5 UDP 82,617 / TCP 72,988 QPS；0.1.2 旧版 UDP 85,802 / TCP 145,272 QPS（旧版 UDP 受单 socket + 同步查询日志限制）。
  - 相比旧版 UDP 提升约 **71%**，UDP/TCP 吞吐均超过 MosDNS 与 SmartDNS；单客户端缓存延迟略高于 SmartDNS（0.051 ms vs 0.061 ms），但低于 MosDNS（0.067 ms）。
- **借鉴清单（详见 `docs/smartdns-mosdns-comparison.md`）**：近期已实现/本次实现的是多 socket 分片与异步日志；SmartDNS/MosDNS 的优势机制（最快 IP 测速、ECS 按上游 `-subnet`、多虚拟监听、lazy cache/serve-expired、hosts/redirect/arbitrary/reverse_lookup、ipset/nftset、Prometheus 指标、插件流水线）已整理为后续路线，不在本次性能补丁中全部引入。
- **测试**：`cargo test --locked` 79 passed；`cargo clippy --locked --all-targets -- -D warnings` 无警告；独立版与 OpenWrt 全架构重新打包。

## 0.1.2 - 2026-12-23

修复上游返回越界 ECS scope 时响应不被缓存、并在每次查询重复回源的问题。

- **ECS scope 上限修复**：部分上游（实测 1.1.1.1、223.5.5.5 场景）会在请求携带 ECS `/24` 等前缀时返回更大的 scope（例如 scope=32）。旧逻辑按 RFC 7871 视为异常并拒绝缓存，同时输出 `response ECS scope invalid; not cached`，导致同一客户端前缀的请求每次重新回源。现在改为：
  - 将越界 scope 钳制到发送前缀（`scope.min(sent)`），只按原客户端前缀建立缓存键，不会放宽到更粗子网；
  - 写入缓存前移除响应中上游回显的 ECS 选项，避免向客户端回显非法 scope 或泄露其他子网信息；
  - 正常更短 scope 的跨子网共享缓存行为保持不变；
  - 移除 resolver 中会误把所有不可缓存响应（SERVFAIL、TTL 过低等）都记录成 “response ECS scope invalid; not cached” 的告警，改为静默跳过不可缓存响应。
- **测试**：`cache::tests::ecs_scope_shared_cache_and_overlong_scope_clamped` 覆盖越界 scope 钳制、同前缀命中、不回显非法 ECS；`cargo test --locked` 79 passed（单测总数不变，重写原拒绝缓存断言）；`cargo clippy --locked --all-targets -- -D warnings` 通过。
- **文档与产物**：README、docs/design.md、docs/verification.md 同步说明；重新构建 x86_64/aarch64 独立版与 OpenWrt x86_64/aarch64/armv7 发布包。

## 0.1.1 - 2026-12-23

新增 **OpenWrt 版本**（与独立版同一内核，独立打包）与 dnsmasq 转发器真实客户端 IP 还原。

- **OpenWrt 支持（新目录 `openwrt/`）**：新增 procd 服务脚本 `nsgogogo-home.init`、dnsmasq 集成/还原脚本 `nsgogogo-home-setup`（`apply` / `revert` / `status`）、OpenWrt 默认配置（监听 `127.0.0.1:5335`，面板 `0.0.0.0:8080`，数据 `/etc/nsgogogo-home/data`，缓存 2 万条 / 16 MB 且不写 flash，查询日志 1000 条，默认不自动安装更新）、opkg `postinst`/`prerm`、通用 tar 安装脚本与 OpenWrt 说明文档。
- **dnsmasq 集成**：`nsgogogo-home-setup apply` 备份原有 `/etc/config/dhcp` 与 `/etc/dnsmasq.conf`，设置 `noresolv=1`、清空原 `server` 并加入 `127.0.0.1#5335`，新版本 dnsmasq 通过 UCI `addsubnet=32,128`、旧版本通过 `/etc/dnsmasq.conf` 追加 `add-subnet=32,128` 发送客户端 ECS；卸载/`revert` 原样恢复 dnsmasq 配置。dnsmasq 继续负责 LAN 53、DHCP 与 `.lan` 本地域名。
- **真实客户端 IP 还原（`home.trust_ecs_client`，默认 false）**：仅当请求来自回环地址且携带完整 ECS（IPv4 /32 或 IPv6 /128）时，用其中的客户端 IP 作为有效来源（ACL、限速、缓存分区、查询日志）；客户端 ECS 仍会在出站前被剥离并重新生成，不会原样泄露。OpenWrt 默认配置开启该选项。
- **OpenWrt 构建与产物**：新增 `openwrt/build-openwrt.sh`、`openwrt/mk-ipk.py`，构建静态 musl x86_64 / aarch64 / armv7 二进制并生成：
  - `.ipk`：`nsgogogo-home_<版本>-1_{x86_64,aarch64_cortex-a53/a55/a72/aarch64_generic,arm_cortex-a7_neon-vfpv4/a15_neon-vfpv4}.ipk`（含 control/postinst/prerm/conffiles 与 OpenWrt 布局数据）；
  - 通用安装/自动更新 tar.gz：`NSGoGoGo-Home-<版本>-openwrt-{x86_64,aarch64,armv7}.tar.gz`；
  - OpenWrt 更新清单 `dist/openwrt/latest.json`（platforms 键 x86_64/aarch64/armv7）与 `sha256sums.txt`。
- **架构识别**：`current_arch()` 支持 armv7（OpenWrt `arm_cortex-a7` 等）与 mipsel 标识；自动更新平台匹配新增 armv7/armv7l/arm_cortex-a7_neon-vfpv4 与 mipsel/mipsel_24kc 别名。**MIPS/MIPSel 暂不提供二进制**：`rustls` 使用的 `ring` 加密库不支持 MIPS 后端，无法交叉编译；文档已注明。
- **文档**：新增 `openwrt/README.openwrt.md`（支持架构、dnsmasq 原理、ipk/tar 安装、手动配置、排错、自动更新、资源说明），主 README 增加 OpenWrt 章节与产物说明；`docs/verification.md` 增加 OpenWrt 构建与 ECS 客户端还原验证记录。
- **测试**：`cargo test --locked` 79 passed（新增 `effective_client_ip` 回环 ECS 信任/拒绝与完整前缀测试）；`cargo clippy --all-targets -- -D warnings` 无警告；构建 x86_64 / aarch64 / armv7 静态包；OpenWrt 配置 + ECS 端到端验证查询日志客户端 IP 还原；ipk 结构（ar 成员、control、conffiles、data 权限）与安装脚本语法均已校验。

## 0.1.0 - 2026-12-23

首个独立版本（NSGoGoGo Home，独立项目/二进制/配置/服务/发布包，不内置在 NSGoGoGo 中）。

- **局域网明文 DNS 入口**：新增 UDP/TCP 53 监听（`home.listen` / `home.dns_port`），普通设备把 DNS 指向本机即可通过 DoH/DoH3/DoT/DoQ 加密上游解析；复用 NSGoGoGo 转发处理器、ACL、限速、缓存、ECS、域名分流内核。
- **可视化面板与账号登录**：新增管理面板（默认 `0.0.0.0:8080` HTTP）；默认账号 `admin / admin`，PBKDF2-HMAC-SHA256（100,000 次迭代、16 字节随机盐）存于 `data_dir/admin.json`（0600）；会话 Cookie `HttpOnly; SameSite=Lax`（内存会话）；登录失败节流（10 分钟 5 次锁 60 秒）；改密后其他会话失效；写操作校验 `X-Requested-With: nsgogogo-home` 防 CSRF；CSP 等安全响应头。
- **中英文面板**：登录页 + 概览/查询日志/上游 DNS/更新/设置全部支持简体中文与 English 实时切换并记忆在浏览器；支持浅色/深色/跟随系统主题；内置自绘 SVG 图表与响应式布局（单文件无外部依赖）。
- **国内/国外上游管理**：面板两栏管理 `domestic` / `foreign` 上游，支持 DoH / DoH3 / DoT / DoQ、常用预设、地址自动补全（DoH 只填主机名自动补 `https://…/dns-query`）、引导 IP 留空自动解析一次后固化、ECS 开关、在线测试（`example.com` A 查询）、编辑/删除（每组至少保留一个）/恢复默认；原子写入 `data_dir/home-settings.json`，保存后约 3 秒内热重载（面板保存立即触发）。
- **统计与分析**：概览展示累计查询量、当前 QPS、缓存命中率、平均延迟与 P50/P95/P99；15 秒采样的查询速率与缓存命中率曲线（保留 24 小时）；最近 2000 条查询的热门域名、客户端、查询类型、响应码与来源分布；自动探测本机局域网 IP 并支持点击复制。
- **查询日志**：内存环形缓冲（默认 2000 条，可配 10–5000）；按域名/客户端/类型/响应码/来源筛选；行内展开应答记录（CNAME/A/AAAA/TTL/可选地理标签）；3 秒自动刷新；CSV 导出（含时间戳、客户端、域名、类型、RCODE、耗时、来源、应答）；不写磁盘。
- **自动更新**：支持版本清单（JSON）检查与安装；手动「检查更新 / 立即更新」；后台定时检查（默认 24 小时）并在 `auto_install=true` 时自动下载、SHA-256 校验、`tar` 解包、原子替换二进制（旧文件备份为 `.previous`），替换当前可执行文件后自动 re-exec 重启并提示重新登录；面板可配置启用开关、清单地址与自动安装。安全限制：下载 128 MB 上限、清单 512 KB、`binary_path` 禁止目录穿越；清单格式与打包脚本生成的 `dist/latest.json` 一致。
- **内嵌国内规则**：`Router` 在未配置规则文件时加载编译进二进制的 10.7 万条国内域名后缀表；仍支持外部 `domestic_files` 与 `router_overrides` 热重载。
- **热重载**：约 3 秒检测 `config.toml`、`home-settings.json`、ACL allow_file、规则文件变化并完整重建上游池/路由/ACL/hosts/Views/ECS/性能参数；支持 `SIGHUP` 与面板通知立即生效。
- **独立配置与目录**：配置 `/etc/nsgogogo-home/config.toml`、数据 `/var/lib/nsgogogo-home`、默认端口 DNS 53 + 面板 8080、systemd 服务 `nsgogogo-home.service`（`CAP_NET_BIND_SERVICE` 绑定 53，`Restart=always`，`ProtectSystem=strict` + 白名单可写路径）。
- **发布与安装**：新增 `scripts/install.sh`（安装二进制/生成配置/systemd/局域网提示）、`scripts/build-release.sh`（x86_64 + aarch64 静态 musl 包 + `.sha256` + `dist/latest.json` 清单）、`scripts/release-next.sh`（升版本/测试/clippy/打包）；新增 `systemd/nsgogogo-home.service`、`config/home.toml.example`、`README.md`、`docs/design.md`、`docs/verification.md`。
- **质量**：`cargo test --locked` 78 passed；`cargo clippy --all-targets -- -D warnings` 无警告；本机高位端口端到端验证 UDP/TCP DNS、国内外分流、浏览器交互（中英文/主题/弹窗/查询展开）、上游热重载、手动与自动更新（含 SHA-256 校验与 `.previous` 备份）、密码修改与错误凭据。
