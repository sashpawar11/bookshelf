//! Linux build helper: GPUI links against xcb / xkbcommon. Distros only ship the
//! unversioned `libfoo.so` symlink in the `-dev` package, so when it is missing we
//! create a symlink to the runtime library (`libfoo.so.N`) inside OUT_DIR and add
//! that directory to the linker search path. No headers are required.
#[cfg(unix)]
use std::path::{Path, PathBuf};

#[cfg(not(unix))]
fn main() {}

#[cfg(unix)]
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
        return;
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("linkshim");
    let _ = std::fs::create_dir_all(&out);
    let dirs = [
        "/usr/lib/x86_64-linux-gnu",
        "/usr/lib/aarch64-linux-gnu",
        "/usr/lib64",
        "/usr/lib",
        "/lib/x86_64-linux-gnu",
    ];
    let mut added = false;
    for lib in ["xcb", "xkbcommon", "xkbcommon-x11"] {
        let plain = format!("lib{lib}.so");
        if dirs.iter().any(|d| Path::new(d).join(&plain).exists()) {
            continue;
        }
        let Some(versioned) = dirs.iter().find_map(|d| find_versioned(Path::new(d), &plain)) else {
            println!("cargo:warning=could not find runtime library for -l{lib}");
            continue;
        };
        let link = out.join(&plain);
        let _ = std::fs::remove_file(&link);
        if std::os::unix::fs::symlink(&versioned, &link).is_ok() {
            added = true;
        }
    }
    if added {
        println!("cargo:rustc-link-search=native={}", out.display());
    }
}

#[cfg(unix)]
fn find_versioned(dir: &Path, plain: &str) -> Option<PathBuf> {
    let prefix = format!("{plain}.");
    let mut best: Option<PathBuf> = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(&prefix) {
            // Prefer the shortest name (libfoo.so.1 over libfoo.so.1.0.0).
            if best.as_ref().map_or(true, |b| name.len() < b.file_name().unwrap().len()) {
                best = Some(entry.path());
            }
        }
    }
    best
}
