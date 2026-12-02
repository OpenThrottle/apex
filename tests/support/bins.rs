//! `ot` and `otd` for tests that run them as child processes, built where no other build relinks
//! them. Included with `#[path]` by every test that needs either binary, so all of them build the
//! same way.
//!
//! Never `target/debug/{ot,otd}`: nextest runs each test in its own process, and a `cargo build -p`
//! from one test resolves features differently from the workspace build (and from a `-p` build of
//! the other package), so cargo re-links the binary in `target/debug` even when nothing compiles.
//! A test spawning it at that moment fails with "No such file or directory (os error 2)". Here
//! every caller runs one identical command into `<target>/test-bins`, which nothing else builds:
//! the first caller of a run builds or re-links, cargo's lock holds the rest until it is done, and
//! after that the binaries stay put.

#![allow(dead_code, unreachable_pub)]

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, ensure};

/// The fresh `ot`.
pub fn ot() -> anyhow::Result<PathBuf> {
    Ok(dir()?.join("ot"))
}

/// The fresh `otd`.
pub fn otd() -> anyhow::Result<PathBuf> {
    Ok(dir()?.join("otd"))
}

/// Build both (a no-op when fresh) and return the folder that holds them. Always built: a leftover
/// binary from an older checkout would lack what the test exercises.
fn dir() -> anyhow::Result<&'static Path> {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    if let Some(dir) = DIR.get() {
        return Ok(dir);
    }
    // A test executable is `<target>/<profile>/deps/<name>`.
    let exe = std::env::current_exe()?;
    let target = exe
        .ancestors()
        .nth(3)
        .context("the test executable is not under a target folder")?
        .join("test-bins");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let status = std::process::Command::new(cargo)
        .args(["build", "-q", "--locked", "-p", "ot", "-p", "otd"])
        .args(["--bin", "ot", "--bin", "otd", "--target-dir"])
        .arg(&target)
        .current_dir(root)
        .status()?;
    ensure!(status.success(), "building ot and otd failed");
    Ok(DIR.get_or_init(|| target.join("debug")))
}
