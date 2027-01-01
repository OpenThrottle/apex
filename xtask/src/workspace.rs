//! Shared helpers: the workspace root, `cargo metadata`, and running commands.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, bail};
use cargo_metadata::{Metadata, MetadataCommand};

/// The workspace root: the directory of the root `Cargo.toml`, one level above this crate.
///
/// The folder `cargo run` (or nextest) names now comes before the one compiled in: a loop moves a
/// worktree to reuse it, and cargo does not rebuild xtask for that. The name is checked, since an
/// xtask started some other way can inherit another crate's variable.
pub(crate) fn root() -> anyhow::Result<PathBuf> {
    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.ends_with("xtask") && dir.join("Cargo.toml").is_file())
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    manifest_dir
        .parent()
        .map(Path::to_path_buf)
        .context("xtask has no parent directory")
}

/// `cargo metadata` with the resolved dependency graph.
pub(crate) fn metadata(root: &Path) -> anyhow::Result<Metadata> {
    MetadataCommand::new()
        .manifest_path(root.join("Cargo.toml"))
        .exec()
        .context("cargo metadata failed")
}

/// `cargo metadata --no-deps`: workspace packages only, without resolving.
pub(crate) fn metadata_no_deps(root: &Path) -> anyhow::Result<Metadata> {
    MetadataCommand::new()
        .manifest_path(root.join("Cargo.toml"))
        .no_deps()
        .exec()
        .context("cargo metadata --no-deps failed")
}

/// Whether something accepts connections on `socket`. Never off Unix, where `otd` has no socket yet.
pub(crate) fn socket_answers(socket: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::net::UnixStream::connect(socket).is_ok()
    }
    #[cfg(not(unix))]
    {
        let _ = socket;
        false
    }
}

/// Run a command to completion, failing with its rendering when it exits non-zero.
pub(crate) fn run(command: &mut Command) -> anyhow::Result<()> {
    let status = command
        .status()
        .with_context(|| format!("could not start {command:?}"))?;
    if !status.success() {
        bail!("{command:?} exited with {status}");
    }
    Ok(())
}

/// Run a command and return its stdout as UTF-8.
pub(crate) fn output(command: &mut Command) -> anyhow::Result<String> {
    let out = command
        .output()
        .with_context(|| format!("could not start {command:?}"))?;
    if !out.status.success() {
        bail!(
            "{command:?} exited with {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    String::from_utf8(out.stdout).context("command output was not UTF-8")
}

/// [`output`], with the command's stderr (cargo's progress and errors) shown as it comes.
pub(crate) fn output_with_progress(command: &mut Command) -> anyhow::Result<String> {
    output(command.stderr(Stdio::inherit()))
}

/// Run a command with its stderr shown as it comes and returned too; `true` when it succeeded.
pub(crate) fn run_keeping_stderr(command: &mut Command) -> anyhow::Result<(bool, String)> {
    let mut child = command
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("could not start {command:?}"))?;
    let mut kept = Vec::new();
    if let Some(mut stderr) = child.stderr.take() {
        let mut chunk = [0; 8192];
        loop {
            let read = match stderr.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => &chunk[..read],
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e).with_context(|| format!("could not read {command:?}")),
            };
            // Showing it is best effort: a closed stderr must not stop the command.
            let _ = std::io::stderr().write_all(read);
            kept.extend_from_slice(read);
        }
    }
    let status = child
        .wait()
        .with_context(|| format!("could not wait for {command:?}"))?;
    Ok((
        status.success(),
        String::from_utf8_lossy(&kept).into_owned(),
    ))
}

/// Variables `cargo run` sets to describe xtask itself, which no inner cargo should see, whether
/// xtask starts it ([`cargo`]) or a tool xtask starts does (`dx`): [`strip_xtask_identity`].
///
/// `CARGO_MANIFEST_DIR` is the one that bites: `ring`'s build script tracks it, so an inner
/// cargo that inherits xtask's value rebuilds `ring` and everything above it whenever the last
/// build of the same `target/` ran without it (a plain `cargo` command), and that plain command
/// rebuilds them all again afterwards. The rest are stripped so a build script that starts
/// tracking one cannot bring the problem back. `CARGO` and the `RUSTUP_*` variables stay, so
/// the inner cargo uses the same toolchain.
const XTASK_IDENTITY_VARS: [&str; 16] = [
    "CARGO_MANIFEST_DIR",
    "CARGO_MANIFEST_PATH",
    "CARGO_PKG_AUTHORS",
    "CARGO_PKG_DESCRIPTION",
    "CARGO_PKG_HOMEPAGE",
    "CARGO_PKG_LICENSE",
    "CARGO_PKG_LICENSE_FILE",
    "CARGO_PKG_NAME",
    "CARGO_PKG_README",
    "CARGO_PKG_REPOSITORY",
    "CARGO_PKG_RUST_VERSION",
    "CARGO_PKG_VERSION",
    "CARGO_PKG_VERSION_MAJOR",
    "CARGO_PKG_VERSION_MINOR",
    "CARGO_PKG_VERSION_PATCH",
    "CARGO_PKG_VERSION_PRE",
];

