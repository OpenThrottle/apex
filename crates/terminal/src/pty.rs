use std::collections::BTreeMap;
use std::fmt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::{Duration, SystemTime};

use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::sync::{Notify, broadcast, watch};

use crate::{Limits, Scrollback, TerminalError};

/// How long the exit is held back for the reader to drain the PTY's last output.
const DRAIN_WAIT: Duration = Duration::from_millis(1_000);
/// Chunks a live receiver may fall behind before it lags.
const LIVE_CAPACITY: usize = 1024;
const DEFAULT_ROWS: u16 = 24;
const DEFAULT_COLS: u16 = 80;

/// The identity of a terminal: a UUID v7 string.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TerminalId(String);

impl TerminalId {
    fn new() -> Self {
        Self(uuid::Uuid::now_v7().to_string())
    }

    /// The id as a string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TerminalId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for TerminalId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

/// How a terminal's process ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExitStatus {
    /// It exited with this code.
    Code(i32),
    /// It was killed by a signal, named as the OS names it ("Terminated", "Killed").
    Signal(String),
}

impl ExitStatus {
    /// Whether it exited with code 0.
    #[must_use]
    pub fn success(&self) -> bool {
        *self == Self::Code(0)
    }
}

/// Whether a terminal is still running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalState {
    /// The process is alive.
    Running,
    /// The process ended.
    Exited(ExitStatus),
}

/// What a terminal runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    /// A command line, run as `<shell> -l -c <command>` (a project action).
    Command(String),
    /// The shell itself, started with [`TerminalSpec::shell_args`] (`-l -i` by default).
    Shell,
}

/// What to run and where.
#[derive(Debug, Clone)]
pub struct TerminalSpec {
    /// A command, or the shell itself.
    pub launch: Launch,
    /// The working directory.
    pub cwd: PathBuf,
    /// The complete environment the shell starts with (nothing is inherited).
    pub env: BTreeMap<String, String>,
    /// The shell to use. `None` means `$SHELL` (from `env`, then this process), then `/bin/zsh`,
    /// then `/bin/sh`.
    pub shell: Option<PathBuf>,
    /// The arguments [`Launch::Shell`] starts the shell with; a command ignores them.
    pub shell_args: Vec<String>,
    /// Initial size; `None` is 24 rows by 80 columns.
    pub size: Option<(u16, u16)>,
    /// Scrollback bounds.
    pub limits: Limits,
    /// How long `stop` waits after SIGTERM before SIGKILL.
    pub stop_grace: Duration,
}

impl TerminalSpec {
    /// A spec for `command` in `cwd` with an empty environment and the defaults.
    #[must_use]
    pub fn new(command: impl Into<String>, cwd: impl Into<PathBuf>) -> Self {
        Self::launching(Launch::Command(command.into()), cwd.into())
    }

    /// A spec for an interactive login shell in `cwd` with an empty environment and the defaults.
    #[must_use]
    pub fn interactive(cwd: impl Into<PathBuf>) -> Self {
        Self::launching(Launch::Shell, cwd.into())
    }

    fn launching(launch: Launch, cwd: PathBuf) -> Self {
        Self {
            launch,
            cwd,
            env: BTreeMap::new(),
            shell: None,
            shell_args: vec!["-l".to_owned(), "-i".to_owned()],
            size: None,
            limits: Limits::default(),
            stop_grace: Duration::from_secs(3),
        }
    }

    /// The shell the spec starts, resolved as [`TerminalSpec::shell`] says.
    #[must_use]
    pub fn resolve_shell(&self) -> PathBuf {
        if let Some(shell) = &self.shell {
            return shell.clone();
        }
        let from_env = self
            .env
            .get("SHELL")
            .cloned()
            .or_else(|| std::env::var("SHELL").ok())
            .filter(|s| !s.is_empty());
        if let Some(shell) = from_env {
            return PathBuf::from(shell);
        }
        let zsh = Path::new("/bin/zsh");
        if zsh.exists() {
            zsh.to_path_buf()
        } else {
            PathBuf::from("/bin/sh")
        }
    }
}

