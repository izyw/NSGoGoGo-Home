# NSGoGoGo Home 设计说明

## 1. 定位与独立性

NSGoGoGo Home 是独立于 NSGoGoGo 的软件产品：

- 独立 crate（`nsgogogo-home`）、独立二进制 `NSGoGoGo-Home`、独立版本号（从 `0.1.0` 开始）；
- 独立配置目录 `/etc/nsgogogo-home`、数据目录 `/var/lib/nsgogogo-home`、systemd 服务 `nsgogogo-home.service`；
- 独立发布渠道与更新清单（`dist/latest.json` 的 `platforms` 格式）；
- 源码级复用 NSGoGoGo 解析内核（自带源码，不通过路径依赖或运行时依赖 NSGoGoGo），按家庭网关需求新增 LAN 入口、账号面板、上游管理与自动更新。

## 2. 进程与组件

```
main.rs
 ├─ Config::load(config.toml)
 │    └─ home_settings::apply_to_config(home-settings.json)   // 面板设置优先
 ├─ AdminStore (data_dir/admin.json)                          // 默认 admin/admin
 ├─ Resolver  ← UpstreamPool / Router / DnsCache / EcsSettings / AccessControl / LocalHosts / Views / Metrics / QueryLog
 ├─ home_dns::run        UDP+TCP :53  (hickory Server + server::ForwardHandler)
 ├─ home_panel::serve    HTTP :3000  (home_panel.rs + assets/home.html)
 ├─ UpdateManager        后台调度（30s 唤醒检查到期）+ 手动 API
 ├─ StatsCollector       15s 采样累计指标 → 24h 环形历史（5760 点）
 └─ reload_loop          3s 轮询 config/home-settings/allow_file/规则文件特征 + 面板 Notify + SIGHUP
```

### 2.1 DNS 入口

- 监听 `home.listen:home.dns_port`（UDP 与 TCP 同一端口），由 `home_dns.rs` 绑定 `hickory_server::Server`。
- 使用与 NSGoGoGo 相同的 `ForwardHandler`：ACL 白名单、每 IP 令牌桶、前缀限速/动态封禁、单问题与
  ANY/AXFR/IXFR 拦截、TSIG 拒绝、转发到 `Resolver`。
- 局域网私有来源无 `ecs.fallback_subnet` 时不发送 ECS；缓存键按私有来源归并为无 ECS 分区，避免污染。
- 上游返回的 ECS scope 若超过发送前缀（非 RFC 7871 合规），将其钳制到发送前缀后按原客户端前缀缓存，并在入缓存前剥离响应中回显的 ECS 选项；避免同一客户端前缀每次重复回源，也不会把条目错误共享给更粗子网。
- OpenWrt 转发器模式：`home.trust_ecs_client = true` 时，仅当连接来源为回环且请求 EDNS 携带完整
  Client Subnet（IPv4 /32 或 IPv6 /128）时，将该 IP 作为有效客户端来源参与 ACL、限速、缓存键、查询日志；
  客户端 ECS 在出站前仍会被剥离并按有效来源重新生成。OpenWrt 打包通过 dnsmasq `add-subnet=32,128`
  启用（见 `openwrt/README.openwrt.md`）。
- 入口不提供递归解析；所有上游均为加密协议（DoH/DoH3/DoT/DoQ），每个上游使用固定 bootstrap IP，
  不依赖系统 DNS（除非面板保存新上游时留空 bootstrap 自动解析一次）。

### 2.2 分流与上游

- `Router::load`：`domestic_files` 为空时加载编译期内嵌的 `rules/domestic-domains.txt`（约 10.7 万条后缀），
  否则加载配置的外部文件；`router_overrides` 可强制指定国内/国外。
- `UpstreamPool` 按 `[groups] domestic / foreign` 构建两组；组内并发竞选（`upstream_max_parallel`）、
  EWMA 健康分/延迟降权、连续失败熔断、跨组回退（`router.fallback`）与 hedge。
