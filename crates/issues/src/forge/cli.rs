//! Running a forge's CLI for an issue call: a typed argv, never a shell, no prompts.

use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::Path;
use std::process::Stdio;

use tokio::io::AsyncWriteExt as _;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::IssueError;

/// One CLI call: the program, where it runs and what it is told.
#[derive(Debug)]
pub(crate) struct Call<'a> {
    /// The program, by name (looked up on `path`) or absolute path.
    pub program: &'a OsString,
    /// The `PATH` the program runs with; `None` keeps the daemon's.
    pub path: Option<&'a OsString>,
    /// The checkout the call is about.
    pub dir: &'a Path,
    pub args: &'a [&'a str],
    /// Extra environment, such as `GH_HOST`.
    pub env: &'a [(&'a str, &'a str)],
    /// Written to the program's stdin, for text that must never be an argument (a body).
    pub stdin: Option<&'a str>,
}

impl Call<'_> {
    fn name(&self) -> String {
        Path::new(self.program)
            .file_name()
            .unwrap_or(self.program)
            .to_string_lossy()
            .into_owned()
    }
}

/// Run `call`; its stdout on success. A program that is not installed is
/// [`IssueError::Unavailable`]; a non-zero exit is [`IssueError::Failed`] with its stderr, or
/// [`IssueError::NotFound`] when the CLI said the issue does not exist.
pub(crate) async fn run(call: &Call<'_>, cancel: &CancellationToken) -> Result<String, IssueError> {
    Ok(run_with_stderr(call, cancel).await?.0)
}

/// [`run`], with what the program wrote to stderr on success too (`tea api --include` puts the
/// response's headers there): `(stdout, stderr)`.
pub(crate) async fn run_with_stderr(
    call: &Call<'_>,
    cancel: &CancellationToken,
) -> Result<(String, String), IssueError> {
    let ran = run_to_exit(call, cancel).await?;
    match ran.failed {
        Some(err) => Err(err),
        None => Ok((ran.stdout, ran.stderr)),
    }
}

/// What a program that ran printed, and the failure its exit code means.
#[derive(Debug)]
pub(crate) struct Ran {
    pub stdout: String,
    pub stderr: String,
    /// Set when it exited non-zero. `gh api graphql` does so when part of a request failed, with
    /// the rest of the answer on stdout.
    pub failed: Option<IssueError>,
}

