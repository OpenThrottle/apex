//! `cargo xtask dev-app`: the dev build of `ot-app` as a macOS bundle with its own id, for tools
//! that find an app by bundle id (computer use, privacy grants), which the bare `cargo run` binary
//! has none of.
//!
//! The bundle carries no launch agent, so `applications/app/src/daemon_agent.rs` takes it for an
//! unpackaged run: it registers no daemon and repairs no MCP entry.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::bail;

use crate::codegen::target_dir;
use crate::workspace;

const BUNDLE_ID: &str = "ai.openthrottle.apex.dev";
const NAME: &str = "OpenThrottle Dev";
const EXECUTABLE: &str = "ot-app";

pub(crate) fn run(root: &Path) -> anyhow::Result<()> {
    if !cfg!(target_os = "macos") {
        bail!("dev-app makes a macOS bundle: macOS only");
    }
    // `--workspace` and `SHARED_UNITS`, so the build reuses the gate's units.
    workspace::run(
        workspace::cargo()
            .current_dir(root)
            .args(["build", "--workspace", "--bin", EXECUTABLE])
            .args(workspace::SHARED_UNITS),
    )?;
    let app = bundle(root)?;
    println!("{}", app.display());
    println!(
        "Open it with: open -n '{}' --env OT_SOURCE=daemon --env OTD_SOCKET=<socket>",
        app.display()
    );
    Ok(())
}

/// Wrap the built `ot-app` in `target.noindex/dev-app/OpenThrottle Dev.app`, signed ad hoc, and return
/// the bundle. `verify-app` runs a scenario from it when the scenario needs a bundle id.
pub(crate) fn bundle(root: &Path) -> anyhow::Result<PathBuf> {
    let target = target_dir(root)?;
    let app = target.join(format!("dev-app/{NAME}.app"));
    if app.exists() {
        fs::remove_dir_all(&app)?;
    }
    let macos = app.join("Contents/MacOS");
    fs::create_dir_all(&macos)?;
    fs::copy(
        target.join("debug").join(EXECUTABLE),
        macos.join(EXECUTABLE),
    )?;
    fs::write(app.join("Contents/Info.plist"), info_plist())?;
    workspace::output(
        Command::new("codesign")
            .args(["--force", "--sign", "-", "--identifier", BUNDLE_ID])
            .arg(&app),
    )?;
    Ok(app)
}

/// The executable inside [`bundle`]'s bundle.
pub(crate) fn executable(app: &Path) -> PathBuf {
    app.join("Contents/MacOS").join(EXECUTABLE)
}

fn info_plist() -> String {
    // Its own bundle id, so it can be made the default browser without touching the release app.
    // Web links only: thread links (`openthrottle:`) stay the installed app's.
    let url_types = crate::apple::url_types(&[crate::apple::WEB_URL_TYPE]);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key><string>{BUNDLE_ID}</string>
    <key>CFBundleName</key><string>{NAME}</string>
    <key>CFBundleDisplayName</key><string>{NAME}</string>
    <key>CFBundleExecutable</key><string>{EXECUTABLE}</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleVersion</key><string>1</string>
    <key>CFBundleShortVersionString</key><string>0.0.0</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSMicrophoneUsageDescription</key><string>Dictate messages to your agents.</string>
{url_types}</dict>
</plist>
"#
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_dev_app_declares_web_links() {
        let plist = super::info_plist();
        assert!(plist.contains("<key>CFBundleURLTypes</key>"));
        assert!(plist.contains("<string>http</string><string>https</string>"));
    }

    #[test]
    fn the_dev_app_leaves_thread_links_to_the_installed_app() {
        assert!(!super::info_plist().contains("<string>openthrottle</string>"));
    }
}
