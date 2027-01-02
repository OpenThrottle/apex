//! Running the platform tools, behind a trait that tests replace.

use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};

/// A boxed future, so [`Runner`] can be a trait object.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// One command line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invocation {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// What it reads from its stdin; nothing without it. Only [`Runner::run`] heeds it.
    pub stdin: Option<PathBuf>,
}

impl Invocation {
    pub(crate) fn new(program: &Path, args: &[&str]) -> Self {
        Self {
            program: program.to_path_buf(),
            args: args.iter().map(|&arg| arg.to_owned()).collect(),
            env: Vec::new(),
            stdin: None,
        }
    }
}

/// What a finished command printed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub success: bool,
    /// The exit code; none when a signal ended it.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// A long-running process [`Runner::start`] started. Dropping it leaves the process running, unless
/// it came with a [`Connection`].
pub trait Started: Send {
    /// The end of what it printed, once it has exited; none while it runs.
    fn exited(&mut self) -> Option<String>;
    /// Ask it to quit. Does not wait.
    fn stop(&mut self);
}

/// A process [`Runner::connect`] started, talked to over its stdin and stdout.
pub struct Connection {
    pub input: Box<dyn AsyncWrite + Send + Unpin>,
    pub output: Box<dyn AsyncRead + Send + Unpin>,
    /// Dropping it ends the process.
    pub process: Box<dyn Started>,
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection").finish_non_exhaustive()
    }
}

/// A file on the machine the tools run on, by its path there. It may be gone once this is dropped.
pub struct ToolFile {
    pub path: String,
    /// Removes it when dropped.
    pub(crate) _keep: Option<Box<dyn Send + Sync>>,
}

impl std::fmt::Debug for ToolFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ToolFile").field(&self.path).finish()
    }
}

/// Runs the platform tools, on this machine or on another ([`crate::ssh`]).
pub trait Runner: Send + Sync {
    /// Run a command to its end, or fail with `TimedOut` after `limit`.
    fn run<'a>(
        &'a self,
        invocation: &'a Invocation,
        limit: Duration,
    ) -> BoxFuture<'a, std::io::Result<Output>>;

    /// Start a process that outlives this one.
    fn start(&self, invocation: &Invocation) -> std::io::Result<Box<dyn Started>>;

    /// Start a process to talk to, which ends with this one.
    fn connect(&self, invocation: &Invocation) -> std::io::Result<Connection>;

    /// A temporary file called `name` for a tool to read, or to write over.
    fn file<'a>(
        &'a self,
        name: &'a str,
        contents: &'a [u8],
    ) -> BoxFuture<'a, std::io::Result<ToolFile>> {
        Box::pin(async move {
            let folder = tempfile::tempdir()?;
            let path = folder.path().join(name);
            std::fs::write(&path, contents)?;
            Ok(ToolFile {
                path: path.display().to_string(),
                _keep: Some(Box::new(folder)),
            })
        })
    }

    /// What a tool wrote into a [`Self::file`].
    fn read<'a>(&'a self, file: &'a ToolFile) -> BoxFuture<'a, std::io::Result<Vec<u8>>> {
        Box::pin(async move { std::fs::read(&file.path) })
    }

    /// The file or folder at `path` on this machine, where the tools can read it.
    fn share<'a>(&'a self, path: &'a str) -> BoxFuture<'a, std::io::Result<ToolFile>> {
        Box::pin(async move {
            Ok(ToolFile {
                path: path.to_owned(),
                _keep: None,
            })
        })
    }
}

/// The pids of the tools started and still held.
static LIVE: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

/// The processes [`SystemRunner`] started and still holds (`diagnostics.processes`). A command
/// run to its answer is not among them.
#[must_use]
pub fn tool_pids() -> Vec<u32> {
    LIVE.lock().map(|live| live.clone()).unwrap_or_default()
}

/// Lists a tool in [`tool_pids`] until it is dropped.
struct Listed(Option<u32>);

impl Listed {
    fn new(pid: Option<u32>) -> Self {
        if let (Some(pid), Ok(mut live)) = (pid, LIVE.lock()) {
            live.push(pid);
        }
        Self(pid)
    }
}

impl Drop for Listed {
    fn drop(&mut self) {
        if let Ok(mut live) = LIVE.lock() {
            live.retain(|pid| Some(*pid) != self.0);
        }
    }
}

