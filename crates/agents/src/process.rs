//! Running an agent CLI: spawn from a [`CommandSpec`], decode stdout as it arrives, and always end
//! with exactly one [`AgentEvent::Finished`].
//!
//! A run that is dropped before it ends (a cancel, a lost lease) stops its CLI gracefully: SIGTERM
//! to the CLI's whole process group, then SIGKILL after [`STOP_GRACE`] to whatever of the group is
//! left. A CLI that is only SIGKILLed can leave its own state half written (a killed `codex exec
//! resume` kept the old read-only sandbox for the next turn), and a tool it started would outlive
//! it as an orphan.

use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use ot_trace::Ending;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot};
use tracing::Instrument as _;
use tracing::field::Empty;

use crate::{AgentDriver, AgentEvent, CommandSpec, RunRequest, Steer, child_env};

/// How much stderr is kept for the error message.
const STDERR_KEEP: usize = 64 * 1024;

/// How long a CLI sent SIGTERM has to exit before its process group is SIGKILLed.
pub const STOP_GRACE: Duration = Duration::from_secs(3);

/// What a run works for, so that whoever picks a process out of [`live_runs`] can stop it the
/// way its own screen would: by cancelling the thread's turn or the plan's run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunOwner {
    /// A thread's turn, by chat id.
    Chat(String),
    /// A plan run, by run id.
    PlanRun(String),
}

tokio::task_local! {
    static OWNER: RunOwner;
}

/// Run `future`, listing every agent CLI it starts as `owner`'s.
pub async fn owned_by<F: std::future::Future>(owner: RunOwner, future: F) -> F::Output {
    OWNER.scope(owner, future).await
}

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("could not start {program}: {source}")]
    Spawn {
        program: String,
        #[source]
        source: std::io::Error,
    },
    #[error(
        "could not start {program}: the message is too large to pass to it ({} KiB of arguments). Attach less or shorten it",
        bytes.div_ceil(1024)
    )]
    TooLarge { program: String, bytes: usize },
    #[error("workspace {} no longer exists. Edit the workspace and run again", .path.display())]
    MissingWorkspace { path: std::path::PathBuf },
    #[error("reading the agent's output: {0}")]
    Io(#[from] std::io::Error),
}

/// How the process ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Exit {
    pub code: Option<i32>,
}

/// The input side of a run whose CLI is spoken to over its stdin (a prompting Claude turn).
#[derive(Debug)]
pub struct Input {
    /// Lines written first, before anything from `later` ([`crate::AgentDriver::stdin_prelude`]).
    pub initial: Vec<String>,
    /// Lines written as they arrive ([`crate::AgentDriver::permission_response`]). The sender
    /// side going away closes stdin, so hold it for the whole run.
    pub later: mpsc::UnboundedReceiver<String>,
}

/// Write `line` and a newline, and flush.
async fn write_line(stdin: &mut ChildStdin, line: &str) -> std::io::Result<()> {
    stdin.write_all(line.as_bytes()).await?;
    stdin.write_all(b"\n").await?;
    stdin.flush().await
}

/// Feed the child's stdin: the initial lines, then each reply of the decoder and each later
/// line, until `close` fires, `later` ends, or a write fails (the child exited). Replies go
/// first, so one decoded before the run's result is written before stdin closes. Returning
/// drops, and so closes, stdin.
async fn feed_stdin(
    mut stdin: ChildStdin,
    input: Input,
    mut replies: mpsc::UnboundedReceiver<String>,
    mut close: oneshot::Receiver<()>,
) {
    let Input { initial, mut later } = input;
    for line in &initial {
        if let Err(error) = write_line(&mut stdin, line).await {
            tracing::debug!(%error, "agent stdin closed before the first lines were written");
            return;
        }
    }
    loop {
        let line = tokio::select! {
            biased;
            Some(line) = replies.recv() => line,
            line = later.recv() => {
                let Some(line) = line else { return };
                line
            }
            _ = &mut close => return,
        };
        if let Err(error) = write_line(&mut stdin, &line).await {
            tracing::debug!(%error, "agent stdin closed; dropping the line");
            return;
        }
    }
}

