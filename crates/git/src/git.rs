//! Running git: always a typed argv (`git -C <dir> <args>`), never a shell, and killed when the
//! job's lease is lost.

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::process::Stdio;

use tokio::process::Command;
use tokio_util::sync::CancellationToken;

/// Why a git command did not give an answer.
#[derive(Debug, thiserror::Error)]
pub enum GitError {
    /// Git ran and refused; the text names the subcommand and carries its stderr.
    #[error("{0}")]
    Failed(String),
    /// Git could not be started at all.
    #[error("could not run {program}: {source}")]
    Spawn {
        program: String,
        #[source]
        source: std::io::Error,
    },
    /// The job's lease was lost while it ran; it was killed.
    #[error("cancelled")]
    Cancelled,
    /// A commit was asked for with an empty or whitespace-only message.
    #[error("the commit message is empty")]
    EmptyCommitMessage,
    /// A commit was asked for and nothing is staged (or, for "all", nothing changed).
    #[error("nothing to commit")]
    NothingToCommit,
    /// The remote refused a push because it would not be a fast-forward (the remote has commits
    /// this branch lacks); `0` is what git printed. Pushes are never forced.
    #[error("push rejected: {}", .0.trim())]
    PushRejected(String),
    /// A snapshot cannot be restored because the working tree is on another branch than the one
    /// it was taken on (OT plan a2a61f62, decision 17). `None` is a detached `HEAD`. Restoring
    /// never switches branches.
    #[error("the snapshot was taken on {}, but the working tree is on {}", branch_text(.snapshot), branch_text(.current))]
    BranchChanged {
        snapshot: Option<String>,
        current: Option<String>,
    },
}

fn branch_text(branch: &Option<String>) -> String {
    branch
        .as_deref()
        .map_or_else(|| "a detached HEAD".to_owned(), |b| format!("branch {b}"))
}

/// What a git command printed, and whether it succeeded. For commands whose failure is an answer
/// (a commit a hook refused).
#[derive(Debug)]
pub struct GitOutput {
    pub success: bool,
    pub stdout: String,
    /// stdout and stderr together, as a person would have seen them.
    pub combined: String,
}

/// The git program to run.
#[derive(Clone, Debug)]
pub struct Git {
    program: OsString,
}

impl Git {
    pub fn new(program: impl Into<OsString>) -> Self {
        Self {
            program: program.into(),
        }
    }

    /// The git program this runs.
    #[must_use]
    pub fn program(&self) -> &std::ffi::OsStr {
        &self.program
    }

    /// Run `git -C dir <args>` and return its stdout; a non-zero exit is [`GitError::Failed`].
    pub async fn run(
        &self,
        dir: &Path,
        args: &[&str],
        cancel: &CancellationToken,
    ) -> Result<String, GitError> {
        self.run_env(dir, args, &[], cancel).await
    }

    /// Run `git -C dir <args>` and return what happened, success or not.
    pub async fn output(
        &self,
        dir: &Path,
        args: &[&str],
        cancel: &CancellationToken,
    ) -> Result<GitOutput, GitError> {
        self.output_env(dir, args, &[], cancel).await
    }

    /// [`Self::run`] with extra environment variables (`GIT_INDEX_FILE`, an author identity).
    pub async fn run_env(
        &self,
        dir: &Path,
        args: &[&str],
        env: &[(&str, &OsStr)],
        cancel: &CancellationToken,
    ) -> Result<String, GitError> {
        let output = self.output_env(dir, args, env, cancel).await?;
        if !output.success {
            return Err(GitError::Failed(format!(
                "git {} failed: {}",
                args.iter()
                    .find(|a| !a.starts_with('-'))
                    .copied()
                    .unwrap_or(""),
                output.combined.trim()
            )));
        }
        Ok(output.stdout)
    }

    /// [`Self::output`] with extra environment variables.
    pub async fn output_env(
        &self,
        dir: &Path,
        args: &[&str],
        env: &[(&str, &OsStr)],
        cancel: &CancellationToken,
    ) -> Result<GitOutput, GitError> {
        let mut command = Command::new(&self.program);
        command
            .arg("-C")
            .arg(dir)
            .args(args)
            .envs(env.iter().copied())
            .env("GIT_TERMINAL_PROMPT", "0")
            // A read (`git status`) would otherwise take `index.lock` to refresh the index, so
            // a status otd runs on a loop's worktree made that loop's own `git add` fail with
            // "index.lock: File exists" (OT plan 01a28c49). Required locks are still taken.
            .env("GIT_OPTIONAL_LOCKS", "0")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        let output = tokio::select! {
            output = command.output() => output.map_err(|source| GitError::Spawn {
                program: self.program.to_string_lossy().into_owned(),
                source,
            })?,
            () = cancel.cancelled() => return Err(GitError::Cancelled),
        };
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr);
        let combined = match (stdout.trim().is_empty(), stderr.trim().is_empty()) {
            (_, true) => stdout.clone(),
            (true, false) => stderr.into_owned(),
            (false, false) => format!("{stdout}\n{stderr}"),
        };
        Ok(GitOutput {
            success: output.status.success(),
            stdout,
            combined,
        })
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// Every git otd runs skips optional locks, so its reads never hold `index.lock` against a
    /// loop's `git add` in the same worktree.
    #[tokio::test]
    async fn git_runs_without_optional_locks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let program = dir.path().join("git");
        std::fs::write(&program, "#!/bin/sh\nprintf '%s' \"$GIT_OPTIONAL_LOCKS\"\n")
            .expect("write fake git");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let out = Git::new(&program)
            .run(dir.path(), &["status"], &CancellationToken::new())
            .await
            .expect("run");
        assert_eq!(out, "0");
    }
}
