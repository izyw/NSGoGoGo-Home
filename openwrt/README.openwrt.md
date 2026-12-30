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

## 搭配 Passwall / OpenClash 的 DNS 分流（推荐步骤）

先记住：国内上游保持直连；**国外分组里的 DoH 上游**在面板「代理方式」里选对应代理预设。Home 与代理插件装在同一台 OpenWrt 路由器上，Passwall 和 OpenClash 不要同时启用。

### 通用准备

1. 安装 NSGoGoGo Home 并启动；浏览器打开 `http://路由器IP:3000`（默认 `admin` / `admin`，先改密）。
2. 确认 LAN DHCP 下发的 DNS 是路由器自己的局域网 IP（一般默认就是，不要在 DHCP 选项里填外部 DNS）；手机/电脑重连 Wi-Fi。
3. 根据代理插件选择下面方案 A（Passwall，Home 直连模式）或方案 B（OpenClash，Home 默认 dnsmasq 转发模式）。

### 方案 A：Passwall / Passwall2（Home 直连模式）

### 最简三步（PassWall，0.4.17+，推荐）

1. 安装 Home（SSH 一行）：`wget -qO- https://raw.githubusercontent.com/izyw/NSGoGoGo-Home/main/openwrt/install-online.sh | sh`（安装后自动启动，面板 `http://路由器IP:3000`）。
2. 浏览器登录面板（先按提示改默认密码）→「网络体检」页 → 在「检测到 PassWall：一键接入」卡片点 **一键接入 PassWall**。它会自动把国外 DoH 上游设为 `socks5h://127.0.0.1:1070` 并把 Home 切到直连模式（nft 优先收回 LAN:53）；Home 会重启并自动刷新页面，重新登录一次即可（账号密码不变）。
3. 打开 PassWall 面板：选好节点、打开主开关；确认「节点 Socks 监听端口」为默认 `1070`、保持「DNS 重定向」勾选；其它保持默认。之后回 Home 体检页应显示「已接入 PassWall」。

> 若使用 0.4.16 或更早版本，或卡片提示未检测到 PassWall，再用下方手动步骤（SSH `apply-direct` + 手动改国外 DoH 代理）。PassWall 节点本身仍需在 PassWall 里手动配置/选择，这一步无法由 Home 代替。

Passwall 的 LAN 53 劫持会先于系统 dnsmasq，因此 Passwall 使用直连模式（Home 直接监听 LAN:53，nft `priority -2` 抢在 Passwall 前）：

```sh
nsgogogo-home-setup apply-direct    # 启用直连模式：Home 监听 LAN IP:53 + nft 优先规则
nsgogogo-home-setup status          # 查看模式 / nft / 监听 / 备份状态
nsgogogo-home-setup revert-direct   # 恢复执行前的配置
```

1. `服务 → Passwall → 节点列表`：导入/添加节点；进入「基本设置 → 主要」，打开「主开关」，在「代理节点」选中可用节点。
2. 仍在「基本设置 → 主要」：确认「节点 Socks 监听端口」保持默认 `1070`；建议保持「节点 Socks 本机监听」勾选（仅本机访问，Home 够用）。
3. 「基本设置 → 模式」：「代理模式」选「中国列表以外（大陆白名单，推荐）」（不同版本可能叫「大陆白名单 / 非中国大陆 IP」，不要选 GFW 列表）；确认勾选「路由器本机代理」（默认已勾选）。点「保存并应用」。
4. 「基本设置 → DNS」：**保持「DNS 重定向」勾选，不要取消**（`dns_redirect=0` 会调用 helper 改写 system dnsmasq；直连模式的 `priority -2` nft 链已先于 Passwall 接管 LAN 53）。点「保存并应用」。
5. 在 SSH 执行 `nsgogogo-home-setup apply-direct`，再 `nsgogogo-home-setup status` 确认直连模式生效。之后若「基本设置 → DNS」能看到可编辑的「直连 DNS」「远程 DNS」，都填 `路由器局域网IP:53` 并保存并应用；看不到就跳过。
6. 面板 → 上游 DNS → 国外分组 → 编辑 DoH 上游 → 代理方式选「用 Passwall（本机 1070 端口）」→ 测试连接成功 → 保存并生效（其它国外 DoH 同样改）。
7. 用「设置 → 测试域名解析」验证 `baidu.com` 走国内分组、`example.org` 走国外分组。节点服务器本身是域名时，先在 Home `hosts` 或路由器 `/etc/hosts` 写死节点 IP（或换 IP 节点）。

