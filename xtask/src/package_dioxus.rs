//! `cargo xtask package-dioxus` and `package-dioxus-mobile`: bundle the Dioxus app (`ot-app`), the
//! only UI being built (plan 9be2c046, 2026-12-07), with `dx bundle`, then finish what `dx` leaves
//! out.
//!
//! - Desktop, for the host platform: the `.app` on macOS, the installers on Windows,
//!   `.deb` and AppImage on Linux. On macOS the bundle is `OpenThrottle.app` and carries `otd`,
//!   `ot` and `ot-mcp` with `otd`'s login-item plist (ADR-12), signed like `package-macos` (with
//!   `APPLE_SIGNING_IDENTITY`, else an Apple Development identity, else this Mac's
//!   `cargo xtask local-signing` identity, else ad hoc)
//!   and wrapped in a DMG; the app registers the login item
//!   at launch. It defaults to the local daemon (`OT_SOURCE=daemon`), elsewhere to a paired one.
//! - Mobile, iPhone and iPad: `OpenThrottle.app` for a device, signed and zipped into an IPA when
//!   `IOS_SIGNING_IDENTITY` and `IOS_PROVISIONING_PROFILE` are set (as `package-ios`), uploaded to
//!   TestFlight with `--upload`. It pairs with the Mac on first launch. `--simulator` builds for the
//!   iOS simulator instead, reading this Mac's daemon socket directly.
//!
//! The data source is baked in at build time (`OT_APP_SOURCE`, `OT_APP_SOCKET`, read by
//! `applications/app/src/main.rs`), since an app opened from the Dock or the home screen has no
//! environment to set; the environment still wins when there is one.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};

use crate::app_icon;
use crate::apple::{self, Platform};
use crate::codegen::target_dir;
use crate::package::{self, Signer};
use crate::workspace;

const APP_PACKAGE: &str = "ot-app";
const APP_DIR: &str = "applications/app";
/// The bundle's file and display name; the frozen SwiftUI app is `OpenThrottle Beta`.
const NAME: &str = "OpenThrottle";
/// The macOS app icon, made in Icon Composer: the gauge from `MenuBarIcon.svg` on the dark fill of
/// `AppIcon.png`, which iOS and the window icon still use.
const MAC_ICON: &str = "applications/app/assets/AppIcon.icon";

const DICTATION_USAGE: &[(&str, &str)] = &[
    (
        "NSMicrophoneUsageDescription",
        "OpenThrottle listens while you dictate into the chat composer. Speech is turned into text on this device.",
    ),
    (
        "NSSpeechRecognitionUsageDescription",
        "OpenThrottle turns your dictation into text on this device.",
    ),
];
const LOCAL_NETWORK_USAGE: &str =
    "OpenThrottle connects to the OpenThrottle daemon on your Mac over your local network.";
/// The pairing screen's Scan QR code (`applications/app/src/qr_scan.rs`).
const CAMERA_USAGE: &str = "OpenThrottle scans the QR code on your Mac to pair this phone.";

pub(crate) fn run(
    root: &Path,
    target: Option<String>,
    version: Option<String>,
    require_notarized: bool,
) -> anyhow::Result<()> {
    if require_notarized {
        if !cfg!(target_os = "macos") {
            bail!("--require-notarized is for macOS packages");
        }
        package::check_can_notarize(&Signer::from_env()?)?;
    }
    check_dx_version(root)?;
    let out = package::package_dir(root, &format!("dioxus-{}", std::env::consts::OS))?;
    let mut dx = dx_bundle(root, &out)?;
    dx.arg("--desktop");
    if let Some(target) = &target {
        dx.args(["--target", target]);
    }
    if cfg!(target_os = "macos") {
        // The same floor as the SwiftUI app and `app/build.rs`'s dictation bridge.
        dx.env("MACOSX_DEPLOYMENT_TARGET", apple::MACOS_MIN);
        dx.env("OT_APP_SOURCE", "daemon");
        // The helper build after it resolves features the same way, to reuse its units.
        package::unify_features(&mut dx);
        package::print_free_disk("before dx bundle", &out);
    } else {
        // Linux and Windows reach a Mac's daemon: the app asks for a pairing code at first launch.
        dx.env("OT_APP_SOURCE", "remote");
    }
    workspace::run(&mut dx)?;

    if cfg!(target_os = "macos") {
        package::print_free_disk("after dx bundle", &out);
        return finish_macos(root, &out, version, target.as_deref(), require_notarized);
    }
    for bundle in listing(&out)? {
        println!("{}", bundle.display());
    }
    Ok(())
}

