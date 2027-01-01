//! `cargo xtask package-macos` and `package-ios`: release bundles (ADR-19).
//!
//! macOS: build the frozen SwiftUI app as `OpenThrottle Beta.app` (a window only), sign it, wrap it
//! in a DMG, and notarize + staple the DMG. [`add_daemon`] and [`seal_macos`] are shared with
//! `package-dioxus`, whose `OpenThrottle.app` carries `otd` as a login-item agent (ADR-12).
//!
//! iOS: build the app for a device, sign it with a provisioning profile, zip an IPA and upload it
//! to TestFlight. Both run fully with no credentials (ad-hoc signing, no upload); each Apple step
//! that needs the Developer Program switches on only when its environment variables are present.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};

use crate::apple::{self, BUNDLE_ID, DISPLAY_NAME, Packaged, Platform};
use crate::codegen::target_dir;
use crate::{local_signing, nightly, workspace};

pub(crate) const AGENT_LABEL: &str = "ai.openthrottle.otd";
/// Helper binaries copied next to the app executable. `otd` finds `ot` beside itself.
const HELPERS: &[&str] = &["otd", "ot", "ot-mcp"];
const ENTITLEMENTS: &str = "native/apple/OpenThrottle.entitlements";

/// A non-empty environment variable.
fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// The release version: `--version`, else `OT_VERSION`, else the tag being built (`v1.2.3`), else 0.0.0.
pub(crate) fn resolve_version(flag: Option<String>) -> String {
    let raw = flag
        .or_else(|| env("OT_VERSION"))
        .or_else(|| env("GITHUB_REF_NAME"))
        .unwrap_or_else(|| "0.0.0".to_owned());
    // Bundle versions are dotted integers; drop the tag's `v` and any `-rc.1` style suffix.
    let trimmed = raw.trim_start_matches('v');
    let core = trimmed.split(['-', '+']).next().unwrap_or(trimmed);
    if !core.is_empty()
        && core
            .split('.')
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    {
        core.to_owned()
    } else {
        "0.0.0".to_owned()
    }
}

pub(crate) fn packaged(version: Option<String>) -> Packaged {
    Packaged {
        version: resolve_version(version),
        build: env("OT_BUILD_NUMBER")
            .or_else(|| env("GITHUB_RUN_NUMBER"))
            .unwrap_or_else(|| "1".to_owned()),
    }
}

/// Whether a release build should leave cargo's timing report (`--timings`, written to
/// `<target-dir>/cargo-timings/`): only when `OT_CARGO_TIMINGS` is `1`. The release workflow sets
/// it and uploads the reports, so a slow build can be read unit by unit.
fn cargo_timings(value: Option<&str>) -> bool {
    value.map(str::trim) == Some("1")
}

pub(crate) fn package_dir(root: &Path, name: &str) -> anyhow::Result<PathBuf> {
    let dir = target_dir(root)?.join("package").join(name);
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
    }
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// How soon launchd tries a failed start again, in seconds (its default is 10). It is what an
/// update waits on: the first spawn after one fails against the old build's login-item record,
/// and macOS only throws that record away when launchd tries the same job a second time (OT plan
/// 1859ca43). `DaemonStartPlan` in the app registers again once that has had time to happen.
const THROTTLE_SECONDS: u32 = 1;

/// The agent's launchd plist. `extra_args` follow `--resolve-path`.
pub(crate) fn launch_agent_plist(label: &str, extra_args: &[&str]) -> String {
    // The path is relative to the app bundle (SMAppService's BundleProgram). `KeepAlive` with
    // `SuccessfulExit = false` restarts the daemon after a crash but not after a clean exit
    // (`ot daemon stop`). launchd agents start with a bare PATH, so name where `claude`, `gh` and
    // `git` usually live. `--resolve-path` has `otd` ask the user's login shell for the real PATH at
    // start; the PATH below is the last fallback (`ot_api::STATIC_PATH`, kept equal by a test in
    // `ot-service`: xtask does not depend on the api crate).
    let extra: String = extra_args
        .iter()
        .map(|arg| format!("<string>{arg}</string>"))
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key><string>{label}</string>
    <key>BundleProgram</key><string>Contents/MacOS/otd</string>
    <key>ProgramArguments</key><array><string>otd</string><string>--resolve-path</string>{extra}</array>
    <key>RunAtLoad</key><true/>
    <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
    <key>ThrottleInterval</key><integer>{THROTTLE_SECONDS}</integer>
    <key>ProcessType</key><string>Standard</string>
    <key>EnvironmentVariables</key>
    <dict><key>PATH</key><string>/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin</string></dict>
</dict>
</plist>
"#
    )
}

