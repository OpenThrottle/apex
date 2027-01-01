//! Running the tools of another machine over SSH: a [`Runner`] around the one that runs `ssh`.
//!
//! The system `ssh` connects ([`ot_ssh`]), with the user's own config and keys and in batch mode, so it
//! never asks for a password. Commands share the machine's control connection. Each becomes one word for
//! `sh -c`, so neither spaces nor the login shell there matter.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ot_ssh::{Ssh, SshError, Target, shell_quote};
use tokio::sync::Semaphore;

use crate::run::{
    BoxFuture, Connection, Invocation, Output, Runner, Started, ToolFile, last_lines,
};

/// What `ssh` exits with when the connection failed, not the command.
const SSH_FAILED: i32 = 255;
/// `sshd` allows ten sessions on one connection unless told otherwise; some are left for screens.
const AT_ONCE: usize = 5;
const SMALL_FILE: Duration = Duration::from_secs(30);
/// An app or otd's own program, over a slow link.
pub(crate) const LARGE_FILE: Duration = Duration::from_secs(900);
/// A connection that says nothing for this many seconds, three times, is gone. Without it a device on a
/// machine that went to sleep would look frozen for minutes.
const KEEP_ALIVE: [&str; 4] = ["-o", "ServerAliveInterval=5", "-o", "ServerAliveCountMax=3"];
/// What the folder of a [`Runner::file`] starts with.
const SCRATCH: &str = "ot-devices.";

/// Where otd keeps its files on another machine, under the home folder there.
pub(crate) const FOLDER: &str = ".openthrottle/devices";

/// The user's `ssh`, for device commands.
pub(crate) fn system_ssh() -> Result<Ssh, SshError> {
    Ok(Ssh::from_env()?.with_args(KEEP_ALIVE))
}

/// A script as the command `ssh` hands to the login shell.
pub(crate) fn sh(script: &str) -> String {
    format!("sh -c {}", shell_quote(script))
}

/// A command as a line of a script. It takes the place of the shell.
pub(crate) fn line(invocation: &Invocation) -> String {
    let mut words = vec!["exec".to_owned(), "env".to_owned()];
    let env = invocation.env.iter();
    words.extend(env.map(|(key, value)| shell_quote(&format!("{key}={value}"))));
    words.push(shell_quote(&invocation.program.display().to_string()));
    words.extend(invocation.args.iter().map(|arg| shell_quote(arg)));
    words.join(" ")
}

/// The [`SshError`] a [`SshRunner`] gave.
pub(crate) fn ssh_error(err: &io::Error) -> Option<&SshError> {
    err.get_ref()?.downcast_ref()
}

/// Runs the tools of one machine.
#[derive(Clone)]
pub(crate) struct SshRunner {
    /// Runs `ssh` here.
    inner: Arc<dyn Runner>,
    ssh: Ssh,
    target: Target,
    at_once: Arc<Semaphore>,
    /// Why the connection failed last, until [`Self::take_failure`].
    failure: Arc<Mutex<Option<String>>>,
}

impl SshRunner {
    pub(crate) fn new(inner: Arc<dyn Runner>, ssh: Ssh, target: Target) -> Self {
        Self {
            inner,
            ssh,
            target,
            at_once: Arc::new(Semaphore::new(AT_ONCE)),
            failure: Arc::default(),
        }
    }

    pub(crate) const fn target(&self) -> &Target {
        &self.target
    }

    /// Why a command could not reach the machine since this was asked last.
    pub(crate) fn take_failure(&self) -> Option<String> {
        self.failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    fn invocation(&self, script: &str) -> Invocation {
        let (program, args) = self.ssh.batch(&self.target, &sh(script));
        let text = |arg: &std::ffi::OsString| arg.to_string_lossy().into_owned();
        Invocation {
            program,
            args: args.iter().map(text).collect(),
            env: Vec::new(),
            stdin: None,
        }
    }

    /// Run a script there. An error is one of `ssh` itself; it holds an [`SshError`].
    pub(crate) async fn script(
        &self,
        script: &str,
        stdin: Option<PathBuf>,
        limit: Duration,
    ) -> io::Result<Output> {
        let _one = self.at_once.acquire().await.map_err(io::Error::other)?;
        let mut invocation = self.invocation(script);
        invocation.stdin = stdin;
        let failed = match self.inner.run(&invocation, limit).await {
            Ok(output) if output.code != Some(SSH_FAILED) => return Ok(output),
            Ok(output) => Ssh::failure(&self.target, &output.stderr, output.code),
            Err(err) if err.kind() == io::ErrorKind::TimedOut => {
                SshError::Timeout(self.target.display())
            }
            Err(err) => SshError::Spawn(invocation.program.display().to_string(), err),
        };
        *self.failure.lock().unwrap_or_else(PoisonError::into_inner) = Some(failed.to_string());
        Err(io::Error::new(io::ErrorKind::NotConnected, failed))
    }

    /// Run a script that has to succeed, and get what it printed.
    pub(crate) async fn checked(
        &self,
        script: &str,
        stdin: Option<PathBuf>,
        limit: Duration,
    ) -> io::Result<String> {
        let output = self.script(script, stdin, limit).await?;
        if output.success {
            return Ok(output.stdout);
        }
        Err(io::Error::other(last_lines(&output.stderr, 3)))
    }

    /// Make a temporary folder there and run `fill` in it with `$d` as its path.
    async fn scratch(
        &self,
        fill: &str,
        stdin: PathBuf,
        name: &str,
        limit: Duration,
    ) -> io::Result<ToolFile> {
        let script = format!(
            "umask 077; d=$(mktemp -d \"${{TMPDIR:-/tmp}}/{SCRATCH}XXXXXX\") || exit 1; {fill} && echo \"$d\""
        );
        let made = self.checked(&script, Some(stdin), limit).await?;
        let folder = made.trim().to_owned();
        if !folder.starts_with('/') || !folder.contains(SCRATCH) || folder.contains('\n') {
            return Err(io::Error::other("no temporary folder could be made there"));
        }
        Ok(ToolFile {
            path: format!("{folder}/{name}"),
            _keep: Some(Box::new(Scratch {
                runner: self.clone(),
                folder,
            })),
        })
    }
}

/// A temporary folder there, removed when dropped.
struct Scratch {
    runner: SshRunner,
    folder: String,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let runner = self.runner.clone();
        let remove = format!("rm -rf -- {}", shell_quote(&self.folder));
        // What fails leaves a small folder in the machine's temporary files.
        runtime.spawn(async move { runner.script(&remove, None, SMALL_FILE).await });
    }
}

