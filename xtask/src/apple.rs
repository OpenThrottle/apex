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

/// The oldest macOS every Mac build here supports: the SwiftUI app, the Dioxus app and the daemon
/// and helpers packaged with it. Every `MACOSX_DEPLOYMENT_TARGET` reads it, so release builds agree
/// on C flags (ring) and do not rebuild each other's units.
pub(crate) const MACOS_MIN: &str = "14.0";
/// The oldest iOS the iPhone and iPad builds support.
pub(crate) const IOS_MIN: &str = "17.0";

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum Platform {
    Macos,
    IosSim,
    /// A physical iPhone or iPad (for TestFlight, `cargo xtask package-ios`).
    Ios,
}

struct Spec {
    rust_target: Option<&'static str>,
    sdk: &'static str,
    /// `swiftc -target`, without the OS version: [`Platform::swift_target`] adds it.
    swift_arch: &'static str,
    swift_suffix: &'static str,
    /// Where the executable and Info.plist go inside the bundle.
    contents: &'static str,
    executable_dir: &'static str,
}

impl Platform {
    /// The deployment target, which `actool` needs too.
    const fn min_os(self) -> &'static str {
        match self {
            Self::Macos => MACOS_MIN,
            Self::IosSim | Self::Ios => IOS_MIN,
        }
    }

    /// The `swiftc -target` triple, with the deployment floor in it.
    fn swift_target(self) -> String {
        let spec = self.spec();
        format!("{}{}{}", spec.swift_arch, self.min_os(), spec.swift_suffix)
    }

    const fn spec(self) -> Spec {
        match self {
            Self::Macos => Spec {
                rust_target: None,
                sdk: "macosx",
                swift_arch: "arm64-apple-macos",
                swift_suffix: "",
                contents: "Contents",
                executable_dir: "Contents/MacOS",
            },
            Self::IosSim => Spec {
                rust_target: Some("aarch64-apple-ios-sim"),
                sdk: "iphonesimulator",
                swift_arch: "arm64-apple-ios",
                swift_suffix: "-simulator",
                contents: "",
                executable_dir: "",
            },
            Self::Ios => Spec {
                rust_target: Some("aarch64-apple-ios"),
                sdk: "iphoneos",
                swift_arch: "arm64-apple-ios",
                swift_suffix: "",
                contents: "",
                executable_dir: "",
            },
        }
    }
}

/// Which cargo profile the app's Rust library is built with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum BuildProfile {
    Dev,
    Release,
    /// Release, with symbols and line tables kept, so `sample` and Instruments can name frames
    /// (the `profiling` profile in the root `Cargo.toml`; `cargo xtask profile-app`).
    Profiling,
}

impl BuildProfile {
    /// `--release` and `--profile` together: `--release` alone means release.
    pub(crate) fn resolve(release: bool, profile: Option<Self>) -> Self {
        match (profile, release) {
            (Some(profile), _) => profile,
            (None, true) => Self::Release,
            (None, false) => Self::Dev,
        }
    }

    pub(crate) const fn optimized(self) -> bool {
        !matches!(self, Self::Dev)
    }

    /// The name cargo takes with `--profile`.
    pub(crate) const fn cargo_name(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Release => "release",
            Self::Profiling => "profiling",
        }
    }

    /// The folder under the target directory cargo writes this profile's output to.
    pub(crate) const fn target_subdir(self) -> &'static str {
        match self {
            Self::Dev => "debug",
            Self::Release => "release",
            Self::Profiling => "profiling",
        }
    }
}

/// Release metadata for a bundle that `package-macos` or `package-ios` signs itself.
pub(crate) struct Packaged {
    pub version: String,
    pub build: String,
}

/// The Swift module and the executable; no spaces allowed.
pub(crate) const NAME: &str = "OpenThrottle";
/// The bundle's file and display name. The SwiftUI app is frozen and ships as the beta; the Dioxus
/// app is `OpenThrottle.app` (plan 9be2c046, 2026-12-07).
pub(crate) const DISPLAY_NAME: &str = "OpenThrottle Beta";
pub(crate) const BUNDLE_ID: &str = "ai.openthrottle.apex.swiftui";
const SOURCES: &[&str] = &["native/apple/Shared", "native/apple/App"];
const GENERATED: &str = "native/generated/OtFfi";
/// Third-party Swift (SwiftTerm, for the macOS terminal panel), built by SwiftPM and linked in.
const DEPENDENCIES: &str = "native/apple/Dependencies";
const ASSETS: &str = "native/apple/Assets.xcassets";
const ICON_SET: &str = "AppIcon.appiconset";
const ICON_NAME: &str = "AppIcon";

