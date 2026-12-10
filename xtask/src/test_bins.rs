//! `cargo xtask test-bins`: nextest's `test-bins` setup script (`.config/nextest.toml`). Makes the
//! copies of `ot` and `otd` the tests that spawn them run, and names their folder for the tests
//! in nextest's `NEXTEST_ENV` file.
//!
//! nextest runs setup scripts after its own build. A run that builds the workspace's tests has
//! just built `target/debug/ot` and `target/debug/otd` (their packages' integration tests need
//! them), so those are copied and nothing compiles twice. They are used only when both are newer
//! than every file git sees in the worktree, tracked or not (ignored files such as `target/`
//! aside): cargo's dep-info cannot tell, since a test build leaves no `ot.d` beside the binary and
//! a unit's own dep-info lists only that crate's files. No `cargo build` can rebuild them the way
//! the test build did either: `cargo build -p ot -p otd`, and even `cargo build --workspace --bin
//! ot --bin otd`, unify features differently and re-link them (24 and 13 crates rebuilt, measured
//! 2026-12-09). So when anything is newer, as in a run of one package after an edit, they are
//! built into `<target>/test-bins` as before. The copying rules live in `tests/support/bins.rs`,
//! shared with the tests.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, ensure};

use crate::codegen::target_dir;

#[path = "../../tests/support/bins.rs"]
mod bins;

pub(crate) fn run(root: &Path) -> anyhow::Result<()> {
    let target = target_dir(root)?;
    let dir = match bins::fresh_copies(&target, &worktree_files(root)?) {
        Ok(Ok(dir)) => {
            println!("test-bins: using the ot and otd this run built");
            dir
        }
        Ok(Err(why)) => {
            println!("test-bins: not using target/debug's ot and otd ({why}); building them");
            bins::build_copies(&target, root)?
        }
        Err(err) => {
            println!("test-bins: could not copy this run's ot and otd ({err:#}); building them");
            bins::build_copies(&target, root)?
        }
    };
    if let Some(file) = std::env::var_os("NEXTEST_ENV") {
        use std::io::Write as _;
        let mut env = std::fs::OpenOptions::new().append(true).open(file)?;
        writeln!(env, "{}={}", bins::ENV, dir.display())?;
    }
    println!("test-bins: {}", dir.display());
    Ok(())
}

/// Every file git sees in the worktree at `root`: tracked, and untracked but not ignored.
fn worktree_files(root: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let out = Command::new("git")
        .current_dir(root)
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .output()
        .context("running git ls-files")?;
    ensure!(
        out.status.success(),
        "git ls-files failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(out
        .stdout
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .map(|name| root.join(String::from_utf8_lossy(name).as_ref()))
        .collect())
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, UNIX_EPOCH};

    use super::bins::stale;

    fn at(path: &Path, secs: u64) -> anyhow::Result<()> {
        std::fs::File::options()
            .write(true)
            .open(path)?
            .set_modified(UNIX_EPOCH + Duration::from_secs(secs))?;
        Ok(())
    }

    #[test]
    fn a_binary_older_than_any_worktree_file_is_not_used() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("main.rs");
        let lockfile = dir.path().join("Cargo.lock");
        let bin = dir.path().join("otd");
        for file in [&source, &lockfile, &bin] {
            std::fs::write(file, "")?;
        }
        let sources = [source.clone(), lockfile.clone(), dir.path().join("gone.rs")];
        at(&source, 100)?;
        at(&lockfile, 100)?;
        at(&bin, 200)?;
        assert_eq!(
            stale(&bin, &sources),
            None,
            "a file that is gone is skipped"
        );
        at(&source, 300)?;
        assert!(
            stale(&bin, &sources).is_some_and(|why| why.contains("main.rs is newer")),
            "a newer source"
        );
        at(&source, 100)?;
        at(&lockfile, 300)?;
        assert!(stale(&bin, &sources).is_some(), "a newer lockfile");
        assert!(
            stale(&dir.path().join("ot"), &[]).is_some_and(|why| why.starts_with("no ")),
            "no binary"
        );
        Ok(())
    }

    #[test]
    fn the_worktree_files_include_untracked_ones_but_not_ignored_ones() -> anyhow::Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let files = super::worktree_files(&root)?;
        assert!(files.iter().any(|f| f.ends_with("Cargo.lock")));
        assert!(files.iter().any(|f| f.ends_with("xtask/src/test_bins.rs")));
        assert!(!files.iter().any(|f| f.starts_with(root.join("target"))));
        Ok(())
    }
}
