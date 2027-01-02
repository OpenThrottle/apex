use std::collections::BTreeMap;
use std::fmt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::{Duration, SystemTime};

use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::sync::{Notify, broadcast, watch};

use crate::screen::Screen;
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
    /// A command line, run as `<shell> -l -c <command>` (a project action). The shell is one that
    /// takes it: on Windows Git's `sh` ([`ot_platform::shell`]) when the spec names none.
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
    /// A variable added to `env` that holds the terminal's own id, which only exists once it starts.
    pub id_env: Option<String>,
    /// The shell to use. `None` means `$SHELL` (from `env`, then this process), then `/bin/zsh`,
    /// then `/bin/sh`; on Windows see [`crate::interactive_shell`].
    pub shell: Option<PathBuf>,
    /// The arguments [`Launch::Shell`] starts the shell with; a command ignores them.
    pub shell_args: Vec<String>,
    /// Initial size; `None` is 24 rows by 80 columns.
    pub size: Option<(u16, u16)>,
    /// History bounds.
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
            id_env: None,
            shell: None,
            shell_args: crate::default_shell_args(None),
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
        if cfg!(windows) {
            return crate::interactive_shell();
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

/// The screen plus the live stream, taken atomically by [`Terminal::attach`].
#[derive(Debug)]
pub struct Attach {
    /// With `start` `None`: the screen and its history at the moment of attaching, rendered as
    /// output that rebuilds them in a fresh terminal of the same size (plan 01a2445b). Not the
    /// bytes the program printed: its size follows the grid, not how much was printed to draw it.
    ///
    /// With `start`: the raw bytes printed from offset `start` on, for a reader that already holds
    /// everything before it.
    pub snapshot: Vec<u8>,
    /// Where raw `snapshot` bytes begin; `None` for a rendered snapshot.
    pub start: Option<u64>,
    /// How many bytes the terminal had printed when the snapshot was taken: the offset, in
    /// everything it printed, of the first byte of `live` (plan a80e5bd0). A client that already
    /// drew up to exactly this offset can keep what it drew.
    pub end: u64,
    /// Every chunk after the snapshot, in order, none repeated. On `RecvError::Lagged` chunks were
    /// lost: attach again. It closes when the terminal exits and its output is drained.
    pub live: broadcast::Receiver<Arc<[u8]>>,
    /// How many times the terminal was cleared ([`Terminal::clear`]), seen as of the snapshot:
    /// `changed()` resolves at the next clear. A client then attaches again from what it was
    /// given, and gets the cleared screen rendered.
    pub cleared: watch::Receiver<u64>,
}

/// What [`Terminal::clear`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clear {
    /// The history and the rows above the cursor's are gone.
    Cleared,
    /// Ignored: a full-screen program (vim, less) shows the alternate screen, which it redraws
    /// at its next update, so a clear would not last (plan 01a2599d).
    AltScreen,
}

struct Output {
    /// Everything printed, parsed (plan 01a2445b). Fed under this lock, so a snapshot and the live
    /// stream split the output at one byte.
    screen: Screen,
    /// The newest raw bytes, for a reader catching up.
    scrollback: Scrollback,
    /// Dropped at exit, which closes every receiver.
    live: Option<broadcast::Sender<Arc<[u8]>>>,
    /// Counts clears; bumped under this lock, so an attach sees each one either in its snapshot or
    /// as a change.
    cleared: watch::Sender<u64>,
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
    /// All it started, to end with it.
    #[cfg(windows)]
    tree: Option<ot_platform::process::Tree>,
    /// It was stopped, which Windows does not tell apart from an exit with status 1.
    #[cfg(windows)]
    stopped: std::sync::atomic::AtomicBool,
    output: Mutex<Output>,
    /// `None` once the process ended on Windows, where the console keeps its output open until then.
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    writer: Mutex<Box<dyn Write + Send>>,
    exit: watch::Sender<Option<Finished>>,
    /// Pinged on every chunk of input and output: the cue to look at [`Terminal::is_busy`] again.
    activity: Notify,
    /// The name of the last foreground group leader looked up, so a steady program costs no
    /// lookup per read.
    #[cfg(not(windows))]
    program: Mutex<Option<(i32, Option<String>)>>,
    /// The local URLs found so far ([`Terminal::local_urls`]), oldest first.
    urls: Mutex<Vec<String>>,
}