/// Make `dx`'s bundle `OpenThrottle.app` with the daemon in it, then sign it and wrap it in a DMG.
fn finish_macos(
    root: &Path,
    out: &Path,
    version: Option<String>,
    target: Option<&str>,
    require_notarized: bool,
) -> anyhow::Result<()> {
    let release = package::packaged(version);
    let signer = Signer::from_env()?;
    println!(
        "packaging {NAME} {} ({}), signing as {}",
        release.version,
        release.build,
        signer.describe()
    );
    let app = take_bundle(out)?;
    let plist = app.join("Contents/Info.plist");
    name_bundle(&plist, &release)?;
    set_min_macos(&plist)?;
    for (key, text) in DICTATION_USAGE {
        plist_set(&plist, key, text)?;
    }
    if target.is_some_and(|t| !t.starts_with(std::env::consts::ARCH)) {
        bail!(
            "--target builds another architecture, but otd, ot and ot-mcp are built for this one"
        );
    }
    add_mac_icon(root, &app, &plist)?;
    add_url_types(&plist, &[apple::WEB_URL_TYPE, apple::THREAD_URL_TYPE])?;
    let bundle_id = plist_get(&plist, "CFBundleIdentifier")?;
    package::add_daemon(root, &signer, &app, &bundle_id)?;
    package::print_free_disk("after the helper build", out);
    let dmg = out.join(format!(
        "{NAME}-{}-macos-{}.dmg",
        release.version,
        dmg_arch()
    ));
    package::seal_macos(root, &signer, &app, &bundle_id, &dmg, NAME)?;
    if require_notarized {
        package::verify_notarized(&dmg)?;
    }
    println!("{}", package::write_checksum(&dmg)?.display());
    Ok(())
}

/// Declare the URL schemes the app opens, replacing any `dx` wrote: on macOS http and https
/// ([`apple::WEB_URL_TYPE`]), so the app can be the default browser, and on both macOS and iOS
/// `openthrottle` ([`apple::THREAD_URL_TYPE`]), so a thread link opens it.
fn add_url_types(plist: &Path, types: &[&str]) -> anyhow::Result<()> {
    let staged = tempfile::tempdir().context("staging the URL types")?;
    let partial = staged.path().join("url-types.plist");
    fs::write(&partial, url_types_plist(types))?;
    plist_delete(plist, "CFBundleURLTypes")?;
    plist_buddy(plist, &format!("Merge {}", partial.display()))
}

/// A plist holding only the `CFBundleURLTypes` for `types`, for PlistBuddy to merge.
fn url_types_plist(types: &[&str]) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\">\n<dict>\n{}</dict>\n</plist>\n",
        apple::url_types(types)
    )
}

