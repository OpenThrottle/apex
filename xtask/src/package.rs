//! `cargo xtask package-macos` and `package-ios`: release bundles (ADR-19).
//!
//! macOS: build `otd`, `ot`, `ot-mcp` and the SwiftUI app, assemble `OpenThrottle.app` with `otd`
//! registered as a login-item agent (ADR-12), sign it, wrap it in a DMG, and notarize + staple the
//! DMG. iOS: build the app for a device, sign it with a provisioning profile, zip an IPA and upload
//! it to TestFlight. Both run fully with no credentials (ad-hoc signing, no upload); each Apple step
//! that needs the Developer Program switches on only when its environment variables are present.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};

use crate::apple::{self, BUNDLE_ID, NAME, Packaged, Platform};
use crate::codegen::target_dir;
use crate::workspace;

const AGENT_LABEL: &str = "ai.openthrottle.otd";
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

fn packaged(version: Option<String>) -> Packaged {
    Packaged {
        version: resolve_version(version),
        build: env("OT_BUILD_NUMBER")
            .or_else(|| env("GITHUB_RUN_NUMBER"))
            .unwrap_or_else(|| "1".to_owned()),
    }
}

fn package_dir(root: &Path, name: &str) -> anyhow::Result<PathBuf> {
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

/// How to sign: ad hoc, or with a Developer ID identity, the hardened runtime and a timestamp.
struct Signer {
    identity: String,
}

impl Signer {
    fn from_env() -> Self {
        Self {
            identity: env("APPLE_SIGNING_IDENTITY").unwrap_or_else(|| "-".to_owned()),
        }
    }

    fn is_ad_hoc(&self) -> bool {
        self.identity == "-"
    }

    fn sign(
        &self,
        path: &Path,
        identifier: Option<&str>,
        entitlements: Option<&Path>,
    ) -> anyhow::Result<()> {
        let mut cmd = Command::new("codesign");
        cmd.args(["--force", "--sign", &self.identity]);
        if !self.is_ad_hoc() {
            cmd.args(["--options", "runtime", "--timestamp"]);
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

pub(crate) fn macos(root: &Path, version: Option<String>) -> anyhow::Result<()> {
    let release = packaged(version);
    let signer = Signer::from_env();
    println!(
        "packaging {NAME} {} ({}), signing as {}",
        release.version,
        release.build,
        if signer.is_ad_hoc() {
            "ad hoc"
        } else {
            &signer.identity
        }
    );

    let mut cargo = workspace::cargo();
    // The same floor `apple::compile` builds the app's library for. Without it the two release
    // builds disagree on ring's C flags and each rebuilds what the other just built: minutes
    // per package.
    cargo
        .current_dir(root)
        .env("MACOSX_DEPLOYMENT_TARGET", "14.0")
        .args(["build", "--release"]);
    for helper in HELPERS {
        cargo.args(["--package", helper]);
    }
    workspace::run(&mut cargo)?;

    let built = apple::compile(
        root,
        Platform::Macos,
        apple::BuildProfile::Release,
        Some(&release),
    )?;
    let out = package_dir(root, "macos")?;
    let app = out.join(format!("{NAME}.app"));
    workspace::run(Command::new("ditto").arg(&built).arg(&app))?;

    let target = target_dir(root)?.join("release");
    let macos_dir = app.join("Contents/MacOS");
    for helper in HELPERS {
        fs::copy(target.join(helper), macos_dir.join(helper))
            .with_context(|| format!("copying release {helper}"))?;
    }
    let agents = app.join("Contents/Library/LaunchAgents");
    fs::create_dir_all(&agents)?;
    fs::write(
        agents.join(format!("{AGENT_LABEL}.plist")),
        launch_agent_plist(AGENT_LABEL, &[]),
    )?;

    // Inside out: helpers first, then the bundle, which seals them.
    for helper in HELPERS {
        let identifier = if *helper == "otd" {
            AGENT_LABEL.to_owned()
        } else {
            format!("ai.openthrottle.{helper}")
        };
        signer.sign(&macos_dir.join(helper), Some(&identifier), None)?;
    }
    signer.sign(&app, Some(BUNDLE_ID), Some(&root.join(ENTITLEMENTS)))?;
    workspace::run(
        Command::new("codesign")
            .args(["--verify", "--strict", "--deep", "--verbose=2"])
            .arg(&app),
    )?;

    let dmg = out.join(format!("{NAME}-{}-macos-arm64.dmg", release.version));
    make_dmg(&app, &dmg)?;
    if !signer.is_ad_hoc() {
        workspace::run(
            Command::new("codesign")
                .args(["--force", "--timestamp", "--sign", &signer.identity])
                .arg(&dmg),
        )?;
    }

    match Notary::from_env() {
        Some(notary) if !signer.is_ad_hoc() => notary.notarize_and_staple(&dmg)?,
        Some(_) => println!("notary credentials set but signing is ad hoc: skipping notarization"),
        None => println!(
            "no notary credentials (APPLE_API_KEY_ID, APPLE_API_ISSUER, APPLE_API_KEY_P8): not notarized"
        ),
    }
    println!("{}", app.display());
    println!("{}", dmg.display());
    Ok(())
}

fn make_dmg(app: &Path, dmg: &Path) -> anyhow::Result<()> {
    let stage = tempfile::tempdir().context("creating the DMG staging folder")?;
    workspace::run(
        Command::new("ditto")
            .arg(app)
            .arg(stage.path().join(format!("{NAME}.app"))),
    )?;
    std::os::unix::fs::symlink("/Applications", stage.path().join("Applications"))?;
    workspace::run(
        Command::new("hdiutil")
            .args([
                "create",
                "-volname",
                NAME,
                "-fs",
                "HFS+",
                "-format",
                "UDZO",
                "-ov",
                "-srcfolder",
            ])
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
    let app = out.join(format!("{NAME}.app"));
    workspace::run(Command::new("ditto").arg(&built).arg(&app))?;

    let (Some(identity), Some(profile)) =
        (env("IOS_SIGNING_IDENTITY"), env("IOS_PROVISIONING_PROFILE"))
    else {
        workspace::run(
            Command::new("codesign")
                .args(["--force", "--sign", "-"])
                .arg(&app),
        )?;
        println!(
            "built the device app, but IOS_SIGNING_IDENTITY and IOS_PROVISIONING_PROFILE are not set:"
        );
        println!("not signed for distribution, no IPA, no upload");
        println!("{}", app.display());
        return Ok(());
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
            .arg(&app),
    )?;
    workspace::run(
        Command::new("codesign")
            .args(["--verify", "--strict", "--verbose=2"])
            .arg(&app),
    )?;

    let payload = out.join("Payload");
    fs::create_dir_all(&payload)?;
    workspace::run(
        Command::new("ditto")
            .arg(&app)
            .arg(payload.join(format!("{NAME}.app"))),
    )?;
    let ipa = out.join(format!("{NAME}-{}-{}.ipa", release.version, release.build));
    workspace::run(
        Command::new("ditto")
            .args(["-c", "-k", "--sequesterRsrc", "--keepParent"])
            .arg(&payload)
            .arg(&ipa),
    )?;
    println!("{}", ipa.display());

    match Notary::from_env() {
        Some(creds) => creds.upload_testflight(&ipa)?,
        None => bail!(
            "built {} but there are no App Store Connect credentials to upload with (APPLE_API_KEY_ID, APPLE_API_ISSUER, APPLE_API_KEY_P8)",
            ipa.display()
        ),
    }
    Ok(())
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

    #[test]
    fn launch_agent_points_into_the_bundle_and_restarts_on_crash() {
        let plist = launch_agent_plist(AGENT_LABEL, &[]);
        assert!(plist.contains("<key>BundleProgram</key><string>Contents/MacOS/otd</string>"));
        assert!(plist.contains("<key>SuccessfulExit</key><false/>"));
    }
}