- `home-settings.json` 转换为 `[[upstreams]]` + `[groups]`，上游名即唯一 `id`/`name`；新增加上游生成
  `u-<8位十六进制>` 名称，编辑保留原名称以延续运行统计对应的上游身份。

### 2.3 账号与会话

- `admin.json`：`username`、`salt_hex`（16B）、`hash_hex`（32B，PBKDF2-HMAC-SHA256，100,000 次迭代）、
  `iterations`、`updated_at`、`must_change`；文件权限 0600。
- 首次启动生成默认 `admin/admin` 且 `must_change=true`；登录页与概览页会提示修改。
- 会话：32 字节随机令牌（hex）→ 内存 `HashMap`，7 天有效期、剩余不足一半时滑动续期；Cookie
  `nsgogogo_home_session=...; Path=/; HttpOnly; SameSite=Lax; Max-Age=604800`。
- 登录失败：同一 IP 10 分钟窗口内 5 次失败锁定 60 秒；失败响应延迟 120 ms。
- 修改密码：校验当前密码 + 新密码长度 ≥ 6 且不同于当前密码；成功后仅保留当前会话（其他会话全部失效）。
- 服务重启/自更新重启后会话清空，需重新登录。

### 2.4 面板 HTTP 与 CSRF

- 轻量 HTTP/1.1 解析（最大请求头 16 KB、最大请求体 256 KB），支持 keep-alive；响应统一加
  `Cache-Control: no-store`、`X-Content-Type-Options: nosniff`、`X-Frame-Options: DENY`、
  `Referrer-Policy: no-referrer` 与 CSP。
- 所有 `POST` 请求要求 `X-Requested-With: nsgogogo-home`（跨站表单无法附加自定义头，配合 SameSite=Lax 防 CSRF）。
- 公开接口仅：`GET /`、`/logo.svg`、`/api/health`、`GET /api/session`、`POST /api/login`、`POST /api/logout`；
  其余 `/api/*` 均要求有效会话。

### 2.5 统计与查询日志

- `query_log`（默认启用、2000 条环形缓冲）由 `Resolver` 在每次解析结束记录：客户端 IP、域名、类型、RCODE、
  耗时、来源（cache/upstream/refused/error）、应答记录（最多若干条答案，超出标记 truncated）。
- 概览 `/api/overview` 基于最近缓冲计算 Top 域名/客户端/类型/响应码/来源；生命周期累计指标来自 `Metrics`。
- `StatsCollector` 每 15 秒记录 QPS（累计查询差值/时间）、命中率、servfail，最多保留 5760 点（24 小时）；
  图表接口按分钟窗口查询并等宽分桶降采样。
- 地理位置（可选）：开启 `geo_enabled` 后，应答 IP 批量发送到配置的 `geo_endpoint`，默认关闭。

### 2.6 热重载

- 监听文件特征（mtime 纳秒 + 长度）：`config.toml`、`home-settings.json`、`acl.allow_file`、`router.domestic_files`；
  另接收 `SIGHUP` 与面板 `Notify`（上游/更新设置保存后立即触发）。
- 任一变化：`Config::load`（合并设置文件）→ 构建 ECS/UpstreamPool/Router/ACL/Hosts/Views →
  `Resolver::apply_runtime` 原子替换；失败时保留旧运行时并记录错误日志。
- 不热重载项：DNS/面板监听地址与端口、数据目录、TLS、查询日志开关与容量、账号文件（账号 API 直接内存更新）等。
- 配置热重载同时同步 `UpdateManager` 的 enabled/manifest_url/auto_install，使手工编辑设置文件也生效。

### 2.7 自动更新状态机

```
         ┌──── 定时醒来(30s tick) / 设置变更 Notify ────┐
         ▼                                             │
  enabled && manifest_url && 到期? ──否──► sleep ◄──────┘
         │是
         ▼
   check_now(): busy guard → fetch manifest (≤512KB) → parse → pick arch → 比较版本
         │
         ├─ has_update && auto_install → apply_now()
         ▼
   apply_now(): 若尚无 has_update 先检查 → fetch manifest → 下载包(≤128MB)
         → SHA-256 校验 → 原子写 home-settings? (否) → 保存 .tar.gz 到 data_dir/updates
         → tar -xzf 解包 → 定位二进制(校验相对路径) → 备份 .previous → rename 替换
         → 若目标是当前可执行文件且 restart=true：0.9s 后 Notify 主进程 re-exec
```