/// Who holds a terminal's foreground ([`Terminal::foreground`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Foreground {
    /// The shell itself: its prompt, nothing running in front of it.
    Shell,
    /// A job the shell started leads the foreground process group.
    Job {
        /// The group leader's pid.
        pid: u32,
        /// Its executable's name (`vim`, `cargo`), or `None` when it cannot be read.
        name: Option<String>,
    },
    /// The terminal exited, it has no pid, or the PTY gave no answer.
    Unknown,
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

/// The name of process `pid` (`vim`, not `/usr/bin/vim`), or `None` when it is gone or unreadable.
#[cfg(not(windows))]
fn process_name(pid: i32) -> Option<String> {
    #[cfg(target_os = "linux")]
    let raw = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    #[cfg(target_os = "macos")]
    let raw = mac_process_name(pid)?;
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let raw = {
        // `ps` prints the executable's name here; Linux and macOS read it without a fork.
        let out = std::process::Command::new("/bin/ps")
            .args(["-o", "comm=", "-p", &pid.to_string()])
            .output()
            .ok()?;
        String::from_utf8(out.stdout).ok()?
    };
    let raw = raw.trim();
    let name = Path::new(raw).file_name()?.to_string_lossy();
    // A login shell's `argv[0]` is `-zsh`; the program is `zsh`.
    let name = name.trim_start_matches('-');
    (!name.is_empty()).then(|| name.to_owned())
}

