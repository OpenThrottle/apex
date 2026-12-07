//! `ot` and `otd` for tests that run them as child processes, built where no other build relinks
//! them. Included with `#[path]` by every test that needs either binary, so all of them build the
//! same way.
//!
//! Never `target/debug/{ot,otd}`: nextest runs each test in its own process, and a `cargo build -p`
//! from one test resolves features differently from the workspace build (and from a `-p` build of
//! the other package), so cargo re-links the binary in `target/debug` even when nothing compiles.
//! A test spawning it at that moment fails with "No such file or directory (os error 2)". Here
//! every caller runs one identical command into `<target>/test-bins`, which nothing else builds:
//! the first caller of a run builds or re-links, and cargo's lock holds the rest until it is done.
//!
//! Never `<target>/test-bins/debug/{ot,otd}` either: every `cargo build`, even one with nothing to
//! do, puts those two files there afresh (a new inode each time), and every test process runs
//! one. A test starting `ot` at that moment found no file, or a half-written one that macOS
//! killed (SIGKILL, no output). So each build is followed, under one file lock, by a copy to a
//! name made from the binary's size and modification time, which a later build never touches:
//! that copy is what the tests run.
//!
//! Under nextest the build itself runs once, before any test, as `.config/nextest.toml`'s
//! `test-bins` setup script, with this very command; here it is then a no-op freshness check. A
//! cold build inside a test held every other heavy test on the lock for minutes and billed the
//! wait to them (OT plan 01a241c4).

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

/// Build both (a no-op when fresh) and return the folder that holds this build's copies of
/// them. Always built: a leftover binary from an older checkout would lack what the test
/// exercises.
fn dir() -> anyhow::Result<&'static Path> {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    if let Some(dir) = DIR.get() {
        return Ok(dir);
    }
    let target = target_dir()?.join("test-bins");
    std::fs::create_dir_all(&target)?;
    // Held over the build and the copy: no other test process's build replaces the binaries
    // while this one reads them. Released when `lock` drops (or the process dies).
    let lock = std::fs::File::create(target.join(".ot-test-bins.lock"))?;
    lock.lock().context("locking the test binaries")?;
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut build = std::process::Command::new(cargo);
    build
        .args(["build", "-q", "--locked", "-p", "ot", "-p", "otd"])
        .args(["--bin", "ot", "--bin", "otd", "--target-dir"])
        .arg(&target)
        .current_dir(root);
    // Cargo gives a test its own package's variables. Passed on, they make build scripts that
    // watch them run again, so otd's tests and ot-mcp's would each relink the binaries the other
    // is running, and neither would match the build `.config/nextest.toml`'s setup script made.
    for (key, _) in std::env::vars_os() {
        let key = key.to_string_lossy();
        let package = [
            "CARGO_PKG_",
            "CARGO_MANIFEST_",
            "CARGO_CRATE_",
            "CARGO_CFG_",
            "CARGO_BIN_",
        ]
        .iter()
        .any(|prefix| key.starts_with(prefix));
        if package || key == "OUT_DIR" || key == "CARGO_TARGET_TMPDIR" {
            build.env_remove(key.as_ref());
        }
    }
    let status = build.status()?;
    ensure!(status.success(), "building ot and otd failed");
    let stable = stable_copies(&target.join("debug"), &target.join("stable"))?;
    drop(lock);
    Ok(DIR.get_or_init(|| stable))
}

/// The cargo target folder this test was built in: the nearest folder above the test executable
/// that holds cargo's `CACHEDIR.TAG`. Never a fixed number of levels up: since cargo 1.100's
/// build-dir layout a test lives at `<target>/debug/build/<package>/<hash>/out/<test>`, and
/// counting levels gave each package a `test-bins` of its own, two cold builds of 3.5 GB each,
/// paid inside whichever tests took the lock first (OT plan 01a241c4).
fn target_dir() -> anyhow::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    exe.ancestors()
        .skip(1)
        .find(|dir| dir.join("CACHEDIR.TAG").is_file())
        .map(Path::to_path_buf)
        .with_context(|| format!("{} is not under a cargo target folder", exe.display()))
}

/// Copy `ot` and `otd` from `built` into a folder under `root` named for this build (their sizes
/// and modification times), unless it is there already, and return that folder. Folders of
/// earlier builds go once they are an hour old: a test still running one keeps it. The caller
/// holds the lock.
fn stable_copies(built: &Path, root: &Path) -> anyhow::Result<PathBuf> {
    let mut name = String::new();
    for bin in ["ot", "otd"] {
        let meta = std::fs::metadata(built.join(bin))
            .with_context(|| format!("no {bin} in {}", built.display()))?;
        let modified = meta
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        name.push_str(&format!("{bin}-{}-{modified}.", meta.len()));
    }
    let dir = root.join(name.trim_end_matches('.'));
    if dir.join("otd").is_file() && dir.join("ot").is_file() {
        return Ok(dir);
    }
    // Another build's copies. Not at once: a test of a run that started before this build may be
    // about to spawn them, and a binary that vanished under it failed with "No such file or
    // directory". Half-filled folders of a dead process go the same way.
    remove_stale(root, std::time::Duration::from_secs(3600));
    // Complete before it has its name: a test that sees the folder sees both binaries whole.
    let filling = root.join(format!(".filling-{}", std::process::id()));
    std::fs::create_dir_all(&filling)?;
    for bin in ["ot", "otd"] {
        std::fs::copy(built.join(bin), filling.join(bin))
            .with_context(|| format!("copying {bin}"))?;
    }
    std::fs::rename(&filling, &dir)?;
    Ok(dir)
}

/// Remove the folders in `root` last changed more than `age` ago.
fn remove_stale(root: &Path, age: std::time::Duration) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|elapsed| elapsed > age);
        if old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}