/// How to sign a macOS bundle.
pub(crate) enum Signer {
    /// No certificate: macOS knows the build by its hash, so it forgets privacy grants on every
    /// rebuild.
    AdHoc,
    /// This Mac's self-signed identity (`cargo xtask local-signing`), in the keychain at this path:
    /// privacy grants survive a rebuild. No hardened runtime or timestamp, like an ad-hoc build.
    Local(PathBuf),
    /// An Apple Development identity in the user's keychains, signed like [`Signer::Local`]. Its
    /// certificate carries a team id, which is what lets an update start `otd`: see
    /// [`development_identity`].
    Development(DevelopmentIdentity),
    /// A Developer ID identity, with the hardened runtime and a timestamp.
    DeveloperId(String),
}

impl Signer {
    /// `APPLE_SIGNING_IDENTITY` when set (`-` forces ad hoc), else an Apple Development identity
    /// when the keychains hold one, else the local identity when this Mac has one, else ad hoc.
    pub(crate) fn from_env() -> anyhow::Result<Self> {
        Ok(match env("APPLE_SIGNING_IDENTITY") {
            Some(identity) if identity.trim() == "-" => Self::AdHoc,
            Some(identity) => Self::DeveloperId(identity),
            None => match development_identity() {
                Some(identity) => Self::Development(identity),
                None => match local_signing::keychain()? {
                    Some(keychain) => Self::Local(keychain),
                    None => Self::AdHoc,
                },
            },
        })
    }

    fn is_developer_id(&self) -> bool {
        matches!(self, Self::DeveloperId(_))
    }

    /// For the log: `ad hoc`, or the identity.
    pub(crate) fn describe(&self) -> &str {
        match self {
            Self::AdHoc => {
                "ad hoc (macOS forgets privacy grants on each build; `cargo xtask local-signing` fixes that)"
            }
            Self::Local(_) => {
                "OpenThrottle Local Signing (no team id: after each update launchd kills the new otd once, until the app registers it again)"
            }
            Self::Development(identity) => &identity.name,
            Self::DeveloperId(identity) => identity,
        }
    }

    pub(crate) fn sign(
        &self,
        path: &Path,
        identifier: Option<&str>,
        entitlements: Option<&Path>,
    ) -> anyhow::Result<()> {
        let mut cmd = Command::new("codesign");
        cmd.arg("--force");
        match self {
            Self::AdHoc => {
                cmd.args(["--sign", "-"]);
            }
            Self::Local(keychain) => {
                cmd.args(["--sign", local_signing::IDENTITY, "--keychain"])
                    .arg(keychain);
            }
            Self::Development(identity) => {
                // By hash: a name can match an expired copy of the certificate too.
                cmd.args(["--sign", &identity.hash]);
            }
            Self::DeveloperId(identity) => {
                cmd.args(["--sign", identity, "--options", "runtime", "--timestamp"]);
            }
        }
        if let Some(id) = identifier {
            cmd.args(["--identifier", id]);
        }
        if let Some(file) = entitlements {
            cmd.arg("--entitlements").arg(file);
        }
        workspace::run(cmd.arg(path))
    }
}

/// A code-signing identity as `security find-identity` lists it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct DevelopmentIdentity {
    /// The certificate's SHA-1, which `codesign --sign` takes without ambiguity.
    hash: String,
    /// Its common name, for the log.
    name: String,
}

/// The first valid Apple Development identity in the user's keychains, if any.
///
/// SMAppService puts a launch constraint on the login item's program, recorded with the item when
/// the app registers it (`launchctl print gui/<uid>/ai.openthrottle.otd` shows it as `LWCR`). With
/// a team id in the signature the constraint is the team id and signing identifier, which every
/// build meets. Without one (the local identity, ad hoc) it is `otd`'s cdhash. An update ships
/// another `otd`, and registering it again reuses the record, old cdhash and all, so the kernel
/// kills the new `otd` at launch (`CODESIGNING`, "Launch Constraint Violation") until launchd drops
/// the record and the app registers once more. A free Apple account's Apple Development
/// certificate has a team id.
fn development_identity() -> Option<DevelopmentIdentity> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let listing = workspace::output(Command::new("security").args([
        "find-identity",
        "-v",
        "-p",
        "codesigning",
    ]))
    .ok()?;
    parse_development_identity(&listing)
}

/// The first `Apple Development:` line of `security find-identity -v` output.
fn parse_development_identity(listing: &str) -> Option<DevelopmentIdentity> {
    listing.lines().find_map(|line| {
        // `  1) <40 hex digits> "Apple Development: Name (ID)"`
        let (_, rest) = line.trim().split_once(") ")?;
        let (hash, quoted) = rest.split_once(' ')?;
        let name = quoted.strip_prefix('"')?.strip_suffix('"')?;
        let valid_hash = hash.len() == 40 && hash.chars().all(|c| c.is_ascii_hexdigit());
        (valid_hash && name.starts_with("Apple Development: ")).then(|| DevelopmentIdentity {
            hash: hash.to_owned(),
            name: name.to_owned(),
        })
    })
}