- `check_now` / `apply_now` 共用 `AtomicBool` 忙锁，避免并发；`checking`/`applying` 状态供面板展示。
- 失败记录 `last_error`，定时任务失败也更新 `last_check_ms` 避免 30 秒循环重试。
- 更新成功后 `has_update=false`、`last_applied_version=<版本>`；替换自身时 `restart_required=true`。

### 2.8 安装与系统集成

- systemd 单元：`Restart=always`、`RestartSec=2`、`AmbientCapabilities=CAP_NET_BIND_SERVICE`、
  `CapabilityBoundingSet=CAP_NET_BIND_SERVICE`、`NoNewPrivileges=true`、`ProtectSystem=strict`、
  `ReadWritePaths=/var/lib/nsgogogo-home /usr/local/bin`（允许面板写数据和自更新替换二进制）、
  `ProtectHome=true`、`PrivateTmp=true`。
- 安装脚本生成配置时保留已有配置；`--prefix` 可用于测试/沙箱安装（配合 `--no-systemd`）。

## 3. 面板 API 摘要

认证：除公开接口外需 Cookie `nsgogogo_home_session`；`POST` 需 `X-Requested-With: nsgogogo-home`。
错误统一为 `{"ok":false,"code":"...","error":"..."}`，前端按 `code` 映射中英文。

| 方法与路径 | 说明 |
| --- | --- |
| `GET /` / `GET /logo.svg` | 单文件面板与图标 |
| `GET /api/health` | 存活探针：`{ok,status,service,version}` |
| `GET /api/session` | 当前登录态、默认密码标记、默认语言、版本 |
| `POST /api/login` | `{username,password}` → 设置会话 Cookie；401 `invalid_credentials`；429 `too_many_attempts` |
| `POST /api/logout` | 注销当前会话并清 Cookie |
| `POST /api/password` | `{current_password,new_password}` → 改密并使其他会话失效 |
| `GET /api/overview` | 统计卡、延迟分位、Top 排名、上游状态与统计、近 60 分钟采样、局域网 IP、规则数、更新摘要 |
| `GET /api/history?minutes=60&max_points=240` | 历史采样（15 秒间隔，最长 24 小时，服务端分桶降采样） |
| `GET /api/queries?limit=&search=&client=&type=&rcode=&source=` | 过滤后的最近查询记录（最多 2000 条缓冲） |
| `GET /api/queries/export` | 全量缓冲 CSV 下载 |
| `GET /api/upstreams` | 上游列表 + 实时统计 + 常用预设 |
| `POST /api/upstreams` | 新增/编辑 `{id?,group,protocol,address,bootstrap?,ecs?}`；自动补全地址、解析 bootstrap、校验、落盘、热重载 |
| `POST /api/upstreams/delete` | `{id}`；每组最后一个上游拒绝删除（`last_in_group`） |
| `POST /api/upstreams/reset` | 恢复内置默认四个上游 |
| `POST /api/upstreams/test` | `{group,protocol,address,bootstrap?,ecs?}`；对 `example.com A` 实测并返回 RCODE/延迟/应答 |
| `GET /api/update` | 更新状态 + 当前架构 |
| `POST /api/update/check` | 立即检查清单 |
| `POST /api/update/apply` | 下载/校验/替换/（必要时）重启 |
| `POST /api/update/settings` | `{enabled,manifest_url,auto_install}` → 写入 `home-settings.json` 并更新调度 |
| `GET /api/system` | 版本、架构、运行时长、路径、监听、规则/上游计数、查询日志与更新状态 |

## 4. 配置优先级与校验

- `config.toml` 提供 `[home] [acl] [ecs] [cache] [router] [router_overrides] [query_log] [performance] [update]`、
  默认 `[[upstreams]]` 与 `[groups]`。
