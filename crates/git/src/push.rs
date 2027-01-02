//! `git push -u`: publishing a branch to a remote and setting it as the branch's upstream.

use std::path::Path;
use std::process::Stdio;

use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::GitSpan;
use crate::clone::batch_mode_ssh;
use crate::{Git, GitError};

/// Why a push did not finish.
#[derive(Debug, thiserror::Error)]
pub enum PushError {
    /// Git ran and refused; `stderr` is everything it printed. See [`crate::is_ssh_access_failure`]
    /// for the failures worth a retry over HTTPS.
    #[error("git push failed: {}", .stderr.trim())]
    Failed { stderr: String },
    /// Git could not be started, or its output could not be read.
    #[error(transparent)]
    Git(#[from] GitError),
    /// The cancel token fired; git was killed.
    #[error("cancelled")]
    Cancelled,
}

/// Run `git push <args>` with prompts off and an SSH that would ask a question failing instead
/// (unless `GIT_SSH_COMMAND` or `GIT_SSH` is set). `config` is `key=value` pairs passed as `-c`.
async fn run_push(
    git: &Git,
    dir: &Path,
    config: &[String],
    args: &[&str],
    cancel: &CancellationToken,
) -> Result<std::process::Output, GitError> {
    let mut command = Command::new(git.program());
    command.arg("-C").arg(dir);
    for pair in config {
        command.arg("-c").arg(pair);
    }
    command
        .arg("push")
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    batch_mode_ssh(&mut command);
    let span = GitSpan::new(&["push"]);
    let output = tokio::select! {
        output = command.output() => output,
        () = cancel.cancelled() => return Err(GitError::Cancelled),
    };
    span.output(&output);
    output.map_err(|source| GitError::Spawn {
        program: git.program().to_string_lossy().into_owned(),
        source,
    })
}

/// Run `git -C dir [-c k=v ...] push -u <remote> <branch>`. Unlike [`push_upstream_detecting_rejection`]
/// it reports every refusal as [`PushError::Failed`] with git's stderr, without telling a
/// non-fast-forward apart. `config` is `key=value` pairs passed
/// as `-c`, so a credential helper applies to this one push. Prompts are off, and an SSH that
/// would ask a question fails instead (unless `GIT_SSH_COMMAND` or `GIT_SSH` is set).
///
/// # Errors
/// [`PushError::Failed`] with git's stderr, [`PushError::Cancelled`] when `cancel` fired, and
/// [`PushError::Git`] when git could not run.
pub async fn push_upstream(
    git: &Git,
    dir: &Path,
    remote: &str,
    branch: &str,
    config: &[String],
    cancel: &CancellationToken,
) -> Result<(), PushError> {
    let output = match run_push(git, dir, config, &["-u", "--", remote, branch], cancel).await {
        Ok(output) => output,
        Err(GitError::Cancelled) => return Err(PushError::Cancelled),
        Err(err) => return Err(err.into()),
    };
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    Err(PushError::Failed {
        stderr: if stderr.trim().is_empty() {
            "git push failed".to_owned()
        } else {
            stderr
        },
    })
}

/// What a successful [`push_upstream_detecting_rejection`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushOutcome {
    /// The remote pushed to.
    pub remote: String,
    /// The branch pushed.
    pub branch: String,
    /// The remote already had every commit: nothing was sent.
    pub up_to_date: bool,
}

/// Whether git's push output says the remote refused a non-fast-forward update.
fn is_rejection(text: &str) -> bool {
    text.contains("[rejected]")
        || text.contains("non-fast-forward")
        || text.contains("fetch first")
        || (text.contains("[remote rejected]") && text.contains("fast-forward"))
}

/// Run `git push --set-upstream <remote> <branch>` in `dir`: publish `branch` and make it the
/// branch's upstream. Never forces. Prompts are off, as for [`push_upstream`].
///
/// # Errors
/// [`GitError::PushRejected`] when the push would not be a fast-forward, [`GitError::Failed`]
/// with git's output for any other refusal, [`GitError::Cancelled`] when `cancel` fired, and
/// [`GitError::Spawn`] when git could not run.
pub async fn push_upstream_detecting_rejection(
    git: &Git,
    dir: &Path,
    remote: &str,
    branch: &str,
    config: &[String],
    cancel: &CancellationToken,
) -> Result<PushOutcome, GitError> {
    let output = run_push(
        git,
        dir,
        config,
        &["--set-upstream", "--", remote, branch],
        cancel,
    )
    .await?;
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if output.status.success() {
        return Ok(PushOutcome {
            remote: remote.to_owned(),
            branch: branch.to_owned(),
            up_to_date: stderr.contains("Everything up-to-date"),
        });
    }
    if is_rejection(&stderr) {
        return Err(GitError::PushRejected(stderr));
    }
    Err(GitError::Failed(format!(
        "git push failed: {}",
        if stderr.trim().is_empty() {
            "no output"
        } else {
            stderr.trim()
        }
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{bare, repo, sh, write};

    async fn push(dir: &Path) -> Result<PushOutcome, GitError> {
        push_upstream_detecting_rejection(
            &Git::new("git"),
            dir,
            "origin",
            "main",
            &[],
            &CancellationToken::new(),
        )
        .await
    }

    #[tokio::test]
    async fn pushing_to_a_bare_remote_sets_the_upstream() {
        let remote = bare();
        let dir = repo();
        let p = dir.path();
        sh(
            p,
            &["remote", "add", "origin", &remote.path().to_string_lossy()],
        );
        let out = push(p).await.expect("push");
        assert!(!out.up_to_date);
        let upstream = std::process::Command::new("git")
            .arg("-C")
            .arg(p)
            .args(["rev-parse", "--abbrev-ref", "main@{upstream}"])
            .output()
            .expect("git");
        assert_eq!(
            String::from_utf8_lossy(&upstream.stdout).trim(),
            "origin/main"
        );
        assert!(push(p).await.expect("again").up_to_date);
    }

    #[tokio::test]
    async fn a_non_fast_forward_is_the_typed_rejection() {
        let remote = bare();
        let url = remote.path().to_string_lossy().into_owned();
        let dir = repo();
        let p = dir.path();
        sh(p, &["remote", "add", "origin", &url]);
        push(p).await.expect("first push");

        let other = tempfile::tempdir().expect("tempdir");
        sh(other.path(), &["clone", "-q", &url, "."]);
        sh(other.path(), &["config", "user.name", "t"]);
        sh(other.path(), &["config", "user.email", "t@example.com"]);
        write(other.path(), "r", "r\n");
        sh(other.path(), &["add", "--", "r"]);
        sh(other.path(), &["commit", "-q", "-m", "r"]);
        sh(other.path(), &["push", "-q"]);

        write(p, "b", "b\n");
        sh(p, &["add", "--", "b"]);
        sh(p, &["commit", "-q", "-m", "b"]);
        assert!(matches!(push(p).await, Err(GitError::PushRejected(_))));
    }

    #[tokio::test]
    async fn a_missing_remote_is_a_plain_failure() {
        let dir = repo();
        assert!(matches!(push(dir.path()).await, Err(GitError::Failed(_))));
    }
}