/// `package-macos`: the frozen SwiftUI app as `OpenThrottle Beta.app`, a window only. The daemon,
/// `ot` and `ot-mcp` ship in the Dioxus app (`package-dioxus`), which registers the login item, so
/// the two never fight over it (plan 9be2c046, 2026-12-07).
pub(crate) fn macos(root: &Path, version: Option<String>) -> anyhow::Result<()> {
    let release = packaged(version);
    let signer = Signer::from_env()?;
    println!(
        "packaging {DISPLAY_NAME} {} ({}), signing as {}",
        release.version,
        release.build,
        signer.describe()
    );
    let built = apple::compile(
        root,
        Platform::Macos,
        apple::BuildProfile::Release,
        Some(&release),
    )?;
    let out = package_dir(root, "macos")?;
    let app = out.join(format!("{DISPLAY_NAME}.app"));
    workspace::run(Command::new("ditto").arg(&built).arg(&app))?;
    let dmg = out.join(format!(
        "{}-{}-macos-arm64.dmg",
        file_name(DISPLAY_NAME),
        release.version
    ));
    seal_macos(root, &signer, &app, BUNDLE_ID, &dmg, DISPLAY_NAME)
}

/// A name with its spaces turned into dashes, for a file to download (`OpenThrottle-Beta`).
pub(crate) fn file_name(name: &str) -> String {
    name.replace(' ', "-")
}

/// Make cargo resolve one feature set for the whole workspace, whatever packages a build selects:
/// Cargo's `feature-unification = "workspace"` (still `-Zfeature-unification`, so cargo is told it
/// runs on the nightly channel). `dx bundle` and [`add_daemon`] both set it, so each third-party
/// crate the app and the helpers share has the same features, and so the same unit, in both.
/// Without it, `dx`'s `-p ot-app` and the helpers' `-p otd -p ot -p ot-mcp` disagree on the
/// features of 55 crates (tokio, serde, libc, …) and of everything built on them (plan 01a2a19c).
/// Only cargo reads the channel override; rustc and build scripts still see a stable toolchain.
pub(crate) fn unify_features(cmd: &mut Command) -> &mut Command {
    cmd.env("__CARGO_TEST_CHANNEL_OVERRIDE_DO_NOT_USE_THIS", "nightly")
        .env("CARGO_UNSTABLE_FEATURE_UNIFICATION", "true")
        .env("CARGO_RESOLVER_FEATURE_UNIFICATION", "workspace")
}

/// Build `otd`, `ot` and `ot-mcp` for release, put them in `app`'s `Contents/MacOS` with `otd`'s
/// login-item plist (ADR-12), strip and sign them. Run it right after `dx bundle` built the app
/// into the same target dir: the build reuses every unit `dx` built that the helpers need. Sign the
/// bundle afterwards: it seals them.
pub(crate) fn add_daemon(
    root: &Path,
    signer: &Signer,
    app: &Path,
    bundle_id: &str,
) -> anyhow::Result<()> {
    let mut cargo = workspace::cargo();
    // The same deployment floor every other macOS build here uses. Without it two release builds
    // disagree on ring's C flags and each rebuilds what the other just built: minutes per package.
    //
    // Reuse what `dx bundle` just built (plan 01a2a19c). A unit's hash covers its profile, features
    // and, for a workspace crate, `RUSTC_WORKSPACE_WRAPPER`, so this build matches `dx`'s on each:
    // - the profile: `dx` builds `desktop-release` (inheriting `release`) for an explicit target
    //   and forces `strip=false`, stripping its binary itself; so do we, then strip the helpers;
    // - the features: both builds unify them over the workspace ([`unify_features`]), so a crate
    //   both use gets the same features whichever packages each selects. `ot-app` stays out of
    //   this build: it never matched `dx`'s unit, which `cargo rustc` builds with extra link args;
    // - the wrapper: `dx` wraps rustc for workspace crates (to capture their args), so this build
    //   runs through the same `dx` binary, capturing into a folder of its own.
    // Only the helpers and the crates only they use compile.
    let triple = format!("{}-apple-darwin", std::env::consts::ARCH);
    let target = target_dir(root)?;
    cargo
        .current_dir(root)
        .env("MACOSX_DEPLOYMENT_TARGET", apple::MACOS_MIN)
        .env("OT_APP_SOURCE", "daemon")
        .env("RUSTC_WORKSPACE_WRAPPER", dx_path()?)
        .env("DX_RUSTC", target.join("dx/.captured-args/helpers"))
        .args(["build", "--config", "profile.desktop-release.strip=false"])
        .args(["--config", "profile.desktop-release.inherits=\"release\""])
        .args(["--profile", "desktop-release", "--target", &triple]);
    unify_features(&mut cargo);
    for helper in HELPERS {
        cargo.args(["--package", helper]);
    }
    if cargo_timings(std::env::var("OT_CARGO_TIMINGS").ok().as_deref()) {
        cargo.arg("--timings");
    }
    workspace::run(&mut cargo)?;

    let built = target.join(&triple).join("desktop-release");
    if let Some(release) = env("OT_VERSION") {
        for helper in HELPERS {
            check_helper_version(&built.join(helper), &release)?;
        }
    }
    let macos_dir = app.join("Contents/MacOS");
    for helper in HELPERS {
        let dest = macos_dir.join(helper);
        fs::copy(built.join(helper), &dest).with_context(|| format!("copying release {helper}"))?;
        // `strip = "symbols"`, done after the build: every symbol but the imports goes, as rustc's
        // `rust-objcopy --strip-all` does (which keeps one fewer undefined symbol).
        workspace::run(Command::new("/usr/bin/strip").arg(&dest))?;
    }
    let agents = app.join("Contents/Library/LaunchAgents");
    fs::create_dir_all(&agents)?;
    fs::write(
        agents.join(format!("{AGENT_LABEL}.plist")),
        launch_agent_plist(AGENT_LABEL, &[]),
    )?;
    for helper in HELPERS {
        let identifier = helper_identifier(helper, bundle_id);
        signer.sign(&macos_dir.join(helper), Some(&identifier), None)?;
    }
    Ok(())
}

