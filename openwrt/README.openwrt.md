# NSGoGoGo Home · OpenWrt 版

同一套 NSGoGoGo Home 内核（LAN 明文 DNS 入口 → 国内/国外分流 → DoH/DoH3/DoT/DoQ 加密上游或 UDP/TCP 明文上游 + 可视化管理面板）
的 OpenWrt 打包版本：包含 procd 服务脚本、dnsmasq 自动集成/还原、OpenWrt 默认配置、
按架构打包的 `.ipk` 与通用安装 tar.gz。

## 支持架构

| 包架构（build 脚本 arch） | 生成的 OpenWrt ipk Architecture | 典型设备 |
| --- | --- | --- |
| `x86_64` | `x86_64` | x86 软路由 / 虚拟机 |
| `aarch64` | `aarch64_cortex-a53`、`aarch64_cortex-a55`、`aarch64_cortex-a72`、`aarch64_generic` | MT7981/MT7986（Filogic）、IPQ807x/60xx、RK3399 等 ARM64 路由器 |
| `armv7` | `arm_cortex-a7_neon-vfpv4`、`arm_cortex-a15_neon-vfpv4` | 常见 32 位 ARMv7 路由器 |

> **不支持 MIPS / MIPSel（如 MT7621 的 mipsel_24kc）**：程序使用 rustls + ring 作为 TLS/加密后端，
> `ring` 不提供 MIPS 后端，无法交叉编译出可用的 MIPS 二进制。若你的路由器是 mipsel 平台，
> 可考虑在局域网内另一台 x86_64 / ARM64 设备（NAS、小主机、软路由）上运行 NSGoGoGo Home。
> 另：本版本不提供 LuCI 应用，直接使用内置 Web 面板（默认 `:3000`）；不包含广告过滤/DHCP 服务。

> 0.2.1 起网页面板与 Windows/Linux 版共用同一个**“配置与调试”**页（`assets/home.html` 内嵌）：可查看运行诊断、实时日志、修改完整 `config.toml`（保存前校验并热重载；监听地址/端口、缓存、查询日志等修改会提示重启），并保留原有上游/查询日志/更新/设置页面。OpenWrt 下不显示 Windows 专用的开机自启与网页重启按钮；修改监听/网页端口后请执行 `/etc/init.d/nsgogogo-home restart`。

## 它是怎么接进 OpenWrt 的

OpenWrt 的 53 端口默认由 dnsmasq 占用（负责 DHCP 和 `.lan` 本地域名）。为了不破坏 DHCP 与本地解析，
OpenWrt 版默认这样工作：

```
局域网设备（DNS = 路由器 IP，端口 53）
        │
        ▼
dnsmasq :53（DHCP + 本地主机名 + .lan 解析）
        │  转发所有上游查询到 127.0.0.1:5335
        │  通过 add-subnet=32,128 附带客户端 ECS（真实客户端 IP）
        ▼
NSGoGoGo Home 127.0.0.1:5335
        │  用 ECS 还原真实客户端 IP（ACL/限速/缓存分区/查询日志）
        │  国内域名后缀 → 国内上游组；其余 → 国外上游组
        ▼
DoH / DoH3 / DoT / DoQ 加密上游（固定 bootstrap IP）
```

- 安装脚本 `/usr/bin/nsgogogo-home-setup apply` 会自动备份现有 dnsmasq 配置并应用：
  - `dhcp.@dnsmasq[0].noresolv=1`（不再使用 WAN 下发 DNS）
  - 清空原有 `server` 列表并加入 `127.0.0.1#<DNS 端口>`（默认 5335）
  - 新版本 dnsmasq（init 支持 `addsubnet`，OpenWrt 24.10+）设置 `addsubnet=32,128`；
    旧版本则向 `/etc/dnsmasq.conf` 追加 `add-subnet=32,128`
  - 重启 dnsmasq
- 原配置备份在 `/etc/nsgogogo-home/backup/`；卸载时 `prerm` / `--uninstall` 会恢复。
- 程序只监听 `127.0.0.1:5335`，外部无法直接访问；dnsmasq 继续监听 LAN 53 并负责 DHCP/本地域名。
- 若 dnsmasq 不支持 add-subnet 或未生效，DNS 解析仍正常，只是面板「查询日志/客户端排行」中的客户端 IP 会显示为 `127.0.0.1`。

