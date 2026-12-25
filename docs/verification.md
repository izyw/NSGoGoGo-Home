# NSGoGoGo Home 0.1.0 验证记录

验证日期：2026-12-23（America/Los_Angeles）。环境：Linux arm64（Debian 13 容器），Rust 1.100.1；测试使用高位端口
（DNS 127.0.0.1:15353，面板 127.0.0.1:18088）与独立数据目录，避免影响宿主端口。

## 1. 编译、单测与 Lint

- `cargo test --locked`：**78 passed; 0 failed**（自研新增：认证、Home 设置、更新、面板会话/节流/URL 解码、内嵌规则等；原有内核测试全部保留并调整兼容）。
- `cargo clippy --all-targets -- -D warnings`：无警告。
- 静态二进制构建：`scripts/build-release.sh` 生成 x86_64 / aarch64 musl 发布包（见 `dist/`）。

## 2. 端到端功能验证（真实执行）

### 2.1 配置与启动

- `NSGoGoGo-Home --config <test>/config.toml --check`：校验通过，输出局域网 DNS 监听、面板地址、国内外上游列表、内嵌 10.7 万+ 规则、缓存与更新摘要。
- 启动日志：UDP/TCP 15353 与面板 18088 正常监听；`/api/health` 返回 `{"ok":true,"service":"NSGoGoGo Home","status":"ok","version":"0.1.0"}`；首次启动生成 `admin.json`（0600，默认 admin/admin、`must_change=true`）与 `home-settings.json`（0640）。

### 2.2 局域网 DNS（UDP/TCP）→ 加密上游

Python 手工构造 DNS 报文查询 `127.0.0.1:15353`（UDP 与 TCP 各一次）：

| 查询 | 走的分组 | 结果 |
| --- | --- | --- |
| `example.com A`（UDP/TCP） | 国外（Cloudflare / Google DoH） | `NOERROR`，A `104.20.23.154`、`172.66.147.243`，TCP 复用缓存约 1 ms |
| `www.baidu.com A`（UDP/TCP） | 国内（AliDNS / DNSPod DoH） | `NOERROR`，CNAME `www.a.shifen.com.` → `www.wshifen.com.` → A 记录 |
| `example.com A` 再查 | 缓存 | 命中缓存，返回相同应答 |

- 统计确认 `totals.queries`、`cache_hits`/`cache_misses`、`cache_hit_rate` 正确递增；`query_log` 记录 `source=cache/upstream`、RCODE、耗时与应答。
- `/api/overview` 返回 `rules.domestic=107721`（内嵌规则表）、4 个上游运行统计、`analytics.top_domains` 等。
- `/api/queries?limit=10` 返回完整记录；`/api/queries/export` 返回 `text/csv` 与 `Content-Disposition`，内容包含表头与逐行应答摘要。

### 2.3 登录、会话、CSRF 与密码

- 错误密码：`401 {"code":"invalid_credentials"}`；正确 `admin/admin`：`200` + `Set-Cookie: nsgogogo_home_session=...; HttpOnly; SameSite=Lax; Max-Age=604800`，响应 `must_change_password=true`。
- 缺少 `X-Requested-With` 的 POST：`403 {"code":"forbidden"}`。
- 改密：错误当前密码 `400 current_password_invalid`；过短新密码 `400 invalid_new_password`；正确修改后 `must_change_password=false`，旧密码登录 `401`，新密码登录 `200`；`admin.json` 权限仍为 `600`。
- 连续错误登录触发 429（单测覆盖锁定逻辑：5 次失败锁 60 秒）。

### 2.4 上游管理、测试连接与热重载

- 非法 `http://` DoH 地址：`400 invalid_address`。
- 新增国外 DoH `https://dns.quad9.net/dns-query`（bootstrap 留空）：自动解析为 `149.112.112.112:443`，返回保存成功；5 秒后再次 DNS 查询，`/api/upstreams` 中新增项出现 `successes=3, failures=0, health_score=1.0`，证明热重载已生效；`home-settings.json` 持久化 5 个上游。
- `/api/upstreams/test`：Quad9 DoH 返回 `reachable=true, rcode=NOERROR, latency_ms≈20, answers=[172.66.147.243, 104.20.23.154]`；不可达地址返回 `reachable=false` 与错误信息。
- 删除国内 `dnspod` 成功；再删除最后一个国内 `alidns` 被拒绝：`400 last_in_group`；`/api/upstreams/reset` 恢复 4 个默认上游。
- 浏览器 UI 实测：打开「添加上游」→ 选择「国外上游 / DoT」→ 预设仅显示 `Cloudflare DoT` → 点击填充 `cloudflare-dns.com` + `1.1.1.1:853` →「保存并生效」→ 卡片数 4→5；随后通过确认弹窗删除该新上游 → 回到 4 个，全程无 JS 错误。