/// Swap the `.icns` `dx` makes from the square PNG for the Icon Composer icon. macOS 26 and later
/// shrink an icon that is not the rounded-square shape onto a grey plate; `actool` compiles the
/// `.icon` into `Assets.car` for them and an `AppIcon.icns` fallback for older macOS. `actool`
/// crashes on a host older than macOS 26 (the `macos-15` fallback image), so there the committed
/// `AppIcon.compiled/` (`cargo xtask app-icon`) is copied instead, after checking it matches the
/// `.icon`; a stale copy fails here, before signing.
fn add_mac_icon(root: &Path, app: &Path, plist: &Path) -> anyhow::Result<()> {
    let resources = app.join("Contents/Resources");
    let dx_icon = plist_get(plist, "CFBundleIconFile").ok();
    let staged = tempfile::tempdir().context("staging the app icon")?;
    let partial = staged.path().join("icon-info.plist");
    let major = app_icon::host_macos_major();
    match app_icon::icon_source(major) {
        app_icon::IconSource::Actool => {
            println!(
                "app icon: compiled with actool (host macOS {})",
                major.unwrap_or_default()
            );
            app_icon::run_actool(&root.join(MAC_ICON), &resources, &partial)?;
        }
        app_icon::IconSource::Prebuilt => {
            println!(
                "app icon: prebuilt copy (host macOS {}, actool needs 26)",
                major.map_or_else(|| "unknown".to_owned(), |m| m.to_string())
            );
            app_icon::use_prebuilt(root, &resources, &partial)?;
        }
    }
    if let Some(name) = dx_icon.filter(|name| !name.is_empty() && name != "AppIcon") {
        let file = if name.ends_with(".icns") {
            name
        } else {
            format!("{name}.icns")
        };
        let _ = fs::remove_file(resources.join(file));
    }
    plist_delete(plist, "CFBundleIconFile")?;
    plist_delete(plist, "CFBundleIconName")?;
    plist_buddy(plist, &format!("Merge {}", partial.display()))
}

fn dmg_arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        other => other,
    }
}

/// `cargo xtask package-dioxus-mobile`: the iPhone and iPad app.
pub(crate) fn mobile(
    root: &Path,
    simulator: bool,
    upload: bool,
    version: Option<String>,
) -> anyhow::Result<()> {
    if simulator && upload {
        bail!("--upload sends a device build to TestFlight; drop --simulator");
    }
    check_dx_version(root)?;
    let release = package::packaged(version);
    let (folder, triple, platform) = if simulator {
        ("dioxus-ios-sim", "aarch64-apple-ios-sim", Platform::IosSim)
    } else {
        ("dioxus-ios", "aarch64-apple-ios", Platform::Ios)
    };
    let out = package::package_dir(root, folder)?;
    // `dx build`, not `dx bundle`: the bundle step insists on an IPA, which a simulator cannot take
    // and which `sign_ios` makes from the finished app anyway.
    let mut dx = dx(root, "build")?;
    dx.args(["--ios", "--target", triple])
        .args(["--no-default-features", "--features", "mobile"])
        // `dx` does not pass an iOS floor to cargo, so rustc would link for iOS 10, below the Swift
        // QR scanner `build.rs` links in. Use the floor `package-ios` builds for.
        .env("IPHONEOS_DEPLOYMENT_TARGET", apple::IOS_MIN);
    if simulator {
        // The simulator shares this Mac's file system, so the app reads the local daemon's socket.
        let home = std::env::var("HOME").context("HOME is not set")?;
        dx.env("OT_APP_SOURCE", "daemon").env(
            "OT_APP_SOCKET",
            format!("{home}/.openthrottle/apex/otd.sock"),
        );
    } else {
        dx.env("OT_APP_SOURCE", "remote");
    }
    workspace::run(&mut dx)?;

    let built = target_dir(root)?.join("dx/ot-app/release/ios/OtApp.app");
    if !built.is_dir() {
        bail!("dx build left no app at {}", built.display());
    }
    workspace::run(Command::new("ditto").arg(&built).arg(out.join("OtApp.app")))?;
    let app = take_bundle(&out)?;
    let plist = app.join("Info.plist");
    name_bundle(&plist, &release)?;
    plist_set(
        &plist,
        "NSLocalNetworkUsageDescription",
        LOCAL_NETWORK_USAGE,
    )?;
    plist_set(&plist, "NSCameraUsageDescription", CAMERA_USAGE)?;
    // Thread links open the app on the phone too: the paired host's thread.
    add_url_types(&plist, &[apple::THREAD_URL_TYPE])?;
    // `dx` names a launch storyboard it does not ship, so iOS cannot draw a launch screen; an
    // empty UILaunchScreen gives the system's plain one.
    plist_delete(&plist, "UILaunchStoryboardName")?;
    plist_delete(&plist, "UILaunchScreen")?;
    plist_buddy(&plist, "Add :UILaunchScreen dict")?;
    add_scene_manifest(&plist)?;
    // The SwiftUI app's icon, one source for both (native/README.md).
    let icon_keys = apple::compile_assets(root, platform, &app)?;
    let partial = out.join("assets-info.plist");
    fs::write(&partial, icon_keys)?;
    plist_buddy(&plist, &format!("Merge {}", partial.display()))?;
    fs::remove_file(&partial)?;

    if simulator {
        workspace::run(
            Command::new("codesign")
                .args(["--force", "--sign", "-"])
                .arg(&app),
        )?;
        println!("{}", app.display());
        println!("install: xcrun simctl install booted {}", app.display());
        return Ok(());
    }
    let stem = format!("{NAME}-{}-{}", release.version, release.build);
    match package::sign_ios(&out, &app, &stem)? {
        Some(ipa) if upload => package::upload_testflight(&ipa),
        Some(_) => Ok(()),
        None if upload => bail!(
            "--upload needs a signed IPA: set IOS_SIGNING_IDENTITY and IOS_PROVISIONING_PROFILE"
        ),
        None => Ok(()),
    }
}

