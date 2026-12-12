//! macOS, ADR-12: the packaged app registers `otd` as a login-item agent with SMAppService, so it
//! starts at login and launchd restarts it after a crash (KeepAlive in the bundled plist, written by
//! `cargo xtask package-dioxus`). This replaces a daemon left over from an earlier build and keeps
//! at launchd until the daemon answers on its socket. It also re-points a stale MCP registration at
//! this app's `ot-mcp` (`ot mcp repair`).
//!
//! A port of the frozen SwiftUI app's `DaemonService.swift` and `DaemonStartLogic.swift` (OT plan
//! 1859ca43 explains the schedule). It runs on its own thread, so the window never waits on it.
//! Nothing happens outside a packaged bundle (`cargo run`, `dx serve`): there is no agent to register.
//!
//! What it is doing is published two ways: to app-core as `Event::DaemonLifecycle`
//! (`ot_ui::report_daemon_lifecycle`), which draws the in-window banner and its Login Items prompt,
//! and as an [`AgentState`] the status item reads through [`handle`]. [`restart`] (the status item's
//! Restart Daemon) and [`try_again`] (the banner's Try Again) replace the start in flight.

// The ServiceManagement calls and `getuid` are FFI; each `unsafe` block says why it is sound.
#![allow(unsafe_code)]

use std::cell::Cell;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{OnceLock, mpsc};
use std::time::{Duration, Instant};

use objc2_foundation::NSString;
use objc2_service_management::{SMAppService, SMAppServiceStatus};
use ot_ui::DaemonLifecycle;
use tokio::sync::watch;

use crate::daemon_health::{AgentState, Registration};

/// The plist in `Contents/Library/LaunchAgents/`, unless `OT_DAEMON_AGENT_PLIST` names another:
/// `cargo xtask daemon-repro` installs a copy of the app with its own agent (and sets it through
/// `LSEnvironment`), so its runs never touch the installed app's daemon.
const PLIST_NAME: &str = "ai.openthrottle.otd.plist";
/// Where the bundled `otd` was last registered from, so an update is noticed: next to the socket,
/// so a copy with its own `OTD_SOCKET` keeps its own.
const STAMP_FILE: &str = "app-daemon-stamp";

fn plist_name() -> String {
    std::env::var("OT_DAEMON_AGENT_PLIST")
        .ok()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| PLIST_NAME.to_owned())
}

/// What the UI asks of the agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ask {
    /// Restart Daemon: unregister, then register again.
    Restart,
    /// The banner's Try Again: look again, kickstarting before registering anew, so a daemon that
    /// is slow but on its way is not stopped mid-start.
    TryAgain,
}

/// How the UI reaches a running agent.
pub(crate) struct Handle {
    state: watch::Receiver<AgentState>,
    asks: mpsc::Sender<Ask>,
}

impl Handle {
    /// The agent's state, current and as it changes.
    pub(crate) fn state(&self) -> watch::Receiver<AgentState> {
        self.state.clone()
    }
}

static HANDLE: OnceLock<Handle> = OnceLock::new();

/// The agent, when this is a packaged app and it started; `None` for `cargo run` and `dx serve`.
pub(crate) fn handle() -> Option<&'static Handle> {
    HANDLE.get()
}

/// Restart Daemon: replaces the start in flight. Does nothing without an agent.
pub(crate) fn restart() {
    ask(Ask::Restart);
}

/// The banner's Try Again. Does nothing without an agent.
pub(crate) fn try_again() {
    ask(Ask::TryAgain);
}

fn ask(ask: Ask) {
    if let Some(handle) = handle() {
        // The agent thread is gone only if it panicked; nothing to restart then.
        let _ = handle.asks.send(ask);
    }
}

/// Open System Settings › Login Items, where the user allows the login item.
pub(crate) fn open_login_items() {
    // SAFETY: a class method with no arguments that only opens System Settings.
    unsafe { SMAppService::openSystemSettingsLoginItems() };
}