## 可选：直连模式（Home 直接监听 LAN 53，配合 Passwall / Clash Meta 等）

默认模式（方法一）是 `dnsmasq:53 → Home:5335`，兼容性最好但多一层转发，而且 Passwall 等代理软件的 DNS 劫持规则会先截走 LAN 的 53 端口。
如果路由器已经运行 Passwall（或 OpenClash / Clash Meta 等透明代理），希望 **Home 成为唯一的 DNS 查询出口**、国内直连运营商/公共 UDP/TCP DNS、国外经透明代理走加密上游，可使用直连模式（方法二）：

```
局域网设备/路由器本机 → Home（路由器 LAN IP:53，直接接收）
        │  .lan / home.arpa / 私有 PTR → local_forward → 127.0.0.1:53（dnsmasq 本地解析）
        │  国内域名 → 国内上游（可加 UDP/TCP 明文运营商 DNS，直连最快）
        │  国外域名 → 国外加密上游（Home 的出站流量被 Passwall 本机透明代理接管）
```

执行与恢复：

```sh
nsgogogo-home-setup apply-direct    # 启用直连模式
nsgogogo-home-setup status          # 查看 nft 表 / 监听 / 备份状态
nsgogogo-home-setup revert-direct   # 恢复执行前的配置
```

脚本会自动完成并备份原配置（`/etc/nsgogogo-home/backup/direct/`）：

1. `config.toml`：`[home] listen` 改为路由器 LAN IP，`dns_port = 53`，写入 `[local_forward]`（默认 `.lan`、`home.arpa`、`local`、私网 IPv4/ULA 反向 PTR，转发到 `127.0.0.1:53`）；
2. dnsmasq：只监听 `127.0.0.1:53`（继续提供 DHCP），上游设为 `<LAN_IP>#53`，并用 `local=/.../` 避免本地域名被再次转回；
3. nftables 两条 `priority -2` 规则（比 Passwall 的 `dstnat -101` / `output -1` 更早）：
   - LAN 接口 `dport 53` → `redirect to :53`：LAN 的 DNS 直接落到 Home，不再被 Passwall 劫持到 11400；
   - 本机 `oif lo dport 53` → `redirect to :53`：避免 Passwall 的 `nat_output` 把本机对 LAN IP:53 的查询改端口到 11400；
4. 写入 fw4 include（`firewall.nsgg_dns_preempt`），重启防火墙后规则仍然生效。

**Passwall 配合要点**（不同版本界面略有差异，核心是不要抢 53）：

- 基本设置：开启透明代理和 **本机代理（localhost_proxy，允许代理路由器自身出站流量）**；TCP/UDP 代理模式都选「代理」（国外 DoH3/DoQ 走 UDP，若不代理 UDP 会直连失败；只用 DoH/DoT 时 TCP 代理即可）。
- DNS 设置：**关闭「DNS 重定向」**（`dns_redirect=0`）；DNS 分流保持 `dnsmasq` 即可。若界面允许把直连 DNS / 远程 DNS 改成自定义地址，可统一填 `<路由器LAN IP>:53`（或 `<路由器LAN IP>`，端口 53）；若远程 DNS 只接受公网 IP，保留默认也不影响——DNS 重定向关闭后 LAN 与路由器实际都经 dnsmasq → Home 解析，Passwall 自带的 11400 端口不再被使用。
- 不要同时开启其他「DNS 劫持 / 覆盖 dnsmasq 上游」选项；若使用 OpenClash/AdGuardHome 等其他 DNS 组件，同样关闭其 53 劫持，必要时把上游指向 `<路由器LAN IP>#53`。
- 开启后可用 `nsgogogo-home-setup status` 查看 `nft` 表 `nsgg_dns_preempt`、`dnsmasq server` 和 `mode`；升级插件/重载防火墙后 fw4 include 会自动重建规则。
- 说明：本模式会修改 DNS 监听与防火墙规则，建议先在可回退环境验证；直连模式启用后，后续 `opkg` 升级/卸载脚本会自动沿用/恢复该模式（备份目录存在时 `apply` 会重新应用直连模式）。

### 上游支持 UDP / TCP 明文 DNS 与独立代理

