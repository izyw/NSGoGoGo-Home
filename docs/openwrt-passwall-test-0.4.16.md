# OpenWrt 安装与 PassWall 配合实测（0.4.16）

测试日期：2026-12-30。目标：确认 NSGoGoGo Home 能在真实 OpenWrt 用户态安装，并与 PassWall 同机配合。

## 测试环境

- **OpenWrt 24.10.4** `armsr/armv8` rootfs（aarch64_generic），真实 OpenWrt procd/ubus/uci/opkg/fw4/nftables/dnsmasq-full 2.93-r1，跑在独立网络命名空间（Docker 容器，独立 LAN/WAN veth，不触碰宿主机网络）：LAN `192.168.99.1/24`，WAN `172.31.0.2/24`；LAN 客户端 `192.168.99.2`。
- **PassWall**：`luci-app-passwall 26.12.26-r1`（Openwrt-Passwall feed），`xray-core 26.12.22-r1`，`ipt2socks 1.1.4-r3`，`chinadns-ng 2025.08.09-r1`，`dnsmasq-full 2.93-r1`，`microsocks` 等。
- **代理测试节点**：PassWall 新增一个 `Socks` 节点指向宿主机 `172.31.0.1:1080` 的本地 SOCKS5 测试服务（记录每次 CONNECT 目标）；可直连外网（Cloudflare/Google DoH、example.com 等），模拟真实机场节点的 TCP 转发路径。
- **NSGoGoGo Home 0.4.16** ipk（aarch64_generic，新 tar.gz 格式；功能验证时使用同版本控制脚本的测试构建，最终包在发布构建及在线安装中复测）。

## 发现并修复的安装问题

1. **`.ipk` 格式错误**：原 `openwrt/mk-ipk.py` 生成 Debian 风格 `ar` 归档；OpenWrt 24.10 的 opkg 报 `Malformed package file`（官方 23.05/24.10 包均为 gzip 压缩的 tar，内含 `./debian-binary`、`./data.tar.gz`、`./control.tar.gz`）。已改为 GNU tar.gz 外壳，成员顺序/根目录项/tar 格式对齐官方包。
2. **空 `Depends:` 导致 opkg 段错误**：即使格式正确，`control` 中 `Depends: ` 空行会让 OpenWrt 24.10 的 opkg 直接 `Segmentation fault (core dumped)`（RC=139）。去掉空字段并改为 `Depends: libc` 后安装成功；`Installed-Size` 也改为 OpenWrt 约定的字节数。

## 安装结果（OpenWrt 24.10.4）

- `opkg install nsgogogo-home_0.4.16-1_aarch64_generic.ipk` 成功（升级/重装时 `prerm` 不恢复 dnsmasq 的既有行为正常）。
- `postinst` 自动配置 dnsmasq：`server=127.0.0.1#5335`、`noresolv=1`、`addsubnet=32,128`，重启 dnsmasq。
- `nsgogogo-home` 服务 running；监听 `127.0.0.1:5335`（DNS）与 `0.0.0.0:3000`（面板）；LAN 客户端 `192.168.99.2` 通过 `192.168.99.1:53` 查询 `www.baidu.com`/`example.com`/`www.qq.com` 均返回 NOERROR；Home `/api/queries` 中客户端 IP 正确还原为 `192.168.99.2`（ECS 生效）。
- 面板 `/api/health` 正常，`/api/overview` 显示历史与查询统计。

## 配合 PassWall（同一台路由器）

### 模式一：默认 `nsgogogo-home-setup apply`（dnsmasq 转发）下启动 PassWall

- PassWall 正常启动（Socks 节点、Xray、ChinaDNS-NG、专用 dnsmasq 11400），nftables 表 `inet passwall` 加载；**LAN:53 被 PassWall 重定向到 11400**（`PSW_DNS` 计数器可见）。
- PassWall 自动从系统 dnsmasq 的 `server=` 识别到 Home 的 `127.0.0.1#5335`，把它作为 ChinaDNS-NG 的直连 DNS；LAN 客户端查询仍到达 Home（`/api/queries` 可见真实客户端 IP `192.168.99.2`，国内外分流 group 正确），但经过了 PassWall 的 dnsmasq/ChinaDNS-NG 二次链路。
- 结论：PassWall 存在时 `apply` 模式 DNS 会被 PassWall 接管，虽然测试中仍能解析，但多一层链路且不符合“让 Home 直接按规则分流”的设计；**按文档推荐用 `apply-direct`**。

### 模式二：`nsgogogo-home-setup apply-direct`（推荐，验证通过）