/// Start the daemon (and repair the MCP registration) in the background, when this is a packaged
/// app. Returns at once.
pub(crate) fn start(home: &Path) {
    let Some(bundle) = packaged_bundle() else {
        return;
    };
    let home = home.to_path_buf();
    let (state_tx, state) = watch::channel(AgentState {
        registration: Registration::NotRegistered,
        lifecycle: None,
    });
    let (asks, asks_rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("daemon-agent".to_owned())
        .spawn(move || {
            let agent = Agent::new(&bundle, &home, state_tx, asks_rx);
            agent.refresh();
            repair_mcp(&bundle);
            agent.serve();
        });
    match spawned {
        Ok(_) => {
            let _ = HANDLE.set(Handle { state, asks });
        }
        Err(err) => eprintln!("ot-app: could not start the daemon thread: {err}"),
    }
}

/// The `.app` this executable runs from, when it carries the login-item plist.
fn packaged_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    // <bundle>/Contents/MacOS/<exe>
    let bundle = exe.parent()?.parent()?.parent()?.to_path_buf();
    bundle
        .join("Contents/Library/LaunchAgents")
        .join(plist_name())
        .is_file()
        .then_some(bundle)
}

/// `ot mcp repair`: re-point an MCP entry that names another copy of the app at this one's
/// `ot-mcp`. It never creates an entry or touches a customised one.
fn repair_mcp(bundle: &Path) {
    let ot = bundle.join("Contents/MacOS/ot");
    match Command::new(&ot)
        .args(["mcp", "repair"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output()
    {
        Ok(out) if out.status.success() => {}
        Ok(out) => eprintln!(
            "ot-app: ot mcp repair failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ),
        Err(err) => eprintln!("ot-app: could not run {}: {err}", ot.display()),
    }
}

/// Why a start begins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reason {
    Launch,
    Restart,
    TryAgain,
}

struct Agent {
    service: objc2::rc::Retained<SMAppService>,
    /// The launchd label, from the plist's name.
    label: String,
    socket: PathBuf,
    otd: PathBuf,
    stamp_file: PathBuf,
    state: watch::Sender<AgentState>,
    asks: mpsc::Receiver<Ask>,
    /// An ask that arrived mid-start: the start returns, and this one begins.
    pending: Cell<Option<Ask>>,
}

impl Agent {
    fn new(
        bundle: &Path,
        home: &Path,
        state: watch::Sender<AgentState>,
        asks: mpsc::Receiver<Ask>,
    ) -> Self {
        let plist = plist_name();
        let name = NSString::from_str(&plist);
        // SAFETY: `agentServiceWithPlistName:` only reads the name; the plist is in this bundle.
        let service = unsafe { SMAppService::agentServiceWithPlistName(&name) };
        let socket = std::env::var_os("OTD_SOCKET")
            .map_or_else(|| home.join(".openthrottle/apex/otd.sock"), PathBuf::from);
        Self {
            service,
            label: plan::label(&plist).to_owned(),
            stamp_file: socket.with_file_name(STAMP_FILE),
            socket,
            otd: bundle.join("Contents/MacOS/otd"),
            state,
            asks,
            pending: Cell::new(None),
        }
    }

    /// Start at launch, then once more for every ask, for as long as the app runs.
    fn serve(&self) {
        let mut reason = Reason::Launch;
        loop {
            self.run(reason);
            let ask = match self.pending.take() {
                Some(ask) => ask,
                None => match self.asks.recv() {
                    Ok(ask) => ask,
                    // The app is going away.
                    Err(_) => return,
                },
            };
            reason = match ask {
                Ask::Restart => Reason::Restart,
                Ask::TryAgain => Reason::TryAgain,
            };
        }
    }

    /// Whether an ask has replaced this start.
    fn replaced(&self) -> bool {
        if self.pending.get().is_some() {
            return true;
        }
        match self.asks.try_recv() {
            Ok(ask) => {
                self.pending.set(Some(ask));
                true
            }
            Err(_) => false,
        }
    }

    /// Publish what the agent is doing, to the status item and to app-core.
    fn set(&self, lifecycle: DaemonLifecycle) {
        let changed = self.state.send_if_modified(|state| {
            if state.lifecycle.as_ref() == Some(&lifecycle) {
                return false;
            }
            state.lifecycle = Some(lifecycle.clone());
            true
        });
        if changed {
            ot_ui::report_daemon_lifecycle(lifecycle);
        }
    }

    fn set_registration(&self, registration: Registration) {
        self.state.send_if_modified(|state| {
            if state.registration == registration {
                return false;
            }
            state.registration = registration;
            true
        });
    }

    /// Read the login item's status again (which clears a failed registration's reason).
    fn refresh(&self) {
        self.set_registration(registration(self.status()));
    }

    fn status(&self) -> SMAppServiceStatus {
        // SAFETY: a property read.
        unsafe { self.service.status() }
    }

    /// Bring the daemon up and keep at it until it answers or an ask replaces this start.
    fn run(&self, reason: Reason) {
        let registered = match reason {
            Reason::Restart => {
                self.set(DaemonLifecycle::Starting);
                self.unregister();
                self.register();
                true
            }
            Reason::TryAgain => {
                self.set(DaemonLifecycle::Starting);
                self.refresh();
                false
            }
            Reason::Launch if self.status() != SMAppServiceStatus::Enabled => {
                // First launch: register the agent once.
                self.set(DaemonLifecycle::Registering);
                self.register();
                true
            }
            Reason::Launch if self.daemon_changed() => {
                // An update replaced `Contents/MacOS/otd` on disk, but launchd keeps running the
                // old process (or, after a move from the SwiftUI app, another bundle's): restart it.
                self.set(DaemonLifecycle::Updating);
                self.unregister();
                self.register();
                true
            }
            Reason::Launch => {
                // The usual launch: the daemon has been running since login.
                self.set(DaemonLifecycle::Starting);
                false
            }
        };
        self.until_answered(registered);
    }

    /// Nudge launchd, round after round, until the daemon answers. Registering is not proof it
    /// runs: after an update launchd can hold a job pinned to the old build's login-item record
    /// while `status` reads enabled.
    fn until_answered(&self, mut registered: bool) {
        let began = Instant::now();
        let mut round = 0;
        // Whether a kickstart or a re-register ran, so the answer names the process that answered.
        let mut recovered = false;
        loop {
            for step in plan::steps(round, registered) {
                if self.replaced() {
                    return;
                }
                if self.status() == SMAppServiceStatus::RequiresApproval {
                    eprintln!("ot-app: allow OpenThrottle in System Settings › Login Items");
                    self.until_approved();
                    continue;
                }
                match step {
                    plan::Step::Wait(seconds) => {
                        if self.answers_within(Duration::from_secs_f64(seconds)) {
                            let pid = if recovered {
                                launchd_pid(&self.label)
                                    .map(|pid| format!(", pid {pid}"))
                                    .unwrap_or_default()
                            } else {
                                String::new()
                            };
                            eprintln!(
                                "ot-app: the daemon answered after {:?}, round {round}{pid}",
                                began.elapsed()
                            );
                            self.refresh();
                            self.set(DaemonLifecycle::Running);
                            return;
                        }
                    }
                    plan::Step::Kickstart => {
                        let pid = launchd_pid(&self.label);
                        eprintln!("{}", plan::recovery_line(step, round, began.elapsed(), pid));
                        kickstart(&self.label);
                        recovered = true;
                    }
                    plan::Step::Reregister => {
                        let pid = launchd_pid(&self.label);
                        eprintln!("{}", plan::recovery_line(step, round, began.elapsed(), pid));
                        self.unregister();
                        // A process launchd still ran was stopped, and its runs with it.
                        if let Some(pid) = pid {
                            ot_ui::report_daemon_replaced(pid);
                        }
                        self.register();
                        registered = true;
                        recovered = true;
                    }
                }
            }
            round += 1;
        }
    }

    /// While the login item waits on the user, registering again would only repeat the system's
    /// notification. Returns once it is allowed, the daemon answers, or an ask replaces the start.
    fn until_approved(&self) {
        self.set(DaemonLifecycle::NeedsApproval);
        self.set_registration(Registration::RequiresApproval);
        loop {
            if self.answers_within(Duration::from_secs_f64(plan::APPROVAL_POLL)) || self.replaced()
            {
                return;
            }
            if self.status() != SMAppServiceStatus::RequiresApproval {
                eprintln!("ot-app: the login item was allowed");
                self.set(DaemonLifecycle::Starting);
                self.refresh();
                return;
            }
        }
    }

    /// Whether the daemon accepts a connection within `limit`, looking every 100 ms. A socket file
    /// a dead daemon left behind refuses the connection. Gives up early when an ask replaces the
    /// start.
    fn answers_within(&self, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        loop {
            if std::os::unix::net::UnixStream::connect(&self.socket).is_ok() {
                return true;
            }
            if Instant::now() >= deadline || self.replaced() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn register(&self) {
        // SAFETY: registers the agent whose plist is in this bundle.
        if let Err(err) = unsafe { self.service.registerAndReturnError() } {
            // It fails while approval is pending; the status says so and the loop waits for it.
            if self.status() != SMAppServiceStatus::RequiresApproval {
                let reason = err.localizedDescription().to_string();
                eprintln!("ot-app: registering the daemon failed: {reason}");
                self.set_registration(Registration::Failed(reason.clone()));
                self.set(DaemonLifecycle::Failed { reason });
                return;
            }
        }
        self.record_stamp();
        self.refresh();
    }

    fn unregister(&self) {
        // SAFETY: unregisters this bundle's agent; a failure only means it was not registered.
        if let Err(err) = unsafe { self.service.unregisterAndReturnError() } {
            eprintln!(
                "ot-app: unregistering the daemon: {}",
                err.localizedDescription()
            );
        }
    }

    /// Whether the bundled `otd` is not the one last registered. With no stamp yet (the first
    /// launch of this app) it counts as changed, which restarts a daemon another build started.
    fn daemon_changed(&self) -> bool {
        let recorded = std::fs::read_to_string(&self.stamp_file).ok();
        stamp(&self.otd).is_some_and(|now| recorded.as_deref() != Some(now.as_str()))
    }

    fn record_stamp(&self) {
        if let Some(now) = stamp(&self.otd) {
            if let Some(dir) = self.stamp_file.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&self.stamp_file, now);
        }
    }
}

/// The login item's status, for the status item.
fn registration(status: SMAppServiceStatus) -> Registration {
    match status {
        SMAppServiceStatus::Enabled => Registration::Enabled,
        SMAppServiceStatus::RequiresApproval => Registration::RequiresApproval,
        SMAppServiceStatus::NotFound => Registration::NotFound,
        _ => Registration::NotRegistered,
    }
}

/// Identifies the bundled `otd` file: replacing it (any update) changes its inode, and a rebuild
/// its size or modification time.
fn stamp(otd: &Path) -> Option<String> {
    let meta = std::fs::metadata(otd).ok()?;
    Some(format!("{}-{}-{}", meta.ino(), meta.size(), meta.mtime()))
}

/// `launchctl kickstart`: start the job now if launchd has it and it is not running, which is all a
/// daemon stopped with `ot daemon stop` needs. Cut short: on a job that keeps failing, launchctl
/// blocks until the job's ThrottleInterval lets it try.
fn kickstart(label: &str) {
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    let target = format!("gui/{uid}/{label}");
    let mut child = match Command::new("/bin/launchctl")
        .args(["kickstart", &target])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(err) => {
            eprintln!("ot-app: launchctl kickstart could not start: {err}");
            return;
        }
    };
    // Read on a thread so a launchctl that never exits cannot hold this one past the deadline.
    let (sent, said) = mpsc::channel();
    if let Some(mut stderr) = child.stderr.take() {
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = std::io::Read::read_to_string(&mut stderr, &mut text);
            let _ = sent.send(text);
        });
    }
    let stderr = || {
        said.recv_timeout(Duration::from_millis(200))
            .map(|text| text.trim().to_owned())
            .unwrap_or_default()
    };
    let deadline = Instant::now() + Duration::from_secs_f64(plan::KICKSTART_LIMIT);
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                eprintln!("ot-app: launchctl kickstart exited with {status}");
                return;
            }
            Ok(Some(status)) => {
                eprintln!(
                    "ot-app: launchctl kickstart exited with {status}: {}",
                    stderr()
                );
                return;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(err) => {
                eprintln!("ot-app: launchctl kickstart: {err}");
                break;
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    eprintln!(
        "ot-app: launchctl kickstart cut short after {}s: {}",
        plan::KICKSTART_LIMIT,
        stderr()
    );
}

/// The pid launchd runs the job `label` as, from `launchctl print`; `None` when the job is not
/// running, launchd does not have it, or launchctl fails or overruns [`plan::KICKSTART_LIMIT`].
fn launchd_pid(label: &str) -> Option<u32> {
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    let target = format!("gui/{uid}/{label}");
    let mut child = Command::new("/bin/launchctl")
        .args(["print", &target])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // Read on a thread so a launchctl that never exits cannot hold this one past the deadline.
    let mut stdout = child.stdout.take()?;
    let (sent, output) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = std::io::Read::read_to_string(&mut stdout, &mut text);
        let _ = sent.send(text);
    });
    let print = output
        .recv_timeout(Duration::from_secs_f64(plan::KICKSTART_LIMIT))
        .ok();
    if print.is_none() {
        let _ = child.kill();
    }
    let status = child.wait().ok()?;
    if !status.success() {
        return None;
    }
    plan::launchd_pid(&print?)
}