- `home-settings.json`（由面板维护）存在时覆盖：`upstreams`、`groups`（仅 domestic/foreign，清空 custom/views）、
  以及 `update.enabled`、`update.manifest_url`、`update.auto_install`。
- 校验：`home.listen`/`panel_listen` 为合法 IP；DNS 与面板端口不同且非 0；`data_dir` 非空；`language ∈ {zh-CN,en}`；
  `update.interval_hours ∈ 1..=720`；清单 URL 为 http(s) 且含主机名；每个上游协议/地址/bootstrap 合法，
  国内/国外各至少一个；其余沿用 NSGoGoGo 的缓存、ECS、ACL、路由、hosts 校验。

## 5. 已知取舍与后续方向

- 当前版本聚焦“局域网明文入口 + 加密上游 + 国内外分流 + 面板/统计/日志 + 自动更新”及 OpenWrt 打包，未做广告过滤、
  DoH/DoT 局域网服务端、持久化日志、面板 HTTPS；这些可在后续版本通过新增 `home` 模块与面板页扩展。
- 查询统计基于内存缓冲（2000 条）+ 累计指标，重启后清零；对家庭规模足够，公共大规模场景应扩展持久化 TSDB。
- 自动更新未做代码签名（仅 SHA-256）；公共分发建议配合 HTTPS 与离线签名校验。

## 6. OpenWrt 打包

- 目录 `openwrt/`：`config.toml`（默认 `127.0.0.1:5335`、面板 3000、`trust_ecs_client=true`、缓存 2 万条/16MB、日志 1000 条、不写 flash、默认不自动安装更新）、`nsgogogo-home.init`（procd）、`nsgogogo-home-setup`（dnsmasq apply/revert/status，以及直连模式 apply-direct/revert-direct）、`postinst`/`prerm`、`install-openwrt.sh`、`mk-ipk.py`、`build-openwrt.sh`、`README.openwrt.md`。
- dnsmasq 保留 LAN 53 / DHCP / 本地域名，所有上游转发到 `127.0.0.1:<dns_port>`；通过 `addsubnet=32,128`（UCI，新版本）或 `/etc/dnsmasq.conf` 的 `add-subnet=32,128` 附带客户端 ECS；安装前备份 `/etc/config/dhcp` 与 `/etc/dnsmasq.conf`，卸载/`revert` 恢复。
- `.ipk`：纯 Python 生成 `ar(debian-binary, control.tar.gz, data.tar.gz)`，数据布局 `/usr/bin/nsgogogo-home`、`/usr/bin/nsgogogo-home-setup`、`/etc/init.d/nsgogogo-home`、`/etc/nsgogogo-home/config.toml`（conffile）、`/etc/nsgogogo-home/data`。按 OpenWrt 架构名生成多个 control 变体（aarch64_cortex-a53/a55/a72/generic、arm_cortex-a7/a15_neon-vfpv4、x86_64）。
- 通用 tar.gz 作为 apk 版 OpenWrt（25+）/手动安装和自动更新载体；`dist/openwrt/latest.json` 的 platforms 键为 `x86_64`、`aarch64`、`armv7`，与 `current_arch()` 对齐。
- 架构限制：`ring` 加密库不支持 MIPS 后端，因此不构建 MIPS/MIPSel 二进制。

## 7. 0.1.3 性能机制：UDP 分片与异步查询日志

