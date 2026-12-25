#!/usr/bin/env python3
"""汇总 dist 中现有产物，生成统一的 dist/latest.json（Linux / Windows / OpenWrt 通用）。

平台键：
- 旧版兼容：x86_64 / aarch64（Linux tar.gz）
- 显式平台：linux-x86_64 / linux-aarch64
- Windows：windows-x86_64（单文件 .exe，kind=exe）
- OpenWrt：openwrt-x86_64 / openwrt-aarch64 / openwrt-armv7

默认下载地址前缀为 GitHub Releases：
  https://github.com/izyw/NSGoGoGo-Home/releases/download/v<version>
可用 RELEASE_BASE_URL（或旧变量 UPDATE_BASE_URL）覆盖。
"""
from __future__ import annotations

import hashlib
import io
import json
import os
import re
import tarfile
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DIST = ROOT / "dist"
OPENWRT_DIST = DIST / "openwrt"
VERSION = re.search(r'^version = "([^"]+)"', (ROOT / "Cargo.toml").read_text(encoding="utf-8"), re.M).group(1)
BASE = (
    os.environ.get("RELEASE_BASE_URL")
    or os.environ.get("UPDATE_BASE_URL")
    or f"https://github.com/izyw/NSGoGoGo-Home/releases/download/v{VERSION}"
).rstrip("/")


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def read_changelog_notes() -> str:
    changelog = ROOT / "CHANGELOG.md"
    if not changelog.exists():
        return ""
    text = changelog.read_text(encoding="utf-8")
    match = re.search(rf"^## {re.escape(VERSION)}\b.*?$\n(.*?)(?=^## |\Z)", text, re.M | re.S)
    if not match:
        return ""
    notes = re.sub(r"`([^`]*)`", r"\1", match.group(1).strip())
    notes = notes.replace("**", "")
    return re.sub(r"^- ", "• ", notes, flags=re.M)


def tar_binary_sha(tar_path: Path, member: str) -> str | None:
    try:
        with tarfile.open(tar_path, "r:gz") as tf:
            f = tf.extractfile(member)
            return sha256_bytes(f.read()) if f else None
    except Exception:
        return None


def main() -> int:
    platforms: dict[str, dict] = {}
    # Linux tar.gz（旧键 x86_64/aarch64 与显式 linux-* 都指向同一包）
    for arch in ("x86_64", "aarch64"):
        name = f"NSGoGoGo-Home-{VERSION}-linux-{arch}"
        tar = DIST / f"{name}.tar.gz"
        if not tar.exists():
            continue
        data = tar.read_bytes()
        bsha = tar_binary_sha(tar, f"{name}/NSGoGoGo-Home")
        entry = {
            "url": f"{BASE}/{name}.tar.gz",
            "sha256": sha256_bytes(data),
            "tarball_bytes": len(data),
            "binary_sha256": bsha,
            "binary_path": f"{name}/NSGoGoGo-Home",
        }
        platforms[arch] = dict(entry)
        platforms[f"linux-{arch}"] = dict(entry)

    # Windows 单文件 exe（供自动更新直接下载）
    win_name = f"NSGoGoGo-Home-{VERSION}-windows-x86_64.exe"
    win_exe = DIST / win_name
    if win_exe.exists():
        data = win_exe.read_bytes()
        platforms["windows-x86_64"] = {
            "url": f"{BASE}/{win_name}",
            "sha256": sha256_bytes(data),
            "binary_sha256": sha256_bytes(data),
            "kind": "exe",
        }

    # OpenWrt tar.gz
    for arch in ("x86_64", "aarch64", "armv7"):
        name = f"NSGoGoGo-Home-{VERSION}-openwrt-{arch}"
        tar = OPENWRT_DIST / f"{name}.tar.gz"
        if not tar.exists():
            continue
        data = tar.read_bytes()
        platforms[f"openwrt-{arch}"] = {
            "url": f"{BASE}/{name}.tar.gz",
            "sha256": sha256_bytes(data),
            "tarball_bytes": len(data),
            "binary_sha256": tar_binary_sha(tar, f"{name}/NSGoGoGo-Home"),
            "binary_path": f"{name}/NSGoGoGo-Home",
        }

    if not platforms:
        raise SystemExit("dist 中没有可用发布包，请先构建")

    manifest = {
        "version": VERSION,
        "built_at_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "notes": read_changelog_notes(),
        "platforms": platforms,
    }
    text = json.dumps(manifest, ensure_ascii=False, indent=2) + "\n"
    (DIST / "latest.json").write_text(text, encoding="utf-8")
    (DIST / f"RELEASE-{VERSION}.json").write_text(text, encoding="utf-8")
    OPENWRT_DIST.mkdir(parents=True, exist_ok=True)
    (OPENWRT_DIST / "latest.json").write_text(text, encoding="utf-8")
    print(f"已写入 dist/latest.json（平台键: {', '.join(platforms)}；base={BASE}）")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
