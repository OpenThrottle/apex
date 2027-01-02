//! `cargo xtask test-bins`: nextest's `test-bins` setup script (`.config/nextest.toml`). Makes the
//! copies of `ot` and `otd` the tests that spawn them run, and names their folder for the tests
//! in nextest's `NEXTEST_ENV` file.
//!
//! nextest runs setup scripts after its own build. A run that builds the workspace's tests has
//! just built `target/debug/ot` and `target/debug/otd` (their packages' integration tests need
//! them), so those are copied and nothing compiles twice. Each is used only when it is newer than
//! every file that can change it: the files git sees (tracked, or untracked and not ignored) in the
//! directories of the workspace packages in its dependency closure, plus the shared build inputs
//! (`SHARED`: the lockfile, toolchain, cargo config, and the files packages read from outside
//! their directories). The closures of `ot` and `otd` differ, and judging a binary against the
//! whole worktree is wrong: `ot` does not depend on `ot-loop`, so cargo rightly leaves it alone
//! after an `ot-loop` edit, and any file written since then (a doc, `.gitignore`, a checkout)
//! would call it stale and rebuild both (161 s, OT plan 01a27d9d). Cargo's dep-info cannot answer
//! this instead: a test build leaves no `ot.d` beside the binary and a unit's own dep-info lists
//! only that crate's files. No `cargo build` can rebuild them the way the test build did either:
//! `cargo build -p ot -p otd`, and even `cargo build --workspace --bin ot --bin otd`, unify
//! features differently and re-link them (24 and 13 crates rebuilt, measured 2026-12-09). So when
//! a relevant file is newer, as in a run of one package after an edit, they are built into
//! `<target>/test-bins` as before. The closure comes from one `cargo metadata` per run (about
//! 0.5 s). The copying rules live in `tests/support/bins.rs`, shared with the tests.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, ensure};

use crate::codegen::target_dir;

#[path = "../../tests/support/bins.rs"]
mod bins;