### 2.5 自动更新（本地清单服务器 + 测试目标二进制）

为不覆盖正在运行的开发二进制，测试配置将 `[update] binary_path` 指向临时假目标，并在 `127.0.0.1:18099` 启动本地 HTTP 静态清单服务器：

1. 未配置清单地址时 `POST /api/update/check` → `400 update_check_failed`（提示尚未配置）。
2. `POST /api/update/settings` 保存 `enabled=true, manifest_url=http://127.0.0.1:18099/latest.json, auto_install=false`；保存成功并返回状态。
3. `POST /api/update/check` → `latest_version=0.2.0, has_update=true, release_notes="Test release 0.2.0 for update E2E"`。
4. `POST /api/update/apply` → `updated=true`；假目标文件从 `old` 被替换为 `0.2.0` 脚本，`.previous` 保留 `old`；返回 `last_applied_version=0.2.0, has_update=false, restart_required=false`（因目标非当前可执行文件）。
5. 生成 `0.2.1` 安装包并把清单更新为 0.2.1，`POST /api/update/settings` 将清单 URL 改为 `latest.json?auto=1` 且 `auto_install=true`；后台调度被 Notify 唤醒后约 **2 秒**内自动完成下载/校验/解包/替换：假目标内容变为 `0.2.1-auto`；状态 `latest_version=0.2.1, last_applied_version=0.2.1, has_update=false, last_error=null`。
6. 单测 `update::tests` 覆盖：版本比较、清单平台选择与非法字段拒绝、SHA-256 不匹配拒绝并保留旧文件、`binary_path` 目录穿越拒绝、自动发现包内二进制、`.previous` 备份。

### 2.6 浏览器与界面（Chromium / 1440×1000）

- 登录页：双栏品牌区 + 登录表单正常；中英文切换、主题切换、密码显隐正常；默认密码提示在改密后自动隐藏。
- 概览页：四张统计卡、局域网 DNS 设置提示（自动列出本机 IP 并可复制）、QPS 与缓存命中率 SVG 图表、热门域名/客户端/查询类型/响应码、上游状态列表均正常渲染。
- 查询日志页：筛选（`baidu` → 4 条；不匹配关键词 → 空状态提示）、行点击展开应答详情（CNAME/TTL/A 记录）、自动刷新、CSV 链接正常。
- 上游 DNS 页：两栏国内/国外卡片、健康度/延迟/成功失败统计、添加弹窗、预设、测试连接（`连接正常：NOERROR · 25.2 ms`）、保存/删除确认均正常。
- 更新与设置页：版本、状态、更新说明、自动更新表单、改密表单、语言/主题选项、系统信息列表正常；英文界面全部文案正确切换（i18n 键覆盖检查 293 键中英一致，无缺失）。
- 深色/浅色主题切换正常；各页无 JS 控制台错误（`window.__errs` 为空 / 无未处理 Promise）；截图像素抽查确认深色主题按钮为深底浅字、对比度正常。

## 3. 发布包与安装脚本验证

构建：`UPDATE_BASE_URL=https://your-domain.example/nsgogogo-home ./scripts/build-release.sh`（复用已有 target 缓存，x86_64 与 aarch64 静态 musl 均成功），生成：

- `dist/NSGoGoGo-Home-0.1.0-linux-x86_64.tar.gz`（约 5.0 MB）与 `.sha256`
- `dist/NSGoGoGo-Home-0.1.0-linux-aarch64.tar.gz`（约 4.7 MB）与 `.sha256`
- `dist/latest.json`（含版本、生成时间、更新说明摘要、双架构 URL/SHA-256/包大小/二进制 SHA-256/`binary_path`）

验证步骤（aarch64 本机真实执行）：

1. `sha256sum -c` 对两个 `.sha256` 均返回 `OK`；
2. tar 列表包含 `NSGoGoGo-Home`、`install.sh`、`config/home.toml.example`、`rules/domestic-domains.txt`、`systemd/nsgogogo-home.service`、`README.md`、`CHANGELOG.md`、`LICENSE`、`docs/design.md`、`docs/verification.md`、`docs/dependency-patches.md`；
3. 解包后 `./NSGoGoGo-Home --version` → `NSGoGoGo-Home 0.1.0`；`readelf -l` 无 `INTERP`（静态链接，约 9.4 MB）；
4. 以 `./install.sh --prefix <沙箱> --no-systemd --dns-port 15355 --panel-port 18090` 安装：生成配置文件（640）、数据目录（750）、二进制（755），配置中的端口与数据目录按参数替换；`--check` 通过；
5. 用安装后的发布版二进制 + 生成的配置启动：面板 `/api/health` 返回 `ok/0.1.0`，`/api/session` 显示首次安装 `must_change_password=true`；UDP 与 TCP 查询 `example.com A` 均 `NOERROR` 并返回真实上游应答；数据目录生成 `admin.json`（600）与 `home-settings.json`（640）；
6. 发布版 `dist/latest.json` 的字段与 `update::Manifest` 结构一致（可被 `update` 模块解析；本地更新 E2E 使用同结构清单）。