/// Run `spec` with `driver`'s decoder, sending every event to `events`. The process gets an
/// allowlisted environment ([`child_env`]) and a process group of its own. Stdin is closed when the
/// driver says so ([`crate::DriverTraits::close_stdin`]), so a CLI that tries to prompt fails
/// instead of hanging. Dropping the returned future stops the process: SIGTERM to its group,
/// SIGKILL after [`STOP_GRACE`].
///
/// With an `input`, stdin is a pipe instead: the initial lines are written, then each line sent
/// to `input.later`, and stdin is closed when the run's [`AgentEvent::Finished`] is decoded (the
/// CLI then exits) or when the channel ends. A write to a child that already exited is logged and
/// ends the writing; it never fails the run.
///
/// A [`crate::DriverTraits::duplex`] driver needs the request too: run it with [`run_request`].
pub async fn run(
    driver: &dyn AgentDriver,
    spec: CommandSpec,
    events: mpsc::UnboundedSender<AgentEvent>,
    input: Option<Input>,
) -> Result<Exit, RunError> {
    run_inner(driver, None, spec, events, input, None).await
}

/// [`run`] for the run of `request` that `spec` starts: the decoder is the driver's
/// [`AgentDriver::run_decoder`]. A [`crate::DriverTraits::duplex`] driver's stdin is always a
/// pipe: with no `input` its [`AgentDriver::stdin_prelude`] is written first and nothing later,
/// and every reply its decoder hands back ([`crate::Decoder::replies`]) is written as it comes.
/// Once such a run's [`AgentEvent::Finished`] is decoded, stdin closes and the CLI has
/// [`STOP_GRACE`] to exit before it is stopped.
pub async fn run_request(
    driver: &dyn AgentDriver,
    request: &RunRequest,
    spec: CommandSpec,
    events: mpsc::UnboundedSender<AgentEvent>,
    input: Option<Input>,
) -> Result<Exit, RunError> {
    run_inner(driver, Some(request), spec, events, input, None).await
}

/// [`run_request`] for a run that can be steered: each message sent to `steers` is written to the
/// CLI as soon as its decoder can take it ([`crate::Decoder::steer`]), and dropped if the run
/// ends first. It needs a stdin pipe: an `input`, or a duplex run.
pub async fn run_steerable(
    driver: &dyn AgentDriver,
    request: &RunRequest,
    spec: CommandSpec,
    events: mpsc::UnboundedSender<AgentEvent>,
    input: Option<Input>,
    steers: mpsc::UnboundedReceiver<Steer>,
) -> Result<Exit, RunError> {
    run_inner(driver, Some(request), spec, events, input, Some(steers)).await
}

async fn run_inner(
    driver: &dyn AgentDriver,
    request: Option<&RunRequest>,
    spec: CommandSpec,
    events: mpsc::UnboundedSender<AgentEvent>,
    input: Option<Input>,
    steers: Option<mpsc::UnboundedReceiver<Steer>>,
) -> Result<Exit, RunError> {
    // The driver's name only: the command's arguments and folder are content.
    let ending = Ending::new(tracing::info_span!(
        "agent_process",
        driver = driver.id(),
        outcome = Empty,
        error_code = Empty,
    ));
    let ended = run_process(driver, request, spec, events, input, steers)
        .instrument(ending.span().clone())
        .await;
    match &ended {
        // No code: a signal, recorded where it is seen, or a duplex CLI stopped after its result.
        Ok(Exit {
            code: None | Some(0),
        }) => ending.ok(),
        Ok(Exit { code: Some(code) }) => ending.error(&format!("exit_{code}")),
        Err(RunError::Spawn { .. }) => ending.error("spawn"),
        Err(RunError::TooLarge { .. }) => ending.error("too_large"),
        Err(RunError::MissingWorkspace { .. }) => ending.error("missing_workspace"),
        Err(RunError::Io(_)) => ending.error("io"),
    }
    ended
}