/// The kernel's name for process `pid` (`p_name`, the executable's file name) from libproc, so
/// reading it forks nothing: `watch_busy` asks on every tick, and `/bin/ps` there cost otd about
/// 1% of a core with three idle terminals (plan f7745a8b).
#[cfg(target_os = "macos")]
#[allow(unsafe_code)] // One libproc call into a buffer this function owns.
fn mac_process_name(pid: i32) -> Option<String> {
    // `p_name` holds up to 2 * MAXCOMLEN (32) bytes; the rest is room for the NUL.
    let mut buf = [0u8; 64];
    let size = u32::try_from(buf.len()).ok()?;
    // SAFETY: `buf` is writable for `size` bytes, and `proc_name` writes at most that many.
    let len = unsafe { libc::proc_name(pid, buf.as_mut_ptr().cast(), size) };
    let len = usize::try_from(len).ok().filter(|&n| n > 0)?;
    let name = buf.get(..len)?;
    let name = name.split(|&b| b == 0).next()?;
    Some(String::from_utf8_lossy(name).into_owned())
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

        let shell = match &spec.launch {
            Launch::Command(_) if cfg!(windows) && spec.shell.is_none() => {
                let path = spec.env.get("PATH").map(std::ffi::OsStr::new);
                ot_platform::shell::sh(path).map_err(|e| spawn_err(&e))?
            }
            _ => spec.resolve_shell(),
        };
        let mut cmd = CommandBuilder::new(&shell);
        let (command, interactive) = match &spec.launch {
            Launch::Command(command) => {
                cmd.args(["-l", "-c"]);
                if cfg!(windows) {
                    // Only what has a space in it is put in quotes, and Git's shell expands a `*`
                    // outside them ([`ot_platform::shell::script_arg`]).
                    cmd.arg(format!(" {command}"));
                } else {
                    cmd.arg(command);
                }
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
        let id = TerminalId::new();
        if let Some(name) = &spec.id_env {
            cmd.env(name, id.as_str());
        }
        let mut child = pair.slave.spawn_command(cmd).map_err(|e| spawn_err(&e))?;
        // The slave must close in this process, or the reader never sees EOF.
        drop(pair.slave);

        #[cfg(windows)]
        let tree = child
            .process_id()
            .map(ot_platform::process::Tree::adopt_running)
            .transpose()
            .map_err(|e| {
                let _ = child.kill();
                spawn_err(&e)
            })?;

        let mut reader = pair.master.try_clone_reader().map_err(|e| spawn_err(&e))?;
        let writer = pair.master.take_writer().map_err(|e| spawn_err(&e))?;

        let (live, _) = broadcast::channel(LIVE_CAPACITY);
        let (exit, _) = watch::channel(None);
        let inner = Arc::new(Inner {
            id,
            key: key.into(),
            command,
            interactive,
            cwd: spec.cwd,
            started_at: SystemTime::now(),
            stop_grace: spec.stop_grace,
            pid: child.process_id(),
            #[cfg(windows)]
            tree,
            #[cfg(windows)]
            stopped: std::sync::atomic::AtomicBool::new(false),
            output: Mutex::new(Output {
                screen: Screen::new(rows, cols, spec.limits.max_lines),
                scrollback: Scrollback::new(spec.limits),
                live: Some(live),
                cleared: watch::channel(0).0,
            }),
            master: Mutex::new(Some(pair.master)),
            writer: Mutex::new(writer),
            exit,
            activity: Notify::new(),
            #[cfg(not(windows))]
            program: Mutex::new(None),
            urls: Mutex::new(Vec::new()),
        });

        let (drained_tx, drained_rx) = mpsc::channel::<()>();
        tracing::debug!(target: "ot_timing", hop = "pty.spawned", pid = child.process_id());
        let reading = Arc::clone(&inner);
        tokio::task::spawn_blocking(move || {
            let mut buf = [0u8; 8192];
            #[cfg(windows)]
            let mut question = crate::windows::CursorQuestion::default();
            // EOF, or EIO once the child is gone: either way the output is over.
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                // Plan a80e5bd0: where the time goes between a keystroke and its echo.
                tracing::debug!(target: "ot_timing", hop = "pty.read", bytes = n);
                let printed = &buf[..n];
                #[cfg(windows)]
                let printed = &*question.answer(printed, || {
                    let mut writer = lock(&reading.writer);
                    writer
                        .write_all(crate::windows::CURSOR_AT_HOME)
                        .and_then(|()| writer.flush())
                });
                if printed.is_empty() {
                    continue;
                }
                let chunk: Arc<[u8]> = Arc::from(printed);
                reading.activity.notify_one();
                let mut out = lock(&reading.output);
                out.screen.feed(&chunk);
                out.scrollback.push(&chunk);
                // No receivers is fine: the screen has it.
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
            #[cfg(windows)]
            let status = if waiting.stopped.load(Ordering::SeqCst) {
                ExitStatus::Signal("Terminated".to_owned())
            } else {
                status
            };
            // A Windows console ends its output only when it is closed, once all of it was read.
            #[cfg(windows)]
            drop(lock(&waiting.master).take());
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
        // No answer (the PTY is closing) reads as idle.
        #[cfg(windows)]
        return matches!(self.foreground(), Foreground::Job { .. });
        #[cfg(not(windows))]
        {
            let Some(shell) = self.inner.pid.and_then(|p| i32::try_from(p).ok()) else {
                return false;
            };
            // The shell is a session leader (portable-pty calls setsid), so its pid is its group id.
            self.foreground_leader()
                .is_some_and(|foreground| foreground != shell)
        }
    }

    /// The process group in the PTY's foreground. `None` when the PTY gives no answer.
    #[cfg(unix)]
    fn foreground_leader(&self) -> Option<i32> {
        lock(&self.inner.master).as_ref()?.process_group_leader()
    }

    /// The title the program set with OSC 0 or 2 (a shell's prompt, vim, ssh); `None` when it set
    /// none, reset it, or cleared it.
    #[must_use]
    pub fn title(&self) -> Option<String> {
        lock(&self.inner.output).screen.title()
    }

    /// The name of the program in the foreground of an interactive shell (`vim`, `cargo`): the
    /// name of its [`Foreground::Job`]. `None` for a command terminal, an idle shell, an ended
    /// terminal, or when the name cannot be read.
    #[must_use]
    pub fn foreground_program(&self) -> Option<String> {
        if !self.inner.interactive {
            return None;
        }
        match self.foreground() {
            Foreground::Job { name, .. } => name,
            Foreground::Shell | Foreground::Unknown => None,
        }
    }

    /// Who holds the PTY's foreground: the shell itself, or a job it started. The foreground process
    /// group (`tcgetpgrp` on the master) is compared with the shell's pid; the shell is a session
    /// leader (portable-pty calls setsid), so its pid is its group id. A job is named by its group
    /// leader's executable name. [`Foreground::Unknown`] once the terminal exited, when it has no pid,
    /// or when the PTY gives no answer.
    ///
    /// A Windows console has no foreground group. There the job is a program the shell started that
    /// still runs, in the background too.
    #[cfg(windows)]
    #[must_use]
    pub fn foreground(&self) -> Foreground {
        match (&self.inner.tree, self.inner.pid) {
            (Some(tree), Some(shell)) if self.is_running() => {
                crate::windows::foreground(shell, tree.members())
            }
            _ => Foreground::Unknown,
        }
    }

    /// Who holds the PTY's foreground: the shell itself, or a job it started. The foreground process
    /// group (`tcgetpgrp` on the master) is compared with the shell's pid; the shell is a session
    /// leader (portable-pty calls setsid), so its pid is its group id. A job is named by its group
    /// leader's executable name. [`Foreground::Unknown`] once the terminal exited, when it has no pid,
    /// or when the PTY gives no answer.
    #[cfg(not(windows))]
    #[must_use]
    pub fn foreground(&self) -> Foreground {
        if !self.is_running() {
            return Foreground::Unknown;
        }
        let Some(shell) = self.inner.pid.and_then(|p| i32::try_from(p).ok()) else {
            return Foreground::Unknown;
        };
        let Some(leader) = self.foreground_leader() else {
            return Foreground::Unknown;
        };
        if leader == shell {
            return Foreground::Shell;
        }
        let Ok(pid) = u32::try_from(leader) else {
            return Foreground::Unknown;
        };
        let mut last = lock(&self.inner.program);
        let name = match last.as_ref() {
            Some((cached, name)) if *cached == leader => name.clone(),
            _ => {
                let name = process_name(leader);
                // Read between the shell's fork and the job's exec, the name is still the shell's
                // (or unreadable); caching it would pin that name for the job's whole life. The
                // shell is asked for its own name rather than trusting its path: macOS's `/bin/sh`
                // execs `bash`.
                if name.is_some() && name != process_name(shell) {
                    *last = Some((leader, name.clone()));
                }
                name
            }
        };
        Foreground::Job { pid, name }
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

    /// The screen and the live stream, atomically: the receiver is created while the output lock
    /// is held, and the reader thread parses and broadcasts under that same lock, so the snapshot
    /// and the receiver neither miss nor repeat a byte.
    #[must_use]
    pub fn attach(&self) -> Attach {
        self.attach_from(None)
    }

    /// [`Terminal::attach`] for a reader that holds everything printed before offset `from`: it
    /// gets the raw bytes after it while the [`Scrollback`] still keeps them all, and the rendered
    /// screen otherwise.
    #[must_use]
    pub fn attach_from(&self, from: Option<u64>) -> Attach {
        let out = lock(&self.inner.output);
        let live = match &out.live {
            Some(tx) => tx.subscribe(),
            // Finished: hand back a receiver that is already closed.
            None => broadcast::channel(1).1,
        };
        let cleared = out.cleared.subscribe();
        let end = out.scrollback.end();
        if let Some((start, bytes)) = from.and_then(|f| Some((f, out.scrollback.since(f)?))) {
            return Attach {
                snapshot: bytes,
                start: Some(start),
                end,
                live,
                cleared,
            };
        }
        let snapshot = out.screen.snapshot();
        tracing::debug!(target: "ot_timing", hop = "pty.snapshot", bytes = snapshot.len());
        Attach {
            snapshot,
            start: None,
            end,
            live,
            cleared,
        }
    }

    /// Clears the terminal as macOS Terminal's ⌘K does: drops the history and every row above the
    /// cursor's, moving the cursor's row to the top, and empties the raw [`Scrollback`] (its
    /// offsets go on), so neither a later attach, [`Terminal::search`] nor
    /// [`Terminal::read_screen`] finds the cleared lines. Every [`Attach::cleared`] then changes.
    /// On the alternate screen it does nothing and returns [`Clear::AltScreen`].
    pub fn clear(&self) -> Clear {
        let mut out = lock(&self.inner.output);
        if !out.screen.clear() {
            return Clear::AltScreen;
        }
        out.scrollback.clear();
        out.cleared.send_modify(|n| *n += 1);
        Clear::Cleared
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

    /// Resizes the terminal, and its parsed screen with it.
    ///
    /// # Errors
    /// [`TerminalError::Io`] if the PTY refuses; the parsed screen keeps its size then.
    pub fn resize(&self, rows: u16, cols: u16) -> Result<(), TerminalError> {
        lock(&self.inner.master)
            .as_ref()
            .ok_or(TerminalError::Exited)?
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(io_err)?;
        lock(&self.inner.output).screen.resize(rows, cols);
        Ok(())
    }

    /// Searches the scrollback and the screen for the regex `query`; see [`crate::SearchHit`] for
    /// the coordinates. Holds the output lock while it scans, so the match count is capped
    /// (`max_matches`, at most [`crate::MAX_SEARCH_MATCHES`]).
    ///
    /// # Errors
    /// [`TerminalError::InvalidQuery`] when `query` is not a valid regular expression.
    pub fn search(
        &self,
        query: &str,
        case_sensitive: bool,
        max_matches: usize,
    ) -> Result<crate::SearchResult, TerminalError> {
        self.with_screen(|screen| crate::search::run(screen, query, case_sensitive, max_matches))
    }

    /// The visible rows, and the last `scrollback` lines of history above them, as plain text; see
    /// [`crate::ScreenText`]. `scrollback` is capped at the history kept.
    pub fn read_screen(&self, scrollback: usize) -> crate::ScreenText {
        self.with_screen(|screen| crate::read::read(screen, scrollback))
    }

    /// The local URLs it printed (a dev server's `http://localhost:5173/`, see [`crate::links`]),
    /// oldest first, at most [`crate::MAX_LOCAL_URLS`]. Each call reads the screen and the last
    /// lines above it and adds what is new, so a URL stays listed after it scrolls away, for as
    /// long as the terminal runs. Empty once it exited.
    #[must_use]
    pub fn local_urls(&self) -> Vec<String> {
        if !self.is_running() {
            lock(&self.inner.urls).clear();
            return Vec::new();
        }
        let found = self.with_screen(crate::links::scan);
        let mut urls = lock(&self.inner.urls);
        crate::links::merge(&mut urls, found);
        urls.clone()
    }

    /// Runs `f` on the parsed screen, under the lock the reader feeds it under.
    pub(crate) fn with_screen<R>(&self, f: impl FnOnce(&Screen) -> R) -> R {
        f(&lock(&self.inner.output).screen)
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
    /// exited. A terminal that already exited just returns its status. Windows has no such signals:
    /// there everything it started is ended at once.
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

    #[cfg(windows)]
    fn signal(&self, _: Sig) {
        if let Some(tree) = &self.inner.tree {
            self.inner.stopped.store(true, Ordering::SeqCst);
            tree.kill();
        }
    }
}

#[derive(Clone, Copy)]
enum Sig {
    Hup,
    Term,
    Kill,
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::index::{Column, Line};

    use super::*;

    fn spec(command: &str) -> TerminalSpec {
        let mut spec = TerminalSpec::new(command, std::env::temp_dir());
        spec.shell = Some(ot_platform::shell::sh_here());
        spec.env = spec_env();
        spec.size = Some((5, 20));
        spec
    }

    /// A login shell reads the profile; a home with none keeps its output off the screen.
    fn spec_env() -> BTreeMap<String, String> {
        let home = std::env::temp_dir().to_string_lossy().into_owned();
        let mut env = BTreeMap::from([("HOME".to_owned(), home)]);
        if cfg!(windows) {
            for name in ["PATH", "SystemRoot", "TEMP"] {
                env.extend(std::env::var(name).map(|value| (name.to_owned(), value)));
            }
        } else {
            env.insert("PATH".to_owned(), "/usr/bin:/bin".to_owned());
        }
        env
    }

    fn row(t: &Terminal, line: i32) -> String {
        t.with_screen(|s| {
            let grid = s.term().grid();
            (0..grid.columns())
                .map(|c| grid[Line(line)][Column(c)].c)
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
    }

    #[tokio::test]
    async fn the_screen_holds_what_the_pty_printed() {
        let t = Terminal::spawn("k", spec("printf 'one\\ntwo'")).expect("spawn");
        assert!(t.wait_exit().await.success());
        assert_eq!(
            (row(&t, 0), row(&t, 1)),
            ("one".to_owned(), "two".to_owned())
        );
    }

    #[tokio::test]
    async fn search_reads_the_live_screen_and_its_history() {
        // A 5-row screen: the first lines scroll into history.
        let t = Terminal::spawn("k", spec("for i in 1 2 3 4 5 6 7 8; do echo line$i; done"))
            .expect("spawn");
        assert!(t.wait_exit().await.success());
        let r = t.search("LINE[2-7]", false, 100).expect("search");
        assert_eq!(r.hits.len(), 6);
        assert_eq!(r.hits[0].text, "line2");
        assert!(t.search("LINE", true, 100).expect("search").hits.is_empty());
        assert!(matches!(
            t.search("[", false, 10),
            Err(TerminalError::InvalidQuery(_))
        ));
    }

    #[tokio::test]
    async fn read_screen_returns_the_rows_and_asked_for_history() {
        let t = Terminal::spawn("k", spec("for i in 1 2 3 4 5 6 7 8; do echo line$i; done"))
            .expect("spawn");
        assert!(t.wait_exit().await.success());
        let screen = t.read_screen(0);
        assert_eq!(screen.rows, 5);
        assert_eq!(screen.lines.len(), 5);
        assert!(screen.lines.iter().any(|l| l == "line8"));
        assert!(!screen.lines.iter().any(|l| l == "line1"));
        let more = t.read_screen(100);
        assert_eq!(more.lines.first().map(String::as_str), Some("line1"));
        assert_eq!(more.lines.len(), 5 + more.scrollback_lines as usize);
    }

    #[tokio::test]
    async fn clear_drops_what_is_above_the_cursor_everywhere() {
        let t = Terminal::spawn(
            "k",
            spec("for i in 1 2 3 4 5 6 7 8; do echo line$i; done; printf 'prompt'"),
        )
        .expect("spawn");
        assert!(t.wait_exit().await.success());
        let before = t.attach();
        let end = before.end;
        assert_eq!(t.clear(), Clear::Cleared);
        assert!(
            before.cleared.has_changed().unwrap_or(false),
            "a live reader is told"
        );

        let screen = t.read_screen(100);
        assert_eq!(screen.scrollback_lines, 0);
        assert_eq!(screen.lines, ["prompt", "", "", "", ""]);
        assert_eq!((screen.cursor_row, screen.cursor_col), (0, 6));
        assert!(
            t.search("line", false, 100)
                .expect("search")
                .hits
                .is_empty()
        );

        let snapshot = t.attach();
        let text = String::from_utf8_lossy(&snapshot.snapshot).into_owned();
        assert!(
            text.contains("prompt") && !text.contains("line"),
            "{text:?}"
        );
        assert_eq!(snapshot.end, end, "offsets go on");
        assert!(!snapshot.cleared.has_changed().unwrap_or(true));

        for from in [0, end - 1, end] {
            let again = t.attach_from(Some(from));
            assert_eq!(again.start, None, "from {from}: the rendered screen");
            assert!(!String::from_utf8_lossy(&again.snapshot).contains("line"));
        }
    }

    #[tokio::test]
    async fn clear_leaves_the_alternate_screen_alone() {
        let t = Terminal::spawn("k", spec("echo line1; printf '\\033[?1049hvim'; sleep 5"))
            .expect("spawn");
        for _ in 0..200 {
            if t.read_screen(0).lines.iter().any(|l| l == "vim") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let attach = t.attach();
        assert_eq!(t.clear(), Clear::AltScreen);
        assert!(!attach.cleared.has_changed().unwrap_or(true));
        let screen = t.read_screen(0);
        assert!(screen.alt_screen && screen.lines[1] == "vim", "{screen:?}");
        t.stop().await;
    }

    #[tokio::test]
    async fn resize_reaches_the_screen() {
        let t = Terminal::spawn("k", spec("sleep 5")).expect("spawn");
        t.resize(10, 40).expect("resize");
        let (rows, cols) =
            t.with_screen(|s| (s.term().grid().screen_lines(), s.term().grid().columns()));
        assert_eq!((rows, cols), (10, 40));
        t.stop().await;
    }

    fn shell_spec() -> TerminalSpec {
        let mut spec = TerminalSpec::interactive(std::env::temp_dir());
        spec.shell_args = vec!["-l".to_owned(), "-i".to_owned()];
        spec.shell = Some(ot_platform::shell::sh_here());
        spec.env = spec_env();
        spec.size = Some((5, 40));
        spec
    }

    async fn wait_for(t: &Terminal, want: impl Fn(&Foreground) -> bool) -> Foreground {
        for _ in 0..200 {
            let now = t.foreground();
            if want(&now) {
                return now;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        t.foreground()
    }

    /// A login shell's `argv[0]` is `-zsh`; the name read is still the program's, `zsh`.
    #[cfg(unix)]
    #[test]
    fn process_name_is_the_programs_name_for_a_login_shell() {
        use std::os::unix::process::CommandExt as _;
        for (program, arg0) in [("/bin/sleep", "sleep"), ("/bin/sh", "-sh")] {
            let mut child = std::process::Command::new(program)
                .arg0(arg0)
                .args(if program == "/bin/sh" {
                    &["-c", "sleep 5; true"][..]
                } else {
                    &["5"][..]
                })
                .spawn()
                .expect("spawn");
            let pid = i32::try_from(child.id()).expect("pid");
            let want = arg0.trim_start_matches('-');
            // Right after the fork the child still carries the test binary's name until it execs.
            let mut name = None;
            for _ in 0..200 {
                name = process_name(pid);
                if name.as_deref() == Some(want) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            child.kill().expect("kill");
            child.wait().expect("wait");
            assert_eq!(name.as_deref(), Some(want), "{program}");
        }
    }

    #[tokio::test]
    async fn foreground_follows_the_shells_job() {
        let t = Terminal::spawn("k", shell_spec()).expect("spawn");
        assert_eq!(
            wait_for(&t, |f| *f == Foreground::Shell).await,
            Foreground::Shell
        );
        t.write(b"sleep 30\n".to_vec()).await.expect("write");
        // Between the shell's fork and the job's exec the job still carries the shell's name.
        let job = wait_for(
            &t,
            |f| matches!(f, Foreground::Job { name: Some(n), .. } if n == "sleep"),
        )
        .await;
        assert!(
            matches!(&job, Foreground::Job { name: Some(n), .. } if n == "sleep"),
            "{job:?}"
        );
        assert_eq!(t.foreground_program().as_deref(), Some("sleep"));
        t.write(vec![0x03]).await.expect("interrupt");
        assert_eq!(
            wait_for(&t, |f| *f == Foreground::Shell).await,
            Foreground::Shell
        );
        t.stop().await;
        assert_eq!(t.foreground(), Foreground::Unknown);
    }
}
