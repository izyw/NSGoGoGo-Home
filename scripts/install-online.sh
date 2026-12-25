#!/usr/bin/env bash
# NSGoGoGo Home Linux 一键在线安装脚本：
#   curl -fsSL https://raw.githubusercontent.com/izyw/NSGoGoGo-Home/main/scripts/install-online.sh | sudo bash
# 自动识别架构，从 GitHub Releases 下载最新发布包，校验 SHA-256 并调用包内 install.sh。
set -euo pipefail

REPO="${NSGOGOGO_HOME_REPO:-izyw/NSGoGoGo-Home}"
BASE="${NSGOGOGO_HOME_RELEASE_BASE:-https://github.com/${REPO}/releases/latest/download}"
BASE="${BASE%/}"
ARCH=""
VERSION=""
TMP=""

usage() {
  cat <<'EOF'
NSGoGoGo Home Linux 一键在线安装脚本

用法：
  curl -fsSL https://raw.githubusercontent.com/izyw/NSGoGoGo-Home/main/scripts/install-online.sh | sudo bash

  # 透传安装参数（示例）：
  curl -fsSL https://raw.githubusercontent.com/izyw/NSGoGoGo-Home/main/scripts/install-online.sh | \
    sudo bash -s -- --dns-port 5353 --panel-port 8080

本脚本会自动识别 x86_64 / aarch64，下载最新发布包并校验 SHA-256，随后执行包内 install.sh。
常用安装选项（原样传给 install.sh）：
  --dns-port <端口>       局域网 DNS 端口（默认 53，UDP+TCP）
  --panel-port <端口>     管理面板端口（默认 8080，HTTP）
  --data-dir <目录>       数据目录（默认 /var/lib/nsgogogo-home）
  --config-dir <目录>     配置目录（默认 /etc/nsgogogo-home）
  --bin-dir <目录>        二进制目录（默认 /usr/local/bin）
  --prefix <目录>         安装根前缀（测试/沙箱用）
  --no-systemd            不安装 systemd 服务
  --no-start              安装服务但不立即启动
  -h, --help              显示本帮助

环境变量：
  NSGOGOGO_HOME_RELEASE_BASE  覆盖发布文件根地址（默认 GitHub Releases latest/download，可用于镜像）
  NSGOGOGO_HOME_REPO          覆盖 GitHub 仓库（默认 izyw/NSGoGoGo-Home）
EOF
}

die() { echo "错误: $*" >&2; exit 1; }
info() { echo "[NSGoGoGo Home 一键安装] $*"; }

for arg in "$@"; do
  case "$arg" in
    -h|--help) usage; exit 0 ;;
  esac
done

[ "$(uname -s)" = "Linux" ] || die "此脚本仅支持 Linux；Windows 请下载 zip，OpenWrt 请使用 openwrt/install-online.sh"
if [ "$(id -u)" != "0" ]; then
  case " $* " in
    *" --prefix "*) ;;
    *) die "安装到系统目录需要 root，请使用：curl -fsSL <脚本地址> | sudo bash" ;;
  esac
fi

case "$(uname -m)" in
  x86_64|amd64) ARCH="x86_64" ;;
  aarch64|arm64) ARCH="aarch64" ;;
  *) die "不支持的 CPU 架构：$(uname -m)（当前发布包仅支持 x86_64 / aarch64）" ;;
esac

for cmd in tar awk sed grep head; do
  command -v "$cmd" >/dev/null 2>&1 || die "缺少依赖命令：$cmd"
done
if command -v sha256sum >/dev/null 2>&1; then
  SHA256_CMD="sha256sum"
elif command -v shasum >/dev/null 2>&1; then
  SHA256_CMD="shasum"
else
  die "缺少 SHA-256 校验工具（sha256sum / shasum）"
fi
if command -v curl >/dev/null 2>&1; then
  DOWNLOADER="curl"
elif command -v wget >/dev/null 2>&1; then
  DOWNLOADER="wget"
else
  die "缺少下载工具，请先安装 curl 或 wget"
fi

fetch() {
  local url="$1" out="$2"
  info "下载 ${url##*/}"
  if [ "$DOWNLOADER" = "curl" ]; then
    curl -fsSL --connect-timeout 15 --max-time 300 --retry 2 --retry-delay 2 -o "$out" "$url"
  else
    wget -q -O "$out" "$url"
  fi
}

sha256_of_file() {
  if [ "$SHA256_CMD" = "sha256sum" ]; then
    sha256sum "$1" | awk '{print tolower($1)}'
  else
    shasum -a 256 "$1" | awk '{print tolower($1)}'
  fi
}

verify_sha256() {
  local file="$1" sumfile="$2" expected actual
  expected="$(awk 'NR==1 {print tolower($1)}' "$sumfile")"
  case "$expected" in
    ''|*[!0-9a-f]*) die "校验文件格式无效：${sumfile##*/}" ;;
  esac
  [ "${#expected}" -eq 64 ] || die "校验文件中的 SHA-256 长度无效：${sumfile##*/}"
  actual="$(sha256_of_file "$file")"
  [ "$actual" = "$expected" ] || die "SHA-256 校验失败：${file##*/}（下载不完整或文件已被替换）"
  info "SHA-256 校验通过：${file##*/}"
}

TMP_BASE="${TMPDIR:-/tmp}"
if [ ! -d "$TMP_BASE" ] || [ ! -w "$TMP_BASE" ]; then
  TMP_BASE="/tmp"
fi
TMP="$(mktemp -d "$TMP_BASE/nsgogogo-home-online.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT

fetch "${BASE}/latest.json" "$TMP/latest.json" || die "下载 latest.json 失败，请检查网络或 NSGOGOGO_HOME_RELEASE_BASE"
VERSION="$(sed -n 's/.*"version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$TMP/latest.json" | head -n 1)"
[ -n "$VERSION" ] || die "无法从 latest.json 读取版本号"
case "$VERSION" in *[!0-9A-Za-z._-]*) die "latest.json 中的版本号异常：$VERSION" ;; esac

TARBALL="NSGoGoGo-Home-${VERSION}-linux-${ARCH}.tar.gz"
fetch "${BASE}/${TARBALL}" "$TMP/$TARBALL" || die "下载发布包失败：${TARBALL}"
fetch "${BASE}/${TARBALL}.sha256" "$TMP/$TARBALL.sha256" || die "下载校验文件失败：${TARBALL}.sha256"
verify_sha256 "$TMP/$TARBALL" "$TMP/$TARBALL.sha256"

info "解压发布包（${VERSION} / ${ARCH}）"
tar -xzf "$TMP/$TARBALL" -C "$TMP" || die "解压发布包失败"
PKG_DIR="$TMP/NSGoGoGo-Home-${VERSION}-linux-${ARCH}"
[ -x "$PKG_DIR/install.sh" ] || die "发布包内缺少可执行的 install.sh"
[ -x "$PKG_DIR/NSGoGoGo-Home" ] || die "发布包内缺少可执行的 NSGoGoGo-Home"

info "启动安装脚本（NSGoGoGo Home ${VERSION}，${ARCH}）"
set +e
"$PKG_DIR/install.sh" "$@"
STATUS=$?
set -e
exit "$STATUS"
