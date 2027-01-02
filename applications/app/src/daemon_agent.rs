//! The packaged app runs `otd` (ADR-12): it has the system start it at login and start it again after
//! a crash, replaces a daemon left over from an earlier build, and keeps at it until the daemon
//! answers on its socket. It also re-points a stale MCP registration at this app's `ot-mcp`
//! (`ot mcp repair`). How the system does it is in a file per system: a login item on macOS, a
//! startup entry and `otdw` on Windows.
//!
//! It runs on its own thread, so the window never waits on it. Nothing happens outside a packaged app
//! (`cargo run`, `dx serve`).
//!
//! What it is doing is published two ways: to app-core as `Event::DaemonLifecycle`
//! (`ot_ui::report_daemon_lifecycle`), which draws the in-window banner and its Login Items prompt,
//! and as an [`AgentState`] the status item reads through [`handle`]. [`restart`] (the status item's
//! Restart Daemon) and [`try_again`] (the banner's Try Again) replace the start in flight.

use std::cell::Cell;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{OnceLock, mpsc};
#[cfg(windows)]
use std::time::Duration;

use ot_ui::DaemonLifecycle;
use tokio::sync::watch;

use crate::daemon_health::{AgentState, Registration};

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
use mac as system;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as system;

pub(crate) use system::open_login_settings;

/// Where the bundled `otd` was last registered from, so an update is noticed: next to the socket,
/// so a copy with its own `OTD_SOCKET` keeps its own.
const STAMP_FILE: &str = "app-daemon-stamp";

/// What the UI asks of the agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ask {
    /// Restart Daemon: stop it, then start it again.
    Restart,
    /// The banner's Try Again: look again, nudging before starting anew, so a daemon that
    /// is slow but on its way is not stopped mid-start.
    TryAgain,
}

impl Ask {
    const fn reason(self) -> Reason {
        match self {
            Self::Restart => Reason::Restart,
            Self::TryAgain => Reason::TryAgain,
        }
    }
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

/// What runs the agent: given its link, and the repair to do once the first start is settled.
type Run = Box<dyn FnOnce(Link, &dyn Fn()) + Send>;

/// Why a start begins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reason {
    Launch,
    Restart,
    TryAgain,
}

/// The agent's side of a [`Handle`].
struct Link {
    state: watch::Sender<AgentState>,
    asks: mpsc::Receiver<Ask>,
    /// An ask that arrived mid-start: the start returns, and this one begins.
    pending: Cell<Option<Ask>>,
}

impl Link {
    /// Wait for the next ask; `None` when the app is going away.
    #[cfg(target_os = "macos")]
    fn next(&self) -> Option<Reason> {
        let ask = match self.pending.take() {
            Some(ask) => ask,
            None => self.asks.recv().ok()?,
        };
        Some(ask.reason())
    }

    /// Wait for the next ask, calling `meanwhile` every `every`; `None` when the app is going away.
    #[cfg(windows)]
    fn next_while(&self, every: Duration, meanwhile: impl Fn()) -> Option<Reason> {
        loop {
            if let Some(ask) = self.pending.take() {
                return Some(ask.reason());
            }
            match self.asks.recv_timeout(every) {
                Ok(ask) => return Some(ask.reason()),
                Err(mpsc::RecvTimeoutError::Timeout) => meanwhile(),
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            }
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
}

/// Start the daemon (and repair the MCP registration) in the background, when this is a packaged
/// app. Returns at once.
pub(crate) fn start(home: &Path) {
    let Some((ot, run)) = system::packaged(home) else {
        return;
    };
    let (state_tx, state) = watch::channel(AgentState {
        registration: Registration::NotRegistered,
        lifecycle: None,
    });
    let (asks, asks_rx) = mpsc::channel();
    let link = Link {
        state: state_tx,
        asks: asks_rx,
        pending: Cell::new(None),
    };
    let spawned = std::thread::Builder::new()
        .name("daemon-agent".to_owned())
        .spawn(move || run(link, &|| repair_mcp(&ot)));
    match spawned {
        Ok(_) => {
            let _ = HANDLE.set(Handle { state, asks });
        }
        Err(err) => eprintln!("ot-app: could not start the daemon thread: {err}"),
    }
}

/// `ot mcp repair`: re-point an MCP entry that names another copy of the app at this one's
/// `ot-mcp`. It never creates an entry or touches a customised one.
fn repair_mcp(ot: &Path) {
    let mut command = Command::new(ot);
    command
        .args(["mcp", "repair"])
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    match ot_platform::process::no_window(&mut command).output() {
        Ok(out) if out.status.success() => {}
        Ok(out) => eprintln!(
            "ot-app: ot mcp repair failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ),
        Err(err) => eprintln!("ot-app: could not run {}: {err}", ot.display()),
    }
}
