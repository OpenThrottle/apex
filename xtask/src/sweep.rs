//! `cargo xtask sweep`: delete build units nothing has written to for a while.
//!
//! Cargo never garbage-collects `target/`: units from old commits, other feature sets and other
//! `-p` selections stay for the life of a worktree. A unit is `<profile>/build/<pkg>/<hash>/` or
//! `<profile>/incremental/<crate>-<hash>/`; it goes when its newest file is older than `--days`.
//! Age is the last write, not the last use, so a dependency that has not been rebuilt since then
//! goes too and the next build compiles it again.

use std::collections::BTreeSet;
use std::fs::{self, File, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use anyhow::Context;
use cargo_metadata::MetadataCommand;

use crate::workspace;

/// Target dirs of their own that the repo's automation keeps inside the workspace's.
const NESTED: [&str; 3] = ["test-bins", "sqlx-prepare", "swift-smoke"];

/// Cargo's locks in a profile dir; which ones exist depends on the cargo version.
const CARGO_LOCKS: [&str; 3] = [".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"];

/// The lock `tests/support/bins.rs` holds in `test-bins` while it builds and copies binaries.
const TEST_BINS_LOCK: &str = ".ot-test-bins.lock";

pub(crate) struct Options {
    pub(crate) days: u64,
    pub(crate) dry_run: bool,
    pub(crate) all_worktrees: bool,
}

pub(crate) fn run(root: &Path, options: &Options) -> anyhow::Result<()> {
    let age = Duration::from_secs(options.days.saturating_mul(24 * 60 * 60));
    let cutoff = SystemTime::now()
        .checked_sub(age)
        .context("--days reaches back too far")?;
    let worktrees = if options.all_worktrees {
        worktrees(root)?
    } else {
        vec![root.to_path_buf()]
    };

    // A set, because a shared CARGO_TARGET_DIR gives every worktree the same one.
    let mut targets = BTreeSet::new();
    for worktree in &worktrees {
        let target = target_dir(worktree);
        for dir in NESTED
            .iter()
            .map(|name| target.join(name))
            .chain([target.clone()])
        {
            if dir.is_dir() {
                let dir = dir
                    .canonicalize()
                    .with_context(|| format!("resolving {}", dir.display()))?;
                targets.insert(dir);
            }
        }
    }

    let verb = if options.dry_run {
        "would free"
    } else {
        "freed"
    };
    let (mut total, mut skipped) = (0, 0);
    for target in &targets {
        match sweep_target(target, cutoff, options.dry_run)? {
            Outcome::Locked(lock) => {
                skipped += 1;
                println!("{}: skipped, {} is held", target.display(), lock.display());
            }
            Outcome::Swept(units) => {
                let bytes: u64 = units.iter().map(|unit| unit.bytes).sum();
                total += bytes;
                if options.dry_run {
                    for unit in &units {
                        println!("  {} ({})", unit.path.display(), human(unit.bytes));
                    }
                }
                println!(
                    "{}: {verb} {} in {} unit(s)",
                    target.display(),
                    human(bytes),
                    units.len()
                );
            }
        }
    }
    println!(
        "sweep: {verb} {} in total, units older than {} day(s); {skipped} target dir(s) skipped",
        human(total),
        options.days
    );
    Ok(())
}

/// The checkouts `git worktree list` knows that still exist on disk.
fn worktrees(root: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let list = workspace::output(Command::new("git").current_dir(root).args([
        "worktree",
        "list",
        "--porcelain",
    ]))?;
    Ok(parse_worktrees(&list)
        .into_iter()
        .filter(|path| path.is_dir())
        .collect())
}

fn parse_worktrees(porcelain: &str) -> Vec<PathBuf> {
    porcelain
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .map(PathBuf::from)
        .collect()
}

/// Where cargo builds for `worktree` (`CARGO_TARGET_DIR` and config included). A checkout cargo
/// cannot read, such as a branch with a broken manifest, still has the default `target/`.
fn target_dir(worktree: &Path) -> PathBuf {
    MetadataCommand::new()
        .current_dir(worktree)
        .no_deps()
        .exec()
        .map(|metadata| metadata.target_directory.into_std_path_buf())
        .unwrap_or_else(|_| worktree.join("target"))
}

enum Outcome {
    /// Another process holds this lock, so nothing in the target dir was touched.
    Locked(PathBuf),
    /// The stale units, deleted unless this was a dry run.
    Swept(Vec<Unit>),
}

struct Unit {
    path: PathBuf,
    bytes: u64,
}

fn sweep_target(target: &Path, cutoff: SystemTime, dry_run: bool) -> anyhow::Result<Outcome> {
    let profiles = profile_dirs(target)?;
    let lock_paths = profiles
        .iter()
        .flat_map(|profile| CARGO_LOCKS.iter().map(|name| profile.join(name)))
        .chain([target.join(TEST_BINS_LOCK)]);

    // Held until the sweep of this target dir is done, so no build starts under our feet.
    let mut held = Vec::new();
    for path in lock_paths {
        let file = match File::options().read(true).write(true).open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("opening {}", path.display()));
            }
        };
        match file.try_lock() {
            Ok(()) => held.push(file),
            Err(TryLockError::WouldBlock) => return Ok(Outcome::Locked(path)),
            Err(TryLockError::Error(error)) => {
                return Err(error).with_context(|| format!("locking {}", path.display()));
            }
        }
    }

    let mut stale = Vec::new();
    for profile in &profiles {
        let build = profile.join("build");
        let mut candidates = Vec::new();
        for package in subdirs(&build)? {
            // Only hash dirs: the older layout's `build/<pkg>-<hash>/out` is not a unit.
            candidates.extend(subdirs(&package)?.into_iter().filter(|dir| is_hash(dir)));
        }
        candidates.extend(subdirs(&profile.join("incremental"))?);

        for path in candidates {
            let (newest, bytes) = measure(&path)?;
            if newest < cutoff {
                stale.push(Unit { path, bytes });
            }
        }
    }

    if !dry_run {
        for unit in &stale {
            fs::remove_dir_all(&unit.path)
                .with_context(|| format!("deleting {}", unit.path.display()))?;
            // A package with no units left; fails, harmlessly, while it still has some.
            if let Some(parent) = unit.path.parent()
                && parent.file_name().is_some_and(|name| name != "incremental")
            {
                let _ = fs::remove_dir(parent);
            }
        }
    }
    Ok(Outcome::Swept(stale))
}

