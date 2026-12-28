//! Compile the app's Swift bridges into a static library and link it with the Swift runtime:
//!
//! - macOS desktop: the dictation bridge (`swift/DictationBridge.swift` plus the SwiftUI app's
//!   `SpeechDictationEngine.swift`), with the Speech and AVFoundation frameworks.
//! - iOS: the QR scanner bridge (`swift/QRScanBridge.swift` plus the SwiftUI app's
//!   `QRScanner.swift`), with AVFoundation, UIKit and SwiftUI.
//!
//! Every other target builds nothing here.

use std::env;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::Command;

const DICTATION_BRIDGE: &str = "swift/DictationBridge.swift";
const DICTATION_ENGINE: &str = "../../native/apple/Shared/SpeechDictationEngine.swift";
const QR_BRIDGE: &str = "swift/QRScanBridge.swift";
const QR_SCANNER: &str = "../../native/apple/Shared/QRScanner.swift";
/// The SwiftUI app's floor; the engine itself needs macOS 26 and checks at run time.
const MACOS_MIN: &str = "14.0";
/// The iOS floor `cargo xtask package-ios` builds for, unless `IPHONEOS_DEPLOYMENT_TARGET` says.
/// Set that variable for the whole build (`package-dioxus-mobile` does): rustc otherwise links for
/// iOS 10, and the Swift objects built for this floor fail to link.
const IOS_MIN: &str = "17.0";

/// One Swift static library: its sources, the SDK and target to build them for, and what it links.
struct Bridge {
    module: &'static str,
    lib: &'static str,
    sources: [&'static str; 2],
    sdk: &'static str,
    /// The toolchain's back-deployment folder under `lib/swift/`.
    platform_dir: &'static str,
    target: String,
    frameworks: &'static [&'static str],
    cfg: &'static str,
}

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rustc-check-cfg=cfg(ot_dictation)");
    println!("cargo:rustc-check-cfg=cfg(ot_qr_scan)");
    for source in [DICTATION_BRIDGE, DICTATION_ENGINE, QR_BRIDGE, QR_SCANNER] {
        println!("cargo:rerun-if-changed={source}");
    }
    println!("cargo:rerun-if-env-changed=IPHONEOS_DEPLOYMENT_TARGET");
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let arch = match env::var("CARGO_CFG_TARGET_ARCH")?.as_str() {
        "aarch64" => "arm64".to_owned(),
        other => other.to_owned(),
    };
    let bridge = match os.as_str() {
        "macos" if env::var_os("CARGO_FEATURE_DESKTOP").is_some() => Bridge {
            module: "OtDictation",
            lib: "ot_dictation",
            sources: [DICTATION_BRIDGE, DICTATION_ENGINE],
            sdk: "macosx",
            platform_dir: "macosx",
            target: format!("{arch}-apple-macos{MACOS_MIN}"),
            frameworks: &["Speech", "AVFoundation", "Foundation"],
            cfg: "ot_dictation",
        },
        "ios" => {
            let simulator = env::var("CARGO_CFG_TARGET_ABI").is_ok_and(|abi| abi == "sim")
                || env::var("TARGET").is_ok_and(|target| target.ends_with("-sim"));
            let min = env::var("IPHONEOS_DEPLOYMENT_TARGET").unwrap_or_else(|_| IOS_MIN.to_owned());
            let (sdk, suffix) = if simulator {
                ("iphonesimulator", "-simulator")
            } else {
                ("iphoneos", "")
            };
            if simulator {
                simulator_entitlements()?;
            }
            Bridge {
                module: "OtQrScan",
                lib: "ot_qr_scan",
                sources: [QR_BRIDGE, QR_SCANNER],
                sdk,
                platform_dir: sdk,
                target: format!("{arch}-apple-ios{min}{suffix}"),
                frameworks: &["AVFoundation", "UIKit", "SwiftUI", "Foundation"],
                cfg: "ot_qr_scan",
            }
        }
        _ => return Ok(()),
    };
    build(&bridge)
}

/// A simulator reads an app's entitlements from a section of its executable, as Xcode links it: an ad-hoc
/// signature may not carry them. Without an identity of its own the app has no Keychain, so it could
/// not keep the token it gets when it pairs. A device build gets its own from its profile.
fn simulator_entitlements() -> Result<(), Box<dyn Error>> {
    let file = PathBuf::from(env::var("OUT_DIR")?).join("simulator.entitlements");
    std::fs::write(
        &file,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>application-identifier</key><string>SIMULATOR.ai.openthrottle.apex.dioxus</string>
</dict></plist>
"#,
    )?;
    println!(
        "cargo:rustc-link-arg-bins=-Wl,-sectcreate,__TEXT,__entitlements,{}",
        file.display()
    );
    Ok(())
}

fn build(bridge: &Bridge) -> Result<(), Box<dyn Error>> {
    let out = PathBuf::from(env::var("OUT_DIR")?);
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let status = Command::new("xcrun")
        .args([
            "--sdk",
            bridge.sdk,
            "swiftc",
            "-parse-as-library",
            "-static",
            "-emit-library",
            "-O",
        ])
        .args(["-module-name", bridge.module, "-target", &bridge.target])
        .args(bridge.sources.iter().map(|source| manifest.join(source)))
        .arg("-o")
        .arg(out.join(format!("lib{}.a", bridge.lib)))
        .status()?;
    if !status.success() {
        return Err(format!("swiftc failed to build {} ({status})", bridge.module).into());
    }
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static={}", bridge.lib);
    // The static library autolinks the Swift runtime: point the linker at the SDK's stubs, the
    // toolchain's back-deployment libraries, and the OS copy at run time.
    let sdk = xcrun(&["--sdk", bridge.sdk, "--show-sdk-path"])?;
    println!("cargo:rustc-link-search=native={sdk}/usr/lib/swift");
    let swiftc = PathBuf::from(xcrun(&["--sdk", bridge.sdk, "--find", "swiftc"])?);
    if let Some(toolchain) = swiftc.parent().and_then(Path::parent) {
        println!(
            "cargo:rustc-link-search=native={}",
            toolchain
                .join("lib/swift")
                .join(bridge.platform_dir)
                .display()
        );
    }
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
    for framework in bridge.frameworks {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
    println!("cargo:rustc-cfg={}", bridge.cfg);
    Ok(())
}

fn xcrun(args: &[&str]) -> Result<String, Box<dyn Error>> {
    let output = Command::new("xcrun").args(args).output()?;
    if !output.status.success() {
        return Err(format!("xcrun {} failed", args.join(" ")).into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}