/// Fail unless `helper --version` prints the release it was built as. A binary that does not stamp
/// itself (`ot_api::version::stamp`) reports a dev build, and `otd` then never updates: nothing
/// else in a release would show it.
fn check_helper_version(helper: &Path, release: &str) -> anyhow::Result<()> {
    let printed = workspace::output(Command::new(helper).arg("--version"))?;
    // clap prints `<name> <version>`.
    let version = printed.split_whitespace().last().unwrap_or_default();
    let expected = release.trim().trim_start_matches('v');
    if version != expected {
        bail!(
            "{} reports version {version:?}, but OT_VERSION is {release:?} (expected {expected:?}): \
             its `main` must start with `ot_api::version::stamp`",
            helper.display()
        );
    }
    Ok(())
}

/// The `dx` on `PATH`, as `dx` names itself to cargo (its canonical path), so the wrapper's value
/// in each workspace unit's hash is the same as in `dx bundle`'s build.
fn dx_path() -> anyhow::Result<PathBuf> {
    let paths = std::env::var_os("PATH").context("PATH is not set")?;
    let dx = std::env::split_paths(&paths)
        .map(|dir| dir.join("dx"))
        .find(|path| path.is_file())
        .context("dx is not on PATH")?;
    ot_platform::files::canonicalize(&dx).with_context(|| format!("resolving {}", dx.display()))
}

/// The code-signing identifier for a helper in the bundle. `otd` carries the app's own: macOS
/// charges a privacy request from a process inside the bundle to the app, and checks it against
/// the app's code requirement, which names the app's identifier. With an identifier of its own,
/// `otd` (and every loop run it starts) never gets the Screen Recording the user gave the app.
/// Its launchd label stays `ai.openthrottle.otd`.
fn helper_identifier(helper: &str, bundle_id: &str) -> String {
    if helper == "otd" {
        bundle_id.to_owned()
    } else {
        format!("ai.openthrottle.{helper}")
    }
}

/// Sign `app` (inside out: anything in it is signed already), verify it, wrap it in `dmg` with a
/// link to /Applications, and notarize and staple the DMG when there are credentials to.
pub(crate) fn seal_macos(
    root: &Path,
    signer: &Signer,
    app: &Path,
    bundle_id: &str,
    dmg: &Path,
    volume: &str,
) -> anyhow::Result<()> {
    signer.sign(app, Some(bundle_id), Some(&root.join(ENTITLEMENTS)))?;
    workspace::run(
        Command::new("codesign")
            .args(["--verify", "--strict", "--deep", "--verbose=2"])
            .arg(app),
    )?;
    warn_if_certificate_changed(app);
    make_dmg(app, dmg, volume)?;
    if let Signer::DeveloperId(identity) = signer {
        workspace::run(
            Command::new("codesign")
                .args(["--force", "--timestamp", "--sign", identity])
                .arg(dmg),
        )?;
    }
    match Notary::from_env() {
        Some(notary) if signer.is_developer_id() => notary.notarize_and_staple(dmg)?,
        Some(_) => println!(
            "notary credentials set but not signing with a Developer ID: skipping notarization"
        ),
        None => println!(
            "no notary credentials (APPLE_API_KEY_ID, APPLE_API_ISSUER, APPLE_API_KEY_P8): not notarized"
        ),
    }
    println!("{}", app.display());
    println!("{}", dmg.display());
    Ok(())
}

/// Fail unless a build signed by `signer` will be notarized: a Developer ID identity and notary
/// credentials. Asked before the build, which takes minutes, for `--require-notarized`.
pub(crate) fn check_can_notarize(signer: &Signer) -> anyhow::Result<()> {
    can_notarize(signer, Notary::from_env().is_some())
}

