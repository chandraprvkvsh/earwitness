//! macOS: help the linker find Swift's compatibility libraries.
//!
//! The ScreenCaptureKit binding only names the place where a full Xcode keeps them. With the Command Line Tools
//! alone they are elsewhere, and linking fails on `swiftCompatibility56`.
use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let Ok(out) = Command::new("xcode-select").arg("--print-path").output() else {
        return;
    };
    let dir = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    // Command Line Tools only; a full Xcode has the path that the binding already gives.
    let lib = dir.join("usr/lib/swift/macosx");
    if lib.is_dir() {
        println!("cargo:rustc-link-search=native={}", lib.display());
    }
}
