#!/usr/bin/env python3
"""构建 OpenWrt .ipk 包（tar.gz 外壳 + control.tar.gz + data.tar.gz）。

OpenWrt 23.05/24.10 的 opkg 使用新版 tar.gz 包格式（外层 tar.gz 包含
./debian-binary、./control.tar.gz、./data.tar.gz），不是旧式 ar 归档。
"""
import argparse
import io
import os
import pathlib
import shutil
import tarfile
import tempfile
import time


def add_file(tar: tarfile.TarFile, arcname: str, data: bytes, mode: int, mtime: int) -> None:
    info = tarfile.TarInfo(arcname)
    info.size = len(data)
    info.mode = mode
    info.mtime = mtime
    info.uid = info.gid = 0
    info.uname = info.gname = ""
    tar.addfile(info, io.BytesIO(data))


def add_dir(tar: tarfile.TarFile, arcname: str, mode: int, mtime: int) -> None:
    info = tarfile.TarInfo(arcname)
    info.type = tarfile.DIRTYPE
    info.mode = mode
    info.mtime = mtime
    info.uid = info.gid = 0
    info.uname = info.gname = ""
    tar.addfile(info)


def make_tar_gz(path: pathlib.Path, entries: list[tuple[str, str, object, int]], mtime: int) -> None:
    """entries: (arcname, kind, content(bytes) or None for dir, mode). kind: 'file'|'dir'"""
    with tarfile.open(path, "w:gz", compresslevel=9, format=tarfile.GNU_FORMAT) as tar:
        for arcname, kind, content, mode in entries:
            if kind == "dir":
                add_dir(tar, arcname, mode, mtime)
            else:
                add_file(tar, arcname, bytes(content), mode, mtime)  # type: ignore[arg-type]


def ipk_package(out: pathlib.Path, members: list[tuple[str, bytes]], mtime: int) -> None:
    """OpenWrt opkg 期望的外层为 GNU tar.gz（不含根目录项），成员顺序同官方包。"""
    with tarfile.open(out, "w:gz", compresslevel=9, format=tarfile.GNU_FORMAT) as tar:
        for name, data in members:
            if len(name) > 99:
                raise ValueError(f"ipk member name too long: {name}")
            add_file(tar, "./" + name, data, 0o644, mtime)


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--repo", required=True)
    ap.add_argument("--binary", required=True)
    ap.add_argument("--version", required=True)
    ap.add_argument("--openwrt-arch", required=True)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()

    repo = pathlib.Path(args.repo)
    owrt = repo / "openwrt"
    binary = pathlib.Path(args.binary)
    out = pathlib.Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    mtime = int(os.environ.get("SOURCE_DATE_EPOCH", time.time()))

    binary_bytes = binary.read_bytes()
    setup_bytes = (owrt / "nsgogogo-home-setup").read_bytes()
    init_bytes = (owrt / "nsgogogo-home.init").read_bytes()
    config_bytes = (owrt / "config.toml").read_bytes()
    readme_bytes = (owrt / "README.openwrt.md").read_bytes()
    license_bytes = (repo / "LICENSE").read_bytes()

    # data.tar.gz
    data_entries: list[tuple[str, str, object, int]] = [
        ("./", "dir", None, 0o755),
        ("./usr", "dir", None, 0o755),
        ("./usr/bin", "dir", None, 0o755),
        ("./usr/bin/nsgogogo-home", "file", binary_bytes, 0o755),
        ("./usr/bin/nsgogogo-home-setup", "file", setup_bytes, 0o755),
        ("./usr/share", "dir", None, 0o755),
        ("./usr/share/doc", "dir", None, 0o755),
        ("./usr/share/doc/nsgogogo-home", "dir", None, 0o755),
        ("./usr/share/doc/nsgogogo-home/README.openwrt.md", "file", readme_bytes, 0o644),
        ("./usr/share/doc/nsgogogo-home/LICENSE", "file", license_bytes, 0o644),
        ("./etc", "dir", None, 0o755),
        ("./etc/init.d", "dir", None, 0o755),
        ("./etc/init.d/nsgogogo-home", "file", init_bytes, 0o755),
        ("./etc/nsgogogo-home", "dir", None, 0o755),
        ("./etc/nsgogogo-home/config.toml", "file", config_bytes, 0o640),
        ("./etc/nsgogogo-home/data", "dir", None, 0o750),
    ]
    installed_bytes = sum(len(x[2]) for x in data_entries if x[1] == "file")
    # OpenWrt 24.10 opkg 的 control 解析器遇到空 "Depends: " 字段会段错误，
    # 因此仅在确实有依赖时才输出该字段；Installed-Size 按 OpenWrt 约定用字节数。
    depends_line = "Depends: libc\n"
    control_text = f"""Package: nsgogogo-home
Version: {args.version}-1
{depends_line}Source: nsgogogo-home
SourceName: nsgogogo-home
License: MIT + NO CLAUDE License (MITNC-1.0)
Section: net
SourceDateEpoch: {mtime}
Maintainer: NSGoGoGo Home maintainers
Architecture: {args.openwrt_arch}
Installed-Size: {installed_bytes}
Priority: optional
Description: NSGoGoGo Home - encrypted DNS gateway for home and small LANs
 Standalone LAN DNS forwarder (via dnsmasq) with encrypted upstreams
 (DoH/DoH3/DoT/DoQ), domestic/foreign split routing, web panel,
 statistics, query log and manifest based auto-update.
"""
    postinst_bytes = (owrt / "postinst").read_bytes()
    prerm_bytes = (owrt / "prerm").read_bytes()
    conffiles_bytes = b"/etc/nsgogogo-home/config.toml\n"

    control_entries: list[tuple[str, str, object, int]] = [
        ("./", "dir", None, 0o755),
        ("./control", "file", control_text.encode("utf-8"), 0o644),
        ("./postinst", "file", postinst_bytes, 0o755),
        ("./prerm", "file", prerm_bytes, 0o755),
        ("./conffiles", "file", conffiles_bytes, 0o644),
    ]

    with tempfile.TemporaryDirectory(prefix="nsgg-ipk-") as tmp:
        tmp_path = pathlib.Path(tmp)
        data_tar = tmp_path / "data.tar.gz"
        control_tar = tmp_path / "control.tar.gz"
        make_tar_gz(data_tar, data_entries, mtime)
        make_tar_gz(control_tar, control_entries, mtime)
        ipk_package(
            out,
            [
                ("debian-binary", b"2.0\n"),
                ("data.tar.gz", data_tar.read_bytes()),
                ("control.tar.gz", control_tar.read_bytes()),
            ],
            mtime,
        )
    print(f"ipk: {out} ({out.stat().st_size} bytes, arch={args.openwrt_arch}, installed~{installed_bytes} bytes)")


if __name__ == "__main__":
    main()