## 4. 0.1.1 OpenWrt 版验证

构建命令：`./openwrt/build-openwrt.sh`（复用已有 release 缓存；x86_64/aarch64/armv7 均成功，armv7 交叉编译器为 `/opt/musl-cross/armv7l-linux-musleabihf-cross`）。

产物与校验（`dist/openwrt/`，`sha256sum -c sha256sums.txt` 全部 OK）：

- `nsgogogo-home_0.1.1-1_x86_64.ipk`（4.6 MB）
- `nsgogogo-home_0.1.1-1_aarch64_cortex-a53.ipk` / `aarch64_cortex-a55` / `aarch64_cortex-a72` / `aarch64_generic`（各约 4.3 MB）
- `nsgogogo-home_0.1.1-1_arm_cortex-a7_neon-vfpv4.ipk` / `arm_cortex-a15_neon-vfpv4`（各约 4.2 MB）
- `NSGoGoGo-Home-0.1.1-openwrt-{x86_64,aarch64,armv7}.tar.gz`
- `latest.json`（platforms: x86_64 / aarch64 / armv7，含 url、sha256、binary_path）、`sha256sums.txt`

校验内容：

1. **ipk 结构**：`ar t` 包含 `debian-binary`、`control.tar.gz`、`data.tar.gz`；control 中 Package/Version=0.1.1-1/Architecture 对应各 OpenWrt 架构、Installed-Size 正确；control.tar 含 `control`、`postinst`、`prerm`、`conffiles`（`/etc/nsgogogo-home/config.toml`）；data.tar 含 `/usr/bin/nsgogogo-home`（755）、`/usr/bin/nsgogogo-home-setup`（755）、`/etc/init.d/nsgogogo-home`（755）、`/etc/nsgogogo-home/config.toml`（640）、`/etc/nsgogogo-home/data/`（750）、README/LICENSE。
2. **二进制格式**：armv7 产物为 ELF32 ARM hard-float（EABI5，8.9 MB 左右），x86_64/aarch64 为静态 musl（`readelf -l` 无 INTERP）；`scripts`/`init`/`postinst`/`prerm` 均通过 `sh -n`，`mk-ipk.py` 通过 `py_compile`。
3. **OpenWrt 配置 + 真实客户端 IP 还原（aarch64 发布版实跑）**：使用 OpenWrt 模板（仅把监听端口/数据目录改到测试地址，`trust_ecs_client=true`、`acl.allow=[]`），启动后：
   - 从 127.0.0.1 发送带 EDNS Client Subnet `192.168.1.77/32` 的 `example.com A` 查询：返回 `NOERROR`（2 个 A 记录，83 字节含 OPT）；`/api/queries` 记录 `client_ip=192.168.1.77, source=upstream`；
   - 带 ECS `10.0.0.88/32` 查询 `www.baidu.com A`：`NOERROR`（4 个应答），记录 `client_ip=10.0.0.88`；
   - 不带 ECS 的回环查询：记录 `client_ip=127.0.0.1`（同域命中缓存）；
   - `/api/overview` 的 `top_clients` 为 `10.0.0.88 / 127.0.0.1 / 192.168.1.77`，证明 ECS 还原只作用于携带完整 ECS 的回环请求；
   - 单测 `server::tests::effective_client_ip_honors_full_ecs_only_from_trusted_loopback` 覆盖：回环+完整 /32 采用、关闭信任不采用、非回环不采用、/24 部分前缀不采用。
4. **dnsmasq 集成脚本**：`nsgogogo-home-setup` 的 `apply/revert/status` 通过 `sh -n`；`status` 干跑输出正常。容器内无 OpenWrt UCI/dnsmasq/opkg，**未在真实 OpenWrt 设备上执行 ipk 安装、uci 修改、dnsmasq 重启与 procd 启停**；相关脚本逻辑按 OpenWrt 约定实现，首次上真机建议先备份 `/etc/config/dhcp` 并保留 `nsgogogo-home-setup revert` 回退手段。
5. **测试与构建**：`cargo test --locked` 79 passed；`cargo clippy --all-targets -- -D warnings` 无警告；独立版 0.1.1（x86_64/aarch64）亦已重新打包，`scripts/release-next.sh` 自动升版流程实测通过。

## 5. 0.1.2 ECS scope 越界修复验证