### 方案 B：OpenClash（Home 默认 dnsmasq 转发模式）

1. `服务 → OpenClash → 配置文件`：导入/选择可用配置并点「应用配置」；确认 OpenClash 已启动且能代理上网。
2. 「插件设置 → 模式设置」：若当前为 Fake-IP 页面，先点底部「切换页面到 Redir-Host 模式」确认重启；刷新后把「运行模式」选为「Redir-Host（兼容）模式」（不要选 TUN 模式），点「保存配置」→「应用配置」。
3. 「插件设置 → 流量控制」：「实验性：绕过指定区域 IP」选「绕过中国大陆」，点「保存配置」→「应用配置」。
4. 「插件设置 → DNS 设置」：把「本地 DNS 劫持」改为「禁用（Disable）」，点「保存配置」→「应用配置」（不再抢 LAN 53、不改写 dnsmasq）。
5. 「覆写设置 → 常规设置」：找到「HTTP(S)&SOCKS5 混合代理端口（Mixed Port）」，设为 `7893`（HTTP `7890` / SOCKS5 `7891` 不是混合端口），点「保存配置」→「应用配置」。
6. 在 SSH 执行 `nsgogogo-home-setup apply`（不要用 `apply-direct`），再 `nsgogogo-home-setup status` 确认是 dnsmasq 转发模式；若之前执行过 `apply-direct`，先 `revert-direct` 再 `apply`。之后改过 OpenClash 设置或 DNS 不通时，重跑一次 `apply`。
7. 面板 → 上游 DNS → 国外分组 → 编辑 DoH 上游 → 代理方式选「用 OpenClash（本机 7893 端口）」→ 测试连接成功 → 保存并生效。
8. 用「测试域名解析」验证 `baidu.com` / `example.org`，再从手机/电脑访问国外网站确认 OpenClash 代理正常。

### 直连模式脚本做了什么

`nsgogogo-home-setup apply-direct` 会自动备份原配置（`/etc/nsgogogo-home/backup/direct/`）并完成：

1. `config.toml`：`[home] listen` 改为路由器 LAN IP，`dns_port = 53`，写入 `[local_forward]`（`.lan`、`home.arpa`、`local`、私网 IPv4/ULA 反向 PTR 转发到 `127.0.0.1:53`）。
2. dnsmasq：只监听 `127.0.0.1:53`（继续提供 DHCP），上游设为 `<LAN_IP>#53` 并用 `local=/…/` 避免本地域名回环。
3. nftables 两条 `priority -2` 规则：LAN 接口 `dport 53 redirect to :53`（先于 Passwall 接管），以及本机 `oif lo dport 53 redirect to :53`（避免 Passwall `nat_output` 把本机对 LAN IP:53 的查询改端口）。
4. 写入 fw4 include（`firewall.nsgg_dns_preempt`），重启防火墙后仍生效。

若直连模式在你的固件上不可用，可执行 `nsgogogo-home-setup revert-direct` 回退；Passwall 场景回退后 LAN DNS 会重新被 Passwall DNS 劫持，此时不能仅靠 Home 默认转发模式。请把 `nsgogogo-home-setup status`、`logread | grep -i nsgogogo` 和 `ss -lunpt | grep :53` 输出反馈排查。

### 上游支持 UDP / TCP 明文 DNS 与独立代理

