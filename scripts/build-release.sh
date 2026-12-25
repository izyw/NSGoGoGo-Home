#!/usr/bin/env bash
# 构建 NSGoGoGo Home 的 x86_64 / aarch64 静态 musl 发布包与更新清单 latest.json。
# 用法: ./scripts/build-release.sh [x86_64] [aarch64]
# 环境变量:
#   UPDATE_BASE_URL  发布包对外可访问的目录 URL（用于生成 latest.json 中的下载地址）；
#                    默认 https://your-domain.example/nsgogogo-home（占位，正式发布务必设置）
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
VERSION="$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)"
DIST="$ROOT/dist"
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
mkdir -p "$DIST/build" "$DIST/stage"
UPDATE_BASE_URL="${UPDATE_BASE_URL:-https://your-domain.example/nsgogogo-home}"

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
  mkdir -p "$STAGE/config" "$STAGE/rules" "$STAGE/systemd" "$STAGE/docs"

  install -m 755 "$OUT/NSGoGoGo-Home" "$STAGE/NSGoGoGo-Home"
  install -m 644 "$ROOT/config/home.toml.example" "$STAGE/config/home.toml.example"
  install -m 644 "$ROOT/rules/domestic-domains.txt" "$STAGE/rules/domestic-domains.txt"
  install -m 755 "$ROOT/scripts/install.sh" "$STAGE/install.sh"
  install -m 644 "$ROOT/systemd/nsgogogo-home.service" "$STAGE/systemd/nsgogogo-home.service"
  install -m 644 "$ROOT/README.md" "$STAGE/README.md"
  [ -f "$ROOT/CHANGELOG.md" ] && install -m 644 "$ROOT/CHANGELOG.md" "$STAGE/CHANGELOG.md"
  install -m 644 "$ROOT/LICENSE" "$STAGE/LICENSE"
  install -m 644 "$ROOT/assets/logo.svg" "$STAGE/docs/logo.svg"
  for doc in design.md verification.md dependency-patches.md performance-cache-wire-0.2.0.md windows.md unified-config-panel.md; do
    [ -f "$ROOT/docs/$doc" ] && install -m 644 "$ROOT/docs/$doc" "$STAGE/docs/$doc"
  done

  TAR="$DIST/$NAME.tar.gz"
  rm -f "$TAR" "$TAR.sha256"
  tar -czf "$TAR" -C "$DIST/stage" "$NAME"
  (cd "$DIST" && sha256sum "$NAME.tar.gz" > "$NAME.tar.gz.sha256")
  echo "已生成 $TAR"
done

# 生成更新清单（包含当前 dist 中存在的所有架构产物）
echo "==> 生成 dist/latest.json（UPDATE_BASE_URL=${UPDATE_BASE_URL}）"
UPDATE_BASE_URL="$UPDATE_BASE_URL" VERSION="$VERSION" python3 - <<'PY'
import hashlib, json, os, re, subprocess
from datetime import datetime, timezone
from pathlib import Path

root = Path.cwd()
dist = root / "dist"
version = os.environ["VERSION"]
base = os.environ["UPDATE_BASE_URL"].rstrip("/")

notes = ""
changelog = root / "CHANGELOG.md"
if changelog.exists():
    text = changelog.read_text(encoding="utf-8")
    m = re.search(rf"^## {re.escape(version)}\b.*?$\n(.*?)(?=^## |\Z)", text, re.M | re.S)
    if m:
        notes = m.group(1).strip()
        notes = re.sub(r"`([^`]*)`", r"\1", notes)
        notes = notes.replace("**", "")
        notes = re.sub(r"^- ", "• ", notes, flags=re.M)

platforms = {}
for arch in ("x86_64", "aarch64"):
    name = f"NSGoGoGo-Home-{version}-linux-{arch}"
    tar = dist / f"{name}.tar.gz"
    if not tar.exists():
        continue
    data = tar.read_bytes()
    # 从 tar 包中读取二进制并计算哈希（不依赖临时解包）
    import tarfile, io
    binary_sha = None
    with tarfile.open(tar, "r:gz") as tf:
        member = tf.getmember(f"{name}/NSGoGoGo-Home")
        binary_sha = hashlib.sha256(tf.extractfile(member).read()).hexdigest()
    platforms[arch] = {
        "url": f"{base}/{name}.tar.gz",
        "sha256": hashlib.sha256(data).hexdigest(),
        "tarball_bytes": len(data),
        "binary_sha256": binary_sha,
        "binary_path": f"{name}/NSGoGoGo-Home",
    }

if not platforms:
    raise SystemExit("dist 中没有可用的发布包，请先构建")

manifest = {
    "version": version,
    "built_at_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    "notes": notes,
    "platforms": platforms,
}
text = json.dumps(manifest, ensure_ascii=False, indent=2) + "\n"
(dist / "latest.json").write_text(text, encoding="utf-8")
(dist / f"RELEASE-{version}.json").write_text(text, encoding="utf-8")
print(f"已写入 {dist / 'latest.json'}（架构: {', '.join(platforms)}）")
PY

install -m 755 "$ROOT/scripts/install.sh" "$DIST/install.sh"

echo "全部完成："
ls -lh "$DIST"/NSGoGoGo-Home-"$VERSION"-linux-*.tar.gz "$DIST"/NSGoGoGo-Home-"$VERSION"-linux-*.tar.gz.sha256 "$DIST/latest.json" 2>/dev/null || true
