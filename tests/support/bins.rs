//! `ot` and `otd` for tests that run them as child processes, from copies no build ever touches.
//! Included with `#[path]` by every test that needs either binary, so all of them find them the
//! same way, and by `cargo xtask test-bins`, which prepares them under nextest.
//!
//! Never `target/debug/{ot,otd}` directly: nextest runs each test in its own process, and a
//! `cargo build -p` from one test resolves features differently from the workspace build (and
//! from a `-p` build of the other package), so cargo re-links the binary in `target/debug` even
//! when nothing compiles. A test spawning it at that moment fails with "No such file or directory
//! (os error 2)". Nor any file a build writes: every `cargo build`, even one with nothing to do,
//! puts its binaries there afresh (a new inode each time), and a test starting `ot` at that moment
//! found no file, or a half-written one that macOS killed (SIGKILL, no output). So the tests run
//! copies in a folder named from the binaries' sizes and modification times, which a later build
//! never touches, made complete before the folder gets its name.
//!
//! Under nextest, `.config/nextest.toml`'s `test-bins` setup script (`cargo xtask test-bins`)
//! makes those copies once, before any test, and names the folder in `OT_TEST_BINS`. It copies
//! the `ot` and `otd` nextest's own build left in `target/debug` when each is newer than every
//! file that can change it (its dependency closure's packages and the shared build inputs; a run
//! that builds the workspace's tests builds both, after any edit), so the daemon's dependency tree
//! compiles once per run. Otherwise, as in a run of one package that does not build them, it builds them into `<target>/test-bins` first, where nothing else builds: one
//! cold build before the tests rather than inside one (OT plan 01a241c4). Outside nextest
//! (`cargo test`), the first test to need them does that build itself.

#![allow(dead_code, unreachable_pub)]

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::SystemTime;

use anyhow::{Context, ensure};

/// The variable the setup script names the copies' folder in.
pub const ENV: &str = "OT_TEST_BINS";
const BINS: [&str; 2] = ["ot", "otd"];

/// The file of the binary `bin`.
fn file(bin: &str) -> String {
    format!("{bin}{}", std::env::consts::EXE_SUFFIX)
}

/// The fresh `ot`.
pub fn ot() -> anyhow::Result<PathBuf> {
    Ok(dir()?.join(file("ot")))
}

/// The fresh `otd`.
pub fn otd() -> anyhow::Result<PathBuf> {
    Ok(dir()?.join(file("otd")))
}

/// The folder that holds this run's copies of both: the setup script's, or, without one, built
/// here (a no-op when fresh). Always checked: a leftover binary from an older checkout would lack
/// what the test exercises.
fn dir() -> anyhow::Result<&'static Path> {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    if let Some(dir) = DIR.get() {
        return Ok(dir);
    }
    if let Some(prepared) = std::env::var_os(ENV).map(PathBuf::from)
        && BINS.iter().all(|bin| prepared.join(file(bin)).is_file())
    {
        return Ok(DIR.get_or_init(|| prepared));
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let stable = build_copies(&target_dir()?, &root)?;
    Ok(DIR.get_or_init(|| stable))
}

/// Copy the `ot` and `otd` in `<target>/debug` when each is at least as new as every file in its
/// own entry of `sources` (the files that can change that binary), and return the copies' folder;
/// `Err` says why they were not used. A binary with no entry is judged against no file.
pub fn fresh_copies(
    target: &Path,
    sources: &[(&str, Vec<PathBuf>)],
) -> anyhow::Result<Result<PathBuf, String>> {
    let built = target.join("debug");
    let _lock = lock(target)?;
    for bin in BINS {
        let files = sources
            .iter()
            .find(|(name, _)| *name == bin)
            .map_or(&[][..], |(_, files)| files.as_slice());
        if let Some(why) = stale(&built.join(file(bin)), files) {
            return Ok(Err(why));
        }
    }
    stable_copies(&built, &stable_root(target)).map(Ok)
}

/// Build both into `<target>/test-bins` (a no-op when fresh) from the workspace at `root`, copy
/// them, and return the copies' folder.
pub fn build_copies(target: &Path, root: &Path) -> anyhow::Result<PathBuf> {
    let own = target.join("test-bins");
    // Held over the build and the copy: no other process's build replaces the binaries while
    // this one reads them. Released when it drops (or the process dies).
    let _lock = lock(target)?;
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut build = std::process::Command::new(cargo);
    build
        .args(["build", "-q", "--locked", "-p", "ot", "-p", "otd"])
        .args(["--bin", "ot", "--bin", "otd", "--target-dir"])
        .arg(&own)
        .current_dir(root);
    // Cargo gives a test its own package's variables. Passed on, they make build scripts that
    // watch them run again, so otd's tests and ot-mcp's would each relink the binaries the other
    // is running.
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
    stable_copies(&own.join("debug"), &stable_root(target))
}

fn stable_root(target: &Path) -> PathBuf {
    target.join("test-bins").join("stable")
}

/// The lock every maker of copies holds.
fn lock(target: &Path) -> anyhow::Result<std::fs::File> {
    let own = target.join("test-bins");
    std::fs::create_dir_all(&own)?;
    let lock = std::fs::File::create(own.join(".ot-test-bins.lock"))?;
    lock.lock().context("locking the test binaries")?;
    Ok(lock)
}

/// Why `bin` cannot be used, or `None` when it exists and no file in `sources` is newer. A file
/// in `sources` that is gone is skipped: it cannot have changed since.
pub fn stale(bin: &Path, sources: &[PathBuf]) -> Option<String> {
    let Some(built) = modified(bin) else {
        return Some(format!("no {}", bin.display()));
    };
    sources.iter().find_map(|source| {
        modified(source)
            .filter(|at| *at > built)
            .map(|_| format!("{} is newer than {}", source.display(), bin.display()))
    })
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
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
    let name = build_name(built)?;
    let dir = root.join(&name);
    if BINS.iter().all(|bin| dir.join(file(bin)).is_file()) {
        return Ok(dir);
    }
    // Another build's copies. Not at once: a test of a run that started before this build may be
    // about to spawn them, and a binary that vanished under it failed with "No such file or
    // directory". Half-filled folders of a dead process go the same way.
    remove_stale(root, std::time::Duration::from_secs(3600));
    // Complete before it has its name: a test that sees the folder sees both binaries whole.
    let filling = root.join(format!(".filling-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&filling);
    std::fs::create_dir_all(&filling)?;
    for bin in BINS {
        std::fs::copy(built.join(file(bin)), filling.join(file(bin)))
            .with_context(|| format!("copying {bin}"))?;
    }
    // A build outside the lock (another cargo command in the same target dir) may have replaced
    // a binary while it was copied; then the copy may be torn, and is not used.
    ensure!(
        build_name(built)? == name,
        "{} changed while it was copied",
        built.display()
    );
    std::fs::rename(&filling, &dir)?;
    Ok(dir)
}

/// `ot-<size>-<mtime>.otd-<size>-<mtime>` for the binaries in `built`.
fn build_name(built: &Path) -> anyhow::Result<String> {
    let mut name = String::new();
    for bin in BINS {
        let meta = std::fs::metadata(built.join(file(bin)))
            .with_context(|| format!("no {bin} in {}", built.display()))?;
        let modified = meta
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        name.push_str(&format!("{bin}-{}-{modified}.", meta.len()));
    }
    Ok(name.trim_end_matches('.').to_owned())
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