/// `<target>/<profile>`, and `<target>/<triple>/<profile>` for cross builds.
fn profile_dirs(target: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let is_profile = |dir: &Path| dir.join("build").is_dir() || dir.join("incremental").is_dir();
    let mut profiles = Vec::new();
    for dir in subdirs(target)? {
        if NESTED.iter().any(|name| dir.ends_with(name)) {
            continue;
        }
        if is_profile(&dir) {
            profiles.push(dir);
        } else {
            profiles.extend(subdirs(&dir)?.into_iter().filter(|dir| is_profile(dir)));
        }
    }
    Ok(profiles)
}

/// The real directories (not symlinks) in `dir`, sorted; none when it does not exist.
fn subdirs(dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).with_context(|| format!("reading {}", dir.display())),
    };
    let mut dirs = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            dirs.push(entry.path());
        }
    }
    dirs.sort();
    Ok(dirs)
}

fn is_hash(dir: &Path) -> bool {
    dir.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.len() == 16 && name.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The newest file mtime under `dir` and the files' total size. Directory mtimes do not count,
/// except that a unit with no files at all is as old as its own directory.
fn measure(dir: &Path) -> anyhow::Result<(SystemTime, u64)> {
    let mut newest = None;
    let mut bytes = 0;
    let mut pending = vec![dir.to_path_buf()];
    while let Some(current) = pending.pop() {
        let entries =
            fs::read_dir(&current).with_context(|| format!("reading {}", current.display()))?;
        for entry in entries {
            let entry = entry?;
            // Does not follow symlinks.
            let metadata = entry.metadata()?;
            if metadata.is_dir() {
                pending.push(entry.path());
            } else {
                newest = newest.max(Some(metadata.modified()?));
                bytes += metadata.len();
            }
        }
    }
    let newest = match newest {
        Some(newest) => newest,
        None => fs::metadata(dir)?.modified()?,
    };
    Ok((newest, bytes))
}

fn human(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: Duration = Duration::from_secs(24 * 60 * 60);

    /// A 10-byte file last written `days` ago.
    fn file(root: &Path, path: &str, days: u32) -> anyhow::Result<()> {
        let path = root.join(path);
        fs::create_dir_all(path.parent().context("no parent")?)?;
        fs::write(&path, [0; 10])?;
        File::options()
            .write(true)
            .open(&path)?
            .set_modified(SystemTime::now() - DAY * days)?;
        Ok(())
    }

    fn sweep(target: &Path, dry_run: bool) -> anyhow::Result<Outcome> {
        sweep_target(target, SystemTime::now() - DAY * 2, dry_run)
    }

    fn tree() -> anyhow::Result<tempfile::TempDir> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        file(root, "debug/build/old/00000000000000aa/out/lib.rlib", 5)?;
        file(root, "debug/build/mixed/00000000000000bb/out/lib.rlib", 5)?;
        file(root, "debug/build/mixed/00000000000000cc/out/lib.rlib", 5)?;
        file(
            root,
            "debug/build/mixed/00000000000000cc/fingerprint/lib",
            0,
        )?;
        file(root, "debug/incremental/old-1abc/s-x/dep-graph.bin", 5)?;
        file(root, "debug/incremental/new-2def/s-x/dep-graph.bin", 0)?;
        file(root, "aarch64-apple-ios/release/incremental/ios-3/a", 5)?;
        // Not units: an uplifted binary, and the older layout's build dir.
        file(root, "debug/otd", 5)?;
        file(root, "debug/build/legacy-0000000000000000/out/gen.rs", 5)?;
        file(root, "debug/.cargo-lock", 5)?;
        Ok(dir)
    }

    const STALE: [&str; 4] = [
        "aarch64-apple-ios/release/incremental/ios-3",
        "debug/build/mixed/00000000000000bb",
        "debug/build/old/00000000000000aa",
        "debug/incremental/old-1abc",
    ];

    fn swept(outcome: Outcome, root: &Path) -> anyhow::Result<Vec<String>> {
        let Outcome::Swept(units) = outcome else {
            anyhow::bail!("the target dir was reported locked");
        };
        assert!(units.iter().all(|unit| unit.bytes == 10));
        let mut names = Vec::new();
        for unit in units {
            names.push(unit.path.strip_prefix(root)?.display().to_string());
        }
        names.sort();
        Ok(names)
    }

    #[test]
    fn deletes_only_units_whose_newest_file_is_old() -> anyhow::Result<()> {
        let dir = tree()?;
        let root = dir.path();
        assert_eq!(swept(sweep(root, false)?, root)?, STALE);
        for path in STALE {
            assert!(!root.join(path).exists(), "{path}");
        }
        assert!(!root.join("debug/build/old").exists());
        for path in [
            "debug/build/mixed/00000000000000cc/out/lib.rlib",
            "debug/incremental/new-2def",
            "debug/otd",
            "debug/build/legacy-0000000000000000/out/gen.rs",
            "aarch64-apple-ios/release/incremental",
        ] {
            assert!(root.join(path).exists(), "{path}");
        }
        Ok(())
    }

    #[test]
    fn a_dry_run_lists_and_keeps_everything() -> anyhow::Result<()> {
        let dir = tree()?;
        let root = dir.path();
        assert_eq!(swept(sweep(root, true)?, root)?, STALE);
        for path in STALE {
            assert!(root.join(path).exists(), "{path}");
        }
        Ok(())
    }

    #[test]
    fn leaves_a_locked_target_dir_alone() -> anyhow::Result<()> {
        let dir = tree()?;
        let root = dir.path();
        let lock = File::open(root.join("debug/.cargo-lock"))?;
        lock.lock()?;
        assert!(matches!(sweep(root, false)?, Outcome::Locked(_)));
        for path in STALE {
            assert!(root.join(path).exists(), "{path}");
        }
        Ok(())
    }

    #[test]
    fn reads_worktree_paths_from_porcelain() {
        let porcelain = "worktree /a b\nHEAD 1\nbranch refs/heads/main\n\nworktree /c\ndetached\n";
        assert_eq!(
            parse_worktrees(porcelain),
            vec![PathBuf::from("/a b"), PathBuf::from("/c")]
        );
    }

    #[test]
    fn formats_sizes() {
        assert_eq!(human(10), "10 B");
        assert_eq!(human(1536), "1.5 KiB");
        assert_eq!(human(3 << 30), "3.0 GiB");
    }
}