- **UDP 多 socket（SO_REUSEPORT）**：`home.udp_workers`（默认 0=自动，CPU 核数限制 1–4；可配 1–8）在 `home_dns.rs` 为局域网明文 UDP 创建多个 `SO_REUSEPORT` socket（每个尝试设置 2 MiB 收包缓冲，受内核 `rmem_max` 限制），交给 hickory `Server` 分别注册；每个 socket 有独立读循环，内核按四元组把查询分摊到不同读循环，解决单 UDP 读循环在 4 核/高并发下的瓶颈。绑定失败自动回退单 socket。TCP 仍为单监听（实测 0.1.2 已可达 145k QPS）。
- **查询日志异步化**：`QueryLog::record` 热路径只把轻量 `LogEvent`（qname `Name` 克隆、qtype、应答 `Message` 克隆或错误串、cache_hit、来源、时间、耗时）`try_send` 到有界 `sync_channel`（容量 `max_entries*4` 限制 1024–16384），队列满则丢弃新日志并原子计数；独立 `nsgg-qlog` 线程完成 qname 规范化、RCODE/应答格式化、地理位置入队与环形缓冲写入（互斥锁只在后台线程持有）。`entries_owned/entries_json_since` 读取前 `flush()` 等待队列排空，保证面板可见最新记录且测试确定性。高并发下若日志线程跟不上会丢弃（不阻塞解析），家庭正常流量不丢。
- **实测（4 vCPU ARM64 回环、同一上游 1.1.1.1、19 个稳定 TTL 域名、缓存命中、dnsperf UDP 8s/TCP 6s）**：0.1.3 查询日志+统计开启时 UDP 146,931 QPS、TCP 141,760 QPS、单客户端 P50 0.061 ms、RSS 34.8→38.9 MiB（峰值 42.8 MiB）；同轮 MosDNS v5.3.4 102,832/114,061 QPS，SmartDNS 48.5 82,617/72,988 QPS。0.1.2 旧版 UDP 85,802 → 0.1.3 约 +71%；旧版 8s 压测约 200 万条日志在 0.1.3 中全部处理（`newest_id` 与查询总数一致，无丢弃）。

## 8. 0.1.4 最快 IP 选路与缓存退出策略

- `[fastest_ip]`（顶层配置，默认 `enabled=false`）：`Resolver` 在 `resolve_miss` 上游成功与后台刷新写缓存前调用 `apply_fastest_ip`；仅对查询类型为 A/AAAA、应答含 ≥2 个同类型公网候选 IP 生效；对 `ip × ports`（默认 `[443,80]`）并发 TCP connect，最先成功者胜出（`JoinSet` + 整体 `timeout_ms=300` 预算），全部失败/超时保持原应答。0.1.6 起移除 `mode` 字段与 only/top2，固定 **reorder**：将胜出记录移到首条同类型 A/AAAA 记录位置，其余候选与 CNAME 保留；结果随应答缓存，缓存命中不探测。旧配置残留 `mode` 会被 TOML 忽略。配置校验：ports 1–4 个非零、timeout 50–2000ms、max_candidates 2–16；热重载随 `apply_runtime` 更新。
- 过期缓存：`StalePolicy` 默认改为 `Immediate`（过期立即回旧值 + 后台刷新；`Verify`/`Failure` 保留可选）。实测 `verify` 在断上游时每次等 200ms，`immediate` 为 0.4ms；后台刷新已有每 key 5s 最小间隔与并发信号量限制。
- SIGTERM 优雅退出：`main` 的 `shutdown_signal()` 合并处理 Ctrl-C 与 SIGTERM（Unix `signal(SignalKind::terminate())`），退出路径统一保存 `cache.persist_path` 快照（原子写 0600）后退出码 0；解决 systemd/procd 停服不落盘的问题。缓存快照仍只保存未过期条目。

## 9. 0.1.7 UDP 缓存命中快路径（P0–P3）

```
UDP 收包 (hickory-server handle_udp，每 socket 一个任务)
  └─ handler.fast_udp_response(raw, src) ──None──▶ 原异步路径（decode → spawn → Resolver → encode）
       │ Some(wire_reply)
       ├─ parse_fast_query：栈上 qname 小写、EDNS/ECS（完整 /32、/128）解析；非 A/AAAA/异常 → None
       ├─ Resolver::fast_udp_reply：
       │    Views/hosts/隧道/EDNS padding/混合 ECS 分组 → None
       │    ACL allowed、rate_limit_effectively_unlimited 时跳令牌桶；否则 check_rate
       │    Cache::fast_lookup_fresh：精确 ECS key → 逐级超网 scope；新鲜直接返回 Arc 模板/日志摘要
       │    预取窗口触发 → None（交原路径）
       │    build_fast_reply：复制模板 + 修补 ID/flags/客户端 question 原始字节/按 elapsed 扣 TTL
       │    指标 + QueryLog::record_fast_hit（Arc 摘要；shedding 时一次 AtomicBool 读取即返回）
       └─ UdpStream::send_raw（直接 send_to，不经过 outbound channel）
```

