//! `git clone --progress`, with its stderr read as progress events, and the failures an SSH
//! clone is retried over HTTPS for.

use std::path::Path;
use std::process::Stdio;

use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::{Git, GitError};

/// How far along git says a clone is. Parsed from one line of `git clone --progress`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloneProgress {
    /// What git is doing: `Receiving objects`, `Resolving deltas`, `Updating files`, ...
    pub phase: String,
    /// The percentage git printed, when it printed one (`Enumerating objects` has none).
    pub percent: Option<u8>,
}

/// One line of git's clone output as progress. `remote: ` is dropped from the phase; text that is
/// not a `phase: ...` line (`Cloning into 'x'...`, errors) is `None`.
#[must_use]
pub fn parse_progress(line: &str) -> Option<CloneProgress> {
    let line = line.trim();
    let line = line.strip_prefix("remote:").map_or(line, str::trim_start);
    let (phase, rest) = line.split_once(':')?;
    let phase = phase.trim();
    let known = [
        "Enumerating objects",
        "Counting objects",
        "Compressing objects",
        "Receiving objects",
        "Resolving deltas",
        "Updating files",
        "Checking out files",
        "Filtering content",
    ];
    if !known.contains(&phase) {
        return None;
    }
    let percent = rest
        .trim_start()
        .split_once('%')
        .and_then(|(digits, _)| digits.trim().parse::<u8>().ok())
        .filter(|percent| *percent <= 100);
    Some(CloneProgress {
        phase: phase.to_owned(),
        percent,
    })
}

/// Whether git's stderr says an SSH clone failed for want of access: no key accepted, an
/// unknown or changed host key, or a remote it could not read. Worth one retry over HTTPS.
#[must_use]
pub fn is_ssh_access_failure(stderr: &str) -> bool {
    [
        "Permission denied (publickey",
        "Host key verification failed",
        "Could not read from remote repository",
    ]
    .iter()
    .any(|needle| stderr.contains(needle))
}

/// Make an SSH that would ask a question (a passphrase, an unknown host) fail instead, which is
/// what the HTTPS retry reacts to. A configured `GIT_SSH_COMMAND` or `GIT_SSH` is the user's own.
pub(crate) fn batch_mode_ssh(command: &mut Command) {
    if std::env::var_os("GIT_SSH_COMMAND").is_none() && std::env::var_os("GIT_SSH").is_none() {
        command.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
}

/// Why a clone did not finish.
#[derive(Debug, thiserror::Error)]
pub enum CloneError {
    /// Git ran and refused; `stderr` is everything it printed (progress lines included).
    #[error("git clone failed: {}", .stderr.trim())]
    Failed { stderr: String },
    /// Git could not be started, or its output could not be read.
    #[error(transparent)]
    Git(#[from] GitError),
    /// The cancel token fired; git was killed. The destination may hold a partial clone.
    #[error("cancelled")]
    Cancelled,
}

/// Run `git clone --progress [-c k=v ...] <url> <dest>`, calling `on_progress` for each progress
/// line. `config` is `key=value` pairs passed as `-c`, before the subcommand, so a credential
/// helper can be set for this one clone. `dest`'s parent must exist. On any failure or a cancel
/// the destination may hold a partial clone: removing it is the caller's.
///
/// # Errors
/// [`CloneError::Failed`] with git's stderr, [`CloneError::Cancelled`] when `cancel` fired, and
/// [`CloneError::Git`] when git could not run.
pub async fn clone(
    git: &Git,
    url: &str,
    dest: &Path,
    config: &[String],
    cancel: &CancellationToken,
    mut on_progress: impl FnMut(CloneProgress) + Send,
) -> Result<(), CloneError> {
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let mut command = Command::new(git.program());
    for pair in config {
        command.arg("-c").arg(pair);
    }
    command
        .args(["clone", "--progress", "--", url])
        .arg(dest)
        .current_dir(parent)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    batch_mode_ssh(&mut command);
    let mut child = command.spawn().map_err(|source| {
        CloneError::Git(GitError::Spawn {
            program: git.program().to_string_lossy().into_owned(),
            source,
        })
    })?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| CloneError::Git(GitError::Failed("git clone had no stderr".to_owned())))?;
    let mut all = Vec::new();
    let mut pending = String::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = tokio::select! {
            read = stderr.read(&mut chunk) => read,
            () = cancel.cancelled() => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                return Err(CloneError::Cancelled);
            }
        };
        let read = read.map_err(|err| CloneError::Git(GitError::Failed(err.to_string())))?;
        if read == 0 {
            break;
        }
        all.extend_from_slice(&chunk[..read]);
        pending.push_str(&String::from_utf8_lossy(&chunk[..read]));
        // Progress rewrites its line with `\r`; every `\r` and `\n` ends one.
        while let Some(end) = pending.find(['\r', '\n']) {
            let line: String = pending.drain(..=end).collect();
            if let Some(progress) = parse_progress(&line) {
                on_progress(progress);
            }
        }
    }
    if let Some(progress) = parse_progress(&pending) {
        on_progress(progress);
    }
    let status = tokio::select! {
        status = child.wait() => status.map_err(|err| CloneError::Git(GitError::Failed(err.to_string())))?,
        () = cancel.cancelled() => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(CloneError::Cancelled);
        }
    };
    if status.success() {
        return Ok(());
    }
    Err(CloneError::Failed {
        stderr: failure_text(&String::from_utf8_lossy(&all)),
    })
}