/// What to try next while the daemon does not answer; pure, so it is tested here.
mod plan {
    use std::time::Duration;

    /// One step of a round.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub(super) enum Step {
        /// Give launchd this many seconds, looking for the daemon throughout.
        Wait(f64),
        /// Ask launchd to start the job now.
        Kickstart,
        /// Unregister the login item and register it again: the only thing that replaces a job
        /// launchd holds against a login-item record macOS has since thrown away.
        Reregister,
    }

    /// How long each round waits before registering again. A round must outlast the agent's
    /// ThrottleInterval (1 s in the bundled plist), hence the first two; the third outlasts
    /// launchd's default of 10 s.
    const WAITS: [f64; 7] = [1.5, 2.5, 11.0, 5.0, 11.0, 15.0, 30.0];
    /// How long a kickstarted daemon gets before the login item is registered again.
    const KICKSTART_WAIT: f64 = 3.0;
    /// How long `launchctl kickstart` itself may take.
    pub(super) const KICKSTART_LIMIT: f64 = 2.0;
    /// How often to look while the user has yet to allow the login item.
    pub(super) const APPROVAL_POLL: f64 = 2.0;

    /// The wait of round `round`; the last one repeats.
    pub(super) fn wait(round: usize) -> f64 {
        WAITS[round.min(WAITS.len() - 1)]
    }

    /// The steps of round `round`. When this start has not registered yet (a launch that found
    /// the agent enabled and current), the daemon may only be stopped: kickstart before replacing.
    pub(super) fn steps(round: usize, registered: bool) -> Vec<Step> {
        let wait = Step::Wait(wait(round));
        if registered {
            vec![wait, Step::Reregister]
        } else {
            vec![
                wait,
                Step::Kickstart,
                Step::Wait(KICKSTART_WAIT),
                Step::Reregister,
            ]
        }
    }

    /// The launchd label of the agent whose plist is `plist`.
    pub(super) fn label(plist: &str) -> &str {
        plist.strip_suffix(".plist").unwrap_or(plist)
    }

    /// The pid in `launchctl print gui/<uid>/<label>` output: its top-level `pid = N` line, which
    /// launchd prints only while the job runs. Nested blocks (endpoints, coalitions) are skipped.
    pub(super) fn launchd_pid(print: &str) -> Option<u32> {
        print.lines().find_map(|line| {
            let field = line.strip_prefix('\t')?;
            if field.starts_with(char::is_whitespace) {
                return None;
            }
            field.strip_prefix("pid = ")?.trim().parse().ok()
        })
    }

    /// The line supervision logs before it kickstarts or re-registers the daemon because its
    /// socket did not answer, naming the process launchd still ran, if any.
    pub(super) fn recovery_line(
        step: Step,
        round: usize,
        elapsed: Duration,
        pid: Option<u32>,
    ) -> String {
        let doing = match step {
            Step::Wait(_) => "waiting",
            Step::Kickstart => "kickstarting it",
            Step::Reregister => "re-registering",
        };
        let process = match (pid, step) {
            (Some(pid), Step::Reregister) => {
                format!("launchd still runs pid {pid}, which this stops")
            }
            (Some(pid), _) => format!("launchd still runs pid {pid}"),
            (None, _) => "launchd had no running process".to_owned(),
        };
        format!(
            "ot-app: the daemon did not answer on its socket after {:.1}s (round {round}): {doing}; {process}",
            elapsed.as_secs_f64()
        )
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// `launchctl print gui/501/ai.openthrottle.otd` while otd runs, trimmed.
        const RUNNING: &str = "gui/501/ai.openthrottle.otd = {
\tactive count = 1
\tpath = (submitted by smd.371)
\ttype = Submitted
\tmanaged_by = com.apple.xpc.ServiceManagement
\tstate = running

\tdomain = gui/501 [100020]
\tminimum runtime = 1
\texit timeout = 5
\truns = 1
\tpid = 20035
\timmediate reason = speculative
\tlast exit code = (never exited)

\tresource coalition = {
\t\tID = 18116
\t\ttype = resource
\t\tstate = active
\t}

\tjob state = running
}
";

        /// `launchctl print` of a job launchd holds but does not run, trimmed.
        const NOT_RUNNING: &str = "gui/501/com.apple.quicklook = {
