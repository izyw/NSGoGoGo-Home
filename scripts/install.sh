#!/usr/bin/env bash
# NSGoGoGo Home 安装脚本（独立软件；默认安装到 /usr/local/bin、/etc/nsgogogo-home、/var/lib/nsgogogo-home）。
# 用法：sudo ./install.sh [--dns-port 53] [--panel-port 3000] [--no-start]
# 测试/沙箱：./install.sh --prefix /tmp/nsgg --no-systemd --dns-port 15353 --panel-port 18088
set -euo pipefail

VERSION="0.4.15"
BIN_NAME="NSGoGoGo-Home"
SERVICE_NAME="nsgogogo-home"
DNS_PORT=53
PANEL_PORT=3000
PREFIX_RAW="/"
PREFIX_SET=0
NO_SYSTEMD=0
NO_START=0
BIN_DIR=""
CONFIG_DIR=""
DATA_DIR=""
SYSTEMD_UNIT_DIR=""

usage() {
  cat <<EOF
NSGoGoGo Home ${VERSION} 安装脚本

用法: sudo ./install.sh [选项]

选项:
  --dns-port <端口>       局域网 DNS 监听端口（默认 53，UDP+TCP）
  --panel-port <端口>     管理面板端口（默认 3000，HTTP）
  --data-dir <目录>       数据目录（默认 /var/lib/nsgogogo-home）
  --config-dir <目录>     配置目录（默认 /etc/nsgogogo-home）
  --bin-dir <目录>        二进制安装目录（默认 /usr/local/bin）
  --prefix <目录>         安装根前缀（默认 /，主要用于测试/打包验证）
  --no-systemd            不安装/启用 systemd 服务（仅复制文件，适合容器/无 systemd 环境）
  --no-start              安装 systemd 单元但不立即启动服务
  -h, --help              显示本帮助

安装完成后:
  - 浏览器打开 http://<本机局域网IP>:<panel-port>，默认账号 admin / admin（登录后请立即修改）；
  - 把局域网设备的 DNS 设置为 <本机局域网IP>（UDP/TCP <dns-port>）；
  - 如 53 端口被 systemd-resolved 占用，脚本会给出处理提示。
EOF
}

die() { echo "错误: $*" >&2; exit 1; }
info() { echo "[NSGoGoGo Home] $*"; }

while [ $# -gt 0 ]; do
  case "$1" in
    --dns-port) DNS_PORT="${2:?--dns-port 需要端口}"; shift 2 ;;
    --panel-port) PANEL_PORT="${2:?--panel-port 需要端口}"; shift 2 ;;
    --data-dir) DATA_DIR="${2:?--data-dir 需要路径}"; shift 2 ;;
    --config-dir) CONFIG_DIR="${2:?--config-dir 需要路径}"; shift 2 ;;
    --bin-dir) BIN_DIR="${2:?--bin-dir 需要路径}"; shift 2 ;;
    --prefix) PREFIX_RAW="${2:?--prefix 需要路径}"; PREFIX_SET=1; shift 2 ;;
    --no-systemd) NO_SYSTEMD=1; shift ;;
    --no-start) NO_START=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) die "未知参数: $1（--help 查看用法）" ;;
  esac
done

[[ "$DNS_PORT" =~ ^[0-9]+$ ]] && [ "$DNS_PORT" -ge 1 ] && [ "$DNS_PORT" -le 65535 ] || die "DNS 端口不合法: $DNS_PORT"
[[ "$PANEL_PORT" =~ ^[0-9]+$ ]] && [ "$PANEL_PORT" -ge 1 ] && [ "$PANEL_PORT" -le 65535 ] || die "面板端口不合法: $PANEL_PORT"
[ "$DNS_PORT" != "$PANEL_PORT" ] || die "DNS 端口与面板端口不能相同"

ROOT="${PREFIX_RAW%/}"
[ -n "$ROOT" ] || ROOT=""
if [ -z "$BIN_DIR" ]; then
  if [ -n "$ROOT" ]; then BIN_DIR="$ROOT/usr/local/bin"; else BIN_DIR="/usr/local/bin"; fi
