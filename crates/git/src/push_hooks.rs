//! The hooks a `git push` would run on this machine (OT plan 01a29438, P4), so the user can be
//! asked before code they have not looked at runs.

use std::path::{Path, PathBuf};

use tokio_util::sync::CancellationToken;

use crate::git::{Git, GitError};

/// The client-side hooks a push runs: `pre-push`, and `reference-transaction` when the
/// remote-tracking branch is updated afterwards.
const PUSH_HOOKS: [&str; 2] = ["pre-push", "reference-transaction"];

/// The hooks a `git push` run in `dir` would run, by name; empty when there are none.
///
/// Hook files are read from `git rev-parse --git-path hooks`, which honours `core.hooksPath` and
/// linked worktrees; a file that is not executable does not count (nor does a `.sample`, whose name
/// is never a hook's). Hooks declared in git's config (`hook.<name>.event`, git 2.54) are listed
/// too. A hook tool's stub (husky's) counts even when it has no script of the user's to run.
///
/// # Errors
/// When git cannot say where the hooks are: `dir` is not in a working tree, or git cannot run.
pub async fn push_hooks(
    git: &Git,
    dir: &Path,
    cancel: &CancellationToken,
) -> Result<Vec<String>, GitError> {
    // A relative `core.hooksPath` is relative to the top of the working tree, where hooks run.
    let top = git
        .run(dir, &["rev-parse", "--show-toplevel"], cancel)
        .await?;
    let top = PathBuf::from(top.trim_end_matches(['\n', '\r']));
    let hooks = git
        .run(
            &top,
            &["rev-parse", "--path-format=absolute", "--git-path", "hooks"],
            cancel,
        )
        .await?;
    let hooks = PathBuf::from(hooks.trim_end_matches(['\n', '\r']));
    let mut found: Vec<String> = PUSH_HOOKS
        .into_iter()
        .filter(|name| runnable(&hooks.join(name)))
        .map(str::to_owned)
        .collect();
    // Exit 1 is "no such key".
    let configured = git
        .output(
            &top,
            &["config", "--get-regexp", r"^hook\..*\.event$"],
            cancel,
        )
        .await?;
    if configured.success {
        for line in configured.stdout.lines() {
            let Some((key, event)) = line.split_once(' ') else {
                continue;
            };
            if PUSH_HOOKS.contains(&event.trim()) {
                let name = key.trim_start_matches("hook.").trim_end_matches(".event");
                found.push(format!("{} ({name})", event.trim()));
            }
        }
    }
    Ok(found)
}

#[cfg(unix)]
fn runnable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn runnable(path: &Path) -> bool {
    path.is_file()
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::testing::{repo, sh};

    fn hook(folder: &Path, name: &str, mode: u32) {
        std::fs::create_dir_all(folder).expect("hooks dir");
        let file = folder.join(name);
        std::fs::write(&file, "#!/bin/sh\nexit 0\n").expect("write hook");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).expect("chmod");
    }

    async fn found(dir: &Path) -> Vec<String> {
        push_hooks(&Git::new("git"), dir, &CancellationToken::new())
            .await
            .expect("hooks")
    }

    #[tokio::test]
    async fn only_executable_push_hooks_count() {
        let dir = repo();
        let hooks = dir.path().join(".git/hooks");
        assert!(found(dir.path()).await.is_empty());
        hook(&hooks, "pre-push", 0o644);
        hook(&hooks, "pre-push.sample", 0o755);
        hook(&hooks, "commit-msg", 0o755);
        assert!(found(dir.path()).await.is_empty());
        hook(&hooks, "pre-push", 0o755);
        assert_eq!(found(dir.path()).await, ["pre-push"]);
    }

    #[tokio::test]
    async fn a_relative_hooks_path_is_found_from_a_subfolder() {
        let dir = repo();
        let p = dir.path();
        hook(&p.join("my-hooks"), "pre-push", 0o755);
        sh(p, &["config", "core.hooksPath", "my-hooks"]);
        std::fs::create_dir_all(p.join("src")).expect("mkdir");
        assert_eq!(found(&p.join("src")).await, ["pre-push"]);
    }

    #[tokio::test]
    async fn a_linked_worktree_finds_the_repository_hooks() {
        let dir = repo();
        let p = dir.path();
        hook(&p.join(".git/hooks"), "pre-push", 0o755);
        let outside = tempfile::tempdir().expect("tempdir");
        let linked = outside.path().join("linked");
        sh(
            p,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "side",
                &linked.to_string_lossy(),
            ],
        );
        assert_eq!(found(&linked).await, ["pre-push"]);
    }

    #[tokio::test]
    async fn a_hook_declared_in_config_is_listed() {
        let dir = repo();
        let p = dir.path();
        sh(p, &["config", "hook.scan.command", "true"]);
        sh(p, &["config", "hook.scan.event", "pre-push"]);
        assert_eq!(found(p).await, ["pre-push (scan)"]);
    }
}
