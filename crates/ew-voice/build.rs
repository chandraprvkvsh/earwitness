//! Refuse a prebuilt sherpa-onnx archive that is not the pinned one. The crate that unpacks it does not check.

use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::{env, fs};

fn main() {
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../third_party");
    let list = root.join("sherpa-onnx.sha256");
    println!("cargo::rerun-if-changed={}", list.display());
    println!("cargo::rerun-if-env-changed=SHERPA_ONNX_LIB_DIR");
    println!("cargo::rerun-if-env-changed=SHERPA_ONNX_ARCHIVE_DIR");
    // Someone who built the library on their own vouches for it.
    if env::var_os("SHERPA_ONNX_LIB_DIR").is_some() {
        return;
    }
    let system = env::var("CARGO_CFG_TARGET_OS").unwrap();
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let kind = match (system.as_str(), arch.as_str()) {
        ("linux", "x86_64") => "-linux-x64-static-lib",
        ("macos", "aarch64") => "-osx-arm64-static-lib",
        _ => panic!("no pinned sherpa-onnx archive for {system} {arch}"),
    };
    let list = fs::read_to_string(&list).unwrap();
    let (sum, name) = list
        .lines()
        .find(|l| l.contains(kind))
        .and_then(|l| l.split_once("  "))
        .expect("the archive is listed");
    let dir = env::var_os("SHERPA_ONNX_ARCHIVE_DIR")
        .expect("SHERPA_ONNX_ARCHIVE_DIR is set in .cargo/config.toml");
    let archive = PathBuf::from(dir).join(name);
    println!("cargo::rerun-if-changed={}", archive.display());
    let bytes = fs::read(&archive).unwrap_or_else(|e| {
        panic!(
            "{}: {e}; run scripts/fetch-sherpa.sh first",
            archive.display()
        )
    });
    let got: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(got, sum, "{} is not the pinned archive", archive.display());
}