fn can_notarize(signer: &Signer, has_notary: bool) -> anyhow::Result<()> {
    if !signer.is_developer_id() {
        bail!(
            "--require-notarized needs a Developer ID: set APPLE_SIGNING_IDENTITY (signing as {})",
            signer.describe()
        );
    }
    if !has_notary {
        bail!(
            "--require-notarized needs notary credentials: set APPLE_API_KEY_ID, APPLE_API_ISSUER and APPLE_API_KEY_P8"
        );
    }
    Ok(())
}

/// Fail unless `dmg` carries a notarization ticket and Gatekeeper would open it on another Mac.
pub(crate) fn verify_notarized(dmg: &Path) -> anyhow::Result<()> {
    workspace::run(Command::new("xcrun").args(["stapler", "validate"]).arg(dmg))?;
    workspace::run(
        Command::new("spctl")
            .args(["--assess", "--type", "open"])
            .args(["--context", "context:primary-signature", "--verbose"])
            .arg(dmg),
    )
}

/// Write `<file>.sha256` beside `file`, in the form `shasum -a 256 -c` reads, and return its path.
/// Call it last: signing and stapling change the file.
pub(crate) fn write_checksum(file: &Path) -> anyhow::Result<PathBuf> {
    let dir = file.parent().context("the file has no folder")?;
    let name = file.file_name().context("the file has no name")?;
    // Run in the folder, so the line names the file alone and checks wherever it is downloaded.
    let line = workspace::output(
        Command::new("shasum")
            .current_dir(dir)
            .args(["-a", "256"])
            .arg(name),
    )?;
    let mut sum = file.as_os_str().to_owned();
    sum.push(".sha256");
    let sum = PathBuf::from(sum);
    fs::write(&sum, line).with_context(|| format!("writing {}", sum.display()))?;
    Ok(sum)
}

/// The SHA-1 of `app`'s leaf signing certificate, `None` when it is missing, unsigned or ad hoc
/// (an ad-hoc signature has no certificate).
fn leaf_certificate(app: &Path) -> Option<String> {
    if !app.exists() {
        return None;
    }
    let dir = tempfile::tempdir().ok()?;
    let prefix = dir.path().join("cert");
    let extracted = Command::new("codesign")
        .arg(format!("--extract-certificates={}", prefix.display()))
        .args(["-d"])
        .arg(app)
        .output()
        .ok()?;
    if !extracted.status.success() {
        return None;
    }
    let listing = workspace::output(
        Command::new("shasum")
            .args(["-a", "1"])
            .arg(dir.path().join("cert0")),
    )
    .ok()?;
    parse_shasum(&listing)
}

/// The hash in `shasum` output (`<hash>  <path>`).
fn parse_shasum(listing: &str) -> Option<String> {
    let hash = listing.split_whitespace().next()?;
    (hash.len() == 40 && hash.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| hash.to_ascii_lowercase())
}

/// The warning for replacing an installed app signed with `installed` by one signed with `new`
/// (leaf certificate hashes), or `None` when they are the same.
fn certificate_change_warning(installed: Option<&str>, new: Option<&str>) -> Option<String> {
    if installed.is_some() && installed == new {
        return None;
    }
    let reason = match (installed, new) {
        (None, _) => "the installed app is missing, unsigned or ad hoc",
        (Some(_), None) => "the new build has no signing certificate",
        (Some(_), Some(_)) => "the signing certificate differs from the installed app's",
    };
    Some(format!(
        "warning: {reason}. macOS privacy grants such as Screen Recording will stop matching: after \
         installing, use Reset and ask in OpenThrottle > Settings > Permissions."
    ))
}

/// Print the warning for replacing the app in /Applications; never fails the package.
fn warn_if_certificate_changed(app: &Path) {
    let Some(name) = app.file_name() else { return };
    let installed = leaf_certificate(&Path::new("/Applications").join(name));
    let new = leaf_certificate(app);
    if let Some(warning) = certificate_change_warning(installed.as_deref(), new.as_deref()) {
        eprintln!("{warning}");
    }
}

/// Print the free space of the disk `dir` is on, so a build log shows whether a "No space left on
/// device" was the disk or the image (docs/release.md). It never fails.
pub(crate) fn print_free_disk(when: &str, dir: &Path) {
    println!("free disk {when}: {}", nightly::free_space(dir));
}

/// The bytes of every file under `dir`. A symlink counts as itself, so the link to /Applications does
/// not add this Mac's apps.
fn staged_bytes(dir: &Path) -> anyhow::Result<u64> {
    let mut total = 0;
    for entry in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let entry = entry?;
        // Neither call follows a symlink.
        total += if entry.file_type()?.is_dir() {
            staged_bytes(&entry.path())?
        } else {
            entry.metadata()?.len()
        };
    }
    Ok(total)
}

/// The size in MiB of a disk image for `bytes` of files: a fifth more, and 32 MiB, for the file system
/// itself. The image is compressed, so the room left over adds next to nothing to the download.
fn image_mib(bytes: u64) -> u64 {
    (bytes + bytes.div_ceil(5)).div_ceil(1024 * 1024) + 32
}

