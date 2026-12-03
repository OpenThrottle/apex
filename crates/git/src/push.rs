//! `git push -u`: publishing a branch to a remote and setting it as the branch's upstream.

use std::path::Path;
use std::process::Stdio;

use tokio::process::Command;
use tokio_util::sync::CancellationToken;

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

/// Run `git -C dir [-c k=v ...] push -u <remote> <branch>`. `config` is `key=value` pairs passed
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
    let mut command = Command::new(git.program());
    command.arg("-C").arg(dir);
    for pair in config {
        command.arg("-c").arg(pair);
    }
    command
        .args(["push", "-u", "--", remote, branch])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    batch_mode_ssh(&mut command);
    let output = tokio::select! {
        output = command.output() => output.map_err(|source| GitError::Spawn {
            program: git.program().to_string_lossy().into_owned(),
            source,
        })?,
        () = cancel.cancelled() => return Err(PushError::Cancelled),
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