/// [`run`], keeping what the program printed when it exits non-zero.
pub(crate) async fn run_to_exit(
    call: &Call<'_>,
    cancel: &CancellationToken,
) -> Result<Ran, IssueError> {
    if cancel.is_cancelled() {
        return Err(IssueError::Cancelled);
    }
    let mut command: Command =
        ot_platform::program::command(call.program, call.path.map(AsRef::as_ref)).into();
    command
        .args(call.args)
        .current_dir(call.dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GH_PROMPT_DISABLED", "1")
        .env("NO_PROMPT", "1")
        .env("NO_COLOR", "1")
        .env("GLAB_NO_PROMPT", "1")
        .stdin(if call.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(path) = call.path {
        command.env("PATH", path);
    }
    for (key, value) in call.env {
        command.env(key, value);
    }
    let mut child = command.spawn().map_err(|err| {
        if err.kind() == ErrorKind::NotFound {
            IssueError::Unavailable(format!("Not available: install `{}`", call.name()))
        } else {
            IssueError::Failed(format!("could not run {}: {err}", call.name()))
        }
    })?;
    if let (Some(text), Some(mut stdin)) = (call.stdin, child.stdin.take()) {
        stdin.write_all(text.as_bytes()).await.map_err(|err| {
            IssueError::Failed(format!("could not write to {}: {err}", call.name()))
        })?;
        drop(stdin);
    }
    let output = tokio::select! {
        output = child.wait_with_output() => output.map_err(|err| IssueError::Failed(format!(
            "could not run {}: {err}", call.name()
        )))?,
        () = cancel.cancelled() => return Err(IssueError::Cancelled),
    };
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let failed = (!output.status.success()).then(|| {
        let stderr = stderr.trim();
        let lower = stderr.to_lowercase();
        if lower.contains("not found") || lower.contains("404") || lower.contains("does not exist")
        {
            return IssueError::NotFound(format!("{}: {stderr}", call.name()));
        }
        IssueError::Failed(format!(
            "{} {} failed: {stderr}",
            call.name(),
            call.args
                .iter()
                .take(2)
                .copied()
                .collect::<Vec<_>>()
                .join(" "),
        ))
    });
    Ok(Ran {
        stdout,
        stderr,
        failed,
    })
}

/// Parse a CLI's JSON output, naming the CLI when it is not what was expected.
pub(crate) fn parse_json<T: serde::de::DeserializeOwned>(
    cli: &str,
    text: &str,
) -> Result<T, IssueError> {
    serde_json::from_str(text)
        .map_err(|err| IssueError::Failed(format!("{cli} printed something unexpected: {err}")))
}

/// A forge's issue number from a key a person may write as `42` or `#42`; anything else is not an
/// issue on a forge.
pub(crate) fn issue_number(key: &str) -> Result<u64, IssueError> {
    let trimmed = key.trim();
    trimmed
        .strip_prefix('#')
        .unwrap_or(trimmed)
        .parse::<u64>()
        .ok()
        .filter(|number| *number > 0)
        .ok_or_else(|| IssueError::NotFound(key.to_owned()))
}

#[cfg(test)]
pub(crate) mod stub {
    //! Stub CLIs for adapter tests: a shell script that records its argv and stdin, then prints a
    //! canned answer.

    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::{Path, PathBuf};

    /// A folder of stub programs.
    #[derive(Debug)]
    pub(crate) struct Bin(pub tempfile::TempDir);

    impl Bin {
        pub(crate) fn new() -> std::io::Result<Self> {
            Ok(Self(tempfile::tempdir()?))
        }

        /// Install `name` running `script` (POSIX sh). Every call appends its argv, one argument
        /// per line and a `--` line after them, to `<name>.argv` under a lock, so calls made at
        /// once do not interleave, and its stdin to `<name>.stdin`.
        pub(crate) fn stub(&self, name: &str, script: &str) -> std::io::Result<PathBuf> {
            let path = self.0.path().join(name);
            let log = self.0.path().join(format!("{name}.argv"));
            let input = self.0.path().join(format!("{name}.stdin"));
            let lock = self.0.path().join(format!("{name}.lock"));
            let (log, lock) = (log.display(), lock.display());
            fs::write(
                &path,
                format!(
                    "#!/bin/sh\nwhile ! mkdir '{lock}' 2>/dev/null; do sleep 0.01; done\nfor a in \"$@\"; do printf '%s\\n' \"$a\" >> '{log}'; done\necho -- >> '{log}'\nrmdir '{lock}'\nif [ ! -t 0 ]; then cat >> '{}'; fi\n{script}\n",
                    input.display()
                ),
            )?;
            #[cfg(unix)]
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
            Ok(path)
        }

        /// Each recorded call's argv.
        pub(crate) fn calls(&self, name: &str) -> Vec<Vec<String>> {
            let text =
                fs::read_to_string(self.0.path().join(format!("{name}.argv"))).unwrap_or_default();
            let mut calls = Vec::new();
            let mut current = Vec::new();
            for line in text.lines() {
                if line == "--" {
                    calls.push(std::mem::take(&mut current));
                } else {
                    current.push(line.to_owned());
                }
            }
            calls
        }

        /// Everything written to the stub's stdin, across calls.
        pub(crate) fn stdin(&self, name: &str) -> String {
            fs::read_to_string(self.0.path().join(format!("{name}.stdin"))).unwrap_or_default()
        }

        pub(crate) fn path(&self) -> &Path {
            self.0.path()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_numbers_accept_a_hash() {
        assert_eq!(issue_number("#12").ok(), Some(12));
        assert_eq!(issue_number(" 7 ").ok(), Some(7));
        assert!(matches!(
            issue_number("ENG-1"),
            Err(IssueError::NotFound(_))
        ));
        assert!(matches!(issue_number("0"), Err(IssueError::NotFound(_))));
    }

    #[tokio::test]
    async fn a_missing_program_is_unavailable() {
        let program = OsString::from("ot-no-such-cli");
        let call = Call {
            program: &program,
            path: None,
            dir: &std::env::temp_dir(),
            args: &[],
            env: &[],
            stdin: None,
        };
        let err = run(&call, &CancellationToken::new()).await;
        assert!(matches!(err, Err(IssueError::Unavailable(why)) if why.contains("ot-no-such-cli")));
    }

    #[tokio::test]
    async fn stdin_and_argv_reach_the_program() -> Result<(), Box<dyn std::error::Error>> {
        let bin = stub::Bin::new()?;
        let program = bin.stub("tool", "echo done")?.into_os_string();
        let call = Call {
            program: &program,
            path: None,
            dir: bin.path(),
            args: &["a b", "--flag"],
            env: &[],
            stdin: Some("body text"),
        };
        assert_eq!(run(&call, &CancellationToken::new()).await?, "done\n");
        assert_eq!(
            bin.calls("tool"),
            vec![vec!["a b".to_owned(), "--flag".to_owned()]]
        );
        assert_eq!(bin.stdin("tool"), "body text");
        Ok(())
    }

    #[tokio::test]
    async fn a_not_found_exit_is_not_found() -> Result<(), Box<dyn std::error::Error>> {
        let bin = stub::Bin::new()?;
        let program = bin
            .stub(
                "tool",
                "echo 'GraphQL: Could not resolve to an issue (not found)' >&2; exit 1",
            )?
            .into_os_string();
        let call = Call {
            program: &program,
            path: None,
            dir: bin.path(),
            args: &[],
            env: &[],
            stdin: None,
        };
        assert!(matches!(
            run(&call, &CancellationToken::new()).await,
            Err(IssueError::NotFound(_))
        ));
        Ok(())
    }
}