/// `dx bundle --release` of the app into `out`. On macOS only the `.app`: by default `dx` also wraps
/// it in a DMG, which would lack the daemon (`package::seal_macos` makes the real one), and whose
/// `hdiutil create` failed every Intel release with "No space left on device" (plan 01a2cf2d).
fn dx_bundle(root: &Path, out: &Path) -> anyhow::Result<Command> {
    let mut dx = dx(root, "bundle")?;
    dx.arg("--out-dir").arg(out);
    if cfg!(target_os = "macos") {
        dx.args(["--package-types", "macos"]);
    }
    Ok(dx)
}

/// `dx <subcommand> --release` of the app, desktop or mobile. `dx` runs cargo itself, so it starts
/// without xtask's identity like [`workspace::cargo`] does: `ring` tracks those variables, and
/// otherwise this build and [`package::add_daemon`]'s would each rebuild the other's `ring` and
/// everything above it (plan 01a2a953).
fn dx(root: &Path, subcommand: &str) -> anyhow::Result<Command> {
    let mut dx = Command::new("dx");
    workspace::strip_xtask_identity(&mut dx);
    dx.current_dir(root.join(APP_DIR))
        .args([subcommand, "--release", "--package", APP_PACKAGE]);
    if cfg!(target_os = "macos") {
        // `dx` strips with `rust-objcopy` from `llvm-tools`, which cannot always find the toolchain's
        // `libLLVM.dylib` on its own (ADR-22, applications/AGENTS.md).
        dx.env("DYLD_FALLBACK_LIBRARY_PATH", sysroot_lib()?);
    }
    Ok(dx)
}

/// The one `.app` `dx` wrote to `out`, moved to `OpenThrottle.app`; anything else there is removed.
fn take_bundle(out: &Path) -> anyhow::Result<PathBuf> {
    let entries = listing(out)?;
    let apps: Vec<PathBuf> = entries
        .iter()
        .filter(|path| path.extension().is_some_and(|ext| ext == "app"))
        .cloned()
        .collect();
    let [built] = apps.as_slice() else {
        bail!(
            "expected one .app from dx bundle in {}, found {}",
            out.display(),
            apps.len()
        );
    };
    let app = out.join(format!("{NAME}.app"));
    if *built != app {
        fs::rename(built, &app)
            .with_context(|| format!("renaming {} to {}", built.display(), app.display()))?;
    }
    for entry in entries {
        if entry != *built && entry != app {
            if entry.is_dir() {
                fs::remove_dir_all(&entry)?;
            } else {
                fs::remove_file(&entry)?;
            }
        }
    }
    Ok(app)
}

