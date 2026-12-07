//! `cargo xtask package-dioxus`: bundle the Dioxus app (`ot-app`) with `dx bundle` for the host
//! platform: `.app` and DMG on macOS, the installers on Windows, `.deb` and AppImage on Linux.
//!
//! Unlike `package-macos`, the bundle holds the app window only: no `otd`, `ot` or `ot-mcp`, no login
//! item, no signing or notarization. It talks to a daemon that is already running.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};

use crate::codegen::target_dir;
use crate::workspace;

const APP_PACKAGE: &str = "ot-app";
const APP_DIR: &str = "applications/app";

pub(crate) fn run(root: &Path, target: Option<String>) -> anyhow::Result<()> {
    check_dx_version(root)?;

    let out = target_dir(root)?
        .join("package")
        .join(format!("dioxus-{}", std::env::consts::OS));
    if out.exists() {
        fs::remove_dir_all(&out)?;
    }
    fs::create_dir_all(&out)?;

    let mut dx = Command::new("dx");
    dx.current_dir(root.join(APP_DIR))
        .args(["bundle", "--release", "--desktop", "--package", APP_PACKAGE])
        .arg("--out-dir")
        .arg(&out);
    if let Some(target) = &target {
        dx.args(["--target", target]);
    }
    if cfg!(target_os = "macos") {
        // `dx` strips with `rust-objcopy` from `llvm-tools`, which cannot always find the toolchain's
        // `libLLVM.dylib` on its own (ADR-22, applications/AGENTS.md).
        dx.env("DYLD_FALLBACK_LIBRARY_PATH", sysroot_lib()?);
        // The same floor as the SwiftUI app and `app/build.rs`'s dictation bridge.
        dx.env("MACOSX_DEPLOYMENT_TARGET", "14.0");
    }
    workspace::run(&mut dx)?;

    let mut bundles: Vec<PathBuf> = fs::read_dir(&out)
        .with_context(|| format!("reading {}", out.display()))?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<_, _>>()?;
    if bundles.is_empty() {
        bail!("dx bundle wrote nothing to {}", out.display());
    }
    bundles.sort();
    for bundle in bundles {
        println!("{}", bundle.display());
    }
    Ok(())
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
