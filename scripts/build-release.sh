#!/usr/bin/env bash
# 构建 NSGoGoGo Home 的 x86_64 / aarch64 静态 musl 发布包与更新清单 latest.json。
# 用法: ./scripts/build-release.sh [x86_64] [aarch64]
# 环境变量:
#   UPDATE_BASE_URL  发布包对外可访问的目录 URL（用于生成 latest.json 中的下载地址）；
#                    默认 GitHub Release 资产地址 https://github.com/izyw/NSGoGoGo-Home/releases/download/v<version>
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
VERSION="$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)"
DIST="$ROOT/dist"
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
mkdir -p "$DIST/build" "$DIST/stage"
UPDATE_BASE_URL="${UPDATE_BASE_URL:-https://github.com/izyw/NSGoGoGo-Home/releases/download/v${VERSION}}"

if [ $# -eq 0 ]; then
  set -- x86_64 aarch64
fi

for ARCH in "$@"; do
  case "$ARCH" in
    x86_64)
      TARGET="x86_64-unknown-linux-musl"
      CC="x86_64-linux-musl-gcc"
      AR="x86_64-linux-gnu-ar"
      LINKER="$CC"
      ;;
    aarch64)
      TARGET="aarch64-unknown-linux-musl"
      CC="aarch64-linux-musl-gcc"
      AR="aarch64-linux-gnu-ar"
      LINKER="$CC"
      ;;
    *) echo "未知架构: $ARCH" >&2; exit 1 ;;
  esac

  if ! rustup target list --installed 2>/dev/null | grep -qx "$TARGET"; then
    echo "缺少 Rust target $TARGET，请先执行: rustup target add $TARGET" >&2
    exit 1
  fi
  if ! command -v "$CC" >/dev/null 2>&1; then
    echo "缺少交叉编译器 $CC，请安装对应的 musl 交叉工具链" >&2
    exit 1
  fi

  UNDERSCORE="${TARGET//-/_}"
  UPPER="$(echo "$TARGET" | tr 'a-z-' 'A-Z_')"

  echo "==> 构建 $ARCH ($TARGET, 静态 musl)"
  env \
    "CC_${UNDERSCORE}=${CC}" \
    "AR_${UNDERSCORE}=${AR}" \
    "CARGO_TARGET_${UPPER}_LINKER=${LINKER}" \
    cargo build --release --locked --target "$TARGET"

  BIN="$TARGET_DIR/$TARGET/release/NSGoGoGo-Home"
  test -x "$BIN"
  if readelf -l "$BIN" 2>/dev/null | grep -q 'INTERP'; then
    echo "警告: $BIN 不是静态二进制（仍含 INTERP）" >&2
  fi

  NAME="NSGoGoGo-Home-${VERSION}-linux-${ARCH}"
  OUT="$DIST/build/$ARCH"
  rm -rf "$OUT"
  mkdir -p "$OUT"
  install -m 755 "$BIN" "$OUT/NSGoGoGo-Home"

  STAGE="$DIST/stage/$NAME"
  rm -rf "$STAGE"
  mkdir -p "$STAGE/config" "$STAGE/rules" "$STAGE/systemd" "$STAGE/docs" "$STAGE/scripts"

  install -m 755 "$OUT/NSGoGoGo-Home" "$STAGE/NSGoGoGo-Home"
  install -m 644 "$ROOT/config/home.toml.example" "$STAGE/config/home.toml.example"
  install -m 644 "$ROOT/rules/domestic-domains.txt" "$STAGE/rules/domestic-domains.txt"
  install -m 755 "$ROOT/scripts/install.sh" "$STAGE/install.sh"
  install -m 644 "$ROOT/systemd/nsgogogo-home.service" "$STAGE/systemd/nsgogogo-home.service"
  install -m 644 "$ROOT/README.md" "$STAGE/README.md"
  [ -f "$ROOT/CHANGELOG.md" ] && install -m 644 "$ROOT/CHANGELOG.md" "$STAGE/CHANGELOG.md"
  install -m 644 "$ROOT/LICENSE" "$STAGE/LICENSE"
  install -m 644 "$ROOT/assets/logo.svg" "$STAGE/docs/logo.svg"
  install -m 755 "$ROOT/scripts/experience-browser.mjs" "$STAGE/scripts/experience-browser.mjs"
  [ -f "$ROOT/scripts/dns-latency-bench.mjs" ] && install -m 755 "$ROOT/scripts/dns-latency-bench.mjs" "$STAGE/scripts/dns-latency-bench.mjs"
  for doc in design.md verification.md dependency-patches.md performance-cache-wire-0.2.0.md windows.md unified-config-panel.md diagnostics-and-cache.md experience-check.md network-checkup.md wsl-linux-openwrt-test.md hedge-domestic-0.4.6.md feature-evaluation-keephot-doh3-0.4.14.md one-click-wizard-deploy-guide-0.4.15.md openwrt-passwall-test-0.4.16.md openwrt-passwall-oneclick-0.4.17.md latency-percentile-fix-0.4.18.md query-detail-plain-language-0.4.19.md; do
    [ -f "$ROOT/docs/$doc" ] && install -m 644 "$ROOT/docs/$doc" "$STAGE/docs/$doc"
  done

  TAR="$DIST/$NAME.tar.gz"
  rm -f "$TAR" "$TAR.sha256"
  tar -czf "$TAR" -C "$DIST/stage" "$NAME"
  (cd "$DIST" && sha256sum "$NAME.tar.gz" > "$NAME.tar.gz.sha256")
  echo "已生成 $TAR"
done

# 生成统一更新清单（合并 Linux / Windows / OpenWrt 现有产物）
echo "==> 生成 dist/latest.json（UPDATE_BASE_URL=${UPDATE_BASE_URL}）"
RELEASE_BASE_URL="$UPDATE_BASE_URL" python3 "$ROOT/scripts/update-manifest.py"

install -m 755 "$ROOT/scripts/install.sh" "$DIST/install.sh"

echo "全部完成："
ls -lh "$DIST"/NSGoGoGo-Home-"$VERSION"-linux-*.tar.gz "$DIST"/NSGoGoGo-Home-"$VERSION"-linux-*.tar.gz.sha256 "$DIST/latest.json" 2>/dev/null || true
