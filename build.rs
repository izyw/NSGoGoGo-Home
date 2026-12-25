//! Windows 可执行文件资源：应用图标（窗口、任务栏、系统托盘与资源管理器共用）。

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=windows/nsgogogo-home.rc");
    println!("cargo:rerun-if-changed=windows/nsgogogo-home.ico");
    println!("cargo:rerun-if-changed=windows/nsgogogo-home.manifest");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let target = env::var("TARGET").unwrap_or_default();
    if !target.ends_with("windows-gnu") {
        println!("cargo:warning=非 MinGW 目标，跳过 Windows 图标资源链接");
        return;
    }
    let windres = env::var("WINDRES").unwrap_or_else(|_| {
        if target.starts_with("x86_64") {
            "x86_64-w64-mingw32-windres".to_string()
        } else if target.starts_with("aarch64") {
            "aarch64-w64-mingw32-windres".to_string()
        } else {
            "windres".to_string()
        }
    });
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR 未设置"));
    let resource_obj = out_dir.join("nsgogogo-home-windows-resource.o");
    let status = Command::new(&windres)
        .arg("--input")
        .arg("windows/nsgogogo-home.rc")
        .arg("--output")
        .arg(&resource_obj)
        .arg("--output-format=coff")
        .arg("--include-dir")
        .arg("windows")
        .status();
    match status {
        Ok(status) if status.success() => {
            println!("cargo:rustc-link-arg={}", resource_obj.display());
        }
        Ok(status) => panic!("windres 处理 Windows 图标资源失败：{status}"),
        Err(err) => panic!("无法执行 {windres}：{err}"),
    }
}