- **缓存条目元数据**：`CachedEntry` 除 `Message` 外保存 `wire_no_edns`/`wire_with_edns`（`WireTemplate{bytes, ttl_offsets, question_end}`）与 `log_summary`（`Arc<LogSummary>`）；插入/持久化加载时构建，模板解析严格失败即 `None` 回退。
- **查询日志**：`LogEvent::Query` 使用 `CompactAnswer` 紧凑记录；`nsgg-qlog` 后台线程格式化并维护 ring；过载 shedding：worker 检测到积压批 ≥64 或队列满 → 置 `shedding` + 200ms 丢弃（保留 Flush/快照语义），家庭正常流量不受影响。
- **配置**：无新增必填配置；所有旧配置自动生效，异常或复杂配置自动回退原路径。

## 10. 0.1.8 UDP 阻塞共享 socket + recvmmsg/sendmmsg 数据面

- `home_dns.rs`：仅创建一个阻塞 `std::net::UdpSocket`（4 MiB 收发缓冲），`udp_workers` 个 OS 线程通过 `Server::register_blocking_socket_shared` 共享；内核按实时到达唤醒等待线程（避免 SO_REUSEPORT 固定哈希冷热不均与 Tokio async 调度延迟）。
- `vendor/hickory-server/src/server/mod.rs::spawn_blocking_udp`：
  - 每线程 `recvmmsg(MSG_WAITFORONE)` 最多批收 16 包；`recv_iovs`/`recv_msgs`/`sockaddr_storage` 复用；
  - 对每包 `handler.fast_udp_response_into(raw, src, &mut reply_bufs[i])`（Home 实现：`Resolver::fast_udp_reply_into` → `build_fast_reply_into`，写入线程复用输出 Vec，命中零分配）；
  - 命中回包收集后 `sendmmsg` 批量发送（处理部分发送/`EINTR`）；命中与慢路径均从同一 socket 发出；
  - 未命中/不支持报文复制为 `Vec<u8>`，`runtime.spawn` 调 `ServerContext::handle_request`，用 `CaptureResponseHandler`（实现 `ResponseHandler`，调用 `MessageResponse::encode(Protocol::Udp)` 捕获字节）回传；完整保留 hickory header 校验、AccessControl、错误响应与 ForwardHandler 的 ACL/限速/日志/Resolver 逻辑；TCP 仍由 hickory listener 异步处理。
- `RequestHandler` 新增 `fast_udp_response_into` 默认方法（默认委托 `fast_udp_response` 并复制）；旧 Tokio `handle_udp` 保留用于非 Home 场景。
- 实测：q100 约 250k QPS/0.167ms，q1000 约 280k QPS/1.217ms（0 丢包）；Unbound4 在 4MiB rcvbuf 0 丢包下 257k/2.158ms；Unbound 默认 0.56ms 来自 212KiB rcvbuf 溢出丢 0.12% 包（`UdpRcvbufErrors==lost`）。详见 `docs/performance-udp-blocking-batch.md`。


## 11. 0.1.9 TCP 阻塞连接线程 + wire 快路径