/// History plus the live stream, taken atomically by [`Terminal::attach`].
#[derive(Debug)]
pub struct Attach {
    /// The scrollback at the moment of attaching.
    pub snapshot: Vec<u8>,
    /// The offset of `snapshot[0]` in everything the terminal has printed (plan a80e5bd0): a client
    /// that kept an earlier snapshot and its chunks adds only what follows its own end.
    pub start: u64,
    /// Every chunk after the snapshot, in order, none repeated. On `RecvError::Lagged` chunks were
    /// lost: attach again. It closes when the terminal exits and its output is drained.
    pub live: broadcast::Receiver<Arc<[u8]>>,
}

struct Output {
    scrollback: Scrollback,
    /// Dropped at exit, which closes every receiver.
    live: Option<broadcast::Sender<Arc<[u8]>>>,
}

#[derive(Debug, Clone)]
struct Finished {
    status: ExitStatus,
    seq: u64,
}

struct Inner {
    id: TerminalId,
    key: String,
    command: String,
    interactive: bool,
    cwd: PathBuf,
    started_at: SystemTime,
    stop_grace: Duration,
    pid: Option<u32>,
    output: Mutex<Output>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    exit: watch::Sender<Option<Finished>>,
    /// Pinged on every chunk of input and output: the cue to look at [`Terminal::is_busy`] again.
    activity: Notify,
}

/// One running or finished command under a PTY. Cheap to clone; clones share the terminal.
#[derive(Clone)]
pub struct Terminal {
    inner: Arc<Inner>,
}

impl fmt::Debug for Terminal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Terminal")
            .field("id", &self.inner.id)
            .field("key", &self.inner.key)
            .field("command", &self.inner.command)
            .field("interactive", &self.inner.interactive)
            .finish_non_exhaustive()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn io_err(e: impl fmt::Display) -> TerminalError {
    TerminalError::Io(e.to_string())
}

/// Orders finishes across terminals, for "oldest finished first".
static FINISH_SEQ: AtomicU64 = AtomicU64::new(0);

impl Terminal {
    /// Spawns `spec` under a new PTY. Must run inside a tokio runtime.
    ///
    /// # Errors
    /// [`TerminalError::Spawn`] when the PTY or the shell cannot be created.
    pub fn spawn(key: impl Into<String>, spec: TerminalSpec) -> Result<Self, TerminalError> {
        let spawn_err = |e: &dyn fmt::Display| TerminalError::Spawn(format!("{e:#}"));
        let (rows, cols) = spec.size.unwrap_or((DEFAULT_ROWS, DEFAULT_COLS));
        let pair = native_pty_system()
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| spawn_err(&e))?;

        let shell = spec.resolve_shell();
        let mut cmd = CommandBuilder::new(&shell);
        let (command, interactive) = match &spec.launch {
            Launch::Command(command) => {
                cmd.args(["-l", "-c", command.as_str()]);
                (command.clone(), false)
            }
            Launch::Shell => {
                cmd.args(&spec.shell_args);
                (shell.to_string_lossy().into_owned(), true)
            }
        };
        cmd.cwd(&spec.cwd);
        cmd.env_clear();
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        let mut child = pair.slave.spawn_command(cmd).map_err(|e| spawn_err(&e))?;
        // The slave must close in this process, or the reader never sees EOF.
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader().map_err(|e| spawn_err(&e))?;
        let writer = pair.master.take_writer().map_err(|e| spawn_err(&e))?;

        let (live, _) = broadcast::channel(LIVE_CAPACITY);
        let (exit, _) = watch::channel(None);
        let inner = Arc::new(Inner {
            id: TerminalId::new(),
            key: key.into(),
            command,
            interactive,
            cwd: spec.cwd,
            started_at: SystemTime::now(),
            stop_grace: spec.stop_grace,
            pid: child.process_id(),
            output: Mutex::new(Output {
                scrollback: Scrollback::new(spec.limits),
                live: Some(live),
            }),
            master: Mutex::new(pair.master),
            writer: Mutex::new(writer),
            exit,
            activity: Notify::new(),
        });