async fn run_process(
    driver: &dyn AgentDriver,
    request: Option<&RunRequest>,
    spec: CommandSpec,
    events: mpsc::UnboundedSender<AgentEvent>,
    input: Option<Input>,
    mut steers: Option<mpsc::UnboundedReceiver<Steer>>,
) -> Result<Exit, RunError> {
    // Declared first, so it is dropped last: after the child has been stopped, however the run
    // ends (it exits, fails to start, or the future is dropped).
    let _ended = Ended {
        driver,
        spec: &spec,
    };
    // A cwd that is gone fails the spawn with ENOENT, which reads as a missing binary.
    if let Some(cwd) = &spec.cwd
        && !cwd.exists()
    {
        return Err(RunError::MissingWorkspace { path: cwd.clone() });
    }
    // Never on a PATH the login shell is about to replace (`otd` listens before it answers).
    crate::search_path::settled().await;
    let duplex = request.map_or_else(|| driver.traits().duplex, |r| driver.duplex_for(r));
    // A duplex run with no input of the caller's still writes its prelude; nothing sends later
    // lines, and the sender is held to the end so stdin stays open until the result.
    let mut _no_later = None;
    let input = match (input, duplex) {
        (None, true) => {
            let (sender, later) = mpsc::unbounded_channel();
            _no_later = Some(sender);
            Some(Input {
                initial: request.map(|r| driver.stdin_prelude(r)).unwrap_or_default(),
                later,
            })
        }
        (input, _) => input,
    };
    let close_stdin = driver.traits().close_stdin && input.is_none();
    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .stdin(if close_stdin {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // A group of its own, so a stop reaches the tools it started too.
    #[cfg(unix)]
    command.process_group(0);
    if let Some(cwd) = &spec.cwd {
        command.current_dir(cwd);
    }
    // The environment is an allowlist, never the daemon's own: it holds OT credentials.
    let env = child_env::current(driver.host_env(), &spec.env);
    if !env.dropped.is_empty() {
        tracing::debug!(dropped = ?env.dropped, "agent environment allowlisted");
    }
    command.env_clear().envs(env.vars);
    let mut child = command.spawn().map_err(|source| {
        let program = spec.program.to_string_lossy().into_owned();
        if source.kind() == std::io::ErrorKind::ArgumentListTooLong {
            RunError::TooLarge {
                program,
                bytes: spec.args.iter().map(|arg| arg.len()).sum(),
            }
        } else {
            RunError::Spawn { program, source }
        }
    })?;
    if let Some(pid) = child.id() {
        crate::priority::yield_to_daemon(pid, cfg!(unix));
    }
    // Declared after `_ended` and before the child's own guard: the run is listed while it lives.
    let _live = child.id().map(|pid| {
        LiveGuard::register(LiveRun {
            pid,
            program: std::path::Path::new(&spec.program).file_name().map_or_else(
                || spec.program.to_string_lossy().into_owned(),
                |name| name.to_string_lossy().into_owned(),
            ),
            cwd: spec.cwd.clone(),
            owner: OWNER.try_with(Clone::clone).ok(),
        })
    });
    // Without an input side an open stdin is held, never written, until the process ends.
    let mut held_stdin = None;
    let mut close_input = None;
    let mut writer = None;
    let mut reply_to = None;
    if let Some(input) = input {
        if let Some(stdin) = child.stdin.take() {
            let (close, closed) = oneshot::channel();
            let (replies, replied) = mpsc::unbounded_channel();
            close_input = Some(close);
            reply_to = Some(replies);
            writer = Some(tokio::spawn(feed_stdin(stdin, input, replied, closed)));
        }
    } else {
        held_stdin = child.stdin.take();
    }
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let mut child = Running(Some(child));
    let (Some(stdout), Some(mut stderr)) = (stdout, stderr) else {
        return Err(RunError::Io(std::io::Error::other(
            "no stdout or stderr pipe",
        )));
    };
    let stderr_task = tokio::spawn(async move {
        let mut kept = Vec::new();
        let mut buf = [0_u8; 8192];
        while let Ok(n) = stderr.read(&mut buf).await {
            if n == 0 {
                break;
            }
            let room = STDERR_KEEP.saturating_sub(kept.len());
            kept.extend_from_slice(&buf[..n.min(room)]);
        }
        String::from_utf8_lossy(&kept).into_owned()
    });

    let mut decoder = match request {
        Some(request) => driver.run_decoder(request, &spec),
        None => driver.decoder_for(&spec),
    };
    let mut finished = false;
    let mut lines = BufReader::new(stdout).lines();
    // Messages the decoder could not take yet, oldest first.
    let mut unsent: Vec<Steer> = Vec::new();
    let mut idle = tokio::time::interval(Duration::from_secs(crate::driver::IDLE_EVERY));
    idle.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        // Lines and messages are taken in one task, so the decoder knows of every message it was
        // given before it reads the line that would end the run.
        let line = tokio::select! {
            line = lines.next_line() => line?,
            _ = idle.tick(), if !finished => {
                for event in decoder.idle() {
                    let _ = events.send(event);
                }
                continue;
            }
            steer = next_steer(&mut steers) => {
                match steer {
                    Some(steer) => unsent.push(steer),
                    None => steers = None,
                }
                if !finished {
                    send_steers(&mut *decoder, &mut unsent, reply_to.as_ref());
                }
                continue;
            }
        };
        let Some(line) = line else { break };
        let decoded = decoder.decode(&line);
        if duplex && let Some(reply_to) = &reply_to {
            for reply in decoder.replies() {
                let _ = reply_to.send(reply);
            }
        }
        for event in decoded {
            if matches!(event, AgentEvent::Finished { .. }) {
                finished = true;
                // The result is out: closing stdin is what lets the CLI exit.
                if let Some(close) = close_input.take() {
                    let _ = close.send(());
                }
            }
            let _ = events.send(event);
        }
        if finished && duplex {
            break;
        }
        if !finished {
            send_steers(&mut *decoder, &mut unsent, reply_to.as_ref());
        }
    }
    for event in decoder.at_end() {
        finished |= matches!(event, AgentEvent::Finished { .. });
        let _ = events.send(event);
    }
    // A duplex CLI (an ACP agent) has its result out and its stdin closed; one that lingers is
    // stopped after the grace rather than waited on forever.
    let status = if finished && duplex {
        let drained = tokio::time::timeout(STOP_GRACE, async {
            while let Ok(Some(_)) = lines.next_line().await {}
            child.wait().await
        })
        .await;
        match drained {
            Ok(status) => status?,
            Err(_) => {
                tracing::debug!("the agent did not exit after its result; stopping it");
                drop(child);
                if let Some(writer) = writer {
                    writer.abort();
                }
                stderr_task.abort();
                return Ok(Exit { code: None });
            }
        }
    } else {
        child.wait().await?
    };
    if let Some(writer) = writer {
        writer.abort();
    }
    drop(held_stdin);
    if status.code().is_none() {
        tracing::Span::current().record(ot_trace::ERROR_CODE, "signal");
    }
    let stderr = stderr_task.await.unwrap_or_default();
    if !finished {
        let _ = events.send(AgentEvent::Finished {
            outcome: driver.exit_without_result(status.code(), &stderr),
            result: None,
            cost_usd: None,
            turns: None,
            usage: None,
            last_call_usage: None,
            context_window: None,
        });
    }
    Ok(Exit {
        code: status.code(),
    })
}

/// The next message for the run; never, once there is no channel.
async fn next_steer(steers: &mut Option<mpsc::UnboundedReceiver<Steer>>) -> Option<Steer> {
    match steers {
        Some(steers) => steers.recv().await,
        None => std::future::pending().await,
    }
}

/// Write each message the decoder can take now, in order, stopping at the first it cannot.
fn send_steers(
    decoder: &mut dyn crate::Decoder,
    unsent: &mut Vec<Steer>,
    stdin: Option<&mpsc::UnboundedSender<String>>,
) {
    let Some(stdin) = stdin else { return };
    while let Some(steer) = unsent.first() {
        let Some(line) = decoder.steer(steer) else {
            return;
        };
        let _ = stdin.send(line);
        unsent.remove(0);
    }
}

/// Tells the driver its run ended ([`AgentDriver::run_ended`]) when dropped.
struct Ended<'a> {
    driver: &'a dyn AgentDriver,
    spec: &'a CommandSpec,
}