- 问题来源：对比测试日志出现 `response ECS scope invalid; not cached`，上游（1.1.1.1 / 223.5.5.5）在请求携带 `/24` 等 ECS 前缀时可能返回更大的 scope（如 32），旧逻辑拒绝缓存并每次回源；同时 resolver 将该分支与 SERVFAIL/TTL 过低等不可缓存情况混在一起输出该告警。
- 修复：`cache::key_for_response` 将越界 scope 钳制为 `scope.min(sent)`，只按原客户端前缀缓存；`insert_scoped` 剥离越界响应中的 ECS 选项；保留 scope 更短时的跨子网共享逻辑；resolver 不再输出误导性告警。
- 测试：`cargo test --locked` **79 passed**（`ecs_scope_shared_cache_and_overlong_scope_clamped` 断言越界 scope 成功写入同 `/24` 缓存、命中且不回显非法 ECS）；`cargo clippy --locked --all-targets -- -D warnings` 无警告。
- 产物：重新构建 0.1.2 独立版 x86_64/aarch64 与 OpenWrt x86_64/aarch64/armv7 包并完成 SHA-256 校验（见 `dist/latest.json`、`dist/openwrt/latest.json`）。

## 6. 0.1.3 性能机制优化验证

- 改动：`home_dns.rs` UDP SO_REUSEPORT 多 socket（`home.udp_workers`，默认 0=自动）；`querylog.rs` 后台日志线程 + 有界队列 + 读取前 `flush()`；`config.rs` 新字段。
- 单测/静态检查：`cargo test --locked` **79 passed**；`cargo clippy --locked --all-targets -- -D warnings` 无警告；`cargo fmt`。
- 基准（4 vCPU ARM64 Neoverse-N1，回环，上游 `https://1.1.1.1/dns-query`，19 个 TTL≥120s 域名，dnsperf UDP `-c50 -T2 -q1000 -l8` / TCP `-c20 -T2 -q200 -l6`）：
  - Home 0.1.3（`home.udp_workers=0` 自动 → 4 个 UDP socket，查询日志 2000 条+统计开启）：UDP **146,931 QPS**（avg 6.217 ms，0 丢包，100% NOERROR，服务端 22.7 CPU 秒/8s）、TCP **141,760 QPS**（avg 1.255 ms，0 丢包）、单客户端缓存命中 P50 0.0606 ms / P99 0.1438 ms、RSS 34.8→38.9 MiB（峰值 42.8 MiB）。
  - 同轮 MosDNS v5.3.4（最小 cache+forward+sequence，无日志/统计）：UDP 102,832 / TCP 114,061 QPS，RSS 24.9→27.2 MiB；SmartDNS Release48.5（speed-check none、无 UI/审计日志）：UDP 82,617 / TCP 72,988 QPS，RSS 6.8→6.9 MiB。
  - 0.1.2 同机旧基准：UDP 85,802 / TCP 145,272 QPS；0.1.3 UDP 提升约 71%，TCP 基本持平；0.1.2 单开查询日志关闭时 UDP 98,611，说明同步日志格式化+全局锁是旧 UDP 瓶颈之一，异步化后已基本消除。
  - 功能回归：0.1.3 压测后 `/api/queries?limit=1` 的 `newest_id` 与 `/api/overview.totals.queries` 相等（2,039,256），日志 2000 条环形上限正常、无丢弃；`/api/overview` cache_hit_rate=99.994%。
  - 接口/UI：`udp_workers` 配置解析与自动值（4 核→4 workers）通过启动日志/`ss -lunp` 验证（4 个 UDP fd 绑定同一端口）；面板登录、查询日志与概览 API 正常。
- 原始结果：`docs/benchmarks/home-0.1.3-smartdns-48.5-mosdns-5.3.4.json`。

## 7. 0.1.4 最快 IP 选路与缓存策略验证

