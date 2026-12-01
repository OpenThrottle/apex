//! On macOS, compile the Swift dictation bridge (`swift/DictationBridge.swift` plus the SwiftUI
//! app's `SpeechDictationEngine.swift`) into a static library and link it with the Swift runtime
//! and the Speech and AVFoundation frameworks. Every other target builds nothing here.

use std::env;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::Command;

const BRIDGE: &str = "swift/DictationBridge.swift";
const ENGINE: &str = "../../native/apple/Shared/SpeechDictationEngine.swift";
/// The SwiftUI app's floor; the engine itself needs macOS 26 and checks at run time.
const MACOS_MIN: &str = "14.0";

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rustc-check-cfg=cfg(ot_dictation)");
    println!("cargo:rerun-if-changed={BRIDGE}");
    println!("cargo:rerun-if-changed={ENGINE}");
    let macos = env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "macos");
    let desktop = env::var_os("CARGO_FEATURE_DESKTOP").is_some();
    if !(macos && desktop) {
        return Ok(());
    }
    let arch = match env::var("CARGO_CFG_TARGET_ARCH")?.as_str() {
        "aarch64" => "arm64".to_owned(),
        other => other.to_owned(),
    };
    let out = PathBuf::from(env::var("OUT_DIR")?);
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let status = Command::new("xcrun")
        .args([
            "--sdk",
            "macosx",
            "swiftc",
            "-parse-as-library",
            "-static",
            "-emit-library",
            "-O",
        ])
        .args(["-module-name", "OtDictation", "-target"])
        .arg(format!("{arch}-apple-macos{MACOS_MIN}"))
        .arg(manifest.join(BRIDGE))
        .arg(manifest.join(ENGINE))
        .arg("-o")
        .arg(out.join("libot_dictation.a"))
        .status()?;
    if !status.success() {
        return Err(format!("swiftc failed to build the dictation bridge ({status})").into());
    }
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=ot_dictation");
    // The static library autolinks the Swift runtime: point the linker at the SDK's stubs, the
    // toolchain's back-deployment libraries, and the OS copy at run time.
    let sdk = xcrun(&["--sdk", "macosx", "--show-sdk-path"])?;
    println!("cargo:rustc-link-search=native={sdk}/usr/lib/swift");
    let swiftc = PathBuf::from(xcrun(&["--sdk", "macosx", "--find", "swiftc"])?);
    if let Some(toolchain) = swiftc.parent().and_then(Path::parent) {
        println!(
            "cargo:rustc-link-search=native={}",
            toolchain.join("lib/swift/macosx").display()
        );
    }
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
    for framework in ["Speech", "AVFoundation", "Foundation"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
    println!("cargo:rustc-cfg=ot_dictation");
    Ok(())
}

fn xcrun(args: &[&str]) -> Result<String, Box<dyn Error>> {
    let output = Command::new("xcrun").args(args).output()?;
    if !output.status.success() {
        return Err(format!("xcrun {} failed", args.join(" ")).into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}