/// git's stderr without its progress lines, which are noise in an error.
fn failure_text(stderr: &str) -> String {
    stderr
        .split(['\r', '\n'])
        .filter(|line| !line.trim().is_empty() && parse_progress(line).is_none())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_lines_are_phases_with_percentages() {
        assert_eq!(
            parse_progress("Receiving objects:  45% (45/100), 1.2 MiB | 2.0 MiB/s"),
            Some(CloneProgress {
                phase: "Receiving objects".to_owned(),
                percent: Some(45)
            })
        );
        assert_eq!(
            parse_progress("remote: Compressing objects: 100% (4/4), done."),
            Some(CloneProgress {
                phase: "Compressing objects".to_owned(),
                percent: Some(100)
            })
        );
        assert_eq!(
            parse_progress("remote: Enumerating objects: 10, done."),
            Some(CloneProgress {
                phase: "Enumerating objects".to_owned(),
                percent: None
            })
        );
        assert_eq!(parse_progress("Cloning into 'x'..."), None);
        assert_eq!(parse_progress("fatal: repository not found"), None);
        assert_eq!(parse_progress(""), None);
    }

    #[test]
    fn ssh_access_failures_are_recognised() {
        for stderr in [
            "git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository.",
            "Host key verification failed.\nfatal: Could not read from remote repository.",
            "fatal: Could not read from remote repository.\n\nPlease make sure you have the correct access rights",
        ] {
            assert!(is_ssh_access_failure(stderr), "{stderr}");
        }
        assert!(!is_ssh_access_failure(
            "fatal: destination path 'x' already exists"
        ));
    }

    #[test]
    fn an_error_drops_the_progress_noise() {
        let stderr = "Cloning into 'x'...\rReceiving objects:  10% (1/10)\rfatal: boom\n";
        assert_eq!(failure_text(stderr), "Cloning into 'x'...\nfatal: boom");
    }

    fn sh(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .output()
            .expect("git runs");
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    fn source() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        sh(dir.path(), &["init", "-q", "-b", "main"]);
        std::fs::write(dir.path().join("a"), "a").expect("write");
        sh(dir.path(), &["add", "a"]);
        sh(dir.path(), &["commit", "-q", "-m", "a"]);
        dir
    }

    #[tokio::test]
    async fn a_local_repository_clones_and_reports_progress() {
        let from = source();
        let to = tempfile::tempdir().expect("tempdir");
        let dest = to.path().join("out");
        let url = format!("file://{}", from.path().display());
        let mut seen = Vec::new();
        clone(
            &Git::new("git"),
            &url,
            &dest,
            &[],
            &CancellationToken::new(),
            |progress| seen.push(progress),
        )
        .await
        .expect("cloned");
        assert!(dest.join("a").is_file());
        assert!(
            seen.iter().any(|p| p.phase == "Receiving objects"),
            "{seen:?}"
        );
    }

    #[tokio::test]
    async fn a_missing_repository_fails_with_gits_words() {
        let to = tempfile::tempdir().expect("tempdir");
        let err = clone(
            &Git::new("git"),
            "file:///definitely/not/here",
            &to.path().join("out"),
            &[],
            &CancellationToken::new(),
            |_| {},
        )
        .await
        .expect_err("fails");
        assert!(
            matches!(&err, CloneError::Failed { stderr } if stderr.contains("fatal")),
            "{err}"
        );
    }

    #[tokio::test]
    async fn a_cancelled_clone_is_killed() {
        let from = source();
        let to = tempfile::tempdir().expect("tempdir");
        let cancel = CancellationToken::new();
        cancel.cancel();
        let err = clone(
            &Git::new("git"),
            &format!("file://{}", from.path().display()),
            &to.path().join("out"),
            &[],
            &cancel,
            |_| {},
        )
        .await
        .expect_err("cancelled");
        assert!(matches!(err, CloneError::Cancelled), "{err}");
    }
}