/// Wrap `app` in `dmg`, with a link to /Applications. The size is given: `hdiutil`'s own estimate can
/// be too small, and it then fails with "No space left on device" however free the disk is (plan
/// 01a2cf2d).
fn make_dmg(app: &Path, dmg: &Path, volume: &str) -> anyhow::Result<()> {
    let stage = tempfile::tempdir().context("creating the DMG staging folder")?;
    let name = app
        .file_name()
        .context("the app to put in the DMG has no file name")?;
    workspace::run(Command::new("ditto").arg(app).arg(stage.path().join(name)))?;
    workspace::run(
        Command::new("ln")
            .args(["-s", "/Applications"])
            .arg(stage.path().join("Applications")),
    )?;
    let staged = staged_bytes(stage.path())?;
    let size = image_mib(staged);
    print_free_disk(
        &format!(
            "before the DMG ({} MiB staged, a {size} MiB image)",
            staged.div_ceil(1024 * 1024)
        ),
        dmg.parent().context("the DMG has no folder")?,
    );
    workspace::run(
        Command::new("hdiutil")
            .args([
                "create", "-volname", volume, "-fs", "HFS+", "-format", "UDZO", "-ov", "-size",
            ])
            .arg(format!("{size}m"))
            .arg("-srcfolder")
            .arg(stage.path())
            .arg(dmg),
    )
}

/// App Store Connect API key credentials, shared by notarization and the TestFlight upload.
struct Notary {
    key_id: String,
    issuer: String,
    /// The `.p8` file's text.
    key: String,
}

impl Notary {
    fn from_env() -> Option<Self> {
        let key = env("APPLE_API_KEY_P8")
            .or_else(|| env("APPLE_API_KEY_PATH").and_then(|path| fs::read_to_string(path).ok()))?;
        Some(Self {
            key_id: env("APPLE_API_KEY_ID")?,
            issuer: env("APPLE_API_ISSUER")?,
            key,
        })
    }

    fn notarize_and_staple(&self, dmg: &Path) -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let key = dir.path().join(format!("AuthKey_{}.p8", self.key_id));
        fs::write(&key, &self.key)?;
        workspace::run(
            Command::new("xcrun")
                .args(["notarytool", "submit"])
                .arg(dmg)
                .arg("--key")
                .arg(&key)
                .args(["--key-id", &self.key_id, "--issuer", &self.issuer, "--wait"]),
        )?;
        workspace::run(Command::new("xcrun").args(["stapler", "staple"]).arg(dmg))?;
        workspace::run(Command::new("xcrun").args(["stapler", "validate"]).arg(dmg))
    }

    /// Upload an IPA to App Store Connect (TestFlight). `altool` reads the key from the folder
    /// named by `API_PRIVATE_KEYS_DIR`, as `AuthKey_<id>.p8`.
    fn upload_testflight(&self, ipa: &Path) -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        fs::write(
            dir.path().join(format!("AuthKey_{}.p8", self.key_id)),
            &self.key,
        )?;
        workspace::run(
            Command::new("xcrun")
                .env("API_PRIVATE_KEYS_DIR", dir.path())
                .args(["altool", "--upload-app", "--type", "ios", "--file"])
                .arg(ipa)
                .args(["--apiKey", &self.key_id, "--apiIssuer", &self.issuer]),
        )
    }
}

/// Build the iOS device app. Signs and zips an IPA only with `IOS_SIGNING_IDENTITY` and
/// `IOS_PROVISIONING_PROFILE` (a path to the `.mobileprovision`); uploads only with API key creds.
pub(crate) fn ios(root: &Path, version: Option<String>) -> anyhow::Result<()> {
    let release = packaged(version);
    let built = apple::compile(
        root,
        Platform::Ios,
        apple::BuildProfile::Release,
        Some(&release),
    )?;
    let out = package_dir(root, "ios")?;
    let app = out.join(format!("{DISPLAY_NAME}.app"));
    workspace::run(Command::new("ditto").arg(&built).arg(&app))?;

    let stem = format!(
        "{}-{}-{}",
        file_name(DISPLAY_NAME),
        release.version,
        release.build
    );
    match sign_ios(&out, &app, &stem)? {
        Some(ipa) => upload_testflight(&ipa),
        None => Ok(()),
    }
}

/// Upload an IPA to TestFlight with the App Store Connect API key in the environment.
pub(crate) fn upload_testflight(ipa: &Path) -> anyhow::Result<()> {
    match Notary::from_env() {
        Some(creds) => creds.upload_testflight(ipa),
        None => bail!(
            "no App Store Connect credentials to upload {} with (APPLE_API_KEY_ID, APPLE_API_ISSUER, APPLE_API_KEY_P8)",
            ipa.display()
        ),
    }
}