fi
if [ -z "$CONFIG_DIR" ]; then
  if [ -n "$ROOT" ]; then CONFIG_DIR="$ROOT/etc/nsgogogo-home"; else CONFIG_DIR="/etc/nsgogogo-home"; fi
fi
if [ -z "$DATA_DIR" ]; then
  if [ -n "$ROOT" ]; then DATA_DIR="$ROOT/var/lib/nsgogogo-home"; else DATA_DIR="/var/lib/nsgogogo-home"; fi
fi
if [ -n "$ROOT" ]; then SYSTEMD_UNIT_DIR="$ROOT/etc/systemd/system"; else SYSTEMD_UNIT_DIR="/etc/systemd/system"; fi

if [ "$PREFIX_SET" = "0" ] && [ "$(id -u)" != "0" ]; then
  die "安装到系统目录需要 root，请使用 sudo ./install.sh（或 --help 查看 --prefix 沙箱用法）"
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# 1) 定位二进制
BIN_SRC="${NSGOGOGO_HOME_BIN:-}"
if [ -z "$BIN_SRC" ]; then
  for candidate in "$SCRIPT_DIR/$BIN_NAME" "$SCRIPT_DIR/bin/$BIN_NAME" "$SCRIPT_DIR/../$BIN_NAME" "$SCRIPT_DIR/../target/release/$BIN_NAME" "$SCRIPT_DIR/../target/debug/$BIN_NAME"; do
    if [ -x "$candidate" ]; then BIN_SRC="$candidate"; break; fi
  done
fi
[ -n "$BIN_SRC" ] && [ -x "$BIN_SRC" ] || die "未找到可执行的 $BIN_NAME（请把安装脚本放在发布包内运行，或通过 NSGOGOGO_HOME_BIN 指定路径）"

# 2) 定位配置模板
TEMPLATE=""
for candidate in "$SCRIPT_DIR/config/home.toml.example" "$SCRIPT_DIR/home.toml.example" "$SCRIPT_DIR/../config/home.toml.example"; do
  if [ -f "$candidate" ]; then TEMPLATE="$candidate"; break; fi
done
[ -n "$TEMPLATE" ] || die "未找到配置模板 config/home.toml.example（请使用完整发布包）"

# 3) 检查 53 端口占用（仅提示，不改动现有服务）
if [ "$DNS_PORT" = "53" ] && command -v ss >/dev/null 2>&1; then
  if ss -lunp 2>/dev/null | grep -Eq '(^|[[:space:]])[^[:space:]]*:53[[:space:]]'; then
    OWNER="$(ss -lunp 2>/dev/null | grep -E '(^|[[:space:]])[^[:space:]]*:53[[:space:]]' | head -1 || true)"
    info "警告: UDP 53 端口已被占用：$OWNER"
    info "      Debian/Ubuntu 若为 systemd-resolved，可执行："
    info "        sudo sed -i 's/^#\\?DNSStubListener=.*/DNSStubListener=no/' /etc/systemd/resolved.conf && sudo systemctl restart systemd-resolved"
    info "      或改用 --dns-port 5353 并把端口转发/设备 DNS 指向到对应端口（普通设备无法指定端口，需路由器 DNAT）。"
  fi
fi

# 4) 创建目录并安装文件
info "安装二进制: $BIN_DIR/$BIN_NAME"
install -d -m 755 "$BIN_DIR"
install -m 755 "$BIN_SRC" "$BIN_DIR/$BIN_NAME"
install -d -m 750 "$CONFIG_DIR" "$DATA_DIR"

CONFIG_PATH="$CONFIG_DIR/config.toml"
if [ -f "$CONFIG_PATH" ]; then
  info "保留已有配置: $CONFIG_PATH（如需修改端口/数据目录请手工编辑）"
  if grep -q '^[[:space:]]*panel_port[[:space:]]*=[[:space:]]*8080[[:space:]]*$' "$CONFIG_PATH" 2>/dev/null; then
    sed -i 's/^[[:space:]]*panel_port[[:space:]]*=[[:space:]]*8080[[:space:]]*$/panel_port = 3000/' "$CONFIG_PATH"
    info "旧默认面板端口 8080 已迁移为 3000（如需保留请修改配置后重启服务）"
  fi