impl Drop for Ended<'_> {
    fn drop(&mut self) {
        self.driver.run_ended(self.spec);
    }
}

/// An agent CLI that is running now: its pid (the leader of its process group) and where it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveRun {
    pub pid: u32,
    pub program: String,
    pub cwd: Option<std::path::PathBuf>,
    /// The thread or plan run it works for; `None` for a helper run (background text).
    pub owner: Option<RunOwner>,
}

static LIVE: std::sync::Mutex<Vec<LiveRun>> = std::sync::Mutex::new(Vec::new());

/// The agent CLIs running in this process, for the host stats (`host.stats`).
pub fn live_runs() -> Vec<LiveRun> {
    LIVE.lock().map(|live| live.clone()).unwrap_or_default()
}

/// Keeps a run in [`live_runs`] until it is dropped.
struct LiveGuard(u32);

impl LiveGuard {
    fn register(run: LiveRun) -> Self {
        let pid = run.pid;
        if let Ok(mut live) = LIVE.lock() {
            live.push(run);
        }
        Self(pid)
    }
}

impl Drop for LiveGuard {
    fn drop(&mut self) {
        if let Ok(mut live) = LIVE.lock() {
            live.retain(|run| run.pid != self.0);
        }
    }
}

/// A started CLI, stopped gracefully ([`stop`]) if it is dropped before it was waited for.
struct Running(Option<Child>);