- `apply-direct` 输出：Home 监听 `192.168.99.1:53`，dnsmasq 仅监听 `127.0.0.1:53`；生成 `inet nsgg_dns_preempt` 表：
  - `prerouting priority dstnat - 2`：`iifname lan0 {tcp,udp} dport 53 → redirect :53`；
  - `output priority filter - 2`：`oifname lo dport 53 → redirect :53`。
- 同时 PassWall 的 `inet passwall` 仍然存在；`nsgogogo-home-setup status` 显示直连模式、nft 已加载。
- LAN 客户端 DNS 由 Home 直接处理（`/api/queries`：`www.baidu.com` domestic / `example.com` foreign / `www.qq.com` domestic，客户端 `192.168.99.2`，无 PassWall 二次转发）。
- LAN HTTP 经 PassWall：`curl --interface 192.168.99.2 http://example.com/` 返回 200，PassWall Socks 节点测试服务日志出现 `CONNECT 172.31.0.2 -> 104.20.23.154:80`，说明 PassWall 对 LAN 的 TCP 代理仍生效。
- **Home 国外 DoH 经 PassWall 1070**：通过面板 API 将 Cloudflare 上游代理设为 `socks5h://127.0.0.1:1070`；查询随机 `example.com` 子域后，测试 SOCKS 服务日志出现 `CONNECT 172.31.0.2 -> cloudflare-dns.com:443`，证明 Home → PassWall 本机 1070 → 节点 → 外部 DoH 全链路可用。
- `nsgogogo-home-setup revert-direct` 可恢复默认；再次 `apply-direct` 成功，服务与监听恢复。
- **升级路径验证**：先安装旧包（0.4.15），`apply-direct` 后执行 `opkg install nsgogogo-home_0.4.16-1_aarch64_generic.ipk`（真实 upgrade 流程）。`prerm upgrade` 保持配置，`postinst` 的 `nsgogogo-home-setup apply` 检测到直连备份后自动重新执行 `apply-direct`；升级后仍为直连模式（`192.168.99.1:53`、nft 已加载）、Home 0.4.16 running。若使用 `--force-reinstall` 同版本重装或先卸载再装，则会回到默认 dnsmasq 转发模式，需要再执行一次 `apply-direct`。

## 已知限制/未覆盖

- 测试容器内核**缺少 `kmod-nft-tproxy` / `kmod-nft-socket`**，PassWall 日志出现对应警告；TCP REDIRECT、TCP 代理、DNS 分流/代理已验证，**UDP TPROXY（如 UDP 代理）未在本次验证**。真实 OpenWrt 应确保 PassWall 所需内核模块（`kmod-nft-tproxy`、`kmod-nft-socket` 等）已安装，否则仅 TCP 场景可用。
- 测试使用本地 SOCKS5 测试服务模拟机场节点，未使用真实第三方机场节点；验证的是 PassWall 到节点的本地 Socks 出站与防火墙/路由链路。
- 未在本次测试 OpenWrt 25.12 apk 软件源安装路径；24.10 的 `opkg` ipk 路径已修复并验证。OpenWrt 25+ 继续使用 tar.gz 安装脚本（`install-online.sh` 会自动选择）。

## 发布后在线安装复测（最终 0.4.16 包）

在已安装 PassWall（同前）的 OpenWrt 24.10.4 容器中，先 `opkg remove nsgogogo-home`，再执行官方一行命令：

```sh
wget -qO- https://raw.githubusercontent.com/izyw/NSGoGoGo-Home/main/openwrt/install-online.sh | sh
```

- 输出显示检测到 `DISTRIB_ARCH=aarch64_generic`、程序包架构 `aarch64`，下载 Release 的 `nsgogogo-home_0.4.16-1_aarch64_generic.ipk` 与 `.sha256`，SHA-256 校验通过，`opkg install` 成功；服务 running，`/api/health` = 0.4.16。
- 再次执行 `nsgogogo-home-setup apply-direct` 并重启 PassWall 后：LAN 客户端 DNS（baidu/example.com）由 Home 返回 NOERROR；`LAN_HTTP=200` 经 PassWall 代理；HomeSettings 中 Cloudflare 上游代理设置保留，测试 SOCKS 日志再次出现 `CONNECT 172.31.0.2 -> cloudflare-dns.com:443`、`-> 104.20.23.154:80`、`-> 8.8.8.8:443`。
- 结论：Release 0.4.16 的在线安装脚本、ipk、直连模式、PassWall 组合链路全部通过。