/// Start `command` without the variables in [`XTASK_IDENTITY_VARS`]. For [`cargo`], and for any
/// other tool that runs cargo itself (`dx`): two builds of one target dir must agree on them.
pub(crate) fn strip_xtask_identity(command: &mut Command) -> &mut Command {
    for name in XTASK_IDENTITY_VARS {
        command.env_remove(name);
    }
    command
}

/// `cargo`, as the one running this xtask (respects `CARGO` from the toolchain), without the
/// variables in [`XTASK_IDENTITY_VARS`]. Every cargo xtask starts itself goes through here; one
/// started by another tool gets the same from [`strip_xtask_identity`].
pub(crate) fn cargo() -> Command {
    let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    strip_xtask_identity(&mut command);
    command
}

/// Arguments for a `cargo build --workspace --bin …` that make it share the test build's units.
///
/// Cargo resolves features once per command, and turns on what dev-dependencies ask for (here
/// `tokio/test-util`, `nix/fs`) only when a test, bench or example is selected. Without one a plain
/// dev build differs from the test build in tokio, so nearly every workspace crate is compiled a
/// second time after each edit, and kept twice in `target.noindex/`. The example does nothing
/// (`crates/ffi/examples/shared_units.rs`). For dev builds only: a shipped binary must not carry
/// tokio's test clock.
pub(crate) const SHARED_UNITS: [&str; 2] = ["--example", "shared_units"];

/// Body shared by the hooks that sync skill links: quiet, never fails the git command.
const SYNC_BODY: &str = r#"root=$(git rev-parse --show-toplevel) || exit 0
cd "$root" || exit 0
[ -f skills/ot-skill-sync/scripts/sync.sh ] || exit 0
if ! bash skills/ot-skill-sync/scripts/sync.sh >/dev/null 2>&1; then
  echo "skill sync failed: run bash skills/ot-skill-sync/scripts/sync.sh" >&2
fi
exit 0
"#;