- `home_dns.rs`：Tokio `TcpListener` 仅 accept；连接 `into_std()`、`TCP_NODELAY`、4 MiB 收发缓冲；每连接一个 `nsgg-tcp` OS 线程（512 KiB 栈，`MAX_TCP_CONNECTIONS=256`，读超时 5s/写 10s；accept 错误 10ms 退避）。16 KiB `BufReader` 读 2 字节长度+查询，复用 query/reply/frame；命中 `Resolver::fast_tcp_reply_into`（`build_fast_reply_into_limit` max 65535）→ 单次写长度+wire，pipelined 顺序保持。
- 慢路径：`Server::capture_handle()` 返回 `RequestCapture<ForwardHandler>`；连接线程将原始查询交给 Tokio `runtime.spawn(capture.handle_tcp_to_bytes(raw, src))` 并 `sync_channel` 等结果（15s），按顺序写回。`RequestCapture` 调用原 `ServerContext::handle_request(..., Protocol::Tcp, CaptureResponseHandler{protocol:Tcp})`，完整保留 hickory 解码/错误响应/AccessControl 与 ForwardHandler ACL/限速/日志/Resolver。
- `RequestHandler` 新增 `fast_tcp_response[_into]` 默认方法并在 vendored `handle_tcp` 异步连接循环加 hook；Home 阻塞 TCP 线程直接调用 resolver 快路径。
- 实测（4 vCPU 空闲，19 域名，3 轮均值）：Home TCP q20 93,617/0.100ms、q200 197,338/0.367ms、q1000 237,942/1.073ms 0 丢包；Unbound4 73,997/0.197ms、156,178/0.890ms、214,635/3.689ms。详见 `docs/performance-tcp-blocking-fastpath.md`。


## 12. 0.2.0 wire-only 缓存 + 惰性日志摘要

- 背景：0.1.9 的 `CachedEntry` 同时常驻 parsed `Message`、`wire_with_edns/wire_no_edns` 模板和 `log_summary`，单条 4 答案 A 响应仅 `Record` 就约 1 KiB；对照 Cloudflare 2026-08「100TB DNS cache」文章改为 wire-first。
- `StoredWire`（`src/cache.rs`）：`Template(Arc<WireTemplate>)` 或 `Raw(Box<[u8]>)`（无法解析布局时的慢路径回退）；`CachedEntry` 删除 `message` 与 `log_summary`，保留 `wire`、惰性 `wire_no_edns: OnceLock<Option<Arc<WireTemplate>>>`、时间/TTL/热度计数/negative。慢路径 `decode_message()`、持久化/权重直接用 canonical wire；快路径模板复制不变。
- 无 EDNS 模板：原响应无 EDNS 时预填 canonical 模板（同一 Arc）；含 EDNS 时首次被无 EDNS 客户端命中才 `decode_message` → `edns=None` → 新模板并缓存，未命中不占第二份模板。
- `WireTemplate`（`src/fastpath.rs`）：`ttl_offsets: Box<[(u16,u32)]>`（每偏移 8B，旧为 16B）、`question_end: u16`、拒绝 >65535 wire；`from_wire_boxed` 复用 `Box<[u8]>`；`bytes()`/`decode_message()`/`without_edns()`。持久化格式保持 C02 不变（仍写 canonical wire，旧快照兼容）。
- 查询日志（`src/querylog.rs`）：删除 `LogSummary`/`summarize_response`；`FastCacheHit` 改携带 `Arc<WireTemplate>`，`record_fast_hit` 仅入队 Arc + 元数据；后台 `nsgg-qlog` 记录 FastHit 时才解码、扣 elapsed、格式化 `QueryEntry`；shedding 不变。
- 微基准：`alloc-probe` Cargo 特性 + `src/alloc_probe.rs` 计数分配器 + `src/cache_bench.rs`（12,000 条合成流量，默认不编译）。0.1.9→0.2.0：2,482.0→732.6 B/条（-70.5%，EDNS 条目派生后 832.8B/-66.4%）、分配 63.29→21.64/条（-65.8%）、插入 144,856→321,464/s（+121.9%）、缓存查询 739.1→605.2ns（-18.1%）。
- 实测 DNS（3 轮均值，0 丢包）：UDP q100 251,034/0.167ms、q1000 272,199/1.385ms（Unbound4 4MiB 193,619/0.293ms、259,360/2.132ms）；TCP q20 105,804/0.085ms、q200 201,255/0.331ms、q1000 241,619/0.977ms（Unbound4 80,872/0.178ms、163,076/0.821ms、222,398/3.406ms）。详见 `docs/performance-cache-wire-0.2.0.md`。