        let (drained_tx, drained_rx) = mpsc::channel::<()>();
        tracing::debug!(target: "ot_timing", hop = "pty.spawned", pid = child.process_id());
        let reading = Arc::clone(&inner);
        tokio::task::spawn_blocking(move || {
            let mut buf = [0u8; 8192];
            // EOF, or EIO once the child is gone: either way the output is over.
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                // Plan a80e5bd0: where the time goes between a keystroke and its echo.
                tracing::debug!(target: "ot_timing", hop = "pty.read", bytes = n);
                let chunk: Arc<[u8]> = Arc::from(&buf[..n]);
                reading.activity.notify_one();
                let mut out = lock(&reading.output);
                out.scrollback.push(&chunk);
                // No receivers is fine: the scrollback has it.
                if let Some(live) = &out.live {
                    let _ = live.send(chunk);
                }
            }
            let _ = drained_tx.send(());
        });

        let waiting = Arc::clone(&inner);
        tokio::task::spawn_blocking(move || {
            let status = match child.wait() {
                Ok(s) => match s.signal() {
                    Some(sig) => ExitStatus::Signal(sig.to_string()),
                    None => ExitStatus::Code(i32::try_from(s.exit_code()).unwrap_or(i32::MAX)),
                },
                Err(e) => {
                    tracing::warn!(error = %e, "waiting for the terminal's process failed");
                    ExitStatus::Code(-1)
                }
            };
            // Let the reader take the last output before the exit is announced. A grandchild
            // holding the PTY open must not hold the exit back, so this is bounded.
            let _ = drained_rx.recv_timeout(DRAIN_WAIT);
            lock(&waiting.output).live = None;
            let seq = FINISH_SEQ.fetch_add(1, Ordering::SeqCst);
            waiting.exit.send_replace(Some(Finished { status, seq }));
        });

        Ok(Self { inner })
    }

    /// The terminal's id.
    #[must_use]
    pub fn id(&self) -> &TerminalId {
        &self.inner.id
    }

    /// The caller-supplied key.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.inner.key
    }

    /// The command line it runs, or the shell's path for an interactive shell.
    #[must_use]
    pub fn command(&self) -> &str {
        &self.inner.command
    }

    /// Whether it runs the shell itself ([`Launch::Shell`]) rather than a command.
    #[must_use]
    pub fn is_interactive(&self) -> bool {
        self.inner.interactive
    }

    /// Its working directory.
    #[must_use]
    pub fn cwd(&self) -> &Path {
        &self.inner.cwd
    }

    /// When it was started.
    #[must_use]
    pub fn started_at(&self) -> SystemTime {
        self.inner.started_at
    }

    /// Running, or how it exited.
    #[must_use]
    pub fn state(&self) -> TerminalState {
        match &*self.inner.exit.borrow() {
            None => TerminalState::Running,
            Some(f) => TerminalState::Exited(f.status.clone()),
        }
    }

    /// Whether the process is still alive.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.inner.exit.borrow().is_none()
    }

    /// Whether something is actually running. A command terminal is busy while it runs. An
    /// interactive shell is busy while a foreground job other than the shell itself holds the
    /// PTY: its foreground process group (`tcgetpgrp` on the master) is not the shell's own.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        if !self.is_running() {
            return false;
        }
        if !self.inner.interactive {
            return true;
        }
        let Some(shell) = self.inner.pid.and_then(|p| i32::try_from(p).ok()) else {
            return false;
        };
        // The shell is a session leader (portable-pty calls setsid), so its pid is its group id.
        // No answer (the PTY is closing) reads as idle.
        lock(&self.inner.master)
            .process_group_leader()
            .is_some_and(|foreground| foreground != shell)
    }

    /// Resolves after input or output since the last call returned (one wake-up is kept, so a
    /// burst is one). The cue to look at [`Terminal::is_busy`] again.
    pub async fn activity(&self) {
        self.inner.activity.notified().await;
    }

    /// Order in which terminals finished (larger is later); `None` while running.
    pub(crate) fn finish_seq(&self) -> Option<u64> {
        self.inner.exit.borrow().as_ref().map(|f| f.seq)
    }

    /// The history and the live stream, atomically: the receiver is created while the buffer lock
    /// is held, and the reader thread appends and broadcasts under that same lock, so the snapshot
    /// and the receiver neither miss nor repeat a byte.
    #[must_use]
    pub fn attach(&self) -> Attach {
        let out = lock(&self.inner.output);
        let live = match &out.live {
            Some(tx) => tx.subscribe(),
            // Finished: hand back a receiver that is already closed.
            None => broadcast::channel(1).1,
        };
        Attach {
            snapshot: out.scrollback.snapshot(),
            start: out.scrollback.start(),
            live,
        }
    }

    /// Writes input (keystrokes, paste) to the terminal.
    ///
    /// # Errors
    /// [`TerminalError::Exited`] once it has exited, [`TerminalError::Io`] if the write fails.
    pub async fn write(&self, bytes: Vec<u8>) -> Result<(), TerminalError> {
        if !self.is_running() {
            return Err(TerminalError::Exited);
        }
        self.inner.activity.notify_one();
        let inner = Arc::clone(&self.inner);
        let wrote = tokio::task::spawn_blocking(move || {
            tracing::debug!(target: "ot_timing", hop = "pty.write_start");
            let mut w = lock(&inner.writer);
            w.write_all(&bytes).and_then(|()| w.flush())
        })
        .await
        .map_err(io_err)?
        .map_err(io_err);
        tracing::debug!(target: "ot_timing", hop = "pty.written");
        wrote
    }

    /// Resizes the terminal.
    ///
    /// # Errors
    /// [`TerminalError::Io`] if the PTY refuses.
    pub fn resize(&self, rows: u16, cols: u16) -> Result<(), TerminalError> {
        lock(&self.inner.master)
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(io_err)
    }

    /// Waits until the process has exited (and its output is drained) and returns how.
    pub async fn wait_exit(&self) -> ExitStatus {
        let mut rx = self.inner.exit.subscribe();
        loop {
            if let Some(f) = &*rx.borrow_and_update() {
                return f.status.clone();
            }
            if rx.changed().await.is_err() {
                // The sender lives in `Inner`, which `self` holds; unreachable in practice.
                return ExitStatus::Code(-1);
            }
        }
    }

    /// Stops the process group: SIGTERM (SIGHUP for an interactive shell, which ignores SIGTERM,
    /// as closing a terminal window does), then SIGKILL after the grace period. Returns how it
    /// exited. A terminal that already exited just returns its status.
    pub async fn stop(&self) -> ExitStatus {
        if self.is_running() {
            self.signal(self.stop_signal());
            let grace = self.inner.stop_grace;
            if tokio::time::timeout(grace, self.wait_exit()).await.is_err() {
                self.signal(Sig::Kill);
            }
        }
        self.wait_exit().await
    }

    /// Sends [`stop`](Self::stop)'s first signal and returns at once (plan a80e5bd0). The SIGKILL
    /// after the grace period runs in a background task, so the caller never waits for the exit;
    /// it arrives later as the usual exit. Must run inside a tokio runtime.
    pub fn request_stop(&self) {
        if !self.is_running() {
            return;
        }
        self.signal(self.stop_signal());
        let this = self.clone();
        tokio::spawn(async move {
            if tokio::time::timeout(this.inner.stop_grace, this.wait_exit())
                .await
                .is_err()
            {
                this.signal(Sig::Kill);
            }
        });
    }

    fn stop_signal(&self) -> Sig {
        if self.inner.interactive {
            Sig::Hup
        } else {
            Sig::Term
        }
    }

    #[cfg(unix)]
    fn signal(&self, sig: Sig) {
        use nix::sys::signal::{Signal, killpg};
        use nix::unistd::Pid;
        let Some(pid) = self.inner.pid.and_then(|p| i32::try_from(p).ok()) else {
            return;
        };
        let signal = match sig {
            Sig::Hup => Signal::SIGHUP,
            Sig::Term => Signal::SIGTERM,
            Sig::Kill => Signal::SIGKILL,
        };
        // The child is a session leader (portable-pty calls setsid), so its pid is its group id.
        // ESRCH just means the group is already gone.
        let _ = killpg(Pid::from_raw(pid), signal);
    }

    #[cfg(not(unix))]
    fn signal(&self, _sig: Sig) {}
}

#[derive(Clone, Copy)]
enum Sig {
    Hup,
    Term,
    Kill,
}