/// The bundle's name and version: `dx` names it after the package (`OtApp`, 0.0.0).
fn name_bundle(plist: &Path, release: &apple::Packaged) -> anyhow::Result<()> {
    plist_set(plist, "CFBundleName", NAME)?;
    plist_set(plist, "CFBundleDisplayName", NAME)?;
    plist_set(plist, "CFBundleShortVersionString", &release.version)?;
    plist_set(plist, "CFBundleVersion", &release.build)
}

/// Adopt the `UIScene` life cycle with one window: iOS 27 stops an app built with its SDK that has
/// not. `dx` 0.7 does not write the key (DioxusLabs/dioxus#5893), and without it the vendored tao
/// (`vendor/README.md`) makes its window before a scene is there, a third of the screen wide.
fn add_scene_manifest(plist: &Path) -> anyhow::Result<()> {
    plist_delete(plist, "UIApplicationSceneManifest")?;
    plist_buddy(plist, "Add :UIApplicationSceneManifest dict")?;
    plist_buddy(
        plist,
        "Add :UIApplicationSceneManifest:UIApplicationSupportsMultipleScenes bool false",
    )
}

/// The macOS the binaries are built for. `dx` writes 10.13 whatever the deployment target, and then an
/// older Mac tries to open the app instead of saying which macOS it needs.
fn set_min_macos(plist: &Path) -> anyhow::Result<()> {
    plist_set(plist, "LSMinimumSystemVersion", apple::MACOS_MIN)
}

fn listing(dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .with_context(|| format!("reading {}", dir.display()))?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<_, _>>()?;
    if entries.is_empty() {
        bail!("dx bundle wrote nothing to {}", dir.display());
    }
    entries.sort();
    Ok(entries)
}

fn plist_buddy(plist: &Path, command: &str) -> anyhow::Result<()> {
    workspace::run(
        Command::new("/usr/libexec/PlistBuddy")
            .args(["-c", command])
            .arg(plist),
    )
}

fn plist_get(plist: &Path, key: &str) -> anyhow::Result<String> {
    let value = workspace::output(
        Command::new("/usr/libexec/PlistBuddy")
            .args(["-c", &format!("Print :{key}")])
            .arg(plist),
    )?;
    Ok(value.trim().to_owned())
}

/// Set a string key, adding it when it is missing.
fn plist_set(plist: &Path, key: &str, value: &str) -> anyhow::Result<()> {
    plist_delete(plist, key)?;
    plist_buddy(plist, &format!("Add :{key} string {}", quote(value)))
}

/// Remove a key; a missing one is fine.
fn plist_delete(plist: &Path, key: &str) -> anyhow::Result<()> {
    let _ = Command::new("/usr/libexec/PlistBuddy")
        .args(["-c", &format!("Delete :{key}")])
        .arg(plist)
        .output()
        .context("running PlistBuddy")?;
    Ok(())
}

/// A PlistBuddy value in double quotes, so spaces and punctuation survive.
fn quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Fail unless `dx` is the exact `dioxus` version in `Cargo.lock`: a mismatched `dx` writes the
/// assets and the desktop glue differently (applications/AGENTS.md).
fn check_dx_version(root: &Path) -> anyhow::Result<()> {
    let metadata = workspace::metadata(root)?;
    let locked = metadata
        .packages
        .iter()
        .find(|p| p.name.as_str() == "dioxus")
        .map(|p| p.version.to_string())
        .context("dioxus is not in the dependency graph")?;
    let install = format!("cargo install dioxus-cli --version {locked} --locked");
    let reported = workspace::output(Command::new("dx").arg("--version"))
        .with_context(|| format!("dx (dioxus-cli) is not installed: {install}"))?;
    // `dioxus 0.7.10 (0527dab)`
    let installed = reported.split_whitespace().nth(1).unwrap_or_default();
    if installed != locked {
        bail!("dx is {installed} but Cargo.lock has dioxus {locked}: {install}");
    }
    Ok(())
}

