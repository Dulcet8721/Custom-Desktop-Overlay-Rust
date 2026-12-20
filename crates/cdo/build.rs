//! Embeds `assets/logo.ico` as the Windows executable icon, so Explorer,
//! shortcuts, the taskbar and Alt+Tab all show the application logo.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=../../assets/logo.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let icon = manifest_dir
        .join("..")
        .join("..")
        .join("assets")
        .join("logo.ico");
    if !icon.is_file() {
        return;
    }
    let Some(out_dir) = env::var_os("OUT_DIR").map(PathBuf::from) else {
        return;
    };
    let rc_path = out_dir.join("app_icon.rc");
    let res_path = out_dir.join("app_icon.res");
    let icon_path = icon.to_string_lossy().replace('\\', "/");
    if fs::write(&rc_path, format!("1 ICON \"{icon_path}\"\n")).is_err() {
        return;
    }
    if compile_resource(&rc_path, &res_path) {
        println!("cargo:rustc-link-arg-bins={}", res_path.display());
    } else {
        println!("cargo:warning=resource compiler not found; executable icon was not embedded");
    }
}

fn compile_resource(rc: &Path, res: &Path) -> bool {
    // GNU windres (MSYS2 / MinGW) is the simplest option when available.
    if let Ok(status) = Command::new("windres")
        .arg("--input")
        .arg(rc)
        .arg("--output")
        .arg(res)
        .arg("--output-format=coff")
        .status()
        && status.success()
    {
        return true;
    }
    // Fall back to the Windows SDK resource compiler (MSVC builds).
    for rc_exe in windows_sdk_resource_compilers() {
        if let Ok(status) = Command::new(&rc_exe)
            .arg("/nologo")
            .arg("/fo")
            .arg(res)
            .arg(rc)
            .status()
            && status.success()
        {
            return true;
        }
    }
    false
}

fn windows_sdk_resource_compilers() -> Vec<PathBuf> {
    let mut found = Vec::new();
    let kits_root = env::var_os("ProgramFiles(x86)")
        .map(PathBuf::from)
        .map(|base| base.join("Windows Kits").join("10").join("bin"));
    let Some(kits_root) = kits_root else {
        return found;
    };
    let Ok(entries) = fs::read_dir(kits_root) else {
        return found;
    };
    for entry in entries.flatten() {
        for arch in ["x64", "x86"] {
            let candidate = entry.path().join(arch).join("rc.exe");
            if candidate.is_file() {
                found.push(candidate);
            }
        }
    }
    found.sort();
    found.reverse();
    found
}