impl Running {
    async fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        let Some(child) = self.0.as_mut() else {
            return Err(std::io::Error::other("the agent was already waited for"));
        };
        let status = child.wait().await?;
        self.0 = None;
        Ok(status)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(child) = self.0.take() {
            stop(child);
        }
    }
}

/// SIGTERM to the child's process group now, and SIGKILL to what is left of the group after
/// [`STOP_GRACE`] (at once if the child exits sooner: the group may outlive its leader). Without a
/// runtime to wait on, or when it shuts down during the wait, SIGKILL at once.
fn stop(mut child: Child) {
    let Some(pid) = child.id() else {
        // Already reaped.
        return;
    };
    signal_group(pid, Signal::Term);
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        signal_group(pid, Signal::Kill);
        let _ = child.start_kill();
        return;
    };
    let stopping = Stopping::new(pid);
    runtime.spawn(async move {
        let exited = tokio::time::timeout(STOP_GRACE, child.wait()).await;
        drop(stopping);
        if exited.is_err() {
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
    });
}

/// How many process groups were told to stop and have not been sent their SIGKILL yet.
static STOPPING: AtomicUsize = AtomicUsize::new(0);

/// A process group between its SIGTERM and its SIGKILL. Dropping it sends the SIGKILL, so a
/// runtime that shuts down and drops the wait in [`stop`] leaves nothing of the group behind.
struct Stopping(u32);

impl Stopping {
    fn new(pid: u32) -> Self {
        STOPPING.fetch_add(1, Ordering::SeqCst);
        Self(pid)
    }
}