/// Sign the device app `app` for distribution and zip `<out>/<stem>.ipa`, with
/// `IOS_SIGNING_IDENTITY` and `IOS_PROVISIONING_PROFILE` (a path to the `.mobileprovision`). Without
/// them, sign it ad hoc, say so, and return `None`.
pub(crate) fn sign_ios(out: &Path, app: &Path, stem: &str) -> anyhow::Result<Option<PathBuf>> {
    let (Some(identity), Some(profile)) =
        (env("IOS_SIGNING_IDENTITY"), env("IOS_PROVISIONING_PROFILE"))
    else {
        workspace::run(
            Command::new("codesign")
                .args(["--force", "--sign", "-"])
                .arg(app),
        )?;
        println!(
            "built the device app, but IOS_SIGNING_IDENTITY and IOS_PROVISIONING_PROFILE are not set:"
        );
        println!("not signed for distribution, no IPA, no upload");
        println!("{}", app.display());
        return Ok(None);
    };

    fs::copy(&profile, app.join("embedded.mobileprovision"))
        .with_context(|| format!("copying the provisioning profile {profile}"))?;
    // The signed entitlements come from the profile, so they always match what Apple expects.
    let decoded = workspace::output(Command::new("security").args(["cms", "-D", "-i", &profile]))?;
    let decoded_file = out.join("profile.plist");
    fs::write(&decoded_file, decoded)?;
    let entitlements = workspace::output(
        Command::new("plutil")
            .args(["-extract", "Entitlements", "xml1", "-o", "-"])
            .arg(&decoded_file),
    )?;
    let entitlements_file = out.join("entitlements.plist");
    fs::write(&entitlements_file, entitlements)?;
    workspace::run(
        Command::new("codesign")
            .args([
                "--force",
                "--sign",
                &identity,
                "--timestamp",
                "--entitlements",
            ])
            .arg(&entitlements_file)
            .arg(app),
    )?;
    workspace::run(
        Command::new("codesign")
            .args(["--verify", "--strict", "--verbose=2"])
            .arg(app),
    )?;

    let payload = out.join("Payload");
    fs::create_dir_all(&payload)?;
    let name = app.file_name().context("the app has no file name")?;
    workspace::run(Command::new("ditto").arg(app).arg(payload.join(name)))?;
    let ipa = out.join(format!("{stem}.ipa"));
    workspace::run(
        Command::new("ditto")
            .args(["-c", "-k", "--sequesterRsrc", "--keepParent"])
            .arg(&payload)
            .arg(&ipa),
    )?;
    println!("{}", ipa.display());
    Ok(Some(ipa))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_become_dotted_integers() {
        assert_eq!(resolve_version(Some("v1.2.3".into())), "1.2.3");
        assert_eq!(resolve_version(Some("v1.2.3-rc.1".into())), "1.2.3");
        assert_eq!(resolve_version(Some("main".into())), "0.0.0");
    }

    #[cfg(unix)]
    #[test]
    fn a_helper_must_report_the_release_version() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let otd = dir.path().join("otd");
        fs::write(&otd, "#!/bin/sh\necho \"otd 1.2.3\"\n").unwrap();
        fs::set_permissions(&otd, fs::Permissions::from_mode(0o755)).unwrap();

        check_helper_version(&otd, "v1.2.3").unwrap();
        check_helper_version(&otd, "1.2.3").unwrap();
        let err = check_helper_version(&otd, "v1.2.4")
            .unwrap_err()
            .to_string();
        assert!(err.contains("otd reports version \"1.2.3\""), "{err}");
        assert!(err.contains("OT_VERSION is \"v1.2.4\""), "{err}");
    }

    #[test]
    fn timings_are_asked_for_only_by_one() {
        assert!(cargo_timings(Some("1")));
        assert!(!cargo_timings(None));
        assert!(!cargo_timings(Some("")));
        assert!(!cargo_timings(Some("0")));
        assert!(!cargo_timings(Some("true")));
    }

    #[test]
    fn the_first_apple_development_identity_is_picked_by_hash() {
        let listing = r#"  1) 1111111111111111111111111111111111111111 "Developer ID Application: Someone (TEAM1)"
  2) F05A7F1509AF76885ADB57979B431287FE8ADABC "Apple Development: Someone (JRZ8SEUQKY)"
  3) 2222222222222222222222222222222222222222 "Apple Development: Someone Else (OTHER)"
     3 valid identities found