- 每个上游的 `protocol` 支持 `doh`、`doh3`、`dot`、`doq`，以及新增的 **`udp`**、**`tcp`** 明文协议；国内上游可填运营商/公共 DNS，如 `223.5.5.5:53`、`119.29.29.29:53`，省去 TLS 握手，延迟最低。
- 配置写法：`protocol = "udp"` 或 `"tcp"`，`host = "223.5.5.5:53"`（也可以是 `IP` 带默认 53 端口；UDP 返回 TC 截断响应时会自动用 TCP 重试）。
- Web 面板「上游」页可直接新增 UDP/TCP 上游，协议下拉已包含 UDP/TCP；明文上游只支持直连。
- **每个上游独立代理**：DoH 上游面板提供「代理方式」下拉：不用代理（直连）/ 用 Passwall（`socks5h://127.0.0.1:1070`）/ 用 OpenClash（`7893`）/ 用 Clash / Mihomo / FlClash / CMFA（`7890`）/ 用 Clash Verge（`7897`）/ 用 v2rayN（`10808`）/ 自定义；配置该字段后该上游只走代理解析/连接（不会回退直连或系统代理）。当前仅 DoH 上游支持代理，UDP/TCP/DoT/DoQ 暂不支持。
- 配置示例：国内加入运营商 UDP 直连 + 保留一个 DoH 兜底；国外 DoH 在面板选「用 Passwall / 用 OpenClash」等代理预设（对应 `proxy = "socks5h://127.0.0.1:1070"` / `7893`），不依赖系统代理，也不会回退直连。

## 实测兼容性（0.4.16）

2026-12-30 在 **OpenWrt 24.10.4（armsr/armv8，aarch64_generic）** 上实测：

- `.ipk` 修复后可由 `opkg install` 正常安装；`postinst` 配置 dnsmasq（`127.0.0.1#5335`、`noresolv=1`、`addsubnet=32,128`），Home 服务运行，LAN 客户端 DNS 查询正常且 ECS 还原真实客户端 IP。
- 同机安装 **PassWall 26.12.26-r1 + Xray-core 26.12.22**：
  - 直接 `apply`（dnsmasq 转发）时 PassWall 会把 LAN:53 劫持到自己的 dnsmasq/ChinaDNS-NG（并自动把系统 dnsmasq 的 `127.0.0.1#5335` 作为直连 DNS，仍能解析但多一层链路）。
  - 推荐执行 `nsgogogo-home-setup apply-direct`：Home 通过 nft `priority dstnat -2` 接管 LAN:53，直接按 Home 规则分流；PassWall 仍正常代理 LAN TCP；Home 国外 DoH 上游设为 `socks5h://127.0.0.1:1070` 后，实测经 PassWall 节点成功连接 Cloudflare DoH。
  - `revert-direct` 与重新 `apply-direct` 均正常。
- **重要**：旧版 ar 格式 `.ipk` 在 24.10 的 opkg 会报 `Malformed package file`；0.4.16 已改为 OpenWrt 新 tar.gz 格式并修复空 `Depends` 字段导致的 opkg 段错误。若从旧版本手动安装，请使用 0.4.16 及以后。
- 升级已验证：0.4.15 `apply-direct` → `opkg install 0.4.16` 后自动沿用直连模式；`--force-reinstall` 或先卸载再装会回到默认转发模式，需再执行一次 `apply-direct`。
- Release 0.4.16 的一行在线安装脚本在同一环境复测通过：识别 `aarch64_generic`、下载 ipk、SHA-256 校验、opkg 安装成功；重新 `apply-direct` 后 DNS / PassWall TCP / Home DoH 经 PassWall 1070 均正常。
- 0.4.17 在 OpenWrt 24.10.4 + 已安装 PassWall 的环境实测「一键接入 PassWall」卡片：点击后自动切直连模式、国外 DoH 全部走 1070、Home 重启后自动刷新，重登后显示「已接入 PassWall」；LAN DNS 正常。
- 测试环境缺少 `kmod-nft-tproxy` / `kmod-nft-socket`，UDP TPROXY 未覆盖；PassWall 的 TCP 代理与 DNS 链路已验证。详细记录见 `docs/openwrt-passwall-test-0.4.16.md`（仓库内）。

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