- 每个上游的 `protocol` 支持 `doh`、`doh3`、`dot`、`doq`，以及新增的 **`udp`**、**`tcp`** 明文协议；国内上游可填运营商/公共 DNS，如 `223.5.5.5:53`、`119.29.29.29:53`，省去 TLS 握手，延迟最低。
- 配置写法：`protocol = "udp"` 或 `"tcp"`，`host = "223.5.5.5:53"`（也可以是 `IP` 带默认 53 端口；UDP 返回 TC 截断响应时会自动用 TCP 重试）。
- Web 面板「上游」页可直接新增 UDP/TCP 上游，协议下拉已包含 UDP/TCP；明文上游只支持直连。
- **每个上游独立代理**：DoH 上游面板提供「代理方式」下拉：不用代理（直连）/ 用 Passwall（自动填 `socks5h://127.0.0.1:1070`）/ Clash（7890）/ Clash Verge（7897）/ v2rayN（10808）/ 自定义；配置该字段后该上游只走代理解析/连接（不会回退直连或系统代理）。当前仅 DoH 上游支持代理，UDP/TCP/DoT/DoQ 暂不支持。
- 配置示例：国内加入运营商 UDP 直连 + 保留一个 DoH 兜底；国外 DoH 可分别填写各自的 `proxy`（例如 Passwall 本地 SOCKS 端口 `socks5h://127.0.0.1:1070`），也可以在 Passwall 开启本机透明代理时留空直连，由 Passwall 在出口接管。

## 安装

### 方式一：一键在线安装（推荐）

在路由器 SSH 中执行：

```sh
wget -qO- https://raw.githubusercontent.com/izyw/NSGoGoGo-Home/main/openwrt/install-online.sh | sh
```

若 `wget` 不可用，可把 `wget -qO-` 换成 `curl -fsSL` 或 `uclient-fetch -qO-`（URL 不变）。

脚本会自动识别架构（`x86_64` / `aarch64` / `armv7`；不支持 MIPS/MIPSel），下载最新发布包并校验 SHA-256：

- 检测到 `opkg` 且架构有对应 ipk 时，自动通过 `opkg install` 安装（同版本已安装时自动尝试 `--force-reinstall`）；
- OpenWrt 25+（apk）或无对应 ipk 时，使用通用 `tar.gz` 安装脚本；
- 保留已有 `/etc/nsgogogo-home/config.toml`、账号与数据；完成后自动配置 dnsmasq 转发并启动服务。

可选：`... | sh -s -- --tar-only` 强制使用通用 tar.gz；`... | sh -s -- --help` 查看脚本说明。

### 方式二：`.ipk`（OpenWrt 23.05 / 24.10 等使用 opkg 的版本）

在构建产物 `dist/openwrt/` 中选择与路由器架构匹配的 ipk（用 `cat /etc/openwrt_release` 或
`opkg print-architecture` 查看架构，如 `aarch64_cortex-a53`）：

```sh
# 上传到路由器后（示例：aarch64_cortex-a53）
opkg install nsgogogo-home_0.1.1-1_aarch64_cortex-a53.ipk
```

`postinst` 会自动：
1. 创建 `/etc/nsgogogo-home/data`（持久 overlay 目录）；
2. 启用并启动 `nsgogogo-home` 服务（procd）；
3. 调用 `nsgogogo-home-setup apply` 配置 dnsmasq 转发并备份原配置；
4. 打印面板地址。

安装后打开 `http://<路由器IP>:3000/`，默认账号 **admin / admin**，登录后请立即在「设置」修改密码。
> 0.2.5 起所有平台面板默认端口统一为 `3000`；升级时旧默认值 `8080` 会自动迁移为 `3000`（如需保留请在配置中改回并重启服务）。
查看服务日志：`logread -e nsgogogo-home` 或 `logread | grep nsgogogo`。

卸载（会自动恢复 dnsmasq 原配置并停止服务）：

```sh
opkg remove nsgogogo-home
```

> 卸载/升级行为：升级时 `prerm` 不恢复 dnsmasq（避免升级瞬间断网），`postinst` 会重新应用；
> 卸载时恢复备份的 `/etc/config/dhcp` 与 `/etc/dnsmasq.conf`，并重启 dnsmasq。
> 若你之后手动改过 DNS 相关配置，卸载前请先自行确认是否还需要恢复备份（备份目录 `/etc/nsgogogo-home/backup/`）。

