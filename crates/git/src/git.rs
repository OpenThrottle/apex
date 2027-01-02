//! Running git: always a typed argv (`git -C <dir> <args>`), never a shell, and killed when the
//! job's lease is lost.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use ot_platform::process::KillOnDrop;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

/// [`Command::output`] for a command killed when dropped, ending what it started with it.
///
/// # Errors
/// The I/O error of starting or reading it.
pub async fn output_whole(command: &mut Command) -> std::io::Result<std::process::Output> {
    command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    KillOnDrop::prepare(command.as_std_mut());
    let child = command.spawn()?;
    let mut whole = KillOnDrop::adopt(child.id())?;
    let output = child.wait_with_output().await;
    whole.ended();
    output
}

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

/// The stdout of a command that succeeded, else [`GitError::Failed`] naming it.
fn succeeded(args: &[&str], output: GitOutput) -> Result<String, GitError> {
    if output.success {
        return Ok(output.stdout);
    }
    Err(GitError::Failed(format!(
        "git {} failed: {}",
        args.iter()
            .find(|a| !a.starts_with('-'))
            .copied()
            .unwrap_or(""),
        output.combined.trim()
    )))
}

/// The git program to run.
#[derive(Clone, Debug)]
pub struct Git {
    program: OsString,
    worktree_caches: Option<PathBuf>,
    hooks_off: bool,
}

impl Git {
    pub fn new(program: impl Into<OsString>) -> Self {
        Self {
            program: program.into(),
            worktree_caches: None,
            hooks_off: false,
        }
    }

    /// The same git, running none of a repository's hooks and no file system monitor: for work
    /// the user has not asked for yet.
    #[must_use]
    pub fn without_hooks(&self) -> Self {
        Self {
            hooks_off: true,
            ..self.clone()
        }
    }

    /// Where the pristine checkouts new worktrees are cloned from live, one folder per repository
    /// (`fast_clone`). Without it every worktree is checked out normally.
    #[must_use]
    pub fn with_worktree_caches(mut self, folder: Option<PathBuf>) -> Self {
        self.worktree_caches = folder;
        self
    }

    pub(crate) fn worktree_caches(&self) -> Option<&Path> {
        self.worktree_caches.as_deref()
    }

    /// The git program this runs.
    #[must_use]
    pub fn program(&self) -> &std::ffi::OsStr {
        &self.program
    }

    /// Git, to be given its arguments: on Windows with leave to use paths of more than 260
    /// characters, whoever started this process ([`ot_platform::program::GIT_ENV`]).
    pub(crate) fn command(&self) -> Command {
        let mut command = Command::from(ot_platform::program::command(&self.program, None));
        command.envs(ot_platform::program::GIT_ENV.iter().copied());
        command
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
        succeeded(args, self.output_env(dir, args, env, cancel).await?)
    }

    /// [`Self::output`] with extra environment variables.
    pub async fn output_env(
        &self,
        dir: &Path,
        args: &[&str],
        env: &[(&str, &OsStr)],
        cancel: &CancellationToken,
    ) -> Result<GitOutput, GitError> {
        self.output_with(dir, args, env, None, cancel).await
    }

    /// [`Self::run`] with `input` on git's stdin.
    pub async fn run_with_input(
        &self,
        dir: &Path,
        args: &[&str],
        input: &[u8],
        cancel: &CancellationToken,
    ) -> Result<String, GitError> {
        self.run_env_with_input(dir, args, &[], input, cancel).await
    }

    /// [`Self::run_with_input`] with extra environment variables.
    pub(crate) async fn run_env_with_input(
        &self,
        dir: &Path,
        args: &[&str],
        env: &[(&str, &OsStr)],
        input: &[u8],
        cancel: &CancellationToken,
    ) -> Result<String, GitError> {
        let output = self
            .output_with(dir, args, env, Some(input), cancel)
            .await?;
        succeeded(args, output)
    }

    async fn output_with(
        &self,
        dir: &Path,
        args: &[&str],
        env: &[(&str, &OsStr)],
        input: Option<&[u8]>,
        cancel: &CancellationToken,
    ) -> Result<GitOutput, GitError> {
        let mut command = self.command();
        if self.hooks_off {
            command.args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsmonitor=false",
            ]);
        }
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
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        KillOnDrop::prepare(command.as_std_mut());
        let finished = async {
            let mut child = command.spawn()?;
            let mut whole = KillOnDrop::adopt(child.id())?;
            let stdin = child.stdin.take();
            let write = async {
                if let (Some(mut stdin), Some(input)) = (stdin, input) {
                    // A git that stops reading early says why itself.
                    let _ = stdin.write_all(input).await;
                }
            };
            let ((), output) = tokio::join!(write, child.wait_with_output());
            whole.ended();
            output
        };
        let output = tokio::select! {
            output = finished => output.map_err(|source| GitError::Spawn {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Every git otd runs skips optional locks, so its reads never hold `index.lock` against a
    /// loop's `git add` in the same worktree.
    #[tokio::test]
    async fn git_runs_without_optional_locks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let program = dir.path().join("git");
        std::fs::write(&program, "#!/bin/sh\nprintf '%s' \"$GIT_OPTIONAL_LOCKS\"\n")
            .expect("write fake git");
        ot_platform::files::set_mode(&program, 0o755).expect("chmod");
        let out = Git::new(&program)
            .run(dir.path(), &["status"], &CancellationToken::new())
            .await
            .expect("run");
        assert_eq!(out, "0");
    }
}