fn sysroot_lib() -> anyhow::Result<PathBuf> {
    let sysroot = workspace::output(Command::new("rustc").args(["--print", "sysroot"]))?;
    Ok(PathBuf::from(sysroot.trim()).join("lib"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dx_strips_xtask_identity_but_keeps_the_toolchain() {
        let root = workspace::root().unwrap();
        for subcommand in ["bundle", "build"] {
            workspace::tests::assert_strips_xtask_identity(&dx(&root, subcommand).unwrap());
        }
    }

    #[test]
    fn dx_makes_only_the_app_on_macos_and_its_default_installers_elsewhere() {
        let root = workspace::root().unwrap();
        let dx = dx_bundle(&root, Path::new("out")).unwrap();
        let args: Vec<_> = dx.get_args().filter_map(|arg| arg.to_str()).collect();
        let types = args
            .iter()
            .position(|arg| *arg == "--package-types")
            .map(|at| args[at + 1]);
        assert_eq!(types, cfg!(target_os = "macos").then_some("macos"));
    }

    #[test]
    fn quote_escapes_quotes_and_backslashes() {
        assert_eq!(quote("a \"b\" \\c"), "\"a \\\"b\\\" \\\\c\"");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_bundle_names_the_macos_its_binaries_need() {
        let dir = tempfile::tempdir().unwrap();
        let plist = dir.path().join("Info.plist");
        // What `dx` writes.
        fs::write(
            &plist,
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\">\n<dict>\n<key>LSMinimumSystemVersion</key><string>10.13</string>\n</dict>\n</plist>\n",
        )
        .unwrap();
        set_min_macos(&plist).unwrap();
        assert_eq!(
            plist_get(&plist, "LSMinimumSystemVersion").unwrap(),
            apple::MACOS_MIN
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_ios_bundle_declares_one_scene() {
        let dir = tempfile::tempdir().unwrap();
        let plist = dir.path().join("Info.plist");
        // Without the key, as `dx` 0.7 leaves it, and with one a later `dx` wrote.
        for written in [
            "",
            "<key>UIApplicationSceneManifest</key><dict><key>UIApplicationSupportsMultipleScenes</key><true/></dict>",
        ] {
            fs::write(
                &plist,
                format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\">\n<dict>{written}</dict>\n</plist>\n"),
            )
            .unwrap();
            add_scene_manifest(&plist).unwrap();
            assert_eq!(
                plist_get(
                    &plist,
                    "UIApplicationSceneManifest:UIApplicationSupportsMultipleScenes"
                )
                .unwrap(),
                "false"
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_bundles_declare_thread_links_and_the_mac_web_links() {
        let dir = tempfile::tempdir().unwrap();
        let plist = dir.path().join("Info.plist");
        let schemes = |types: &[&str]| -> String {
            // A scheme `dx` declared is replaced, not kept beside ours.
            fs::write(
                &plist,
                url_types_plist(&[
                    "<dict><key>CFBundleURLSchemes</key><array><string>dx</string></array></dict>",
                ]),
            )
            .unwrap();
            add_url_types(&plist, types).unwrap();
            let all = workspace::output(
                Command::new("/usr/libexec/PlistBuddy")
                    .args(["-c", "Print :CFBundleURLTypes"])
                    .arg(&plist),
            )
            .unwrap();
            all.split_whitespace()
                .filter(|word| ["http", "https", "openthrottle", "dx"].contains(word))
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert_eq!(
            schemes(&[apple::WEB_URL_TYPE, apple::THREAD_URL_TYPE]),
            "http https openthrottle"
        );
        assert_eq!(schemes(&[apple::THREAD_URL_TYPE]), "openthrottle");
    }
}
