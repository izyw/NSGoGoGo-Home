# WSL 中的 Linux / OpenWrt 用户态覆盖（0.4.5，2026-12-26）

测试环境：办公室 Windows 11 电脑上的 WSL2 `Ubuntu-24.04`（systemd 运行中），x86_64。目的：在真实 Linux 用户态与真实 OpenWrt 用户态（官方 rootfs）上覆盖安装、启动、DNS 与面板链路；均为本地高位端口，不影响 Windows 上的 0.4.5 安装与 DNS。

## 1. Linux x86_64 包（WSL Ubuntu 24.04）

1. 解包 `NSGoGoGo-Home-0.4.5-linux-x86_64.tar.gz`，`./NSGoGoGo-Home --version` 与 `readelf` 确认静态 PIE。
2. 沙箱安装：`./install.sh --prefix /tmp/nsgg-linux-sandbox --no-systemd --dns-port 15353 --panel-port 18090`
   - `--check --config <sandbox>/etc/nsgogogo-home/config.toml` 通过；
   - 后台启动二进制：`/api/health` 200；对 `127.0.0.1:15353` 查询 `www.baidu.com`、`www.qq.com`、`example.org` 均返回 NOERROR（有应答）；`/api/login` 返回 `must_change_password=true`。
3. 真实 systemd 安装：`./install.sh --dns-port 15353 --panel-port 18091 --no-start` 后 `systemctl enable --now nsgogogo-home`
   - `systemctl is-active` = active、`UnitFileState` = enabled、`/api/health` 200；
   - 经 systemd 服务查询 `www.baidu.com` 返回 NOERROR；
   - 测试后 `systemctl disable --now nsgogogo-home` 并清理 `/etc/nsgogogo-home`、`/var/lib/nsgogogo-home`、`/etc/systemd/system/nsgogogo-home.service`、`/usr/local/bin/NSGoGoGo-Home`。

## 2. OpenWrt 25.12.7 x86_64 用户态（chroot，非真实路由器内核）

1. 下载官方 `openwrt-25.12.7-x86-64-rootfs.tar.gz` 解压到 `/tmp/openwrt-root`。
2. 解包 `NSGoGoGo-Home-0.4.5-openwrt-x86_64.tar.gz`，把二进制、`nsgogogo-home-setup`、`nsgogogo-home.init`、`config.toml` 放入 chroot 对应目录，配置改为测试端口 `15354` / 面板 `18092`、`panel_listen=127.0.0.1`。
3. 在 chroot 内：
   - `nsgogogo-home --version`、`--check --config /etc/nsgogogo-home/config.toml` 通过；
   - `sh -n /etc/init.d/nsgogogo-home`、`sh -n /usr/bin/nsgogogo-home-setup` 语法检查通过；
   - 后台启动后 `/api/health` 200，对 `127.0.0.1:15354` 查询 `www.baidu.com`、`www.qq.com`、`example.org` 均 NOERROR；`/api/login` 返回 `must_change_password=true`；
   - `nsgogogo-home-setup status` 可在 chroot 内执行输出；
   - ipk 用 `ar t` 检查包含 `debian-binary`、`control.tar.gz`、`data.tar.gz`。
4. 说明：这是官方 OpenWrt rootfs 的**用户态**覆盖（musl 二进制/脚本/包结构/监听/解析/面板），不是真实 OpenWrt 路由器内核上的 procd/防火墙/防火墙4 集成测试；真实路由器部署步骤见 `openwrt/README.openwrt.md`。