/// The hooks written by `install-hooks` besides the committed `commit-msg` and `pre-push`.
fn sync_hooks() -> [(&'static str, String); 2] {
    let head = "#!/bin/sh\n# Installed by `cargo xtask install-hooks`. Fixes stale skill links";
    [
        (
            "post-merge",
            format!("{head} after a pull or merge.\n{SYNC_BODY}"),
        ),
        (
            "post-checkout",
            format!(
                "{head} after a branch checkout (third argument 1), not a file checkout.\n\
                 [ \"${{3:-0}}\" = 1 ] || exit 0\n{SYNC_BODY}"
            ),
        ),
    ]
}

pub(crate) fn install_hooks(root: &Path) -> anyhow::Result<()> {
    run(Command::new("git")
        .current_dir(root)
        .args(["config", "core.hooksPath", ".githooks"]))?;
    write_sync_hooks(&root.join(".githooks"))?;
    println!("git hooks now run from .githooks/");
    Ok(())
}

fn write_sync_hooks(dir: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir)?;
    for (name, body) in sync_hooks() {
        let path = dir.join(name);
        std::fs::write(&path, body).with_context(|| format!("could not write {path:?}"))?;
        ot_platform::files::set_mode(&path, 0o755)?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    /// The commit-msg hook's lint reads the manifests itself, to stay free of dependencies.
    #[test]
    fn the_commit_lint_knows_every_crate_cargo_does() -> anyhow::Result<()> {
        let root = crate::workspace::root()?;
        let scopes = xtask_commit_lint::scopes(&root).map_err(anyhow::Error::from_boxed)?;
        let mut expected = std::collections::BTreeSet::new();
        for package in crate::workspace::metadata_no_deps(&root)?.workspace_packages() {
            expected.insert(package.name.to_string());
            let dir = package
                .manifest_path
                .parent()
                .and_then(|dir| dir.file_name());
            expected.extend(dir.map(str::to_owned));
        }
        let extra = xtask_commit_lint::EXTRA_SCOPES;
        let found = scopes
            .iter()
            .filter(|scope| !extra.contains(&scope.as_str()));
        let wanted = expected
            .iter()
            .filter(|name| !extra.contains(&name.as_str()));
        assert_eq!(found.collect::<Vec<_>>(), wanted.collect::<Vec<_>>());
        Ok(())
    }

    use super::*;

    /// A temp repo whose sync script removes dangling links (or fails when `fail` is set).
    #[cfg(unix)]
    fn repo(fail: bool) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        run(Command::new("git").current_dir(p).args(["init", "-q"])).unwrap();
        let scripts = p.join("skills/ot-skill-sync/scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        let body = if fail {
            "exit 1\n"
        } else {
            "for l in .agents/skills/*; do [ -e \"$l\" ] || rm -f \"$l\"; done\n"
        };
        std::fs::write(scripts.join("sync.sh"), body).unwrap();
        std::fs::create_dir_all(p.join(".agents/skills")).unwrap();
        std::os::unix::fs::symlink("nowhere", p.join(".agents/skills/dangling")).unwrap();
        write_sync_hooks(&p.join(".githooks")).unwrap();
        dir
    }

    #[cfg(unix)]
    fn run_hook(dir: &Path, name: &str, args: &[&str]) -> std::process::Output {
        Command::new("sh")
            .current_dir(dir)
            .arg(dir.join(".githooks").join(name))
            .args(args)
            .output()
            .unwrap()
    }

    #[cfg(unix)]
    fn dangling(dir: &Path) -> bool {
        dir.join(".agents/skills/dangling")
            .symlink_metadata()
            .is_ok()
    }

    /// Assert `command` starts without xtask's identity and with the toolchain's variables.
    pub(crate) fn assert_strips_xtask_identity(command: &Command) {
        let removed: Vec<_> = command
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        for name in XTASK_IDENTITY_VARS {
            assert!(removed.iter().any(|r| r == name), "{name} is not removed");
        }
        for kept in ["CARGO", "CARGO_HOME", "RUSTUP_TOOLCHAIN", "RUSTUP_HOME"] {
            assert!(
                !removed.iter().any(|r| r == kept),
                "{kept} must reach the inner cargo"
            );
        }
    }

    #[test]
    fn cargo_strips_xtask_identity_but_keeps_the_toolchain() {
        assert_strips_xtask_identity(&cargo());
    }

    #[test]
    fn a_moved_worktree_builds_again_what_has_its_path_compiled_in() {
        use std::time::{Duration, SystemTime};
        let script = root().unwrap().join(".openthrottle/scripts/seed-target.sh");
        let dir = tempfile::tempdir().unwrap();
        let old = SystemTime::now() - Duration::from_secs(3600);
        let tree = dir.path().join("old");
        std::fs::create_dir_all(tree.join("target.noindex")).unwrap();
        run(Command::new("git").current_dir(&tree).args(["init", "-q"])).unwrap();
        std::fs::write(tree.join("path.rs"), "env!(\"CARGO_MANIFEST_DIR\")").unwrap();
        std::fs::write(tree.join("other.rs"), "").unwrap();
        run(Command::new("git").current_dir(&tree).args(["add", "."])).unwrap();
        // Which of the two sources a run of the setup script in `tree` touched.
        let touched = |tree: &Path| {
            let files = ["path.rs", "other.rs"].map(|name| tree.join(name));
            for file in &files {
                let file = std::fs::File::options().write(true).open(file).unwrap();
                file.set_modified(old).unwrap();
            }
            run(Command::new(ot_platform::shell::sh_here())
                .current_dir(tree)
                .arg(&script)
                .env("OT_WORKTREE_PATH", tree)
                .env("OT_SEED_TARGET", "0"))
            .unwrap();
            files.map(|file| file.metadata().unwrap().modified().unwrap() > old)
        };
        assert_eq!(touched(&tree), [true, false], "built nobody knows where");
        assert_eq!(touched(&tree), [false, false], "still in its folder");
        let moved = dir.path().join("new");
        std::fs::rename(&tree, &moved).unwrap();
        assert_eq!(touched(&moved), [true, false], "moved");
    }

    #[test]
    fn install_writes_both_hooks_executable() {
        let dir = tempfile::tempdir().unwrap();
        write_sync_hooks(dir.path()).unwrap();
        for name in ["post-merge", "post-checkout"] {
            assert!(
                ot_platform::files::is_executable(&dir.path().join(name)),
                "{name} is executable"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn post_merge_removes_a_dangling_link() {
        let dir = repo(false);
        assert!(run_hook(dir.path(), "post-merge", &["0"]).status.success());
        assert!(!dangling(dir.path()));
    }

    #[cfg(unix)]
    #[test]
    fn post_checkout_syncs_on_a_branch_checkout_only() {
        let dir = repo(false);
        assert!(
            run_hook(dir.path(), "post-checkout", &["a", "b", "0"])
                .status
                .success()
        );
        assert!(dangling(dir.path()), "a file checkout does not sync");
        assert!(
            run_hook(dir.path(), "post-checkout", &["a", "b", "1"])
                .status
                .success()
        );
        assert!(!dangling(dir.path()));
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_sync_does_not_fail_the_hook() {
        let dir = repo(true);
        let out = run_hook(dir.path(), "post-merge", &["0"]);
        assert!(out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("skill sync failed"));
    }
}