- 测试/静态检查：`cargo test --locked` **82 passed**（新增 `fastest_ip_*` 三个单测覆盖 reorder/only/未知 IP）；`cargo clippy --locked --all-targets -- -D warnings` 无警告；配置校验覆盖 `fastest_ip` 端口/超时/候选数。
- SmartDNS 最快 IP 对照（Release48.5，上游 223.5.5.5，cache-size 0）：`baidu.com` 4 个候选独立 TCP/443 延迟 60.2–174.1ms；`speed-check-mode tcp:443` 返回 `111.63.65.103`（67.7ms 冷查询），`ping` 返回 `111.63.65.247`（66.4ms）；`bilibili.com` 选中最快 40ms IP；同质 IP（taobao/jd/163 等）增加约 0–7ms。原始：`docs/benchmarks/fastest-ip-smartdns-48.5.json`。
- Home 0.1.4 E2E：`[fastest_ip] enabled=true`、上游 223.5.5.5：reorder 冷查询 `baidu.com` 85.6ms 返回顺序 `103,247,110,124`（最快置首、其余保留），缓存命中 0.27ms 顺序保持；only 冷查询 82.3ms 只返回 `111.63.65.247`，缓存命中 0.26ms；`www.taobao.com` reorder/only 冷查询 6.6/5.8ms。原始：`docs/benchmarks/fastest-ip-home-0.1.4.json`。
- 过期缓存：TTL=1s 强制过期 + 上游热重载为不可达，`stale_policy=verify` 201.5ms 后回旧值（TTL 30），`stale_policy=immediate` **0.41ms** 回旧值；改为默认 `Immediate` 后（不显式配置）过期查询 **0.5ms** 命中旧值；MosDNS v5.3.4 本地 mock 对照：lazy 过期 0.20–0.36ms、dump 重启后 0.40–0.43ms。原始：`docs/benchmarks/cache-lazy-*.json`。
- SIGTERM 快照：0.1.4 候选二进制查询后立即 SIGTERM，退出码 **0**、`cache.bin` 105 字节生成；把上游配置改为不可达后重启，查询 **0.26ms** NOERROR 命中（缓存快照加载）。`www` 面板健康接口/启动正常。
- 说明：最快 IP 需真实外网多 IP 域名测试；当前容器网络与测试上游有地理/latency 特性，结论为“机制有效、收益依域名与网络而异”，因此默认关闭。OpenWrt 默认不写 flash（无 persist_path），`stale_policy=immediate` 已写入 OpenWrt 模板。

## 8. 0.1.5 top2 冗余模式验证

- 单测：`cargo test --locked` **84 passed**（新增 `fastest_ip_top2_keeps_two_fastest_and_cname`、`fastest_ip_top2_fills_second_slot_from_original_order`）；clippy 无警告。
- E2E（0.1.5 候选，上游 223.5.5.5，`fastest_ip.enabled=true`，`mode="top2"`）：`baidu.com` 冷查询 **84.2ms** 返回 `111.63.65.103, 111.63.65.247`（2 个快 IP），缓存命中 0.28ms 顺序保持；`www.bilibili.com` 冷 51.0ms 返回 `164.52.44.50, 164.52.47.54`；`www.jd.com` 11.6ms、`www.taobao.com` 6.0ms、`www.163.com` 5.8ms（各 2 个 IP）。输出存 `docs/benchmarks/fastest-ip-top2-home-0.1.5.txt`。
- 说明：top2 提供的是可用性冗余（首选失败可退到第二个），不修正握手 vs 实际 TTFB 的偏差（见 0.1.4 补测）；整个模块仍默认关闭；OpenWrt 模板同步 `mode="top2"`。

## 9. 0.1.5 三模式（only/top2/reorder）真实性能对比

- 环境/方法：0.1.5 正式 aarch64 二进制，上游 223.5.5.5，7 个多 IP 域名；冷查询每轮每模式重启进程清缓存，5 轮轮转 105 次；HTTP 对候选 IP 固定 `curl --resolve` 测 TLS/TTFB（3 次取中位）；DNS 缓存命中 dnsperf 3s；iptables 真实 DROP 首选/前 2 个 IP 验证回退（客户端 350ms 超时）。
- DNS 冷查询（中位 / P95 / 返回数）：`only` 7.9ms / 90.2ms / 1；`top2` 6.3ms / 107.2ms / 2；`reorder` 7.9ms / 101.1ms / 3（2–8）。`baidu.com` 冷查询：only 90.2ms、top2 107.2ms（等第 2 个成功 +17ms）、reorder 101.1ms。缓存命中 QPS：only 139,159、top2 143,805、reorder 135,216（噪声内，命中路径无模式逻辑）；平均应答大小 92 / 108 / 134 B。
- 真实 HTTP：首 IP TTFB 中位 only 52.2ms、top2 52.2ms、reorder 55.8ms；返回集内最优 TTFB 中位三者均 52.2ms；三者首 IP 无稳定显著差异（同一握手启发式）；163 个别 IP 握手同为 1.7ms 但 TTFB 79.2ms vs 30–35ms，说明握手并列可随机选到 TTFB 慢 IP。
- 故障回退：封第 1 个 IP，only 失败（350.5ms 无可用），top2 成功切第 2 个（383.1ms），reorder 成功切第 2 个（383.4ms）；封前 2 个 IP，top2 失败（701.0ms），reorder 成功切第 3 个（751.1ms）。
- 原始数据：`docs/benchmarks/fastest-ip-cold-latency-0.1.5.json`、`fastest-ip-modes-v2-0.1.5.json`；报告 1.6 节。

## 10. 0.1.6 仅保留 reorder 模式验证