"#;
        assert_eq!(
            parse_development_identity(listing),
            Some(DevelopmentIdentity {
                hash: "F05A7F1509AF76885ADB57979B431287FE8ADABC".to_owned(),
                name: "Apple Development: Someone (JRZ8SEUQKY)".to_owned(),
            })
        );
        assert_eq!(
            parse_development_identity("     0 valid identities found\n"),
            None
        );
        // A self-signed identity has no team id, so it is never picked.
        assert_eq!(
            parse_development_identity(
                r#"  1) 3333333333333333333333333333333333333333 "OpenThrottle Local Signing""#
            ),
            None
        );
    }

    #[test]
    fn a_certificate_change_warns() {
        let a = "ba5537d93563957706dc2614cbbc679e0e30c85c";
        let b = "f05a7f15aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        assert_eq!(certificate_change_warning(Some(a), Some(a)), None);
        let changed = certificate_change_warning(Some(a), Some(b)).unwrap();
        assert!(changed.contains("differs") && changed.contains("Reset and ask"));
        assert!(
            certificate_change_warning(None, Some(b))
                .unwrap()
                .contains("missing")
        );
        assert!(certificate_change_warning(Some(a), None).is_some());
    }

    #[test]
    fn the_hash_is_read_from_shasum_output() {
        let line = "BA5537D93563957706DC2614CBBC679E0E30C85C  /tmp/cert0\n";
        assert_eq!(
            parse_shasum(line).as_deref(),
            Some("ba5537d93563957706dc2614cbbc679e0e30c85c")
        );
        assert_eq!(parse_shasum("shasum: /tmp/cert0: No such file\n"), None);
    }

    #[test]
    fn only_a_developer_id_with_notary_credentials_can_be_notarized() {
        let developer_id = Signer::DeveloperId("Developer ID Application: Someone (TEAM1)".into());
        assert!(can_notarize(&developer_id, true).is_ok());
        let no_notary = can_notarize(&developer_id, false).unwrap_err().to_string();
        assert!(no_notary.contains("APPLE_API_KEY_P8"), "{no_notary}");

        let development = Signer::Development(DevelopmentIdentity {
            hash: "F05A7F1509AF76885ADB57979B431287FE8ADABC".to_owned(),
            name: "Apple Development: Someone (JRZ8SEUQKY)".to_owned(),
        });
        for signer in [Signer::AdHoc, Signer::Local("keychain".into()), development] {
            let refused = can_notarize(&signer, true).unwrap_err().to_string();
            assert!(refused.contains("APPLE_SIGNING_IDENTITY"), "{refused}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_checksum_names_the_file_without_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let dmg = dir.path().join("OpenThrottle-0.1.0-macos-arm64.dmg");
        fs::write(&dmg, "abc").unwrap();
        let sum = write_checksum(&dmg).unwrap();
        assert_eq!(
            sum,
            dir.path().join("OpenThrottle-0.1.0-macos-arm64.dmg.sha256")
        );
        assert_eq!(
            fs::read_to_string(sum).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  OpenThrottle-0.1.0-macos-arm64.dmg\n"
        );
    }

    #[test]
    fn an_image_has_headroom_and_a_whole_number_of_mib() {
        const MIB: u64 = 1024 * 1024;
        assert_eq!(image_mib(0), 32);
        assert_eq!(image_mib(1), 33);
        assert_eq!(image_mib(100 * MIB), 152);
        assert_eq!(image_mib(100 * MIB + 1), 153);
    }

    #[cfg(unix)]
    #[test]
    fn staged_files_are_counted_and_links_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let stage = dir.path().join("stage");
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir_all(stage.join("A.app/Contents")).unwrap();
        fs::create_dir(&elsewhere).unwrap();
        fs::write(stage.join("A.app/Contents/bin"), [0; 1000]).unwrap();
        fs::write(stage.join("A.app/note"), [0; 24]).unwrap();
        fs::write(elsewhere.join("big"), [0; 50_000]).unwrap();
        std::os::unix::fs::symlink(&elsewhere, stage.join("Applications")).unwrap();
        // The link is as long as the path it holds.
        let link = elsewhere.as_os_str().len() as u64;
        assert_eq!(staged_bytes(&stage).unwrap(), 1024 + link);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_dmg_of_the_given_size_holds_the_app() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Fake.app");
        fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        fs::write(app.join("Contents/MacOS/fake"), vec![7; 3 * 1024 * 1024]).unwrap();
        let dmg = dir.path().join("Fake.dmg");
        make_dmg(&app, &dmg, "ot-xtask-test").unwrap();
        workspace::run(Command::new("hdiutil").arg("verify").arg(&dmg)).unwrap();
    }

    #[test]
    fn launch_agent_points_into_the_bundle_and_restarts_on_crash() {
        let plist = launch_agent_plist(AGENT_LABEL, &[]);
        assert!(plist.contains("<key>BundleProgram</key><string>Contents/MacOS/otd</string>"));
        assert!(plist.contains("<key>SuccessfulExit</key><false/>"));
    }

    #[test]
    fn otd_is_signed_as_the_app_so_it_shares_the_apps_privacy_grants() {
        let app = "ai.openthrottle.apex.dioxus";
        assert_eq!(helper_identifier("otd", app), app);
        assert_eq!(helper_identifier("ot", app), "ai.openthrottle.ot");
        assert_eq!(helper_identifier("ot-mcp", app), "ai.openthrottle.ot-mcp");
    }
}
