#!/usr/bin/env bash
# 构建 Windows x64 发布包：NSGoGoGo-Home-<version>-windows-x86_64.zip
# 依赖：Rust 目标 x86_64-pc-windows-gnu（x86_64-w64-mingw32-gcc），Python3。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

VERSION="$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)"
TARGET_TRIPLE="${WINDOWS_TARGET:-x86_64-pc-windows-gnu}"
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
EXE="$TARGET_DIR/$TARGET_TRIPLE/release/NSGoGoGo-Home.exe"
PACKAGE_NAME="NSGoGoGo-Home-${VERSION}-windows-x86_64"
STAGE="$ROOT/dist/windows/$PACKAGE_NAME"
ZIP="$ROOT/dist/$PACKAGE_NAME.zip"

echo "==> 构建 Windows 版 NSGoGoGo Home ${VERSION} (${TARGET_TRIPLE})"
if [ "${SKIP_BUILD:-0}" != "1" ]; then
  CARGO_NET_OFFLINE="${CARGO_NET_OFFLINE:-true}" CARGO_TARGET_DIR="$TARGET_DIR" \
    cargo build --release --locked --offline --target "$TARGET_TRIPLE"
fi
[ -f "$EXE" ] || { echo "错误: 未找到 $EXE" >&2; exit 1; }

rm -rf "$STAGE"
mkdir -p "$STAGE" "$ROOT/dist/windows"
cp "$EXE" "$STAGE/NSGoGoGo-Home.exe"
cp windows/README-Windows.txt "$STAGE/README-Windows.txt"
cp windows/install-windows.cmd "$STAGE/install-windows.cmd"
cp windows/install-windows.ps1 "$STAGE/install-windows.ps1"
cp LICENSE "$STAGE/LICENSE.txt"

python3 - "$STAGE" "$ZIP" "$PACKAGE_NAME" <<'PY'
import sys, zipfile
from pathlib import Path
stage = Path(sys.argv[1]); out = Path(sys.argv[2]); top = sys.argv[3]
with zipfile.ZipFile(out, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
    for p in sorted(stage.rglob("*")):
        if p.is_file():
            zf.write(p, arcname=f"{top}/{p.relative_to(stage).as_posix()}")
print(f"zip: {out} ({out.stat().st_size} bytes)")
PY

cp "$EXE" "$ROOT/dist/NSGoGoGo-Home-${VERSION}-windows-x86_64.exe"
(cd "$ROOT/dist" && sha256sum "NSGoGoGo-Home-${VERSION}-windows-x86_64.exe" > "NSGoGoGo-Home-${VERSION}-windows-x86_64.exe.sha256")
(cd "$ROOT/dist" && sha256sum "$(basename "$ZIP")" > "$(basename "$ZIP").sha256")
python3 - "$ROOT" "$VERSION" "$ZIP" "$EXE" <<'PY'
import hashlib, json, sys, time
from pathlib import Path
root=Path(sys.argv[1]); version=sys.argv[2]; z=Path(sys.argv[3]); exe=Path(sys.argv[4])
def sha(p):
    h=hashlib.sha256()
    with open(p,'rb') as f:
        for chunk in iter(lambda: f.read(1<<20), b''):
            h.update(chunk)
    return h.hexdigest()
meta={
  "version": version,
  "platform": "windows-x86_64",
  "file": z.name,
  "size": z.stat().st_size,
  "sha256": sha(z),
  "binary_sha256": sha(exe),
  "binary_size": exe.stat().st_size,
  "created_at": time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()),
  "notes": "现代卡片式 Windows 启动窗口（开机自启/启动时隐藏到托盘/网页端口/系统托盘）+ 网页统一配置与调试 + 自动更新（启动器替换 exe 并重启）"
}
out=root/'dist'/f'NSGoGoGo-Home-{version}-windows-x86_64.json'
out.write_text(json.dumps(meta, ensure_ascii=False, indent=2)+"\n", encoding='utf-8')
print(json.dumps(meta, ensure_ascii=False, indent=2))
PY

echo "==> 更新统一清单 dist/latest.json"
RELEASE_BASE_URL="${RELEASE_BASE_URL:-${UPDATE_BASE_URL:-https://github.com/izyw/NSGoGoGo-Home/releases/download/v${VERSION}}}" python3 "$ROOT/scripts/update-manifest.py"

echo "==> 产物:"
ls -lh "$ZIP" "$ZIP.sha256" "$ROOT/dist/NSGoGoGo-Home-${VERSION}-windows-x86_64.exe" "$ROOT/dist/NSGoGoGo-Home-${VERSION}-windows-x86_64.json"
unzip -l "$ZIP" | sed -n '1,14p'
