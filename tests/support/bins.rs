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
    // A test executable is `<target>/<profile>/deps/<name>`.
    let exe = std::env::current_exe()?;
    let target = exe
        .ancestors()
        .nth(3)
        .context("the test executable is not under a target folder")?
        .join("test-bins");
    std::fs::create_dir_all(&target)?;
    // Held over the build and the copy: no other test process's build replaces the binaries
    // while this one reads them. Released when `lock` drops (or the process dies).
    let lock = std::fs::File::create(target.join(".ot-test-bins.lock"))?;
    lock.lock().context("locking the test binaries")?;
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let status = std::process::Command::new(cargo)
        .args(["build", "-q", "--locked", "-p", "ot", "-p", "otd"])
        .args(["--bin", "ot", "--bin", "otd", "--target-dir"])
        .arg(&target)
        .current_dir(root)
        .status()?;
    ensure!(status.success(), "building ot and otd failed");
    let stable = stable_copies(&target.join("debug"), &target.join("stable"))?;
    drop(lock);
    Ok(DIR.get_or_init(|| stable))
}

/// Copy `ot` and `otd` from `built` into a folder under `root` named for this build (their sizes
/// and modification times), unless it is there already, and return that folder. Folders of
/// earlier builds go. The caller holds the lock.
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
    // Another build's copies: nothing of this build runs them.
    let _ = std::fs::remove_dir_all(root);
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