/// macOS wants the whole 16-512pt icon ladder (iOS takes the single 1024 image as is). The sizes
/// are cut from the 1024 source at build time with `sips`, so the repo holds one PNG.
const MAC_ICON_SIZES: &[(u32, &str, u32)] = &[
    (16, "1x", 16),
    (16, "2x", 32),
    (32, "1x", 32),
    (32, "2x", 64),
    (128, "1x", 128),
    (128, "2x", 256),
    (256, "1x", 256),
    (256, "2x", 512),
    (512, "1x", 512),
    (512, "2x", 1024),
];

/// A `Contents.json` for the macOS icon set, naming `icon_<pixels>.png` files.
fn mac_icon_contents() -> String {
    let images = MAC_ICON_SIZES
        .iter()
        .map(|(points, scale, pixels)| {
            format!(
                r#"{{"filename":"icon_{pixels}.png","idiom":"mac","scale":"{scale}","size":"{points}x{points}"}}"#
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(r#"{{"images":[{images}],"info":{{"author":"xcode","version":1}}}}"#)
}

/// Compile the asset catalog with `actool` into `resources` (`Assets.car`, plus the loose icon
/// files iOS reads) and return the partial Info.plist keys it produced (`CFBundleIconName` etc.).
pub(crate) fn compile_assets(
    root: &Path,
    platform: Platform,
    resources: &Path,
) -> anyhow::Result<String> {
    let staged = tempfile::tempdir().context("staging the asset catalog")?;
    let catalog = staged.path().join("Assets.xcassets");
    workspace::run(Command::new("ditto").arg(root.join(ASSETS)).arg(&catalog))?;
    let (actool_platform, devices): (_, &[&str]) = match platform {
        Platform::Macos => ("macosx", &["mac"]),
        Platform::IosSim => ("iphonesimulator", &["iphone", "ipad"]),
        Platform::Ios => ("iphoneos", &["iphone", "ipad"]),
    };
    if platform == Platform::Macos {
        let set = catalog.join(ICON_SET);
        let source = set.join("AppIcon.png");
        for pixels in MAC_ICON_SIZES
            .iter()
            .map(|(_, _, p)| *p)
            .collect::<std::collections::BTreeSet<_>>()
        {
            workspace::run(
                Command::new("sips")
                    .args(["-z", &pixels.to_string(), &pixels.to_string()])
                    .arg(&source)
                    .arg("--out")
                    .arg(set.join(format!("icon_{pixels}.png"))),
            )?;
        }
        fs::write(set.join("Contents.json"), mac_icon_contents())?;
    }
    fs::create_dir_all(resources)?;
    let partial = staged.path().join("assets-info.plist");
    let mut actool = Command::new("xcrun");
    actool
        .arg("actool")
        .arg(&catalog)
        .arg("--compile")
        .arg(resources)
        .args(["--platform", actool_platform])
        .args(["--minimum-deployment-target", platform.min_os()])
        .args(["--app-icon", ICON_NAME])
        .arg("--output-partial-info-plist")
        .arg(&partial);
    for device in devices {
        actool.args(["--target-device", device]);
    }
    workspace::run(&mut actool)?;
    fs::read_to_string(&partial).context("reading actool's partial Info.plist")
}

/// The entries inside the top-level `<dict>` of a plist, to splice into another plist's dict.
fn plist_entries(plist: &str) -> anyhow::Result<&str> {
    let start = plist.find("<dict>").context("plist has no <dict>")? + "<dict>".len();
    let end = plist.rfind("</dict>").context("plist has no </dict>")?;
    Ok(plist[start..end].trim_matches('\n'))
}

/// Build `native/apple/Dependencies` with SwiftPM (pinned by its `Package.resolved`) and return the
/// folder holding the `.swiftmodule` and the linkable object of each product. macOS only: the iOS
/// app has no terminal.
fn build_dependencies(root: &Path, release: bool) -> anyhow::Result<PathBuf> {
    let configuration = if release { "release" } else { "debug" };
    let package = root.join(DEPENDENCIES);
    let swift = |args: &[&str]| {
        let mut command = Command::new("xcrun");
        command
            .args(["swift", "build", "--package-path"])
            .arg(&package);
        command.args(["-c", configuration]).args(args);
        command
    };
    workspace::run(&mut swift(&[]))?;
    let products = workspace::output(&mut swift(&["--show-bin-path"]))?;
    Ok(PathBuf::from(products.trim()))
}

/// Build the app, sign it ad hoc and return the `.app` path.
pub(crate) fn build(
    root: &Path,
    platform: Platform,
    profile: BuildProfile,
) -> anyhow::Result<PathBuf> {
    let bundle = compile(root, platform, profile, None)?;
    workspace::run(
        Command::new("codesign")
            .args(["--force", "--sign", "-"])
            .arg(&bundle),
    )?;
    println!("{}", bundle.display());
    Ok(bundle)
}

/// Compile the app into an unsigned `.app`. With `packaged`, the Info.plist carries the release
/// version and, on macOS, points the app at the daemon instead of the demo source.
pub(crate) fn compile(
    root: &Path,
    platform: Platform,
    profile: BuildProfile,
    packaged: Option<&Packaged>,
) -> anyhow::Result<PathBuf> {
    let release = profile.optimized();
    let spec = platform.spec();
    let mut cargo = workspace::cargo();
    cargo.current_dir(root).args([
        "build",
        "--package",
        "ot-ffi",
        "--profile",
        profile.cargo_name(),
    ]);
    if let Some(target) = spec.rust_target {
        cargo.args(["--target", target]);
    }
    // ring (the TLS crypto behind phone pairing) compiles C and assembly, which `cc` builds for
    // the SDK's newest OS unless told the floor the app supports, and the linker then warns on
    // every object. Debug macOS builds share a target folder with `cargo test`, so leave that one
    // alone rather than rebuild ring each time the two alternate.
    if release || spec.rust_target.is_some() {
        match platform {
            Platform::Macos => cargo.env("MACOSX_DEPLOYMENT_TARGET", MACOS_MIN),
            Platform::Ios | Platform::IosSim => cargo.env("IPHONEOS_DEPLOYMENT_TARGET", IOS_MIN),
        };
    }
    workspace::run(&mut cargo)?;
    let target = target_dir(root)?;
    let lib = match spec.rust_target {
        Some(triple) => target.join(triple).join(profile.target_subdir()),
        None => target.join(profile.target_subdir()),
    }
    .join("libot_ffi.a");

    let sdk =
        workspace::output(Command::new("xcrun").args(["--sdk", spec.sdk, "--show-sdk-path"]))?;
    let bundle = target
        .join("apple")
        .join(format!("{platform:?}").to_lowercase())
        .join(format!("{DISPLAY_NAME}.app"));
    if bundle.exists() {
        fs::remove_dir_all(&bundle)?;
    }
    let executable_dir = bundle.join(spec.executable_dir);
    fs::create_dir_all(&executable_dir)?;

    let generated = root.join(GENERATED);
    let dependencies = if platform == Platform::Macos {
        Some(build_dependencies(root, release)?)
    } else {
        None
    };
    let mut swiftc = Command::new("xcrun");
    swiftc
        .current_dir(root)
        .args(["--sdk", spec.sdk, "swiftc"])
        .args(["-sdk", sdk.trim(), "-target", &platform.swift_target()])
        .args([
            "-swift-version",
            "5",
            "-parse-as-library",
            "-module-name",
            NAME,
        ])
        .arg(if release { "-O" } else { "-Onone" })
        .args(if profile == BuildProfile::Profiling {
            &["-gline-tables-only"][..]
        } else {
            &[]
        })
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
    if let Some(products) = &dependencies {
        swiftc
            .arg("-I")
            .arg(products)
            .arg(products.join("SwiftTerm.o"));
    }
    swiftc.arg(&lib).arg("-o").arg(executable_dir.join(NAME));
    workspace::run(&mut swiftc)?;

    let contents = bundle.join(spec.contents);
    let resources = if platform == Platform::Macos {
        contents.join("Resources")
    } else {
        contents.clone()
    };
    let icon_keys = compile_assets(root, platform, &resources)?;
    fs::write(
        contents.join("Info.plist"),
        info_plist(platform, packaged, plist_entries(&icon_keys)?),
    )?;
    Ok(bundle)
}

/// macOS: the Dioxus app opens web links, so macOS lists it as a browser and Settings › Browser can
/// make it the default (plan 01a27bad). Declared by the release bundle (`package-dioxus`) and
/// `dev-app`'s, through [`url_types`].
pub(crate) const WEB_URL_TYPE: &str = concat!(
    "<dict>",
    "<key>CFBundleURLName</key><string>Web site URL</string>",
    "<key>CFBundleTypeRole</key><string>Viewer</string>",
    "<key>CFBundleURLSchemes</key><array><string>http</string><string>https</string></array>",
    "</dict>",
);

/// macOS and iOS: thread links (`openthrottle://chat/<uuid>`, what Copy Link copies) open in the
/// app. Only the packaged apps declare it (`package-dioxus`, `package-dioxus-mobile`): the dev app
/// (`dev-app`) has its own bundle id and must never take these links from the installed app.
pub(crate) const THREAD_URL_TYPE: &str = concat!(
    "<dict>",
    "<key>CFBundleURLName</key><string>OpenThrottle link</string>",
    "<key>CFBundleTypeRole</key><string>Viewer</string>",
    "<key>CFBundleURLSchemes</key><array><string>openthrottle</string></array>",
    "</dict>",
);

/// The `CFBundleURLTypes` entry declaring `types` (each a [`WEB_URL_TYPE`]-shaped dict), as one
/// indented Info.plist line.
pub(crate) fn url_types(types: &[&str]) -> String {
    format!(
        "    <key>CFBundleURLTypes</key><array>{}</array>\n",
        types.concat()
    )
}

/// Every platform: on-device dictation in the chat composer (OT plan 01a22f57) asks for the mic.
const DICTATION_KEYS: &str = concat!(
    "    <key>NSMicrophoneUsageDescription</key><string>OpenThrottle listens while you dictate into the chat composer. Speech is turned into text on this device.</string>\n",
    "    <key>NSSpeechRecognitionUsageDescription</key><string>OpenThrottle turns your dictation into text on this device.</string>\n",
);

fn info_plist(platform: Platform, packaged: Option<&Packaged>, asset_keys: &str) -> String {
    let (version, build) = packaged.map_or(("0.0.0", "1"), |p| (&p.version, &p.build));
    let min_os_key = match platform {
        Platform::Macos => "LSMinimumSystemVersion",
        Platform::Ios | Platform::IosSim => "MinimumOSVersion",
    };
    let min_os = platform.min_os();
    let platform_keys = match platform {
        Platform::Macos if packaged.is_some() => [
            "    <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>",
            // Packaged, the app talks to the login-item daemon rather than the demo source.
            "    <key>LSEnvironment</key><dict><key>OT_SOURCE</key><string>daemon</string></dict>",
            "",
        ]
        .join("\n"),
        Platform::Macos => String::new(),
        Platform::Ios => [
            "    <key>CFBundleSupportedPlatforms</key><array><string>iPhoneOS</string></array>",
            "    <key>DTPlatformName</key><string>iphoneos</string>",
            "    <key>UIRequiredDeviceCapabilities</key><array><string>arm64</string></array>",
            "    <key>UIDeviceFamily</key><array><integer>1</integer><integer>2</integer></array>",
            "    <key>UILaunchScreen</key><dict/>",
            "    <key>UIApplicationSceneManifest</key><dict><key>UIApplicationSupportsMultipleScenes</key><true/></dict>",
            "    <key>ITSAppUsesNonExemptEncryption</key><false/>",
            "    <key>NSCameraUsageDescription</key><string>OpenThrottle scans the QR code on your Mac to pair this phone.</string>",
            "    <key>NSLocalNetworkUsageDescription</key><string>OpenThrottle connects to the OpenThrottle daemon on your Mac over your local network.</string>",
            "",
        ]
        .join("\n"),
        Platform::IosSim => [
            "    <key>CFBundleSupportedPlatforms</key><array><string>iPhoneSimulator</string></array>",
            "    <key>NSCameraUsageDescription</key><string>OpenThrottle scans the QR code on your Mac to pair this phone.</string>",
            "    <key>NSLocalNetworkUsageDescription</key><string>OpenThrottle connects to the OpenThrottle daemon on your Mac over your local network.</string>",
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
    <key>CFBundleName</key><string>{DISPLAY_NAME}</string>
    <key>CFBundleDisplayName</key><string>{DISPLAY_NAME}</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>{version}</string>
    <key>CFBundleVersion</key><string>{build}</string>
    <key>{min_os_key}</key><string>{min_os}</string>
{platform_keys}{DICTATION_KEYS}{asset_keys}
</dict>
</plist>
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swift_targets_carry_the_deployment_floor() {
        assert_eq!(Platform::Macos.swift_target(), "arm64-apple-macos14.0");
        assert_eq!(
            Platform::IosSim.swift_target(),
            "arm64-apple-ios17.0-simulator"
        );
        assert_eq!(Platform::Ios.swift_target(), "arm64-apple-ios17.0");
    }

    #[test]
    fn info_plist_names_the_floor_once_per_platform() {
        assert_eq!(
            info_plist(Platform::Macos, None, "")
                .matches("LSMinimumSystemVersion")
                .count(),
            1
        );
        assert!(
            info_plist(Platform::Macos, None, "")
                .contains(&format!("<string>{MACOS_MIN}</string>"))
        );
        assert_eq!(
            info_plist(Platform::Ios, None, "")
                .matches("MinimumOSVersion")
                .count(),
            1
        );
    }

    #[test]
    fn plist_entries_returns_the_top_level_dict_body() {
        let plist = "<plist>\n<dict>\n\t<key>A</key>\n\t<dict><key>B</key><string>c</string></dict>\n</dict>\n</plist>";
        assert_eq!(
            plist_entries(plist).unwrap(),
            "\t<key>A</key>\n\t<dict><key>B</key><string>c</string></dict>"
        );
    }

    #[test]
    fn mac_icon_contents_names_every_size() {
        let json = mac_icon_contents();
        assert!(json.contains(r#""size":"512x512""#) && json.contains("icon_1024.png"));
        assert_eq!(json.matches("\"idiom\":\"mac\"").count(), 10);
    }
}