\tactive count = 0
\tpath = /System/Library/LaunchAgents/com.apple.quicklook.plist
\ttype = LaunchAgent
\tstate = not running

\texit timeout = 5
\tlast exit code = 0

\tendpoints = {
\t\t\"com.apple.quicklookd.xpc\" = {
\t\t\tport = 0x0
\t\t\tactive = 0
\t\t}
\t}
}
";

        #[test]
        fn a_running_job_prints_its_pid() {
            assert_eq!(launchd_pid(RUNNING), Some(20035));
        }

        #[test]
        fn a_job_that_is_not_running_has_no_pid() {
            assert_eq!(launchd_pid(NOT_RUNNING), None);
            assert_eq!(launchd_pid("\t\tpid = 7\n"), None);
        }

        #[test]
        fn empty_or_garbage_output_has_no_pid() {
            assert_eq!(launchd_pid(""), None);
            assert_eq!(
                launchd_pid(
                    "Bad request.\nCould not find service \"nope\" in domain for user gui: 501\n"
                ),
                None
            );
            assert_eq!(launchd_pid("\tpid = soon\n"), None);
        }

        #[test]
        fn the_recovery_line_names_the_step_and_the_process() {
            let at = Duration::from_millis(1500);
            assert_eq!(
                recovery_line(Step::Kickstart, 0, at, Some(20035)),
                "ot-app: the daemon did not answer on its socket after 1.5s (round 0): \
                 kickstarting it; launchd still runs pid 20035"
            );
            assert_eq!(
                recovery_line(Step::Kickstart, 0, at, None),
                "ot-app: the daemon did not answer on its socket after 1.5s (round 0): \
                 kickstarting it; launchd had no running process"
            );
            let at = Duration::from_millis(4500);
            assert_eq!(
                recovery_line(Step::Reregister, 0, at, Some(20035)),
                "ot-app: the daemon did not answer on its socket after 4.5s (round 0): \
                 re-registering; launchd still runs pid 20035, which this stops"
            );
            assert_eq!(
                recovery_line(Step::Reregister, 2, at, None),
                "ot-app: the daemon did not answer on its socket after 4.5s (round 2): \
                 re-registering; launchd had no running process"
            );
        }

        #[test]
        fn waits_grow_then_repeat_the_last() {
            assert!((wait(0) - 1.5).abs() < f64::EPSILON);
            assert!((wait(6) - 30.0).abs() < f64::EPSILON);
            assert!((wait(40) - 30.0).abs() < f64::EPSILON);
        }

        #[test]
        fn a_start_that_has_not_registered_kickstarts_first() {
            assert_eq!(
                steps(0, false),
                [
                    Step::Wait(1.5),
                    Step::Kickstart,
                    Step::Wait(3.0),
                    Step::Reregister
                ]
            );
            assert_eq!(steps(1, true), [Step::Wait(2.5), Step::Reregister]);
        }

        #[test]
        fn the_label_drops_the_extension() {
            assert_eq!(label("ai.openthrottle.otd.plist"), "ai.openthrottle.otd");
            assert_eq!(label("ai.openthrottle.otd"), "ai.openthrottle.otd");
        }
    }
}
