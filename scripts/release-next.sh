#!/usr/bin/env bash
# 自动升版本（第三位 +1；第三位为 9 时进到第二位并归零）→ 校验 CHANGELOG → 测试/clippy → 打包。
# 用法：
#   1) 先在 CHANGELOG.md 顶部写入 `## <新版本> - <日期>` 与实际修改；
#   2) ./scripts/release-next.sh
# 环境变量 UPDATE_BASE_URL 用于生成 latest.json 下载地址（默认 GitHub Release 资产地址）。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if [ "${1:-}" = "--help" ]; then
  echo "用法: ./scripts/release-next.sh（自动第三位 +1 并打包；先在 CHANGELOG.md 写好新版本条目）"
  echo "仅重新打包当前版本请直接运行 ./scripts/build-release.sh"
  exit 0
fi

CUR="$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)"
IFS='.' read -r MAJOR MINOR PATCH <<< "$CUR"
if [ "$PATCH" -ge 9 ]; then
  MINOR=$((MINOR + 1)); PATCH=0
else
  PATCH=$((PATCH + 1))
fi
NEW="${MAJOR}.${MINOR}.${PATCH}"
echo "==> 版本: $CUR → $NEW"

if ! grep -q "^## ${NEW} " CHANGELOG.md; then
  echo "错误: 请先在 CHANGELOG.md 顶部写入 '## ${NEW} - <日期>' 及实际修改条目，再运行本脚本。" >&2
  exit 1
fi

/usr/bin/env python3 - "$CUR" "$NEW" <<'PY'
import re, sys
from pathlib import Path
old, new = sys.argv[1], sys.argv[2]
root = Path.cwd()
# Cargo.toml
p = root / "Cargo.toml"
s = p.read_text(encoding="utf-8")
s2 = re.sub(r'^version = "[^"]+"', f'version = "{new}"', s, count=1, flags=re.M)
assert s2 != s, "Cargo.toml version 未更新"
p.write_text(s2, encoding="utf-8")
# Cargo.lock 中本包版本
p = root / "Cargo.lock"
s = p.read_text(encoding="utf-8")
pattern = re.compile(r'(\[\[package\]\]\nname = "nsgogogo-home"\nversion = ")[^"]+(")')
s2, n = pattern.subn(rf'\g<1>{new}\g<2>', s, count=1)
assert n == 1, "Cargo.lock 未找到 nsgogogo-home package 条目"
p.write_text(s2, encoding="utf-8")
# README 版本行
p = root / "README.md"
s = p.read_text(encoding="utf-8")
s2 = s.replace(f"- 版本：{old}", f"- 版本：{new}", 1)
p.write_text(s2, encoding="utf-8")
# installer 版本号与 README 包名示例
p = root / "scripts/install.sh"
s = p.read_text(encoding="utf-8")
s2 = s.replace(f'VERSION="{old}"', f'VERSION="{new}"', 1)
p.write_text(s2, encoding="utf-8")
print(f"已更新 Cargo.toml / Cargo.lock / README.md / scripts/install.sh 到 {new}")
PY

chmod 755 scripts/*.sh
CARGO_NET_OFFLINE="${CARGO_NET_OFFLINE:-true}" cargo test --locked
CARGO_NET_OFFLINE="${CARGO_NET_OFFLINE:-true}" cargo clippy --locked --all-targets -- -D warnings
UPDATE_BASE_URL="${UPDATE_BASE_URL:-https://github.com/izyw/NSGoGoGo-Home/releases/download/v${NEW}}" ./scripts/build-release.sh

echo "完成: NSGoGoGo-Home ${NEW} 已打包，清单见 dist/latest.json"