### 方式三：通用 tar.gz（OpenWrt 25+ 使用 apk 的新版本，或手动安装）

```sh
tar xzf NSGoGoGo-Home-0.1.1-openwrt-aarch64.tar.gz
cd NSGoGoGo-Home-0.1.1-openwrt-aarch64
./install-openwrt.sh
```

同样会自动安装到 `/usr/bin/nsgogogo-home`、`/etc/init.d/nsgogogo-home`、`/usr/bin/nsgogogo-home-setup`，
写入默认配置（已有配置则保留）并执行 dnsmasq 集成。卸载：`./install-openwrt.sh --uninstall`。

### 方式四：手动配置 dnsmasq（排错/自定义用）

如果自动集成未生效，可手动执行：

```sh
uci set dhcp.@dnsmasq[0].noresolv='1'
uci -q delete dhcp.@dnsmasq[0].server
uci add_list dhcp.@dnsmasq[0].server='127.0.0.1#5335'
# 以下二选一：新版本 UCI 支持 addsubnet，旧版本写 /etc/dnsmasq.conf
uci set dhcp.@dnsmasq[0].addsubnet='32,128'
# 或：echo 'add-subnet=32,128' >> /etc/dnsmasq.conf
uci commit dhcp
/etc/init.d/dnsmasq restart
```

`/usr/bin/nsgogogo-home-setup status` 可查看当前转发/ECS/服务状态；`... revert` 恢复安装前配置。

## 文件布局

| 路径 | 说明 |
| --- | --- |
| `/usr/bin/nsgogogo-home` | 静态 musl 二进制（约 9.4 MB，安装后占用 flash） |
| `/usr/bin/nsgogogo-home-setup` | dnsmasq 集成脚本：`apply` / `revert` / `status` |
| `/etc/init.d/nsgogogo-home` | procd 服务（`respawn` 自动拉起，`start/stop/restart/reload/enable`） |
| `/etc/nsgogogo-home/config.toml` | 主配置（OpenWrt 默认：`127.0.0.1:5335`、面板 `0.0.0.0:3000`、`trust_ecs_client=true`） |
| `/etc/nsgogogo-home/data/` | 持久数据：`admin.json`（0600，账号）、`home-settings.json`（0600/640，面板保存的上游/更新设置） |
| `/etc/nsgogogo-home/backup/` | dnsmasq 原配置备份（安装后存在；恢复后移除） |
| `/usr/share/doc/nsgogogo-home/` | 本说明与 LICENSE |

服务管理：

```sh
/etc/init.d/nsgogogo-home status
/etc/init.d/nsgogogo-home restart
/etc/init.d/nsgogogo-home enable / disable
```

## OpenWrt 默认配置差异（相对独立版）

完整文件见 `config.toml`：

- `[home] listen="127.0.0.1"`, `dns_port=5335`, `trust_ecs_client=true`：仅由本机 dnsmasq 访问；
  通过回环 + 完整 ECS（`/32`、`/128`）还原真实客户端 IP。**请勿在未同步修改 dnsmasq 的情况下把端口/地址改掉。**
- `[acl] allow=[]`：因为只监听回环，外部无法直连；ACL 判定使用还原后的真实客户端 IP（放行所有 LAN 客户端，
  兼容 IPv4 私网与 IPv6 公网地址）。如果你把 `listen` 改为 `0.0.0.0` 或 `::`，请务必把 `allow` 改为私网网段白名单。
- `[cache] max_entries=20000`, `max_bytes=16MB`，**不写 flash**（不配置 `persist_path`）；内存紧张的设备可再调小。
- `[query_log] max_entries=1000`，仅内存，不持久化。
- `[performance] edns_padding=false`，降低路由器 CPU 开销。
- `[update] enabled=true`, `manifest_url=""`, `auto_install=false`：默认不自动替换 `/usr/bin/nsgogogo-home`
  （避免与 opkg/覆盖层空间冲突）；可在面板「更新」页配置 OpenWrt 更新清单地址后手动更新，或自行打开自动安装。

## 自动更新（OpenWrt 专属清单）

`openwrt/build-openwrt.sh` 会生成：

