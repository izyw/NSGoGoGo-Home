#!/usr/bin/env bash
# 构建 NSGoGoGo Home 的 OpenWrt 版本：
#   - 静态 musl 二进制：x86_64 / aarch64 / armv7（armv7 需要 /opt/musl-cross/armv7l-linux-musleabihf-cross）
#   - 每个架构的 OpenWrt .ipk（按常见 OpenWrt 架构名生成多份 control Architecture）
#   - 通用 tar.gz 安装包（适用于 apk 版 OpenWrt 25+ / 手动安装 / 自动更新）
#   - dist/openwrt/latest.json（OpenWrt 自动更新清单，platforms 键：x86_64 / aarch64 / armv7）
#
# 用法: ./openwrt/build-openwrt.sh [x86_64] [aarch64] [armv7]
# 环境变量:
#   CARGO_TARGET_DIR           复用已有 release 编译缓存（可选）
#   OPENWRT_UPDATE_BASE_URL    更新清单中发布包的对外 URL 前缀
#   CARGO_NET_OFFLINE          默认 true；缺少依赖时可设为 false
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
VERSION="$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)"
DIST="$ROOT/dist/openwrt"
WORK="$DIST/build"
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
BASE_URL="${OPENWRT_UPDATE_BASE_URL:-https://github.com/izyw/NSGoGoGo-Home/releases/download/v${VERSION}}"
ARM_CROSS="${ARM_CROSS:-/opt/musl-cross/armv7l-linux-musleabihf-cross/bin/armv7l-linux-musleabihf}"
mkdir -p "$DIST" "$WORK"

if [ $# -eq 0 ]; then
  set -- x86_64 aarch64 armv7
fi

for ARCH in "$@"; do
  case "$ARCH" in
    x86_64)
      TARGET="x86_64-unknown-linux-musl"
      CC="x86_64-linux-musl-gcc"
      AR="x86_64-linux-gnu-ar"
      LINKER="$CC"
      OWRT_ARCHES="x86_64"
      ;;
    aarch64)
      TARGET="aarch64-unknown-linux-musl"
      CC="aarch64-linux-musl-gcc"
      AR="aarch64-linux-gnu-ar"
      LINKER="$CC"
      OWRT_ARCHES="aarch64_cortex-a53 aarch64_cortex-a55 aarch64_cortex-a72 aarch64_generic"
      ;;
    armv7)
      TARGET="armv7-unknown-linux-musleabihf"
      CC="${ARM_CROSS}-gcc"
      AR="${ARM_CROSS}-ar"
      LINKER="$CC"
      OWRT_ARCHES="arm_cortex-a7_neon-vfpv4 arm_cortex-a15_neon-vfpv4"
      ;;
    *) echo "未知架构: $ARCH（支持 x86_64 / aarch64 / armv7）" >&2; exit 1 ;;
  esac

  if [ ! -x "$(command -v "$CC" || true)" ] && [ ! -x "$CC" ]; then
    echo "缺少交叉编译器 $CC" >&2
    exit 1
  fi
  UNDERSCORE="${TARGET//-/_}"
  UPPER="$(echo "$TARGET" | tr 'a-z-' 'A-Z_')"

  echo "==> 构建 OpenWrt $ARCH ($TARGET, 静态 musl)"
  env \
    "CC_${UNDERSCORE}=${CC}" \
    "AR_${UNDERSCORE}=${AR}" \
    "CARGO_TARGET_${UPPER}_LINKER=${LINKER}" \
    CARGO_NET_OFFLINE="${CARGO_NET_OFFLINE:-true}" \
    cargo build --release --locked --target "$TARGET"

  BIN="$TARGET_DIR/$TARGET/release/NSGoGoGo-Home"
  test -x "$BIN"
  if readelf -l "$BIN" 2>/dev/null | grep -q 'INTERP'; then
    echo "警告: $BIN 不是静态二进制（仍含 INTERP）" >&2
  fi

  PKG_NAME="NSGoGoGo-Home-${VERSION}-openwrt-${ARCH}"
  STAGE="$WORK/$PKG_NAME"
  rm -rf "$STAGE"
  mkdir -p "$STAGE"
  install -m 755 "$BIN" "$STAGE/NSGoGoGo-Home"
  install -m 755 "$ROOT/openwrt/install-openwrt.sh" "$STAGE/install-openwrt.sh"
  install -m 755 "$ROOT/openwrt/nsgogogo-home.init" "$STAGE/nsgogogo-home.init"
  install -m 755 "$ROOT/openwrt/nsgogogo-home-setup" "$STAGE/nsgogogo-home-setup"
  install -m 640 "$ROOT/openwrt/config.toml" "$STAGE/config.toml"
  install -m 644 "$ROOT/openwrt/README.openwrt.md" "$STAGE/README.openwrt.md"
  install -m 644 "$ROOT/LICENSE" "$STAGE/LICENSE"

  TAR="$DIST/${PKG_NAME}.tar.gz"
  rm -f "$TAR" "$TAR.sha256"
  tar -czf "$TAR" -C "$WORK" "$PKG_NAME"
  (cd "$DIST" && sha256sum "${PKG_NAME}.tar.gz" > "${PKG_NAME}.tar.gz.sha256")
  echo "已生成 $TAR"

  for OWRT_ARCH in $OWRT_ARCHES; do
    IPK="$DIST/nsgogogo-home_${VERSION}-1_${OWRT_ARCH}.ipk"
    python3 "$ROOT/openwrt/mk-ipk.py" \
      --repo "$ROOT" --binary "$BIN" --version "$VERSION" \
      --openwrt-arch "$OWRT_ARCH" --out "$IPK"
    # 防回归：OpenWrt 23.05/24.10 只接受 tar.gz 外壳的 ipk（首成员 ./debian-binary）
    python3 - "$IPK" <<'PY'
import gzip, sys
first = gzip.open(sys.argv[1], "rb").read(64)
if not first.startswith(b"./debian-binary"):
    raise SystemExit(f"invalid OpenWrt ipk format: {sys.argv[1]}")
PY
    (cd "$DIST" && sha256sum "nsgogogo-home_${VERSION}-1_${OWRT_ARCH}.ipk" > "nsgogogo-home_${VERSION}-1_${OWRT_ARCH}.ipk.sha256")
  done
done

echo "==> 生成统一更新清单 dist/latest.json"
RELEASE_BASE_URL="$BASE_URL" python3 "$ROOT/scripts/update-manifest.py"

# 汇总校验
(cd "$DIST" && find . -maxdepth 1 -type f \( -name '*.tar.gz' -o -name '*.ipk' \) -printf '%f\n' | sort | xargs sha256sum > sha256sums.txt)
echo "OpenWrt 产物："
ls -lh "$DIST" | grep -E '\.(ipk|tar\.gz)$|latest.json|sha256sums.txt' || true
