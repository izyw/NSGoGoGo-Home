#!/bin/sh
# NSGoGoGo Home OpenWrt 一键在线安装脚本：
#   wget -qO- https://raw.githubusercontent.com/izyw/NSGoGoGo-Home/main/openwrt/install-online.sh | sh
# 自动识别 OpenWrt 架构，下载并校验最新发布包；opkg 系统优先安装 ipk，其余使用通用 tar.gz。
set -eu

REPO="${NSGOGOGO_HOME_REPO:-izyw/NSGoGoGo-Home}"
BASE="${NSGOGOGO_HOME_RELEASE_BASE:-https://github.com/${REPO}/releases/latest/download}"
BASE="${BASE%/}"
FORCE_TAR="${NSGOGOGO_HOME_OPENWRT_FORCE_TAR:-0}"
DISTRIB_ARCH=""
BIN_ARCH=""
IPK_ARCH=""
VERSION=""
WORK=""
MODE="tar"

usage() {
  cat <<'EOF'
NSGoGoGo Home OpenWrt 一键在线安装脚本

用法：
  wget -qO- https://raw.githubusercontent.com/izyw/NSGoGoGo-Home/main/openwrt/install-online.sh | sh

  # 或使用 curl：
  curl -fsSL https://raw.githubusercontent.com/izyw/NSGoGoGo-Home/main/openwrt/install-online.sh | sh

说明：
  - 自动识别 OpenWrt 架构（x86_64 / aarch64 / armv7；不支持 MIPS/MIPSel）；
  - 下载最新发布包并校验 SHA-256；
  - 检测到 opkg 且架构有对应 ipk 时优先通过 opkg 安装；否则使用通用 tar.gz 安装脚本；
  - 保留已有 /etc/nsgogogo-home/config.toml、账号与数据；
  - 安装/升级完成后自动配置 dnsmasq 转发并启动服务。

选项：
  --tar-only     强制使用通用 tar.gz 安装脚本（不经过 opkg）
  -h, --help     显示本帮助

环境变量：
  NSGOGOGO_HOME_RELEASE_BASE          覆盖发布文件根地址（默认 GitHub Releases latest/download，可用于镜像）
  NSGOGOGO_HOME_REPO                  覆盖 GitHub 仓库（默认 izyw/NSGoGoGo-Home）
  NSGOGOGO_HOME_OPENWRT_FORCE_TAR=1   等同 --tar-only

卸载：
  /etc/init.d/nsgogogo-home stop && /usr/bin/nsgogogo-home-setup revert
  # 若是用 tar.gz 安装的，可执行解压目录内 ./install-openwrt.sh --uninstall（或手动删除 /usr/bin/nsgogogo-home* 与 /etc/init.d/nsgogogo-home）
EOF
}

die() { echo "错误: $*" >&2; exit 1; }
info() { echo "[NSGoGoGo Home] $*"; }
warn() { echo "[NSGoGoGo Home] 警告: $*" >&2; }

while [ "$#" -gt 0 ]; do
  case "$1" in
    --tar-only|--tar) FORCE_TAR=1 ;;
    -h|--help) usage; exit 0 ;;
    *) die "未知参数：$1（--help 查看用法）" ;;
  esac
  shift
done

[ "$(id -u)" = "0" ] || die "安装需要 root，请在 OpenWrt 路由器上以 root 执行"
[ -f /etc/openwrt_release ] || warn "未检测到 /etc/openwrt_release，将继续按 OpenWrt 目录布局安装"

if [ -f /etc/openwrt_release ]; then
  DISTRIB_ARCH="$(sed -n 's/^DISTRIB_ARCH=//p' /etc/openwrt_release 2>/dev/null | head -n 1 | tr -d "'\"")"
fi
if [ -z "$DISTRIB_ARCH" ]; then
  case "$(uname -m)" in
    x86_64|amd64) DISTRIB_ARCH="x86_64" ;;
    aarch64|arm64) DISTRIB_ARCH="aarch64_generic" ;;
    armv7l|armv7*) DISTRIB_ARCH="arm_cortex-a7_neon-vfpv4" ;;
    *) DISTRIB_ARCH="$(uname -m)" ;;
  esac
fi

case "$DISTRIB_ARCH" in
  x86_64|amd64) BIN_ARCH="x86_64" ;;
  aarch64*|arm64) BIN_ARCH="aarch64" ;;
  arm_cortex-a7*|arm_cortex-a15*|armv7*) BIN_ARCH="armv7" ;;
  mips*|mipsel*) die "不支持 MIPS/MIPSel 架构（$DISTRIB_ARCH）；请改在 x86_64 / ARM64 设备上运行 NSGoGoGo Home" ;;
  *) die "不支持的 OpenWrt 架构：${DISTRIB_ARCH:-未知}（支持 x86_64 / aarch64 / armv7）" ;;
esac

case "$DISTRIB_ARCH" in
  x86_64|aarch64_cortex-a53|aarch64_cortex-a55|aarch64_cortex-a72|aarch64_generic|arm_cortex-a15_neon-vfpv4|arm_cortex-a7_neon-vfpv4)
    IPK_ARCH="$DISTRIB_ARCH"
    ;;
  *) IPK_ARCH="" ;;
esac

if command -v curl >/dev/null 2>&1; then
  DOWNLOADER="curl"
elif command -v wget >/dev/null 2>&1; then
  DOWNLOADER="wget"