else
  info "生成默认配置: $CONFIG_PATH（DNS 端口 $DNS_PORT，面板端口 $PANEL_PORT，数据目录 $DATA_DIR）"
  # 转义 sed 替换分隔符与反斜杠
  esc_sed() { printf '%s' "$1" | sed -e 's/[\\&|]/\\&/g'; }
  DATA_ESC="$(esc_sed "$DATA_DIR")"
  sed \
    -e "s|/var/lib/nsgogogo-home|$DATA_ESC|g" \
    -e "s|^dns_port = 53$|dns_port = $DNS_PORT|" \
    -e "s|^panel_port = .*|panel_port = $PANEL_PORT|" \
    "$TEMPLATE" > "$CONFIG_PATH"
  chmod 640 "$CONFIG_PATH"
fi

# 5) systemd 单元
SYSTEMD_READY=0
if [ "$NO_SYSTEMD" = "0" ] && command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ]; then
  SYSTEMD_READY=1
elif [ "$NO_SYSTEMD" = "0" ]; then
  info "未检测到运行中的 systemd，跳过服务安装；可用以下命令手动前台运行："
  info "  $BIN_DIR/$BIN_NAME --config $CONFIG_PATH"
fi

if [ "$NO_SYSTEMD" = "0" ]; then
  info "写入 systemd 单元: $SYSTEMD_UNIT_DIR/$SERVICE_NAME.service"
  install -d -m 755 "$SYSTEMD_UNIT_DIR"
  cat > "$SYSTEMD_UNIT_DIR/$SERVICE_NAME.service" <<EOF
[Unit]
Description=NSGoGoGo Home - LAN encrypted DNS gateway (DoH/DoH3/DoT/DoQ upstream)
Documentation=file://$CONFIG_DIR/config.toml
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
ExecStart=$BIN_DIR/$BIN_NAME --config $CONFIG_PATH
Restart=always
RestartSec=2
# 绑定 53 端口所需的最小能力；不整体授予 root 能力集
AmbientCapabilities=CAP_NET_BIND_SERVICE
CapabilityBoundingSet=CAP_NET_BIND_SERVICE
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true
ReadWritePaths=$DATA_DIR $BIN_DIR
StandardOutput=journal
StandardError=journal

[Install]
WantedBy=multi-user.target
EOF
  if [ "$SYSTEMD_READY" = "1" ]; then
    systemctl daemon-reload
    if [ "$NO_START" = "0" ]; then
      systemctl enable "$SERVICE_NAME.service" >/dev/null 2>&1 || true
      systemctl restart "$SERVICE_NAME.service"
      sleep 2
      if systemctl is-active --quiet "$SERVICE_NAME.service"; then
        info "服务已启动: $SERVICE_NAME.service"
      else
        info "服务未处于 active，请检查：journalctl -u $SERVICE_NAME.service -n 80 --no-pager"
      fi
    else
      info "已写入单元但未启动（--no-start）；启动：systemctl enable --now $SERVICE_NAME.service"
    fi
  fi
fi

# 6) 输出摘要
LAN_IP="$(hostname -I 2>/dev/null | awk '{print $1}' || true)"
[ -n "$LAN_IP" ] || LAN_IP="<本机局域网IP>"
cat <<EOF

============================================================
 NSGoGoGo Home ${VERSION} 安装完成
============================================================
 局域网 DNS（设备填写为 DNS）: ${LAN_IP}  （UDP/TCP ${DNS_PORT}）
 管理面板               : http://${LAN_IP}:${PANEL_PORT}
 默认账号 / 密码         : admin / admin（首次登录后请立即在「设置」修改）
 配置文件               : ${CONFIG_PATH}
 数据目录               : ${DATA_DIR}
 二进制                 : ${BIN_DIR}/${BIN_NAME}
 面板设置文件（自动生成）: ${DATA_DIR}/home-settings.json

 下一步:
   1) 确保防火墙放行局域网 ${DNS_PORT}/udp、${DNS_PORT}/tcp 与面板 ${PANEL_PORT}/tcp（面板仅建议内网可访问）；
   2) 浏览器打开面板，修改默认密码；
   3) 在「上游 DNS」确认或添加国内/国外加密上游（DoH/DoH3/DoT/DoQ）；
   4) 在「更新」页可配置版本清单地址以启用自动更新。
EOF