- 代码：删除 `FastestIpMode` 与 `FastestIpConfig.mode`，`probe_fastest_candidate` 只返回首个成功 IP，`apply_fastest_to_answers` 固定 reorder；配置模板删除 `mode` 行。
- `cargo test --locked`：**81 passed**；`cargo clippy --locked --all-targets -- -D warnings` 无警告（移除 only/top2 三个单测，保留 reorder 与未知 IP 两个单测）。
- 旧配置兼容：用含 `mode = "top2"` 的 0.1.5 配置启动 0.1.6 候选版，服务正常、查询 `baidu.com` 返回完整 4 个候选 IP 且最快握手 IP 位于首位（固定 reorder 生效）。
- 打包：0.1.6 独立版 x86_64/aarch64 与 OpenWrt 全架构 ipk/tar.gz 重新生成并校验。

## 11. 0.1.6 缓存命中吞吐补测（Home vs dnsmasq vs Unbound）

- 环境：4 vCPU ARM64 容器回环，19 个 TTL≥120s 域名预热后 dnsperf 缓存命中；UDP `-c50 -T2 -q1000 -l8`、TCP `-c20 -T2 -q200 -l6`；上游 1.1.1.1（Home DoH、Unbound DoT、dnsmasq 经本地 Unbound 预热回源）；Home 0.1.6 / dnsmasq 2.91 / Unbound 1.26.3。
- 结果：Home 默认（日志+统计+ECS）UDP 140,188 QPS / TCP 138,807（0 lost，RSS 40.7MB）；Home 精简（关日志/ECS）UDP 168,077 / TCP 174,732（0 lost）；Unbound 1 线程 UDP 174,641（lost 1,665）/ TCP 73,261（lost 100），RSS 18.9MB；Unbound 4 线程 UDP 213,763（lost 1,652）/ TCP 169,746（0 lost），RSS 32.3MB；dnsmasq UDP 106,556（lost 1,666）/ TCP 41,245（lost 375），RSS 15.2MB；均 100% NOERROR（已完成查询）。
- 结论：UDP 缓存命中吞吐 Unbound 强于 Home（4 线程 +52% vs Home 默认）；TCP 缓存命中 Home 精简版最高（174.7k，略高于 Unbound4 169.7k）；dnsmasq 两者均落后但 RSS 最小；Home 默认日志/统计/ECS 使 UDP/TCP 吞吐分别下降约 17%/20%。报告 `docs/dnsmasq-unbound-comparison.md`，原始数据 `docs/benchmarks/home-vs-dnsmasq-unbound-0.1.6.json`。

## 12. 0.1.7 P0–P3 UDP 快路径验证

- 代码：紧凑日志事件/缓存预构建 `LogSummary` + 过载 shedding；缓存预编码无 EDNS/带 EDNS `WireTemplate` + TTL 偏移表 + `fast_lookup_fresh`；hickory-server `RequestHandler::fast_udp_response` + `handle_udp` 同步直发 + hickory-net `UdpStream::send_raw`；栈上零堆分配 qname 解析；rate-limit 有效无限快捷判断。
- 测试/静态检查：`cargo test --locked` **86 passed**（新增 fastpath 模板/TTL/EDNS ECS 测试、cache wire fast hit、querylog fast hit 测试）；clippy 无警告。
- 基准（4 vCPU ARM64 回环、19 个 TTL≥120s 域名、1.1.1.1 上游、缓存预热命中）：0.1.7 默认（日志+统计+ECS）**UDP 218,420 QPS / avg 4.021ms、TCP 158,685 QPS / avg 1.031ms**（0 lost，100% NOERROR，resp 77B/88B）；精简（关日志/ECS/prewarm）UDP 216,197 / TCP 173,453。对比 0.1.6 默认 140,188/138,807；Unbound4 213,763/169,746；Unbound1 174,641/73,261；dnsmasq 106,556/41,245。
- 语义对照（冷慢路径 vs 热快路径，忽略 TTL）：baidu A、www.jd.com CNAME+A、cloudflare AAAA、dns.google EDNS、gmail MX（回退慢路径）、负响应、EDNS DO 全部一致；混合大小写 question 原样回显；测试数据 `docs/benchmarks/home-fastpath-correctness-0.1.7.json`。
- OpenWrt ECS 权限路径：trust_ecs_client=true、ACL 仅 10.0.0.88/32；完整 ECS /32 冷 3.61ms / 命中 0.20ms NOERROR（4 答案）；无 ECS REFUSED；面板 `/api/queries` 显示 client_ip=10.0.0.88、source=cache、答案与 TTL 正常（`docs/benchmarks/home-fastpath-ecs-log-0.1.7.json`）。
- 说明：快路径仅覆盖 UDP A/AAAA 缓存命中；其他路径、预取、View/hosts/隧道、EDNS padding、混合 ECS 分组自动回退；高 QPS 压测时查询日志会 shedding（正常家庭流量完整记录）。报告 `docs/performance-fastpath.md`。