impl Drop for Stopping {
    fn drop(&mut self) {
        signal_group(self.0, Signal::Kill);
        STOPPING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Wait until no agent CLI is running or being stopped in this process, at most `limit`. For the
/// daemon's shutdown, after it dropped the runs: each CLI gets its [`STOP_GRACE`].
pub async fn wait_all_stopped(limit: Duration) {
    let _ = tokio::time::timeout(limit, async {
        // The live list first: a dropped run is counted as stopping before it leaves that list.
        while !live_runs().is_empty() || STOPPING.load(Ordering::SeqCst) > 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
}

/// Whether anything of the process group `pid` leads (or led) is still running.
#[cfg(unix)]
#[must_use]
pub fn group_alive(pid: u32) -> bool {
    i32::try_from(pid)
        .is_ok_and(|pid| nix::sys::signal::killpg(nix::unistd::Pid::from_raw(pid), None).is_ok())
}

#[cfg(not(unix))]
#[must_use]
pub fn group_alive(_pid: u32) -> bool {
    false
}

/// Stop the whole process group `child` leads (its pid is `pid`), and reap it: SIGTERM, then
/// SIGKILL to whatever is left after [`STOP_GRACE`]. Unlike the stop of a dropped agent run, the
/// grace is the whole group's, so a script under a shell that exits at once still gets to clean up.
/// Also ends what a `child` that has exited left behind.
pub async fn stop_group(pid: u32, child: &mut Child) {
    signal_group(pid, Signal::Term);
    let stopped = tokio::time::timeout(STOP_GRACE, async {
        let _ = child.wait().await;
        while group_alive(pid) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    if stopped.is_err() {
        signal_group(pid, Signal::Kill);
        let _ = child.wait().await;
    }
}

/// [`stop_group`] for a group another process started, so that nobody here can reap its leader.
/// `false` when something of it is still there after SIGKILL.
pub async fn stop_orphan_group(pid: u32) -> bool {
    for signal in [Signal::Term, Signal::Kill] {
        signal_group(pid, signal);
        let gone = tokio::time::timeout(STOP_GRACE, async {
            while group_alive(pid) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        if gone.await.is_ok() {
            return true;
        }
    }
    false
}

/// SIGKILL a process group at once, for a caller that cannot wait ([`stop_group`] otherwise).
pub fn kill_group(pid: u32) {
    signal_group(pid, Signal::Kill);
}

#[derive(Clone, Copy, Debug)]
enum Signal {
    Term,
    Kill,
}

#[cfg(unix)]
fn signal_group(pid: u32, signal: Signal) {
    use nix::sys::signal::{Signal as Nix, killpg};
    use nix::unistd::Pid;
    let Ok(pid) = i32::try_from(pid) else { return };
    let signal = match signal {
        Signal::Term => Nix::SIGTERM,
        Signal::Kill => Nix::SIGKILL,
    };
    // A group that is already gone is the common case after a clean exit, not an error.
    if let Err(error) = killpg(Pid::from_raw(pid), signal)
        && error != nix::errno::Errno::ESRCH
    {
        tracing::warn!(%error, pid, ?signal, "could not signal a process group");
    }
}

#[cfg(not(unix))]
fn signal_group(_pid: u32, _signal: Signal) {}

#[cfg(all(test, unix))]
mod tests {
    use std::path::Path;
    use std::time::Instant;

    use super::*;

    /// A shell that starts a grandchild, writes its pid and waits. `ignore_term` makes both ignore
    /// SIGTERM (an ignored signal stays ignored across exec), as a CLI that will not stop would.
    fn sleeper(dir: &Path, ignore_term: bool) -> CommandSpec {
        let trap = if ignore_term { "trap '' TERM; " } else { "" };
        CommandSpec {
            program: "sh".into(),
            args: vec![
                "-c".into(),
                format!("{trap}sleep 60 & echo $! > grandchild; wait").into(),
            ],
            cwd: Some(dir.to_path_buf()),
            env: Vec::new(),
        }
    }

    fn alive(pid: i32) -> bool {
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
    }

    async fn grandchild(dir: &Path) -> anyhow::Result<i32> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(text) = std::fs::read_to_string(dir.join("grandchild"))
                && let Ok(pid) = text.trim().parse()
            {
                return Ok(pid);
            }
            anyhow::ensure!(Instant::now() < deadline, "the grandchild never started");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn gone_within(pid: i32, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        while Instant::now() < deadline {
            if !alive(pid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        !alive(pid)
    }

    /// Start the sleeper and drop the run once its grandchild is up, as a cancel does; the
    /// grandchild's pid.
    async fn start_then_cancel(ignore_term: bool) -> anyhow::Result<i32> {
        let dir = tempfile::tempdir()?;
        let driver = crate::claude::ClaudeDriver::default();
        let (tx, _rx) = mpsc::unbounded_channel();
        let run = run(&driver, sleeper(dir.path(), ignore_term), tx, None);
        tokio::pin!(run);
        tokio::select! {
            pid = grandchild(dir.path()) => pid,
            ended = &mut run => anyhow::bail!("the run ended early: {ended:?}"),
        }
    }

    #[tokio::test]
    async fn a_cancelled_run_stops_the_whole_group_with_sigterm() -> anyhow::Result<()> {
        let pid = start_then_cancel(false).await?;
        assert!(
            gone_within(pid, STOP_GRACE - Duration::from_secs(1)).await,
            "SIGTERM reached the grandchild before the grace ran out"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_deleted_workspace_is_reported_as_the_workspace_not_the_binary() -> anyhow::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let gone = dir.path().join("social-render");
        let mut spec = sleeper(dir.path(), false);
        spec.cwd = Some(gone.clone());
        let (tx, _rx) = mpsc::unbounded_channel();
        let err = run(&crate::claude::ClaudeDriver::default(), spec, tx, None)
            .await
            .expect_err("the run must not start");
        let text = err.to_string();
        assert!(matches!(err, RunError::MissingWorkspace { .. }), "{text}");
        assert!(text.contains(&gone.display().to_string()), "{text}");
        assert!(text.contains("no longer exists"), "{text}");
        assert!(!text.contains("could not start"), "{text}");
        Ok(())
    }

    #[tokio::test]
    async fn a_cli_that_ignores_sigterm_is_killed_after_the_grace() -> anyhow::Result<()> {
        let started = Instant::now();
        let pid = start_then_cancel(true).await?;
        assert!(
            gone_within(pid, STOP_GRACE + Duration::from_secs(3)).await,
            "SIGKILL reached the group"
        );
        assert!(
            started.elapsed() >= STOP_GRACE,
            "it was given the grace first"
        );
        Ok(())
    }

    /// The daemon's shutdown: the runtime goes while the CLI still has its grace.
    #[test]
    fn a_runtime_that_shuts_down_during_the_grace_kills_the_group() -> anyhow::Result<()> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        let pid = runtime.block_on(start_then_cancel(true))?;
        assert!(alive(pid), "it ignores SIGTERM");
        runtime.shutdown_timeout(Duration::from_secs(1));
        let runtime = tokio::runtime::Runtime::new()?;
        assert!(
            runtime.block_on(gone_within(pid, Duration::from_secs(2))),
            "nothing of the group outlives the runtime"
        );
        Ok(())
    }

    #[tokio::test]
    async fn waiting_for_every_stop_sees_a_stubborn_cli_killed() -> anyhow::Result<()> {
        let pid = start_then_cancel(true).await?;
        assert!(alive(pid), "it ignores SIGTERM");
        wait_all_stopped(STOP_GRACE + Duration::from_secs(3)).await;
        assert!(
            gone_within(pid, Duration::from_secs(1)).await,
            "it was killed before the wait ended"
        );
        Ok(())
    }
}