/// Runs the real tools. Needs a tokio runtime.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemRunner;

fn command(invocation: &Invocation) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(&invocation.program);
    command
        .args(&invocation.args)
        .envs(invocation.env.iter().map(|(key, value)| (key, value)))
        .stdin(Stdio::null());
    command
}

impl Runner for SystemRunner {
    fn run<'a>(
        &'a self,
        invocation: &'a Invocation,
        limit: Duration,
    ) -> BoxFuture<'a, std::io::Result<Output>> {
        Box::pin(async move {
            let mut command = command(invocation);
            command.kill_on_drop(true);
            if let Some(path) = &invocation.stdin {
                command.stdin(std::fs::File::open(path)?);
            }
            let output = tokio::time::timeout(limit, command.output())
                .await
                .map_err(|_| {
                    std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        format!("no answer within {} s", limit.as_secs()),
                    )
                })??;
            Ok(Output {
                success: output.status.success(),
                code: output.status.code(),
                stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            })
        })
    }

    fn start(&self, invocation: &Invocation) -> std::io::Result<Box<dyn Started>> {
        // A file with no name, not a pipe: writing to a pipe `otd` left behind would kill the process.
        let log = tempfile::tempfile()?;
        let mut command = command(invocation);
        command.stdout(log.try_clone()?).stderr(log.try_clone()?);
        // A group of its own, so stopping `otd` does not take the device down with it.
        #[cfg(unix)]
        command.process_group(0);
        let child = command.spawn()?;
        Ok(Box::new(Process {
            _listed: Listed::new(child.id()),
            child,
            log,
        }))
    }

    fn connect(&self, invocation: &Invocation) -> std::io::Result<Connection> {
        let log = tempfile::tempfile()?;
        let mut child = command(invocation)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(log.try_clone()?)
            .kill_on_drop(true)
            .spawn()?;
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(std::io::Error::other("the process has no stdin or stdout"));
        };
        Ok(Connection {
            input: Box::new(input),
            output: Box::new(output),
            process: Box::new(Process {
                _listed: Listed::new(child.id()),
                child,
                log,
            }),
        })
    }
}

struct Process {
    _listed: Listed,
    child: tokio::process::Child,
    log: std::fs::File,
}

/// How much of the end of a log is read.
const LOG_TAIL: u64 = 8 * 1024;

impl Started for Process {
    fn exited(&mut self) -> Option<String> {
        if matches!(self.child.try_wait(), Ok(None)) {
            return None;
        }
        let mut tail = Vec::new();
        let start = self
            .log
            .metadata()
            .map_or(0, |meta| meta.len().saturating_sub(LOG_TAIL));
        if self.log.seek(SeekFrom::Start(start)).is_ok() {
            let _ = self.log.read_to_end(&mut tail);
        }
        Some(String::from_utf8_lossy(&tail).into_owned())
    }

    fn stop(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.child.id().and_then(|pid| i32::try_from(pid).ok()) {
            use nix::sys::signal::{Signal, kill};
            // SIGTERM lets an emulator release its AVD's lock.
            let _ = kill(nix::unistd::Pid::from_raw(pid), Signal::SIGTERM);
        }
        #[cfg(not(unix))]
        let _ = self.child.start_kill();
    }
}

/// The last lines of `text` that say something, on one line.
pub(crate) fn last_lines(text: &str, count: usize) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    lines[lines.len().saturating_sub(count)..].join(" / ")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh(script: &str) -> Invocation {
        Invocation::new(Path::new("/bin/sh"), &["-c", script])
    }

    #[tokio::test]
    async fn a_command_that_hangs_is_given_up_on() {
        let err = SystemRunner
            .run(&sh("sleep 30"), Duration::from_millis(50))
            .await
            .expect_err("timed out");
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    }

    #[tokio::test]
    async fn a_started_process_reports_what_it_printed_once_it_exits() {
        let mut started = SystemRunner
            .start(&sh("echo out; echo err >&2"))
            .expect("starts");
        let log = loop {
            if let Some(log) = started.exited() {
                break log;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert_eq!(last_lines(&log, 3), "out / err");
    }

    #[tokio::test]
    async fn a_started_process_can_be_stopped() {
        let mut started = SystemRunner.start(&sh("exec sleep 30")).expect("starts");
        assert_eq!(started.exited(), None);
        started.stop();
        while started.exited().is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}