elif command -v uclient-fetch >/dev/null 2>&1; then
  DOWNLOADER="uclient-fetch"
else
  die "缺少下载工具，请先安装 curl、wget 或 uclient-fetch"
fi

for cmd in tar awk sed grep head tr; do
  command -v "$cmd" >/dev/null 2>&1 || die "缺少依赖命令：$cmd"
done

if [ "$FORCE_TAR" != "1" ] && [ -n "$IPK_ARCH" ] && command -v opkg >/dev/null 2>&1; then
  MODE="ipk"
fi

fetch() {
  url="$1"
  out="$2"
  info "下载 ${url##*/}"
  if [ "$DOWNLOADER" = "curl" ]; then
    curl -fsSL --connect-timeout 15 --max-time 300 --retry 2 --retry-delay 2 -o "$out" "$url"
  elif [ "$DOWNLOADER" = "wget" ]; then
    wget -q -O "$out" "$url"
  else
    uclient-fetch -q -O "$out" "$url"
  fi
}

sha256_of_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print tolower($1)}'
  elif command -v openssl >/dev/null 2>&1; then
    openssl dgst -sha256 "$1" | awk '{print tolower($NF)}'
  else
    die "缺少 SHA-256 校验工具（请安装 coreutils-sha256sum，或确保 busybox 含 sha256sum / openssl）"
  fi
}

verify_sha256() {
  _vf="$1"
  _vs="$2"
  _vexp="$(awk 'NR==1 {print tolower($1)}' "$_vs")"
  case "$_vexp" in
    ''|*[!0-9a-f]*) die "校验文件格式无效：${_vs##*/}" ;;
  esac
  [ "${#_vexp}" -eq 64 ] || die "校验文件中的 SHA-256 长度无效：${_vs##*/}"
  _vact="$(sha256_of_file "$_vf")"
  [ "$_vact" = "$_vexp" ] || die "SHA-256 校验失败：${_vf##*/}（下载不完整或文件已被替换）"
  info "SHA-256 校验通过：${_vf##*/}"
}

cleanup() {
  if [ -n "$WORK" ]; then
    rm -rf "$WORK" || true
  fi
}
trap cleanup 0
trap 'exit 1' 1 2 15

TMP_BASE="${TMPDIR:-/tmp}"
if [ ! -d "$TMP_BASE" ] || [ ! -w "$TMP_BASE" ]; then
  TMP_BASE="/tmp"
fi
WORK="$(mktemp -d "$TMP_BASE/nsgogogo-home-online.XXXXXX")" || die "无法在 $TMP_BASE 创建临时目录（请检查空间）"

fetch "${BASE}/latest.json" "$WORK/latest.json" || die "下载 latest.json 失败，请检查网络或 NSGOGOGO_HOME_RELEASE_BASE"
VERSION="$(sed -n 's/.*"version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$WORK/latest.json" | head -n 1)"
[ -n "$VERSION" ] || die "无法从 latest.json 读取版本号"
case "$VERSION" in *[!0-9A-Za-z._-]*) die "latest.json 中的版本号异常：$VERSION" ;; esac

install_via_tar() {
  file="NSGoGoGo-Home-${VERSION}-openwrt-${BIN_ARCH}.tar.gz"
  fetch "${BASE}/${file}" "$WORK/$file" || die "下载发布包失败：${file}"
  fetch "${BASE}/${file}.sha256" "$WORK/$file.sha256" || die "下载校验文件失败：${file}.sha256"
  verify_sha256 "$WORK/$file" "$WORK/$file.sha256"
  info "解压发布包（${VERSION} / ${BIN_ARCH}）"
  tar -xzf "$WORK/$file" -C "$WORK" || die "解压发布包失败"
  pkg_dir="$WORK/NSGoGoGo-Home-${VERSION}-openwrt-${BIN_ARCH}"
  [ -x "$pkg_dir/install-openwrt.sh" ] || die "发布包内缺少可执行的 install-openwrt.sh"
  info "执行 OpenWrt 安装脚本（保留已有配置与数据）"
  ( cd "$pkg_dir" && ./install-openwrt.sh )
}

install_via_opkg() {
  file="nsgogogo-home_${VERSION}-1_${IPK_ARCH}.ipk"
  fetch "${BASE}/${file}" "$WORK/$file" || die "下载安装包失败：${file}"
  fetch "${BASE}/${file}.sha256" "$WORK/$file.sha256" || die "下载校验文件失败：${file}.sha256"
  verify_sha256 "$WORK/$file" "$WORK/$file.sha256"
  info "使用 opkg 安装 ${file}（${DISTRIB_ARCH}）"
  if opkg install "$WORK/$file"; then
    info "安装完成；面板默认 http://<路由器IP>:3000/（默认 admin / admin，登录后请修改密码）"
    exit 0
  fi
  warn "opkg 直接安装失败（可能是同版本已安装），尝试 --force-reinstall"
  if opkg install --force-reinstall "$WORK/$file"; then
    info "安装完成；面板默认 http://<路由器IP>:3000/（默认 admin / admin，登录后请修改密码）"
    exit 0
  fi
  warn "opkg 安装失败，改用通用 tar.gz 安装（不改动 opkg 数据库）"
  install_via_tar
}

info "检测到架构：DISTRIB_ARCH=${DISTRIB_ARCH}，程序包架构=${BIN_ARCH}"
if [ "$MODE" = "ipk" ]; then
  install_via_opkg
  exit 0
fi
install_via_tar
