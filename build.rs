//! Embeds the application icon and Windows version information into
//! `DualSenseMouse.exe` (Explorer, taskbar, file properties and "Open with").
//!
//! The resource script is compiled by the MinGW `windres` from the same
//! toolchain that links the GNU-target executable. Only the GUI binary
//! (`dualsense-mouse`) gets the resource; helper binaries stay untouched.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn numeric_version(v: &str) -> [u16; 4] {
    let core = v.split(['-', '+']).next().unwrap_or(v);
    let mut out = [0u16; 4];
    for (i, part) in core.split('.').take(4).enumerate() {
        out[i] = part.parse::<u16>().unwrap_or(0);
    }
    out
}

fn find_windres() -> Option<PathBuf> {
    if let Ok(p) = env::var("WINDRES") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    for var in ["CC_x86_64_pc_windows_gnu", "AR_x86_64_pc_windows_gnu", "CXX_x86_64_pc_windows_gnu"] {
        if let Ok(v) = env::var(var) {
            if let Some(dir) = Path::new(&v).parent() {
                dirs.push(dir.to_path_buf());
            }
        }
    }
    if let Ok(path) = env::var("PATH") {
        dirs.extend(env::split_paths(&path));
    }
    for dir in dirs {
        for name in ["windres.exe", "x86_64-w64-mingw32-windres.exe", "windres"] {
            let cand = dir.join(name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=installer/assets/dsm.ico");
    println!("cargo:rerun-if-env-changed=WINDRES");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if target_os != "windows" || target_arch != "x86_64" {
        return;
    }
    if target_env != "gnu" {
        println!("cargo:warning=exe icon resource is only embedded for the GNU Windows target; skipping");
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".into()));
    let icon = manifest_dir.join("installer").join("assets").join("dsm.ico");
    if !icon.is_file() {
        println!("cargo:warning=installer/assets/dsm.ico not found; exe icon resource skipped");
        return;
    }
    let Some(windres) = find_windres() else {
        println!("cargo:warning=windres not found; exe icon resource skipped");
        return;
    };

    let version = env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let [maj, min, pat, bld] = numeric_version(&version);
    let icon_rc = icon.to_string_lossy().replace('\\', "/");
    let esc = |s: &str| s.replace('"', "'");
    let rc = format!(
        "1 ICON \"{icon_rc}\"\r\n\
         1 VERSIONINFO\r\n\
         FILEVERSION {maj},{min},{pat},{bld}\r\n\
         PRODUCTVERSION {maj},{min},{pat},{bld}\r\n\
         FILEFLAGSMASK 0x3fL\r\n\
         FILEFLAGS 0x0L\r\n\
         FILEOS 0x40004L\r\n\
         FILETYPE 0x1L\r\n\
         FILESUBTYPE 0x0L\r\n\
         BEGIN\r\n\
         \x20   BLOCK \"StringFileInfo\"\r\n\
         \x20   BEGIN\r\n\
         \x20       BLOCK \"040904b0\"\r\n\
         \x20       BEGIN\r\n\
         \x20           VALUE \"CompanyName\", \"Just4KL / Just4Sense\"\r\n\
         \x20           VALUE \"FileDescription\", \"Just4Sense Mouse\"\r\n\
         \x20           VALUE \"FileVersion\", \"{full}\"\r\n\
         \x20           VALUE \"InternalName\", \"DualSenseMouse\"\r\n\
         \x20           VALUE \"LegalCopyright\", \"Copyright (c) 2026 Just4Sense (Just4KL)\"\r\n\
         \x20           VALUE \"OriginalFilename\", \"DualSenseMouse.exe\"\r\n\
         \x20           VALUE \"ProductName\", \"Just4Sense Mouse\"\r\n\
         \x20           VALUE \"ProductVersion\", \"{full}\"\r\n\
         \x20       END\r\n\
         \x20   END\r\n\
         \x20   BLOCK \"VarFileInfo\"\r\n\
         \x20   BEGIN\r\n\
         \x20       VALUE \"Translation\", 0x409, 1200\r\n\
         \x20   END\r\n\
         END\r\n",
        full = esc(&version),
    );

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let rc_path = out_dir.join("app_icon.rc");
    let obj_path = out_dir.join("app_icon.o");
    if let Err(e) = fs::write(&rc_path, rc) {
        println!("cargo:warning=could not write app_icon.rc: {e}");
        return;
    }
    let status = Command::new(&windres)
        .arg("--input")
        .arg(&rc_path)
        .arg("--output")
        .arg(&obj_path)
        .arg("--output-format=coff")
        .arg("--target=pe-x86-64")
        .status();
    match status {
        Ok(s) if s.success() && obj_path.is_file() => {
            println!("cargo:rustc-link-arg-bin=dualsense-mouse={}", obj_path.display());
        }
        Ok(s) => println!("cargo:warning=windres failed with status {s}; exe icon resource skipped"),
        Err(e) => println!("cargo:warning=could not run windres: {e}; exe icon resource skipped"),
    }
}
