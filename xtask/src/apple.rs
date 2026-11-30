//! `cargo xtask apple-app`: build the SwiftUI app for macOS or the iOS simulator with `swiftc`
//! alone: no Xcode project, so the whole build is this file and reviewable as text.
//!
//! It builds `ot-ffi` as a static library for the platform, compiles the generated bindings, the
//! shared views and the app entry point into one binary, and wraps it in an ad-hoc signed `.app`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Context;
use clap::ValueEnum;

use crate::codegen::target_dir;
use crate::workspace;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum Platform {
    Macos,
    IosSim,
}

struct Spec {
    rust_target: Option<&'static str>,
    sdk: &'static str,
    swift_target: &'static str,
    /// Where the executable and Info.plist go inside the bundle.
    contents: &'static str,
    executable_dir: &'static str,
}

impl Platform {
    const fn spec(self) -> Spec {
        match self {
            Self::Macos => Spec {
                rust_target: None,
                sdk: "macosx",
                swift_target: "arm64-apple-macos14.0",
                contents: "Contents",
                executable_dir: "Contents/MacOS",
            },
            Self::IosSim => Spec {
                rust_target: Some("aarch64-apple-ios-sim"),
                sdk: "iphonesimulator",
                swift_target: "arm64-apple-ios17.0-simulator",
                contents: "",
                executable_dir: "",
            },
        }
    }
}

const NAME: &str = "OpenThrottle";
const BUNDLE_ID: &str = "ai.openthrottle.apex.swiftui";
const SOURCES: &[&str] = &["native/apple/Shared", "native/apple/App"];
const GENERATED: &str = "native/generated/OtFfi";

/// Build the app and return the `.app` path.
pub(crate) fn build(root: &Path, platform: Platform, release: bool) -> anyhow::Result<PathBuf> {
    let spec = platform.spec();
    let mut cargo = workspace::cargo();
    cargo
        .current_dir(root)
        .args(["build", "--package", "ot-ffi"]);
    if release {
        cargo.arg("--release");
    }
    if let Some(target) = spec.rust_target {
        cargo.args(["--target", target]);
    }
    workspace::run(&mut cargo)?;
    let profile = if release { "release" } else { "debug" };
    let target = target_dir(root)?;
    let lib = match spec.rust_target {
        Some(triple) => target.join(triple).join(profile),
        None => target.join(profile),
    }
    .join("libot_ffi.a");

    let sdk =
        workspace::output(Command::new("xcrun").args(["--sdk", spec.sdk, "--show-sdk-path"]))?;
    let bundle = target
        .join("apple")
        .join(format!("{platform:?}").to_lowercase())
        .join(format!("{NAME}.app"));
    if bundle.exists() {
        fs::remove_dir_all(&bundle)?;
    }
    let executable_dir = bundle.join(spec.executable_dir);
    fs::create_dir_all(&executable_dir)?;

    let generated = root.join(GENERATED);
    let mut swiftc = Command::new("xcrun");
    swiftc
        .current_dir(root)
        .args(["--sdk", spec.sdk, "swiftc"])
        .args(["-sdk", sdk.trim(), "-target", spec.swift_target])
        .args([
            "-swift-version",
            "5",
            "-parse-as-library",
            "-module-name",
            NAME,
        ])
        .arg(if release { "-O" } else { "-Onone" })
        .arg("-Xcc")
        .arg(format!(
            "-fmodule-map-file={}",
            generated.join("ot_ffiFFI.modulemap").display()
        ))
        .arg("-I")
        .arg(&generated)
        .arg(generated.join("ot_ffi.swift"));
    for dir in SOURCES {
        for entry in fs::read_dir(root.join(dir)).with_context(|| format!("reading {dir}"))? {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == "swift") {
                swiftc.arg(path);
            }
        }
    }
    swiftc.arg(&lib).arg("-o").arg(executable_dir.join(NAME));
    workspace::run(&mut swiftc)?;

    fs::write(
        bundle.join(spec.contents).join("Info.plist"),
        info_plist(platform),
    )?;
    workspace::run(
        Command::new("codesign")
            .args(["--force", "--sign", "-"])
            .arg(&bundle),
    )?;
    println!("{}", bundle.display());
    Ok(bundle)
}

fn info_plist(platform: Platform) -> String {
    let platform_keys = match platform {
        Platform::Macos => "    <key>LSMinimumSystemVersion</key><string>14.0</string>\n".to_owned(),
        Platform::IosSim => [
            "    <key>MinimumOSVersion</key><string>17.0</string>",
            "    <key>CFBundleSupportedPlatforms</key><array><string>iPhoneSimulator</string></array>",
            "    <key>UIDeviceFamily</key><array><integer>1</integer><integer>2</integer></array>",
            "    <key>UILaunchScreen</key><dict/>",
            "    <key>UIApplicationSceneManifest</key><dict><key>UIApplicationSupportsMultipleScenes</key><true/></dict>",
            "",
        ]
        .join("\n"),
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key><string>{BUNDLE_ID}</string>
    <key>CFBundleExecutable</key><string>{NAME}</string>
    <key>CFBundleName</key><string>{NAME}</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>0.0.0</string>
    <key>CFBundleVersion</key><string>1</string>
{platform_keys}</dict>
</plist>
"#
    )
}