## 13. 0.1.8 UDP 阻塞共享 socket + 批量收发验证

- 实现：`home_dns.rs` 单阻塞 UDP socket（4 MiB 缓冲）+ `udp_workers` OS 线程共享；hickory `register_blocking_socket_shared` / `spawn_blocking_udp` 每线程 `recvmmsg(MSG_WAITFORONE)` 批 16 + `sendmmsg` 批量回包 + 复用应答缓冲；每包 `fast_udp_response_into`（Home `fast_udp_reply_into`/`build_fast_reply_into` 零分配）；慢路径 `CaptureResponseHandler` 复用 hickory `ServerContext::handle_request` 完整解码/ACL/错误响应/Resolver 并由同一 socket 发回；TCP 照旧。
- 测试/静态：`cargo test --locked` **87 passed**（新增 fastpath 缓冲复用不残留旧字节测试）；clippy `-D warnings` 无警告。
- 基准（4 vCPU ARM64、19 域名 TTL≥120s、1.1.1.1 上游、dnsperf UDP `-c50 -T2 -q100/-q1000`；Home 默认含日志+统计+ECS，3 轮均值）：Home **q100 249,578 QPS / avg 0.167 ms**（0 lost）、**q1000 280,032 QPS / avg 1.217 ms**（0 lost、`UdpRcvbufErrors=0`）。Unbound4 默认 q100 193,866/0.288ms、q1000 214,296/0.562ms 但每轮丢 1,586/1,610/1,608 包（0.12%，等于内核 `UdpRcvbufErrors`，5s 超时导致 wall 10.6–10.9s）；Unbound4 `so-rcvbuf: 4m` 0 丢包 q100 200,093/0.278ms、q1000 **257,298/2.158ms**。同 0 丢包条件 Home 吞吐 +8.8%、延迟 -43.6%。原始 `docs/benchmarks/home-blocking-udp-0.1.8.json`、`home-udp-batch-scaling-0.1.8.json`。
- 正确性：冷热 A/AAAA/CNAME/MX/负响应/EDNS DO 一致；混合大小写 question 原样；trust ECS+ACL 10.0.0.88/32 完整 ECS 冷 3.98ms/热 0.21ms NOERROR，无 ECS/部分 ECS REFUSED(5)，面板日志 client_ip=10.0.0.88/source=cache；短报文无响应、截断问题 FORMERR、QR=1 忽略、ANY REFUSED、TCP 100B/4 answers、SIGTERM exit 0 且缓存快照 133B。数据 `home-blocking-udp-{correctness,ecs-log,protocol}-0.1.8.json`。
- 报告：`docs/performance-udp-blocking-batch.md`、`docs/design.md` 第 10 节。

## 14. 0.1.9 TCP 阻塞连接数据面 + wire 快路径验证

- 实现：`home_dns.rs` 每连接阻塞线程（Tokio accept、`TCP_NODELAY`、4 MiB 缓冲、16 KiB `BufReader`、复用 query/reply/frame、上限 256、读写超时）；TCP 命中 `Resolver::fast_tcp_reply_into` 复用快路径（上限 65535，其余 ACL/ECS/日志/预取规则同 UDP）；慢路径 `RequestCapture::handle_tcp_to_bytes` 走 hickory `handle_request` 完整流水线；`CaptureResponseHandler` 增加 protocol 字段；`RequestHandler` 增加 `fast_tcp_response[_into]` hook。
- 测试/静态：`cargo test --locked` **87 passed**；clippy `-D warnings` 无警告。
- 基准（4 vCPU ARM64 空闲，19 域名缓存命中、1.1.1.1、`dnsperf -m tcp -c20 -T2 -l6`，3 轮均值）：Home **q20 93,617 QPS / 0.100ms、q200 197,338 QPS / 0.367ms、q1000 237,942 QPS / 1.073ms**（全部 0 lost）；Unbound 4 线程 73,997/0.197ms、156,178/0.890ms、214,635/3.689ms → Home QPS +26.5%/+26.4%/+10.9%，延迟 -49.2%/-58.8%/-70.9%。UDP 同机构建单轮复测 q1000 281,723 QPS / 1.392ms / 0 lost，无回退。原始 `docs/benchmarks/home-tcp-blocking-0.1.9.json`、`home-tcp-blocking-validate-0.1.9.json`。
- 正确性：TCP 冷热（7.32ms→0.18ms 单连接）、AAAA/CNAME/MX（慢路径）/负响应/EDNS DO/混合大小写/ANY REFUSED(5)/截断 FORMERR(1)/12 条 pipelined 顺序全部通过；OpenWrt trust_ecs_client + ACL 10.0.0.88/32 TCP 完整 ECS 冷 4.07ms/热 0.33ms NOERROR，无/部分 ECS REFUSED(5)，面板日志 client_ip=10.0.0.88/source=cache；SIGTERM exit 0 + 缓存快照 133B。数据 `home-tcp-blocking-{correctness,ecs-log,protocol}-0.1.9.json`。
- 报告：`docs/performance-tcp-blocking-fastpath.md`、`docs/design.md` 第 11 节。

