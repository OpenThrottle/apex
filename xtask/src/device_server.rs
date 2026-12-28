//! `cargo xtask device-server`: compile `DeviceServer.java`, the server otd runs on an Android device.
//!
//! The result is committed, so building apex needs no JDK and no Android SDK. `source.sha256` hashes the
//! source; a test in `ot-devices` compares the two, so a stale copy fails the gate on every machine.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Context;
use sha2::{Digest, Sha256};

use crate::workspace;

/// Holds the source and what is compiled from it, relative to the repository root.
const FOLDER: &str = "crates/devices/android";
const SOURCE: &str = "DeviceServer.java";
const COMPILED: &str = "device-server.dex";
const HASH_FILE: &str = "source.sha256";
/// Android 8.0.
const MIN_API: &str = "26";
/// The JDK inside Android Studio, for a Mac with no other.
const STUDIO_JDK: &str = "/Applications/Android Studio.app/Contents/jbr/Contents/Home";

pub(crate) fn run(root: &Path) -> anyhow::Result<()> {
    let sdk = android_sdk()?;
    let platform = newest(&sdk.join("platforms"))?.join("android.jar");
    let d8 = newest(&sdk.join("build-tools"))?.join("d8");
    let java_home = std::env::var_os("JAVA_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(STUDIO_JDK)).filter(|jdk| jdk.is_dir()))
        .context("set JAVA_HOME to a JDK, or install Android Studio")?;

    let folder = root.join(FOLDER);
    let source = folder.join(SOURCE);
    let staged = tempfile::tempdir().context("staging the compiled server")?;
    let classes = staged.path().join("classes");
    std::fs::create_dir(&classes)?;
    workspace::run(
        Command::new(java_home.join("bin/javac"))
            .args(["-Xlint:-options", "--release", "11", "-cp"])
            .arg(&platform)
            .arg("-d")
            .arg(&classes)
            .arg(&source),
    )?;
    let mut files = std::fs::read_dir(&classes)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()?;
    files.sort();
    workspace::run(
        Command::new(d8)
            .env("JAVA_HOME", &java_home)
            .args(["--release", "--min-api", MIN_API, "--lib"])
            .arg(&platform)
            .arg("--output")
            .arg(staged.path())
            .args(files),
    )?;
    std::fs::copy(staged.path().join("classes.dex"), folder.join(COMPILED))
        .with_context(|| format!("writing {FOLDER}/{COMPILED}"))?;
    let hash = Sha256::digest(std::fs::read(&source)?);
    std::fs::write(folder.join(HASH_FILE), format!("{hash:x}\n"))?;
    println!("wrote {FOLDER}/{COMPILED}");
    Ok(())
}

fn android_sdk() -> anyhow::Result<PathBuf> {
    ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
        .into_iter()
        .find_map(std::env::var_os)
        .map(PathBuf::from)
        .or_else(|| {
            let home = PathBuf::from(std::env::var_os("HOME")?);
            [home.join("Library/Android/sdk"), home.join("Android/Sdk")]
                .into_iter()
                .find(|sdk| sdk.is_dir())
        })
        .context("set ANDROID_HOME to an Android SDK with a platform and build-tools")
}

/// The folder in `parent` with the highest version in its name (`android-36`, `35.0.1`).
fn newest(parent: &Path) -> anyhow::Result<PathBuf> {
    let version = |path: &PathBuf| -> Vec<u32> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        name.split(|c: char| !c.is_ascii_digit())
            .filter_map(|part| part.parse().ok())
            .collect()
    };
    std::fs::read_dir(parent)
        .with_context(|| format!("reading {}", parent.display()))?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.is_dir())
        .max_by_key(version)
        .with_context(|| format!("{} is empty", parent.display()))
}
