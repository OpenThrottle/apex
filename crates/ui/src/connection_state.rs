//! The connection to the daemon, for a launcher's chrome outside the page (the desktop status
//! item's health line and its quick actions, which are disabled while offline), and what a
//! launcher that manages the daemon (the packaged macOS app) tells the page about it.
//!
//! Like [`crate::use_history_state`]: call [`use_connection_state`] in a component above
//! [`crate::App`], and `App` keeps the signal current from each view.

use std::sync::{Mutex, OnceLock};

use dioxus::prelude::*;
use ot_app_core::driver::Controller;
use ot_app_core::{AppView, ConnectionStatus, DaemonLifecycle, Event, Intent, Tab};

/// The connection, from the latest view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionState {
    /// Changes can be sent: the daemon is answering.
    pub online: bool,
    /// Where the connection stands, for a health line.
    pub status: ConnectionStatus,
    /// app-core's status line: "Connecting…", "Starting…", "Connected" or "Offline: …".
    pub label: String,
    /// The version of an update that is available or ready: the status item offers it.
    pub update_available: Option<String>,
    /// The worst host health notice, for the status item's line.
    pub host_warning: Option<String>,
    /// "2 need you" while anything does: the same words, from the same count, as the sidebar's
    /// Threads row and the Needs you panel.
    pub needs_you: Option<String>,
}

impl Default for ConnectionState {
    fn default() -> Self {
        Self {
            online: false,
            status: ConnectionStatus::Connecting,
            label: String::new(),
            update_available: None,
            host_warning: None,
            needs_you: None,
        }
    }
}

impl ConnectionState {
    pub(crate) fn of(view: &AppView) -> Self {
        Self {
            online: view.connection.online,
            status: view.connection.status,
            label: view.connection.label.clone(),
            update_available: view.update_available.clone(),
            host_warning: view.host_warning.clone(),
            needs_you: view
                .tabs
                .iter()
                .find(|entry| entry.tab == Tab::Chats)
                .and_then(|entry| entry.alert.clone()),
        }
    }
}

/// A signal [`crate::App`] keeps up to date with the connection, for a launcher's chrome. Call it
/// in a component above `App`. It starts offline, with no label, until the first view.
pub fn use_connection_state() -> Signal<ConnectionState> {
    use_context_provider(|| Signal::new(ConnectionState::default()))
}

/// Send `intent` to the app from outside the component tree (a menu or status item handler).
/// Does nothing before [`crate::App`] has started.
pub fn send_intent(intent: Intent) {
    crate::commander::send_outside(intent);
}

/// The last lifecycle the launcher reported, replayed to an app that starts after it (the first
/// report usually comes before the window, and pairing starts a second app).
static LIFECYCLE: Mutex<Option<DaemonLifecycle>> = Mutex::new(None);

/// Tell app-core what the launcher is doing about the daemon it manages (`Event::DaemonLifecycle`),
/// so the banner says "Finishing the update…" or asks for Login Items approval. Callable from any
/// thread, before or after [`crate::App`] starts.
pub fn report_daemon_lifecycle(lifecycle: DaemonLifecycle) {
    if let Ok(mut last) = LIFECYCLE.lock() {
        *last = Some(lifecycle.clone());
    }
    // Every window's banner follows it.
    crate::app_windows::send_to_all(&Event::DaemonLifecycle(lifecycle));
}

/// A replacement reported before any app had started, handed to the first one that does.
static REPLACED: Mutex<Option<u32>> = Mutex::new(None);

/// Tell app-core the launcher replaced the daemon it manages because it was running (process
/// `pid`, launchd's) but not answering (`Event::DaemonReplaced`), so the user learns that its
/// runs were stopped. Callable from any thread, before or after [`crate::App`] starts.
pub fn report_daemon_replaced(pid: u32) {
    if !crate::commander::send_event_outside(Event::DaemonReplaced { pid })
        && let Ok(mut pending) = REPLACED.lock()
    {
        *pending = Some(pid);
    }
}

/// Hand a newly started app the last reported lifecycle, and a replacement no app has shown yet.
/// Call after registering its controller, so a report landing in between is sent at least once.
pub(crate) fn replay_daemon_lifecycle(controller: &Controller) {
    let last = LIFECYCLE.lock().ok().and_then(|last| last.clone());
    if let Some(lifecycle) = last {
        controller.send(Event::DaemonLifecycle(lifecycle));
    }
    let replaced = REPLACED.lock().ok().and_then(|mut pending| pending.take());
    if let Some(pid) = replaced {
        controller.send(Event::DaemonReplaced { pid });
    }
}

/// What the connection banner's buttons do beyond the page, for a launcher that manages the
/// daemon. Without one the banner hides Open Login Items… and Try Again only retries.
#[derive(Clone, Copy, Debug)]
pub struct DaemonHost {
    /// Open System Settings › Login Items.
    pub open_login_items: fn(),
    /// Start the daemon again without stopping one on its way up.
    pub try_again: fn(),
    /// Restart otd: unregister the login item, then register it again.
    pub restart: fn(),
}

static HOST: OnceLock<DaemonHost> = OnceLock::new();

/// Register the launcher's [`DaemonHost`]; the first call wins.
pub fn set_daemon_host(host: DaemonHost) {
    let _ = HOST.set(host);
}

pub(crate) fn daemon_host() -> Option<DaemonHost> {
    HOST.get().copied()
}