## 15. 0.2.0 wire-only 缓存 + 惰性日志摘要验证

- 实现：`CachedEntry` 删除常驻 `Message`/`LogSummary`，改为 `StoredWire::{Template,Raw}` + 惰性 `OnceLock` 无 EDNS 模板；慢路径/持久化/权重按需 `decode_message`/`bytes()`；`WireTemplate` 偏移改 `u16`、`question_end u16`、`from_wire_boxed` 零额外 clone；日志快路径只入队 `Arc<WireTemplate>`，后台解码/格式化。持久化 C02 格式未变。`alloc-probe` 特性 + 计数分配器 + `cache_bench` 仅测试构建启用。
- 测试/静态：`cargo test --locked` **92 passed**（新增 5 个缓存/EDNS/Raw/持久化测试与 fastpath 测试）；`cargo clippy --locked --all-targets -- -D warnings` 与 `--features alloc-probe` 均无警告。
- 微基准（12,000 条合成流量，release 测试构建，单线程计数分配器）：0.1.9 → 0.2.0：**2,482.0→732.6 B/条（-70.5%）**，EDNS 条目派生无 EDNS 模板后 832.8B（-66.4%）；分配次数 63.29→21.64/条（-65.8%）；插入 144,856→321,464 条/秒（+121.9%）；查询延迟 739.1→605.2ns（-18.1%）。原始 `docs/benchmarks/home-cache-wire-probe-0.2.0.json`。
- 实际 DNS（4 vCPU ARM64，19 域名，1.1.1.1，3 轮均值，全部 0 丢包）：UDP q100 **251,034/0.167ms**、q1000 **272,199/1.385ms**（Unbound4 4MiB 193,619/0.293ms、259,360/2.132ms；默认 q1000 216,759/0.564ms 丢 1475–1528/轮）；TCP q20 **105,804/0.085ms**、q200 **201,255/0.331ms**、q1000 **241,619/0.977ms**（Unbound4 80,872/0.178ms、163,076/0.821ms、222,398/3.406ms）。原始 `home-cache-wire-{udp,tcp}-0.2.0.json`。
- 正确性/差分：`cachev2_fast_correct.py`（A/AAAA/CNAME/MX/负应答/EDNS DO/混合大小写全部一致）；`cachev2_cross_edns.py`（EDNS 缓存→无 EDNS 客户端派生模板 AR=0/无 OPT、EDNS 再次命中 AR=1；无 EDNS 缓存→EDNS 客户端按原语义 AR=0）；UDP/TCP `trust_ecs_client`+ACL 10.0.0.88/32（冷热、无/部分 ECS REFUSED(5)、面板日志 client_ip/source）；TCP 12 条 pipelined 顺序与慢路径；协议边界；`SIGTERM` exit 0 + 快照 133B。数据 `home-cache-wire-{correctness,ecs,tcp-ecs,protocol,tcp-correctness,cross-edns}-0.2.0.json`。
- 报告：`docs/performance-cache-wire-0.2.0.md`、`docs/design.md` 第 12 节。

## 16. 尚未覆盖/说明

- 面板 HTTPS、广告过滤等不在 0.1.0 范围；当前验证容器没有运行 systemd，安装脚本的 systemd 单元写入/启动路径未在真实 systemd 主机上执行；已用 `--prefix --no-systemd --dns-port/--panel-port` 实测安装文件/配置生成，并用安装后的发布版二进制直接启动验证（见第 3 节）。
- 自动更新的“替换自身并 re-exec 重启”在单测与代码路径中已实现，端到端测试使用 `binary_path` 指向测试目标以避免测试进程自杀；真实主机上替换 `/usr/local/bin/NSGoGoGo-Home` 后 re-exec 行为需在安装环境验证。
- OpenWrt 版本未在真实 OpenWrt 路由器上安装测试（无 opkg/UCI/procd 环境）；ipk 格式、脚本语法、OpenWrt 默认配置、ECS 客户端还原与静态二进制均已验证，dnsmasq/UCI 自动集成逻辑需上真机首测确认。
- MIPS/MIPSel 路由器未提供二进制（ring 不支持）；OpenWrt `armv7` 二进制未在本机运行（arm64 主机），仅验证 ELF 格式与构建成功。