- `dist/openwrt/NSGoGoGo-Home-<版本>-openwrt-{x86_64,aarch64,armv7}.tar.gz` + `.sha256`
- `dist/openwrt/nsgogogo-home_<版本>-1_<OpenWrt架构>.ipk` + `.sha256`
- `dist/openwrt/latest.json`（`platforms` 键为 `x86_64` / `aarch64` / `armv7`，结构同独立版更新清单）
- `dist/openwrt/sha256sums.txt`

把 tar.gz 与 `latest.json` 放到 HTTPS 静态站点（构建时设置 `OPENWRT_UPDATE_BASE_URL=https://…/openwrt`），
然后在面板「更新」页填入 `latest.json` 地址并保存即可检查/更新。更新过程与独立版一致：
下载 → SHA-256 校验 → 解包 → 备份旧二进制为 `/usr/bin/nsgogogo-home.previous` → 原子替换 → re-exec 重启；
会话失效需重新登录。注意自动更新替换的是 `/usr/bin/nsgogogo-home`，opkg 数据库中记录的仍是旧版本，
后续若用 opkg 升级可能覆盖；对版本一致性要求高时请改用 `opkg install` 新包。

## 资源与性能提示

- 安装后约占 **9–11 MB flash**（二进制，按架构不同）；运行内存（RSS）通常约 20–45 MB，视缓存与查询日志量而定。
- 建议 128 MB 及以上内存的设备；64 MB 内存设备可把 `[cache] max_entries` 降到 5000、`max_bytes` 到 4 MB，
  `[query_log] max_entries` 降到 300。
- 首次启动会生成内嵌的 10.7 万条国内域名后缀表（在内存中，不额外占用 flash），启动耗时约 1 秒量级。
- 出站仅使用加密 DNS（DoH/DoH3/DoT/DoQ），每个上游使用固定 bootstrap IP，不依赖路由器系统 DNS。

## 排错

| 现象 | 排查 |
| --- | --- |
| 局域网无法解析 | `/etc/init.d/nsgogogo-home status`、`logread -e nsgogogo`、`/usr/bin/nsgogogo-home-setup status`；确认 dnsmasq 已配置 `server=127.0.0.1#5335`、`noresolv=1`；`nslookup example.com 127.0.0.1` 与 `nslookup -port=5335 example.com 127.0.0.1` 对比 |
| 面板打不开 | 确认 `http://<路由器IP>:3000/`、防火墙 LAN 区放行 3000（默认 LAN 内可访问）；不要在 WAN 区放行面板端口；检查 `config.toml` 的 `panel_listen/panel_port` |
| 查询日志客户端全是 127.0.0.1 | dnsmasq 未发送 ECS：`/usr/bin/nsgogogo-home-setup status` 查看 `addsubnet` 或 `/etc/dnsmasq.conf` 的 `add-subnet=32,128`；执行 `apply` 重新配置；确认 `config.toml` 中 `trust_ecs_client=true`；dnsmasq 版本需 ≥ 2.56 |
| 53 端口冲突/被劫持 | 停用其它 DNS 方案（AdGuard Home、https-dns-proxy、smartdns、PassWall 的 DNS 劫持等）；`netstat -lntup | grep :53` 查看占用 |
| 安装后 DNS 异常想回退 | `/etc/init.d/nsgogogo-home stop && /usr/bin/nsgogogo-home-setup revert`（恢复安装前 dnsmasq 配置）；或直接 `opkg remove nsgogogo-home` |
| 路由器运行内存不足 | 调小 `config.toml` 中 `[cache]` 与 `[query_log]` 限额并 `/etc/init.d/nsgogogo-home restart` |

## 从源码构建 OpenWrt 包

```sh
# 依赖：Rust 目标 x86_64/aarch64-unknown-linux-musl、armv7-unknown-linux-musleabihf；
#       armv7 交叉编译器（默认 /opt/musl-cross/armv7l-linux-musleabihf-cross，可用 ARM_CROSS 覆盖）
./openwrt/build-openwrt.sh                      # 构建 x86_64 + aarch64 + armv7
# 只构建部分架构：
./openwrt/build-openwrt.sh aarch64
# 指定更新清单发布 URL：
OPENWRT_UPDATE_BASE_URL=https://example.com/nsgogogo-home/openwrt ./openwrt/build-openwrt.sh
```

脚本可复用 `CARGO_TARGET_DIR`（例如父项目的 target 缓存）加速；只读源码、不修改系统文件。