pub(crate) fn run(root: &Path) -> anyhow::Result<()> {
    let target = target_dir(root)?;
    let dir = match bins::fresh_copies(&target, &binary_sources(root)?) {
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

/// What a build of the binaries reads outside the packages' own directories, relative to the
/// root. Found by looking for `build.rs`, `include_*!`, `include!` and `sqlx::migrate!` that leave
/// their package: migrations (`ot-store`), the design tokens (`ot-domain`), the loop's model
/// routing (`ot-loop`), and the committed `.openthrottle` configs (`ot-git`). `.sqlx/` is read by
/// `sqlx::query!` when built offline. Over-listing only costs a rebuild.
const SHARED: [&str; 11] = [
    "Cargo.lock",
    "Cargo.toml",
    "rust-toolchain.toml",
    ".cargo",
    "databases",
    ".sqlx",
    "crates/design-tokens/tokens.toml",
    "skills/ot-loop-apex/references/model-routing.json",
    ".openthrottle/browser.json",
    ".openthrottle/ot-loop.json",
    "clippy.toml",
];

/// For `ot` and `otd`, the files that can change the binary.
fn binary_sources(root: &Path) -> anyhow::Result<Vec<(&'static str, Vec<PathBuf>)>> {
    let metadata = crate::workspace::metadata(root)?;
    let files = worktree_files(root)?;
    ["ot", "otd"]
        .into_iter()
        .map(|bin| {
            let dirs = closure_dirs(&metadata, bin)?;
            Ok((bin, relevant(root, &files, &dirs)))
        })
        .collect()
}

/// The directories of the workspace packages `package` is built from, itself included: its normal
/// and build dependencies, transitively (dev-dependencies do not go into a binary).
fn closure_dirs(
    metadata: &cargo_metadata::Metadata,
    package: &str,
) -> anyhow::Result<Vec<PathBuf>> {
    use cargo_metadata::DependencyKind;
    let resolve = metadata
        .resolve
        .as_ref()
        .context("cargo metadata has no resolve")?;
    let start = metadata
        .workspace_packages()
        .into_iter()
        .find(|p| p.name.as_str() == package)
        .with_context(|| format!("no workspace package {package}"))?;
    let mut seen = std::collections::BTreeSet::new();
    let mut todo = vec![&start.id];
    let mut dirs = Vec::new();
    while let Some(id) = todo.pop() {
        if !seen.insert(id) {
            continue;
        }
        let Some(node) = resolve.nodes.iter().find(|n| &n.id == id) else {
            continue;
        };
        if metadata.workspace_members.contains(id)
            && let Some(dir) = metadata[id].manifest_path.parent()
        {
            dirs.push(dir.as_std_path().to_path_buf());
        }
        todo.extend(
            node.deps
                .iter()
                .filter(|dep| {
                    dep.dep_kinds
                        .iter()
                        .any(|info| info.kind != DependencyKind::Development)
                })
                .map(|dep| &dep.pkg),
        );
    }
    Ok(dirs)
}

/// The files of `files` inside one of `dirs`, or in `SHARED`.
fn relevant(root: &Path, files: &[PathBuf], dirs: &[PathBuf]) -> Vec<PathBuf> {
    files
        .iter()
        .filter(|file| {
            dirs.iter().any(|dir| file.starts_with(dir))
                || SHARED
                    .iter()
                    .any(|shared| file.starts_with(root.join(shared)))
        })
        .cloned()
        .collect()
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
    fn a_file_outside_a_binarys_closure_does_not_make_it_stale() -> anyhow::Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let metadata = crate::workspace::metadata(&root)?;
        let root = ot_platform::files::canonicalize(&root)?;
        let ot = super::closure_dirs(&metadata, "ot")?;
        let otd = super::closure_dirs(&metadata, "otd")?;
        let dir = |name: &str| root.join("crates").join(name);
        assert!(ot.contains(&dir("client")), "ot uses ot-client");
        assert!(!ot.contains(&dir("loop")), "ot does not use ot-loop");
        assert!(otd.contains(&dir("loop")), "otd uses ot-loop");

        let files = [
            root.join(".gitignore"),
            root.join("docs/context.md"),
            root.join("crates/loop/src/lib.rs"),
            root.join("crates/client/src/lib.rs"),
            root.join("Cargo.lock"),
            root.join("databases/openthrottle/migrations/x.sql"),
        ];
        let for_ot = super::relevant(&root, &files, &ot);
        assert!(!for_ot.contains(&files[0]) && !for_ot.contains(&files[1]));
        assert!(!for_ot.contains(&files[2]), "an ot-loop file is not ot's");
        assert!(for_ot.contains(&files[3]) && for_ot.contains(&files[4]));
        assert!(for_ot.contains(&files[5]), "migrations are shared");
        assert!(super::relevant(&root, &files, &otd).contains(&files[2]));

        // Through `stale`: the outside file is newer than the binary, the inside one is not.
        let tmp = tempfile::tempdir()?;
        let bin = tmp.path().join("ot");
        std::fs::write(&bin, "")?;
        at(&bin, 200)?;
        let outside = tmp.path().join(".gitignore");
        let inside = tmp.path().join("lib.rs");
        for file in [&outside, &inside] {
            std::fs::write(file, "")?;
        }
        at(&outside, 300)?;
        at(&inside, 100)?;
        let judged = [tmp.path().join("lib.rs")];
        assert_eq!(super::bins::stale(&bin, &judged), None);
        at(&inside, 300)?;
        assert!(super::bins::stale(&bin, &judged).is_some());
        Ok(())
    }

    #[test]
    fn the_worktree_files_include_untracked_ones_but_not_ignored_ones() -> anyhow::Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let files = super::worktree_files(&root)?;
        assert!(files.iter().any(|f| f.ends_with("Cargo.lock")));
        assert!(files.iter().any(|f| f.ends_with("xtask/src/test_bins.rs")));
        assert!(
            !files
                .iter()
                .any(|f| f.starts_with(root.join("target.noindex")))
        );
        Ok(())
    }
}
