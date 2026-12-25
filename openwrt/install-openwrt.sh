#!/bin/sh
# NSGoGoGo Home OpenWrt 通用安装脚本（适用于 apk 版 OpenWrt 25+ 或不想用 opkg 的场景）
# 用法： ./install-openwrt.sh [--uninstall]
set -e

ROOT_DIR="$(cd "$(dirname "$0")" && pwd)"
BIN_SRC="$ROOT_DIR/NSGoGoGo-Home"
[ -x "$BIN_SRC" ] || BIN_SRC="$ROOT_DIR/nsgogogo-home"
[ -x "$BIN_SRC" ] || { echo "未找到 NSGoGoGo-Home 二进制" >&2; exit 1; }

if [ "${1:-}" = "--uninstall" ]; then
	[ "$(id -u)" = "0" ] || { echo "卸载需要 root" >&2; exit 1; }
	[ -x /usr/bin/nsgogogo-home-setup ] && /usr/bin/nsgogogo-home-setup revert || true
	[ -x /etc/init.d/nsgogogo-home ] && { /etc/init.d/nsgogogo-home stop 2>/dev/null || true; /etc/init.d/nsgogogo-home disable 2>/dev/null || true; }
	rm -f /usr/bin/nsgogogo-home /usr/bin/nsgogogo-home-setup /etc/init.d/nsgogogo-home
	rm -f /usr/share/doc/nsgogogo-home/README.openwrt.md /usr/share/doc/nsgogogo-home/LICENSE
	rmdir /usr/share/doc/nsgogogo-home 2>/dev/null || true
	echo "已卸载 NSGoGoGo Home（保留 /etc/nsgogogo-home 下的配置与数据，如需彻底删除请手动 rm -rf /etc/nsgogogo-home）"
	exit 0
fi

[ "$(id -u)" = "0" ] || { echo "安装需要 root，请用 root 执行" >&2; exit 1; }
[ -f /etc/openwrt_release ] || echo "提示: 未检测到 /etc/openwrt_release，继续按 OpenWrt 布局安装"

echo "==> 安装二进制 /usr/bin/nsgogogo-home"
mkdir -p /usr/bin /etc/init.d /etc/nsgogogo-home/data /usr/share/doc/nsgogogo-home
install -m 755 "$BIN_SRC" /usr/bin/nsgogogo-home
install -m 755 "$ROOT_DIR/nsgogogo-home.init" /etc/init.d/nsgogogo-home
install -m 755 "$ROOT_DIR/nsgogogo-home-setup" /usr/bin/nsgogogo-home-setup
install -m 644 "$ROOT_DIR/README.openwrt.md" /usr/share/doc/nsgogogo-home/README.openwrt.md
[ -f "$ROOT_DIR/LICENSE" ] && install -m 644 "$ROOT_DIR/LICENSE" /usr/share/doc/nsgogogo-home/LICENSE

if [ -f /etc/nsgogogo-home/config.toml ]; then
	echo "==> 保留已有配置 /etc/nsgogogo-home/config.toml"
else
	echo "==> 安装默认配置 /etc/nsgogogo-home/config.toml"
	install -m 640 "$ROOT_DIR/config.toml" /etc/nsgogogo-home/config.toml
fi
chmod 750 /etc/nsgogogo-home/data 2>/dev/null || true

/etc/init.d/nsgogogo-home enable 2>/dev/null || true
/usr/bin/nsgogogo-home-setup apply || true

ip_addr="$(hostname -I 2>/dev/null | awk '{print $1}')"
[ -n "$ip_addr" ] || ip_addr="<路由器IP>"
port="$(sed -n 's/^[[:space:]]*panel_port[[:space:]]*=[[:space:]]*\([0-9][0-9]*\).*/\1/p' /etc/nsgogogo-home/config.toml 2>/dev/null | head -n 1)"
[ -n "$port" ] || port=8080
echo "安装完成：面板 http://${ip_addr}:${port}/ （默认 admin / admin，请登录后修改密码）"
echo "DNS 已通过 dnsmasq 转发到 NSGoGoGo Home；卸载：./install-openwrt.sh --uninstall"