/// A file or folder on this machine as an archive in a file.
async fn packed(path: &Path) -> io::Result<tempfile::NamedTempFile> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::other("it has no name"));
    };
    let archive = tempfile::NamedTempFile::new()?;
    let output = tokio::process::Command::new(ot_platform::program::tar())
        .args([OsStr::new("czf"), archive.path().as_os_str()])
        .args([OsStr::new("-C"), folder.as_os_str(), name])
        // Without it macOS adds a `._` file for each one with attributes.
        .env("COPYFILE_DISABLE", "1")
        .kill_on_drop(true)
        .output()
        .await?;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        return Err(io::Error::other(last_lines(&said, 3)));
    }
    Ok(archive)
}

impl Runner for SshRunner {
    fn run<'a>(
        &'a self,
        invocation: &'a Invocation,
        limit: Duration,
    ) -> BoxFuture<'a, io::Result<Output>> {
        Box::pin(async move {
            self.script(&line(invocation), invocation.stdin.clone(), limit)
                .await
        })
    }

    /// The process goes on when the connection ends. While it holds, the `ssh` that started it waits
    /// for it and prints the end of its log.
    fn start(&self, invocation: &Invocation) -> io::Result<Box<dyn Started>> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let name = format!(
            "{}-{}-{}",
            since.map_or(0, |since| since.as_millis()),
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let file = format!("\"$HOME/{FOLDER}/run/{name}\"");
        let script = format!(
            "umask 077; mkdir -p \"$HOME/{FOLDER}/run\"; f={file}; \
             (trap '' HUP; {}) </dev/null >\"$f.log\" 2>&1 & \
             p=$!; echo $p >\"$f.pid\"; wait $p; tail -c 8192 \"$f.log\"; rm -f \"$f.pid\" \"$f.log\"",
            line(invocation)
        );
        Ok(Box::new(StartedThere {
            ssh: self.inner.start(&self.invocation(&script))?,
            runner: self.clone(),
            stop: format!("kill \"$(cat {file}.pid)\""),
        }))
    }

    fn connect(&self, invocation: &Invocation) -> io::Result<Connection> {
        self.inner.connect(&self.invocation(&line(invocation)))
    }

    fn file<'a>(
        &'a self,
        name: &'a str,
        contents: &'a [u8],
    ) -> BoxFuture<'a, io::Result<ToolFile>> {
        Box::pin(async move {
            let here = tempfile::NamedTempFile::new()?;
            std::fs::write(here.path(), contents)?;
            let fill = format!("cat >\"$d\"/{}", shell_quote(name));
            self.scratch(&fill, here.path().to_owned(), name, SMALL_FILE)
                .await
        })
    }

    fn read<'a>(&'a self, file: &'a ToolFile) -> BoxFuture<'a, io::Result<Vec<u8>>> {
        Box::pin(async move {
            let print = format!("base64 <{}", shell_quote(&file.path));
            let text = self.checked(&print, None, SMALL_FILE).await?;
            let text: String = text.split_whitespace().collect();
            BASE64.decode(text).map_err(io::Error::other)
        })
    }

    fn share<'a>(&'a self, path: &'a str) -> BoxFuture<'a, io::Result<ToolFile>> {
        Box::pin(async move {
            let path = Path::new(path);
            let archive = packed(path).await?;
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let from = archive.path().to_owned();
            self.scratch("tar xzf - -C \"$d\"", from, &name, LARGE_FILE)
                .await
        })
    }
}

struct StartedThere {
    /// Runs as long as the process does.
    ssh: Box<dyn Started>,
    runner: SshRunner,
    stop: String,
}

impl Started for StartedThere {
    fn exited(&mut self) -> Option<String> {
        self.ssh.exited()
    }

    fn stop(&mut self) {
        let (runner, stop) = (self.runner.clone(), self.stop.clone());
        tokio::spawn(async move { runner.script(&stop, None, SMALL_FILE).await });
    }
}
