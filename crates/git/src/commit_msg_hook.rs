//! Checking a commit message against the repository's own commit-msg hook (OT plan 01a2801b,
//! decision 4), whatever tool the hook is: `git hook run` honours `core.hooksPath`, so husky,
//! lefthook, pre-commit, gitlint, commitlint and a plain `.git/hooks/commit-msg` script all work.
//! A refusal here is a message problem by definition; hooks never run with `--no-verify`.

use std::path::Path;

use tokio_util::sync::CancellationToken;

use crate::git::{Git, GitError};

/// What the commit-msg hook said about a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HookCheck {
    /// There is no commit-msg hook, or it accepted the message.
    Accepted,
    /// The hook refused the message; the text is what it printed.
    Refused(String),
    /// This git cannot run a hook by name (older than 2.36): the caller has only the commit's own
    /// output to go by.
    Unavailable,
}

/// Run the commit-msg hook in `dir` on `message` without committing.
///
/// # Errors
/// [`GitError::Cancelled`] when `cancel` fired, [`GitError::Spawn`] when git could not run, and
/// [`GitError::Failed`] when the message file could not be written.
pub async fn check_commit_msg(
    git: &Git,
    dir: &Path,
    message: &str,
    cancel: &CancellationToken,
) -> Result<HookCheck, GitError> {
    let file = tempfile::NamedTempFile::new()
        .map_err(|e| GitError::Failed(format!("could not write the message to check: {e}")))?;
    std::fs::write(file.path(), message)
        .map_err(|e| GitError::Failed(format!("could not write the message to check: {e}")))?;
    let path = file.path().to_string_lossy().into_owned();
    let out = git
        .output(
            dir,
            &["hook", "run", "--ignore-missing", "commit-msg", "--", &path],
            cancel,
        )
        .await?;
    if out.success {
        return Ok(HookCheck::Accepted);
    }
    let lower = out.combined.to_ascii_lowercase();
    // Before git 2.36 there is no `git hook run`: git prints usage for an unknown subcommand, or
    // for the unknown `run` / `--ignore-missing`.
    if lower.contains("is not a git command")
        || lower.contains("unknown option")
        || lower.contains("unknown subcommand")
        || lower.contains("usage: git hook")
    {
        return Ok(HookCheck::Unavailable);
    }
    Ok(HookCheck::Refused(out.combined))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::testing::{repo, sh};
    use std::os::unix::fs::PermissionsExt;

    const HOOK: &str = "#!/bin/sh\nhead -n1 \"$1\" | grep -q '^[A-Z]' || { echo 'subject must be capitalised' >&2; exit 1; }\n";

    fn install(dir: &Path, hooks: &Path) {
        std::fs::create_dir_all(hooks).expect("hooks dir");
        let file = hooks.join("commit-msg");
        std::fs::write(&file, HOOK).expect("write hook");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let _ = dir;
    }

    async fn check(dir: &Path, message: &str) -> HookCheck {
        check_commit_msg(&Git::new("git"), dir, message, &CancellationToken::new())
            .await
            .expect("check")
    }

    #[tokio::test]
    async fn no_hook_accepts() {
        let dir = repo();
        assert_eq!(check(dir.path(), "anything").await, HookCheck::Accepted);
    }

    #[tokio::test]
    async fn a_plain_hook_script_judges_the_message() {
        let dir = repo();
        let p = dir.path();
        install(p, &p.join(".git/hooks"));
        assert_eq!(check(p, "Add x\n").await, HookCheck::Accepted);
        match check(p, "add x\n").await {
            HookCheck::Refused(out) => assert!(out.contains("capitalised"), "{out}"),
            // git older than 2.36
            HookCheck::Unavailable => {}
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn a_hooks_path_directory_is_honoured() {
        let dir = repo();
        let p = dir.path();
        install(p, &p.join("my-hooks"));
        sh(p, &["config", "core.hooksPath", "my-hooks"]);
        match check(p, "add x\n").await {
            HookCheck::Refused(out) => assert!(out.contains("capitalised"), "{out}"),
            HookCheck::Unavailable => {}
            other => panic!("{other:?}"),
        }
        assert_eq!(check(p, "Add x\n").await, HookCheck::Accepted);
    }
}
