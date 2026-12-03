//! Running git: always a typed argv (`git -C <dir> <args>`), never a shell, and killed when the
//! job's lease is lost.

use std::ffi::OsString;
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
        let output = self.output(dir, args, cancel).await?;
        if !output.success {
            return Err(GitError::Failed(format!(
                "git {} failed: {}",
                args.first().copied().unwrap_or(""),
                output.combined.trim()
            )));
        }
        Ok(output.stdout)
    }

    /// Run `git -C dir <args>` and return what happened, success or not.
    pub async fn output(
        &self,
        dir: &Path,
        args: &[&str],
        cancel: &CancellationToken,
    ) -> Result<GitOutput, GitError> {
        let mut command = Command::new(&self.program);
        command
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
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
