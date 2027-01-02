//! Running the app: perform its effects, feed results back as events, publish views.
//!
//! The driver owns the [`App`]. Every event goes through it in order; the view is published at
//! most once per [`FRAME`], so a log streaming thousands of lines a second costs the UI one render
//! per frame, not one per line. It also owns the connection: it connects, reconnects with a
//! backoff, forwards the status-event stream, and writes the offline cache at most once a second.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use ot_client::domain::{BrowserTabId, PlanId, UnixMillis};
use ot_client::{TerminalId, TerminalOutput};
use tokio::sync::{Notify, mpsc};
use tokio::task::AbortHandle;
use tokio::time::Instant;

use crate::default_browser::DefaultBrowserStatus;
pub use crate::memory::Demo;
use crate::published_themes::MachineThemes;
use crate::welcome::CliTools;

use crate::add_repository;
use crate::agent_preview::{AgentTabsCommand, AgentTabsEvent, AgentTabsSlot, FRAME_INTERVAL};
use crate::app::{App, AppConfig, AppView, ConnectionEvent, Event, Intent};
use crate::attachments::{AttachmentImage, AttachmentImages};
use crate::automation_detail::CommandRunUpdate;
use crate::automations;
use crate::avatars::{self, AvatarCache, AvatarImage};
use crate::browser_pane::{BrowserPaneCommand, BrowserPaneEvent};
use crate::cache;
use crate::chat_list;
use crate::chat_prefs;
use crate::client::{
    AgentTabCall, AppClient, BrowserTabAnswer, BrowserTabCall, Connector, DeviceAnswer, DeviceCall,
    RemoteConnector, UnixConnector,
};
use crate::commander;
use crate::commander_prefs;
use crate::composer;
use crate::connection::STARTING_RETRY;
use crate::conversation;
use crate::devices_pane::{DevicesPaneCommand, DevicesPaneEvent};
use crate::diagnostics::DiagnosticsEffect;
use crate::dictation::{DictationEngine, DictationSink};
use crate::dictation_model::ModelSink;
use crate::dictation_usage::{self, DictationRecord};
use crate::effect::Effect;
use crate::effects::{self, Out};
use crate::environment_prefs;
use crate::issues_prefs;
use crate::link_prefs;
use crate::memory::MemoryDaemon;
use crate::model_fetch;
use crate::notifications::{self, LogNotifier, Notification, Notifier};
use crate::offline_queue::{self, Outbox};
use crate::search;
use crate::snap_shot::{SnapShotEngine, SnapShotSink};
use crate::terminal::{self, TerminalBuffers, TerminalBytes};
use crate::toasts::Platform;
use crate::window_group::{WindowEvent, WindowSeat};
use crate::window_tabs_file;
use ot_client::domain::ChatId;

/// The longest a new state waits before the UI sees it.
pub const FRAME: Duration = Duration::from_millis(16);

/// The longest streamed agent output waits before the UI sees it, and so the most often a
/// streaming reply redraws the screen. A reply changes the view on almost every [`FRAME`], and
/// redrawing a long chat that often kept the macOS app's main thread busy for the whole reply;
/// text shown ten times a second still reads as streaming. Every other event still shows
/// within one [`FRAME`], and takes any streamed output that arrived before it along.
pub const STREAM_FRAME: Duration = Duration::from_millis(100);
/// How long typing pauses before a view whose only change is the typed text is pushed (plan
/// f7745a8b). The field shows the text already; the push only brings the UI's copy up to date.
pub const ECHO_QUIET: Duration = Duration::from_millis(400);
/// How long the tabs stay unchanged before they are written: opening, closing and switching
/// come in bursts (⌃Tab held down), and only where they end up matters at the next launch.
pub const TABS_SAVE_DELAY: Duration = Duration::from_millis(500);
/// The shortest a refresh shows as running: one turn of the header's refresh icon (`.spinning`
/// in the UI's `app.css`). A local daemon answers in milliseconds, and a spin that short reads
/// as a flicker, not as "it refreshed".
pub const REFRESH_MIN_SPIN: Duration = Duration::from_millis(600);
/// The longest a refresh shows as running, whatever its effects are still waiting on: past it
/// the button is still, and the screen's own state says what is late.
pub const REFRESH_MAX_SPIN: Duration = Duration::from_secs(15);

/// Held by every effect of one refresh (`Effect::SettleRefresh`); the last one dropped, once
/// each effect has sent its results, sends `Event::RefreshSettled`, so the results are applied
/// before the spin stops.
struct RefreshGuard {
    generation: u64,
    started: tokio::time::Instant,
    out: Out,
}

impl Drop for RefreshGuard {
    fn drop(&mut self) {
        let generation = self.generation;
        let out = self.out.clone();
        let until = self.started + REFRESH_MIN_SPIN;
        tokio::spawn(async move {
            tokio::time::sleep_until(until).await;
            out.send(Event::RefreshSettled { generation });
        });
    }
}

/// Receives each new view. Called from the driver's task, never concurrently.
pub trait ViewSink: Send + Sync + 'static {
    fn render(&self, view: AppView);

    /// The focused terminal's buffer grew (plan a80e5bd0): pull what is new with
    /// [`Controller::terminal_bytes`] from the `(epoch, end)` the widget last drew, exactly as a
    /// render would have it do. Terminal output alone never renders a view, so a UI with a terminal
    /// widget listens here; one without keeps the default, which ignores it. Called from the
    /// driver's task, never concurrently with `render`, at most once per [`FRAME`] per terminal
    /// while output streams, and at once for the first chunk after a quiet spell. It must return
    /// quickly: hand the id to the widget's own thread.
    fn terminal_bytes_ready(&self, _terminal_id: &str) {}
}

/// Where the app's data comes from.
#[derive(Clone, PartialEq, Eq)]
pub enum Source {
    /// A real `otd`, over its Unix socket.
    Daemon { socket: PathBuf },
    /// A real `otd` over TCP+TLS, as a paired phone (ADR-10, ADR-15): pinned to the daemon's
    /// certificate and authenticated with the device token. It cannot pair other phones.
    Remote {
        /// `host:port`, tried in order.
        addresses: Vec<String>,
        fingerprint: String,
        token: String,
        /// The credentials file the addresses came from. Each connect keeps the daemon's current
        /// addresses there (plan 01a2a1cb, R7). `None` when nothing stores them.
        credentials_path: Option<PathBuf>,
    },
    /// An in-memory daemon with realistic data for every screen and a simulated run: no daemon
    /// needed. For demos, UI work and the log-streaming benchmark.
    Demo(Demo),
}

// Not derived: the phone's token must never reach a log.
impl std::fmt::Debug for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Daemon { socket } => f.debug_struct("Daemon").field("socket", socket).finish(),
            Self::Remote {
                addresses,
                fingerprint,
                ..
            } => f
                .debug_struct("Remote")
                .field("addresses", addresses)
                .field("fingerprint", fingerprint)
                .field("token", &"<redacted>")
                .finish(),
            Self::Demo(demo) => f.debug_tuple("Demo").field(demo).finish(),
        }
    }
}

/// How the driver behaves around the app.
#[derive(Clone)]
pub struct Options {
    /// Where the offline cache is read at startup and written while running; none for no cache.
    pub cache_dir: Option<PathBuf>,
    /// The first wait between reconnect attempts; it doubles up to five times this.
    pub reconnect_delay: Duration,
    /// How often a client on a route that is not the best probes the better ones (plan
    /// 01a2a1cb, R7).
    pub failback_interval: Duration,
    /// The shortest time between cache writes.
    pub persist_interval: Duration,
    /// The dictation engine, when the platform has one. With none, the composer offers no
    /// dictation and the driver ignores dictation effects.
    pub dictation: Option<Arc<dyn DictationEngine>>,
    /// The SnapShots engine, shared by the app's windows. With none the feature is hidden.
    pub snap_shots: Option<Arc<dyn SnapShotEngine>>,
    /// Posts automation-run notifications to the platform. With none the driver writes them to the
    /// log (`ot::notify`) and Settings says so; the rules are the same either way.
    pub notifier: Option<Arc<dyn Notifier>>,
    /// Show the Welcome page when this app drives its own daemon (the desktop app).
    pub welcome: bool,
    /// Installs the command-line tools for the Welcome page. None leaves that step without a
    /// button.
    pub cli_tools: Option<Arc<dyn CliTools>>,
    /// The UI draws the theme picker and applies `Effect::CycleAppearance`, so ⌘K offers both, and
    /// it takes the themes `otd` publishes (`Platform::machine_themes`).
    pub appearance_commands: bool,
    /// Copies to the clipboard and opens links for `Effect::CopyText` and `Effect::OpenUrl`. With
    /// none the driver logs and drops them.
    pub platform: Option<Arc<dyn Platform>>,
    /// Asks the system about its default browser, for a link that opens in the system browser
    /// (`Settings › Browser`). `None` where it cannot be asked.
    pub default_browser: Option<fn() -> DefaultBrowserStatus>,
    /// Start on these tabs (and sidebar) instead of the saved ones: a window New Window opens,
    /// or one the launcher restored (plan 01a2785b). Alone (no [`Options::window`]), a driver
    /// given these never writes the tabs file. `None`: alone, the tabs file's; in a window group,
    /// one tab on Plans.
    pub start_window: Option<window_tabs_file::SavedWindow>,
    /// This driver's window among the app's several (plan 01a2785b): the cache, notifications,
    /// daemon news and the preference files are then settled with the other windows' drivers
    /// (see [`crate::window_group`]). `None` for an app with one window.
    pub window: Option<WindowSeat>,
}

// Not derived: an engine is not `Debug`.
impl std::fmt::Debug for Options {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Options")
            .field("cache_dir", &self.cache_dir)
            .field("reconnect_delay", &self.reconnect_delay)
            .field("failback_interval", &self.failback_interval)
            .field("persist_interval", &self.persist_interval)
            .field("dictation", &self.dictation.is_some())
            .field("snap_shots", &self.snap_shots.is_some())
            .field("notifier", &self.notifier.is_some())
            .field("platform", &self.platform.is_some())
            .field("default_browser", &self.default_browser.is_some())
            .field("start_window", &self.start_window)
            .field("window", &self.window)
            .finish()
    }
}

impl Default for Options {
    fn default() -> Self {
        Self {
            cache_dir: None,
            reconnect_delay: Duration::from_secs(1),
            failback_interval: ot_client::route::PROBE_INTERVAL,
            persist_interval: Duration::from_secs(1),
            dictation: None,
            snap_shots: None,
            notifier: None,
            welcome: false,
            cli_tools: None,
            appearance_commands: false,
            platform: None,
            default_browser: None,
            start_window: None,
            window: None,
        }
    }
}

/// Stops the driver when the last [`Controller`] is dropped.
#[derive(Debug)]
struct Alive(Arc<Notify>);

impl Drop for Alive {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

/// The UI's handle on a running app. Clones share it; dropping the last one stops the driver.
#[derive(Clone, Debug)]
pub struct Controller {
    events: mpsc::UnboundedSender<Event>,
    avatars: Arc<AvatarCache>,
    images: Arc<AttachmentImages>,
    snap_shot_test: crate::snap_shot::TestPicture,
    terminals: Arc<TerminalBuffers>,
    /// The active tab as of the last view pushed (see [`Controller::active_tab`]).
    active_tab: Arc<Mutex<Option<window_tabs_file::SavedTab>>>,
    _alive: Arc<Alive>,
}

impl Controller {
    /// The active tab as the tabs file keeps it, as of the last view pushed: what a new window
    /// opened from this one starts on (New Window, plan 01a2785b). `None` before the first view.
    #[must_use]
    pub fn active_tab(&self) -> Option<window_tabs_file::SavedTab> {
        lock(&self.active_tab).clone()
    }

    /// Send a user intent to the app.
    pub fn intent(&self, intent: Intent) {
        self.send(Event::Intent(intent));
    }

    /// The cached image of a project's avatar (a badge's [`AvatarRef`](crate::AvatarRef)), or
    /// `None` while it has not arrived: draw the abbreviation until then. Cheap; call it as the
    /// badge is drawn.
    #[must_use]
    pub fn avatar(&self, project_id: &str, version: u32) -> Option<AvatarImage> {
        self.avatars.get(project_id.parse().ok()?, version)
    }

    /// The content of the preview open on the attachment `id`.
    #[must_use]
    pub fn attachment_preview(&self, id: &str) -> Option<Arc<ot_preview::Preview>> {
        self.images.preview(id)
    }

    /// The picture of the test capture `id` ([`SnapShotTestView`](crate::snap_shot::SnapShotTestView)),
    /// as a PNG file, while Settings › SnapShots shows it.
    #[must_use]
    pub fn snap_shot_test_picture(&self, id: u64) -> Option<Arc<Vec<u8>>> {
        self.snap_shot_test.get(id)
    }

    /// The image of a composer chip or a sent turn's attachment (their `image_key` or `id`), or
    /// `None` while it has not arrived: draw a placeholder until then. Cheap; call it as the
    /// thumbnail is drawn.
    #[must_use]
    pub fn attachment_image(&self, key: &str) -> Option<AttachmentImage> {
        self.images.get(key)
    }

    /// The bytes of a terminal after offset `from`, for a view that last drew `epoch` (a
    /// `TerminalView`'s `epoch` and `end_offset`): feed them to the terminal widget, then ask
    /// again from `end`. `reset` says to clear the widget first. `None` for a terminal the app
    /// does not know. Cheap; call it when a view changes.
    #[must_use]
    pub fn terminal_bytes(
        &self,
        terminal_id: &str,
        epoch: u64,
        from: u64,
    ) -> Option<TerminalBytes> {
        let bytes = self.terminals.read(terminal_id, epoch, from);
        if let Some(bytes) = bytes.as_ref().filter(|b| !b.bytes.is_empty()) {
            tracing::debug!(
                target: "ot_timing", hop = "ui.bytes_read", bytes = bytes.bytes.len(), reset = bytes.reset
            );
        }
        bytes
    }

    /// Send any event to the app.
    pub fn send(&self, event: Event) {
        // The driver is gone only once the UI dropped it; nothing to do then.
        let _ = self.events.send(event);
    }
}

/// Start the whole app on `source` on the current tokio runtime.
pub fn spawn(source: Source, options: Options, sink: Arc<dyn ViewSink>) -> Controller {
    let cache_label = options.cache_dir.as_ref().map(|d| d.display().to_string());
    match source {
        Source::Daemon { socket } => {
            let config = AppConfig {
                socket_label: socket.display().to_string(),
                daemon_key: format!("socket:{}", socket.display()),
                cache_label,
                welcome: options.welcome,
                ..AppConfig::default()
            };
            spawn_with(UnixConnector::new(socket), config, options, sink, None)
        }
        Source::Remote {
            addresses,
            fingerprint,
            token,
            credentials_path,
        } => {
            let config = AppConfig {
                socket_label: addresses.first().cloned().unwrap_or_default(),
                daemon_key: format!("remote:{fingerprint}"),
                cache_label,
                pairing_unavailable: Some(
                    "Pair phones from the desktop app: a phone cannot pair other phones".to_owned(),
                ),
                // A phone reaches the daemon over the network: it browses the daemon's folders.
                same_host: false,
                ..AppConfig::default()
            };
            // The other machines this device holds a token for (R3): one connection each.
            let linked = crate::environments::load()
                .unwrap_or_default()
                .into_iter()
                .filter(|env| env.fingerprint != fingerprint)
                .map(|env| LinkedSource {
                    id: format!("remote:{}", env.fingerprint),
                    name: env.name,
                    connector: RemoteConnector::new(
                        env.addresses,
                        env.fingerprint,
                        env.token,
                        None,
                    ),
                })
                .collect();
            let connector = RemoteConnector::new(addresses, fingerprint, token, credentials_path);
            spawn_with_environments(connector, linked, config, options, sink, None)
        }
        Source::Demo(demo) => {
            let daemon = MemoryDaemon::new(demo.clone());
            daemon.seed_composer_menus();
            let config = AppConfig {
                socket_label: "Demo data (no daemon)".to_owned(),
                daemon_key: "demo".to_owned(),
                cache_label,
                poll_interval: Duration::from_millis(100),
                same_host: !demo.onboarding.host_browser,
                ..AppConfig::default()
            };
            let open_run = demo.start_on_run.then(|| daemon.bench_plan_id());
            spawn_with(daemon, config, options, sink, open_run)
        }
    }
}

/// Start the app against any [`Connector`] (a fake, in tests). With `open_run`, the app starts on
/// that plan's live run screen.
pub fn spawn_with<K: Connector>(
    connector: K,
    config: AppConfig,
    options: Options,
    sink: Arc<dyn ViewSink>,
    open_run: Option<PlanId>,
) -> Controller {
    spawn_with_environments(connector, Vec::new(), config, options, sink, open_run)
}

/// A linked environment this app also connects to (plan 01a2a1cb, R12): its own connector, so its
/// own routes, stages and reconnects.
#[derive(Debug)]
pub struct LinkedSource<K> {
    /// How the app tells it apart: for a remote machine, `remote:<fingerprint>`.
    pub id: String,
    /// The name every device shows for it.
    pub name: String,
    pub connector: K,
}

/// [`spawn_with`], with `linked` environments held beside the primary one: each thread they list
/// joins the sidebar, and every call for it goes over its own connection.
pub fn spawn_with_environments<K: Connector>(
    connector: K,
    linked: Vec<LinkedSource<K>>,
    mut config: AppConfig,
    options: Options,
    sink: Arc<dyn ViewSink>,
    open_run: Option<PlanId>,
) -> Controller {
    config.linked_environments = linked
        .iter()
        .map(|env| (env.id.clone(), env.name.clone()))
        .collect();
    let (tx, rx) = mpsc::unbounded_channel();
    let stop = Arc::new(Notify::new());
    let terminals = Arc::clone(&config.terminal_buffers);
    let avatars = Arc::new(AvatarCache::new(
        options.cache_dir.as_ref().map(|dir| dir.join("avatars")),
    ));
    let images = Arc::new(AttachmentImages::default());
    let active_tab = Arc::default();
    let controller = Controller {
        events: tx.clone(),
        avatars: Arc::clone(&avatars),
        images: Arc::clone(&images),
        snap_shot_test: config.snap_shot_test.clone(),
        terminals,
        active_tab: Arc::clone(&active_tab),
        _alive: Arc::new(Alive(Arc::clone(&stop))),
    };
    tokio::spawn(run(
        Arc::new(connector),
        config,
        options,
        sink,
        tx,
        rx,
        stop,
        open_run,
        avatars,
        images,
        active_tab,
        linked,
    ));
    controller
}

/// How long to wait before the next connect after a failed one: every [`STARTING_RETRY`] while
/// the daemon is starting (`fast`), else `base` doubling up to five times `base`. Leaving the
/// fast pace starts the backoff over.
fn next_delay(last: Duration, base: Duration, fast: bool) -> Duration {
    if fast {
        STARTING_RETRY.min(base)
    } else if last < base {
        base
    } else {
        (last * 2).min(base * 5)
    }
}

fn now_ms() -> i64 {
    UnixMillis::now().0
}

/// What the driver shares with the tasks it spawns.
struct Shared<K: Connector> {
    /// Which daemon this is (`AppConfig::daemon_key`), for the files kept apart for each.
    daemon_key: String,
    connector: Arc<K>,
    options: Options,
    out: Out,
    avatars: Arc<AvatarCache>,
    images: Arc<AttachmentImages>,
    /// The attachment uploads running, by chip, each with the flag that cancels it.
    uploads: Mutex<HashMap<u64, Arc<AtomicBool>>>,
    client: Mutex<Option<Arc<K::Client>>>,
    subscription: Mutex<Option<AbortHandle>>,
    /// The sidebar's stream and the open conversation's.
    chat_list_stream: Mutex<Option<AbortHandle>>,
    chat_stream: Mutex<Option<AbortHandle>>,
    /// The automations list's stream.
    automation_list_stream: Mutex<Option<AbortHandle>>,
    /// The open webhook automation's deliveries (plan 01a2a1b8).
    deliveries_stream: Mutex<Option<AbortHandle>>,
    /// The log of the command run on screen (plan 735b50a9).
    run_log_stream: Mutex<Option<AbortHandle>>,
    /// The terminal list's stream, and the focused terminal's output.
    terminal_list_stream: Mutex<Option<AbortHandle>>,
    terminal_output_stream: Mutex<Option<AbortHandle>>,
    /// The clone job being followed.
    clone_stream: Mutex<Option<AbortHandle>>,
    /// The embedding model download being followed.
    model_stream: Mutex<Option<AbortHandle>>,
    updates_stream: Mutex<Option<AbortHandle>>,
    /// The published themes being followed, and what the platform was last given.
    themes_stream: Mutex<Option<AbortHandle>>,
    machine_themes: Arc<Mutex<MachineThemes>>,
    /// The machine readings being followed, for thread details.
    host_stream: Mutex<Option<AbortHandle>>,
    /// The host health notices being followed.
    host_notices_stream: Mutex<Option<AbortHandle>>,
    diagnostics_stream: Mutex<Option<AbortHandle>>,
    /// The offline queue, shared with the other windows, and its sending.
    outbox: Arc<Outbox>,
    queue_send: Mutex<Option<AbortHandle>>,
    reconnecting: AtomicBool,
    /// A timed-out call has the daemon being asked whether it still answers.
    checking: AtomicBool,
    /// The daemon is starting: the connection is tried every `STARTING_RETRY`, not backed off.
    /// `retry_now` ends the wait in hand when that begins.
    retry_fast: AtomicBool,
    retry_now: Notify,
    /// The newest palette recents not yet written, and the lock that keeps writes in order.
    commander_prefs: Mutex<Option<commander_prefs::CommanderPrefs>>,
    commander_prefs_write: Mutex<()>,
    /// Serialises appends to the dictation usage file, so lines land in session order.
    dictation_usage_write: Mutex<()>,
    /// Typed bytes on their way to the daemon, in the order typed ([`send_terminal_input`]).
    terminal_input: mpsc::UnboundedSender<(TerminalId, Vec<u8>)>,
    /// The Browser pane's thread tabs and its selected tab's stream (plan 01a27bad).
    browser_tabs_stream: Mutex<Option<AbortHandle>>,
    browser_tab_stream: Mutex<Option<AbortHandle>>,
    /// The pane's calls on their way to the daemon, in order ([`send_browser_calls`]): a press
    /// never overtakes the move before it, nor a release its press.
    browser_calls: mpsc::UnboundedSender<BrowserTabCall>,
    /// The Devices pane's thread tabs and its selected device's stream (plan 01a2a1bd).
    device_tabs_stream: Mutex<Option<AbortHandle>>,
    device_stream: Mutex<Option<AbortHandle>>,
    /// Input to devices, and changes to the pane's tabs, on their way to the daemon, each in order
    /// ([`send_device_calls`]). Apart, so that a device slow to answer does not hold its tab open.
    device_calls: mpsc::UnboundedSender<DeviceCall>,
    device_tab_calls: mpsc::UnboundedSender<DeviceCall>,
    /// The agent tabs' follows and streams, by slot (plan 01a27bad): `false` the list, `true` the
    /// watched tab.
    agent_tabs_streams: Mutex<HashMap<(AgentTabsSlot, bool), AbortHandle>>,
    /// Taking control of an agent's tab, handing it back and the input to it, on their way to the
    /// daemon in order ([`send_agent_tab_calls`]).
    agent_tab_calls: mpsc::UnboundedSender<(AgentTabsSlot, AgentTabCall)>,
    /// Reads and saves of composer drafts, in order ([`send_draft_calls`]): a save never lands
    /// after the one that followed it.
    draft_calls: mpsc::UnboundedSender<Effect>,
    /// The Browser pane's open preview tunnels, by tab and port (a paired client's only).
    preview_tunnels: Mutex<HashMap<(BrowserTabId, u16), ot_client::PreviewTunnel>>,
    /// The ports forwarded to this device, by the local port (plan 01a2a1cb, R14). They live until
    /// stopped or the app quits.
    port_forwards: Mutex<HashMap<u16, ot_client::PreviewTunnel>>,
    /// The linked environments, each with its own connection (plan 01a2a1cb, R12).
    linked: Vec<LinkedRuntime<K>>,
    /// The machines this app's own daemon is linked to, connected for Settings' environment choice.
    settings_machines: Mutex<HashMap<String, Arc<K::Client>>>,
    /// Which linked environment listed each thread it holds: every call for the thread goes
    /// there. A thread not in it lives on this app's own daemon.
    chat_environment: Mutex<HashMap<ChatId, String>>,
}

/// One linked environment's connection.
struct LinkedRuntime<K: Connector> {
    id: String,
    name: String,
    connector: Arc<K>,
    client: Mutex<Option<Arc<K::Client>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<K: Connector> Shared<K> {
    fn client(&self) -> Option<Arc<K::Client>> {
        lock(&self.client).clone()
    }

    /// The connection a call about `chat` goes over: the linked environment that listed the thread
    /// (none while it does not answer), else this app's own daemon.
    fn client_for(&self, chat: Option<ChatId>) -> Option<Arc<K::Client>> {
        let environment = chat.and_then(|chat| lock(&self.chat_environment).get(&chat).cloned());
        match environment {
            Some(id) => self
                .linked
                .iter()
                .find(|env| env.id == id)
                .and_then(|env| lock(&env.client).clone()),
            None => self.client(),
        }
    }

    fn stop_subscription(&self) {
        for slot in [
            &self.subscription,
            &self.chat_list_stream,
            &self.chat_stream,
            &self.automation_list_stream,
            &self.deliveries_stream,
            &self.run_log_stream,
            &self.terminal_list_stream,
            &self.terminal_output_stream,
            &self.browser_tabs_stream,
            &self.browser_tab_stream,
            &self.device_tabs_stream,
            &self.device_stream,
            &self.clone_stream,
            &self.model_stream,
            &self.updates_stream,
            &self.themes_stream,
            &self.host_stream,
            &self.host_notices_stream,
            &self.diagnostics_stream,
            &self.queue_send,
        ] {
            if let Some(handle) = lock(slot).take() {
                handle.abort();
            }
        }
        for (_, handle) in lock(&self.agent_tabs_streams).drain() {
            handle.abort();
        }
    }

    /// Make a new connection in the background, backing off until one is made (or, while the
    /// daemon is starting, trying every [`STARTING_RETRY`]).
    fn reconnect(self: &Arc<Self>) {
        if self.reconnecting.swap(true, Ordering::SeqCst) {
            return;
        }
        let shared = Arc::clone(self);
        tokio::spawn(async move {
            let base = shared.options.reconnect_delay;
            let mut delay = Duration::ZERO;
            loop {
                if !delay.is_zero() {
                    tokio::select! {
                        () = tokio::time::sleep(delay) => {}
                        () = shared.retry_now.notified() => {}
                    }
                }
                let connected = shared.connector.connect().await;
                let attempts = shared.connector.attempts();
                if !attempts.is_empty() {
                    shared
                        .out
                        .send(Event::Connection(ConnectionEvent::Attempts(attempts)));
                }
                match connected {
                    Ok(client) => {
                        *lock(&shared.client) = Some(client);
                        shared.reconnecting.store(false, Ordering::SeqCst);
                        shared.out.send(Event::Connection(ConnectionEvent::Route(
                            shared.connector.route(),
                        )));
                        shared
                            .out
                            .send(Event::Connection(ConnectionEvent::Connected));
                        return;
                    }
                    Err(failure) => {
                        if shared.out.0.is_closed() {
                            return;
                        }
                        shared.out.send(Event::Connection(ConnectionEvent::Lost {
                            reason: failure.message,
                        }));
                        delay = next_delay(delay, base, shared.retry_fast.load(Ordering::SeqCst));
                    }
                }
            }
        });
    }

    /// A call timed out: go offline for `reason` only if the daemon does not answer a ping
    /// either. One check at a time answers for every call that times out meanwhile.
    fn check_connection(self: &Arc<Self>, reason: String) {
        let Some(client) = self.client() else { return };
        if self.checking.swap(true, Ordering::SeqCst) {
            return;
        }
        let shared = Arc::clone(self);
        tokio::spawn(async move {
            let answers = still_answers(&*client, PING_TIMEOUT).await;
            shared.checking.store(false, Ordering::SeqCst);
            // A connection replaced meanwhile is not the one that was asked.
            let current = shared
                .client()
                .is_some_and(|now| Arc::ptr_eq(&now, &client));
            if !answers && current {
                shared
                    .out
                    .send(Event::Connection(ConnectionEvent::Lost { reason }));
            }
        });
    }

    /// Log a dictation session, append it to the usage file and tell the app. The record holds
    /// no transcript text, so nothing here can leak it.
    fn record_dictation(self: &Arc<Self>, record: DictationRecord) {
        tracing::info!(
            target: "ot::dictation",
            field = %record.field,
            duration_ms = record.duration_ms,
            words = record.words,
            outcome = ?record.outcome,
            sent = ?record.sent,
            edited_before_send = ?record.edited_before_send,
            "dictation session"
        );
        let out = self.out.clone();
        if let Some(dir) = self.options.cache_dir.clone() {
            let shared = Arc::clone(self);
            tokio::task::spawn_blocking(move || {
                {
                    let _writing = lock(&shared.dictation_usage_write);
                    // A line that cannot be written only costs the evidence, not the app.
                    let _ = dictation_usage::append(&dir, &record);
                }
                out.send(Event::DictationRecorded(record));
            });
        } else {
            out.send(Event::DictationRecorded(record));
        }
    }

    /// Where the SnapShots engine reports: this app, or whichever of its windows is concerned.
    fn snap_shot_sink(&self) -> SnapShotSink {
        match &self.options.window {
            Some(seat) => seat.snap_shot_sink(),
            None => SnapShotSink::new(self.out.0.clone()),
        }
    }

    /// The dictation engine's id for this window's `session`: the app's sessions count from 1
    /// in every window, so another window's carry its key in the high bits.
    fn engine_session(&self, session: u64) -> u64 {
        (self.window() << 32) | (session & u64::from(u32::MAX))
    }

    /// This driver's window; 0 for the only one.
    fn window(&self) -> u64 {
        self.options.window.as_ref().map_or(0, WindowSeat::window)
    }

    fn perform(self: &Arc<Self>, effect: Effect) {
        self.perform_held(effect, None);
    }

    /// Performs `effect`; a request to the daemon keeps `refresh` until it has finished.
    fn perform_held(self: &Arc<Self>, effect: Effect, refresh: Option<Arc<RefreshGuard>>) {
        match effect {
            // `run` takes it out of the batch before anything is performed.
            Effect::Persist | Effect::SettleRefresh { .. } => {}
            Effect::TestConnection => {
                let shared = Arc::clone(self);
                tokio::spawn(async move {
                    let attempts = shared.connector.test_connection().await;
                    shared
                        .out
                        .send(Event::Settings(crate::settings::Event::ConnectionTested(
                            attempts,
                        )));
                });
            }
            Effect::ForwardPort { port, chat_id } => {
                let Some(endpoint) = self.connector.tunnel_endpoint() else {
                    self.out
                        .send(Event::Settings(crate::settings::Event::ForwardFailed {
                            message: "this app reaches the daemon on its own machine".to_owned(),
                        }));
                    return;
                };
                let shared = Arc::clone(self);
                tokio::spawn(async move {
                    let event = match ot_client::open_port_forward(&endpoint, chat_id, port).await {
                        Ok(forward) => {
                            let local = forward.local().port();
                            lock(&shared.port_forwards).insert(local, forward);
                            crate::settings::Event::ForwardOpened {
                                remote: port,
                                local,
                            }
                        }
                        Err(err) => crate::settings::Event::ForwardFailed {
                            message: format!("Could not forward port {port}: {err}"),
                        },
                    };
                    shared.out.send(Event::Settings(event));
                });
            }
            Effect::StopForward { local } => {
                // Dropping it closes the listener and every connection through it.
                lock(&self.port_forwards).remove(&local);
            }
            Effect::Reconnect => {
                self.stop_subscription();
                *lock(&self.client) = None;
                self.reconnect();
            }
            Effect::CheckConnection { reason } => self.check_connection(reason),
            Effect::RetryPace { fast } => {
                self.retry_fast.store(fast, Ordering::SeqCst);
                if fast {
                    // Whatever backoff is being waited out, the next try is now.
                    self.retry_now.notify_one();
                }
            }
            Effect::StartingDeadline { generation, after } => {
                let out = self.out.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(after).await;
                    out.send(Event::StartingDeadline { generation });
                });
            }
            Effect::Debounce { token, delay } => {
                let out = self.out.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    out.send(Event::Search(search::Event::DebounceElapsed { token }));
                });
            }
            Effect::CommanderDebounce { token, delay } => {
                let out = self.out.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    out.send(Event::Commander(commander::Event::DebounceElapsed {
                        token,
                    }));
                });
            }
            Effect::PlansTitleDebounce { token, delay } => {
                let out = self.out.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    out.send(Event::Plans(crate::plans::Event::TitleDebounced { token }));
                });
            }
            Effect::RepositoryDebounce { token, delay } => {
                let out = self.out.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    out.send(Event::AddRepository(
                        add_repository::Event::QueryDebounced { token },
                    ));
                });
            }
            // The undo of an offline settle or snooze runs out without a client.
            Effect::ExpireUndo { token, delay } => {
                let out = self.out.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    out.send(Event::ChatList(chat_list::Event::UndoExpired { token }));
                });
            }
            Effect::ChangeOfflineQueue(change) => {
                self.outbox.change(self.window(), &change);
            }
            Effect::SavePullRequestQueue(entries) => {
                if let Some(dir) = self.options.cache_dir.clone() {
                    let key = self.daemon_key.clone();
                    if let Err(error) = crate::pull_request_offline::save(&dir, &key, &entries) {
                        tracing::warn!(%error, "the pull request queue could not be written");
                    }
                }
            }
            Effect::SendPullRequestQueue(entries) => {
                let Some(client) = self.client() else { return };
                let out = self.out.clone();
                tokio::spawn(async move {
                    crate::pull_request_offline::send(&*client, entries, &out).await;
                });
            }
            Effect::SendOfflineQueue { token } => {
                let Some(client) = self.client() else { return };
                let (outbox, out) = (Arc::clone(&self.outbox), self.out.clone());
                let window = self.window();
                let handle = tokio::spawn(async move {
                    offline_queue::send(&*client, &outbox, window, &out, token).await;
                });
                // A send left from the last connection would hold this one up.
                if let Some(old) = lock(&self.queue_send).replace(handle.abort_handle()) {
                    old.abort();
                }
            }
            Effect::SubscribeClone { job_id } => {
                let Some(client) = self.client() else { return };
                let out = self.out.clone();
                let handle = tokio::spawn(async move {
                    match client.subscribe_clone(job_id).await {
                        Err(failure) => {
                            out.unanswered(&failure);
                            out.send(Event::AddRepository(
                                add_repository::Event::CloneStreamFailed { job_id, failure },
                            ));
                        }
                        Ok(mut events) => {
                            while let Some(event) = events.recv().await {
                                out.send(Event::AddRepository(add_repository::Event::CloneEvent {
                                    job_id,
                                    event,
                                }));
                            }
                            out.send(Event::AddRepository(
                                add_repository::Event::CloneStreamEnded { job_id },
                            ));
                        }
                    }
                });
                if let Some(old) = lock(&self.clone_stream).replace(handle.abort_handle()) {
                    old.abort();
                }
            }
            Effect::SubscribeModelFetch => {
                let Some(client) = self.client() else { return };
                let out = self.out.clone();
                let handle = tokio::spawn(async move {
                    match client.subscribe_model_fetch().await {
                        Err(failure) => {
                            out.unanswered(&failure);
                            out.send(Event::Model(model_fetch::Event::StreamFailed(
                                failure.display(),
                            )));
                        }
                        Ok(mut events) => {
                            while let Some(event) = events.recv().await {
                                out.send(Event::Model(model_fetch::Event::Stream(event)));
                            }
                            out.send(Event::Model(model_fetch::Event::StreamEnded));
                        }
                    }
                });
                if let Some(old) = lock(&self.model_stream).replace(handle.abort_handle()) {
                    old.abort();
                }
            }
            Effect::SubscribeUpdates => {
                let Some(client) = self.client() else { return };
                let out = self.out.clone();
                let handle = tokio::spawn(async move {
                    match client.subscribe_updates().await {
                        Err(failure) => {
                            out.unanswered(&failure);
                        }
                        Ok(mut statuses) => {
                            while let Some(status) = statuses.recv().await {
                                out.send(Event::Settings(crate::settings::Event::Updates(
                                    crate::updates::Event::Status(status),
                                )));
                            }
                            out.send(Event::Settings(crate::settings::Event::Updates(
                                crate::updates::Event::StreamEnded,
                            )));
                        }
                    }
                });
                if let Some(old) = lock(&self.updates_stream).replace(handle.abort_handle()) {
                    old.abort();
                }
            }
            Effect::SubscribeThemes => {
                let (Some(client), Some(platform)) = (self.client(), &self.options.platform) else {
                    return;
                };
                if !self.options.appearance_commands {
                    return;
                }
                let handle = tokio::spawn(crate::published_themes::follow(
                    client,
                    Arc::clone(platform),
                    Arc::clone(&self.machine_themes),
                ));
                if let Some(old) = lock(&self.themes_stream).replace(handle.abort_handle()) {
                    old.abort();
                }
            }
            Effect::SubscribeHost { chat, environment } => {
                let weak = Arc::downgrade(self);
                let handle = tokio::spawn(follow_host(weak, chat, environment));
                if let Some(old) = lock(&self.host_stream).replace(handle.abort_handle()) {
                    old.abort();
                }
            }
            Effect::Diagnostics(DiagnosticsEffect::Follow { follow, generation }) => {
                let Some(client) = self.client() else { return };
                let out = self.out.clone();
                let handle = tokio::spawn(async move {
                    let send = |event| {
                        out.send(Event::Settings(crate::settings::Event::Diagnostics(event)));
                    };
                    match client.subscribe_diagnostics_logs(follow).await {
                        Err(failure) => {
                            out.unanswered(&failure);
                        }
                        Ok(mut batches) => {
                            while let Some(lines) = batches.recv().await {
                                send(crate::diagnostics::Event::Lines { generation, lines });
                            }
                        }
                    }
                    send(crate::diagnostics::Event::FollowEnded { generation });
                });
                if let Some(old) = lock(&self.diagnostics_stream).replace(handle.abort_handle()) {
                    old.abort();
                }
            }
            Effect::Diagnostics(DiagnosticsEffect::Unfollow) => {
                if let Some(handle) = lock(&self.diagnostics_stream).take() {
                    handle.abort();
                }
            }
            Effect::SubscribeHostNotices => {
                let Some(client) = self.client() else { return };
                let out = self.out.clone();
                let handle = tokio::spawn(async move {
                    // A lost connection is the status follow's to report.
                    if let Ok(mut lists) = client.subscribe_host_notices().await {
                        while let Some(notices) = lists.recv().await {
                            out.send(Event::HostNotices(notices));
                        }
                    }
                });
                if let Some(old) = lock(&self.host_notices_stream).replace(handle.abort_handle()) {
                    old.abort();
                }
            }
            Effect::NotifyHost { id, title, body } => {
                let notifier = self.options.notifier.as_ref();
                if notifier.is_some_and(|notifier| notifier.app_is_focused()) {
                    return;
                }
                if let Some(seat) = &self.options.window
                    && !seat.claim_notification(&id)
                {
                    return;
                }
                let notification = Notification {
                    id,
                    title,
                    body,
                    chat_id: None,
                };
                match notifier {
                    Some(notifier) => notifier.notify(notification),
                    None => LogNotifier.notify(notification),
                }
            }
            Effect::UnsubscribeHost => {
                if let Some(handle) = lock(&self.host_stream).take() {
                    handle.abort();
                }
            }
            Effect::NotifyUpdate { version } => {
                // Every window's app sees the update become ready: one posts it.
                if let Some(seat) = &self.options.window
                    && !seat.claim_notification(&format!("update-{version}"))
                {
                    return;
                }
                let notification = Notification {
                    id: format!("update-{version}"),
                    title: "Update ready".to_owned(),
                    body: format!("OpenThrottle {version} is ready to install."),
                    chat_id: None,
                };
                match &self.options.notifier {
                    Some(notifier) => notifier.notify(notification),
                    None => LogNotifier.notify(notification),
                }
            }
            Effect::UnsubscribeClone => {
                if let Some(handle) = lock(&self.clone_stream).take() {
                    handle.abort();
                }
            }
            Effect::LivePlansDebounce { delay } => {
                let out = self.out.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    out.send(Event::LivePlans(crate::sidebar::Event::RefreshDue));
                });
            }
            Effect::ScopedChatsDebounce {
                scope,
                token,
                delay,
            } => {
                let out = self.out.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    out.send(scope.route(crate::scoped_chats::Event::RefreshDue { token }));
                });
            }
            Effect::ChatFilterDebounce { token, delay } => {
                let out = self.out.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    out.send(Event::ChatList(chat_list::Event::FilterDebounceElapsed {
                        token,
                    }));
                });
            }
            Effect::TerminalSearchDebounce { token, delay } => {
                let out = self.out.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    out.send(Event::Terminal(terminal::Event::SearchDebounced { token }));
                });
            }
            Effect::FileMentionDebounce { token, delay } => {
                let out = self.out.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    out.send(Event::Composer(composer::Event::MentionDebounceElapsed {
                        token,
                    }));
                });
            }
            Effect::PullRequestDebounce { token, delay } => {
                let out = self.out.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    out.send(Event::Composer(
                        composer::Event::PullRequestDebounceElapsed { token },
                    ));
                });
            }
            Effect::DraftDebounce { token, delay } => {
                let out = self.out.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    out.send(Event::Composer(composer::Event::DraftDebounceElapsed {
                        token,
                    }));
                });
            }
            Effect::PrepareDebounce { token, delay } => {
                let out = self.out.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    out.send(Event::Composer(composer::Event::PrepareDebounceElapsed {
                        token,
                    }));
                });
            }
            Effect::PrepareWorktree {
                draft,
                worktree,
                environment: Some(environment),
            } => {
                let client = self
                    .linked
                    .iter()
                    .find(|env| env.id == environment)
                    .and_then(|env| lock(&env.client).clone());
                let out = self.out.clone();
                tokio::spawn(async move {
                    match client {
                        Some(client) => {
                            effects::prepare_worktree(
                                &*client,
                                draft,
                                worktree,
                                Some(environment),
                                &out,
                            )
                            .await;
                        }
                        // The composer waits for an answer to what it asked for.
                        None if worktree.is_some() => {
                            out.send(Event::Composer(composer::Event::WorktreePrepared {
                                draft,
                                token: None,
                                environment: Some(environment),
                            }));
                        }
                        None => {}
                    }
                });
            }
            Effect::LoadDraft { .. } | Effect::SaveDraft { .. } => {
                let _ = self.draft_calls.send(effect);
            }
            Effect::SaveCommanderPrefs { prefs } => {
                if let Some(seat) = self.options.window.clone() {
                    let merged = seat.share_commander_prefs(&prefs);
                    if let Some(dir) = self.options.cache_dir.clone() {
                        tokio::task::spawn_blocking(move || {
                            seat.write_commander_prefs(merged, |prefs| {
                                let _ = commander_prefs::save(&dir, prefs);
                            });
                        });
                    }
                } else if let Some(dir) = self.options.cache_dir.clone() {
                    // Saves come in bursts (one per plan opened): each write takes the newest
                    // recents, in order, so an older write never lands last.
                    *lock(&self.commander_prefs) = Some(prefs);
                    let shared = Arc::clone(self);
                    tokio::task::spawn_blocking(move || {
                        let _writing = lock(&shared.commander_prefs_write);
                        if let Some(prefs) = lock(&shared.commander_prefs).take() {
                            // Recents that cannot be written are only missing at the next launch.
                            let _ = commander_prefs::save(&dir, &prefs);
                        }
                    });
                }
            }
            // The engine is the app's, shared by its windows: each window's sessions get ids of
            // their own there, and report back to the window that started them.
            Effect::StartDictation { session } => {
                if let Some(engine) = &self.options.dictation {
                    engine.start(
                        self.engine_session(session),
                        DictationSink::new(session, self.out.0.clone()),
                    );
                }
            }
            Effect::StopDictation { session } => {
                if let Some(engine) = &self.options.dictation {
                    engine.stop(self.engine_session(session));
                }
            }
            Effect::CancelDictation { session } => {
                if let Some(engine) = &self.options.dictation {
                    engine.cancel(self.engine_session(session));
                }
            }
            Effect::CheckDictationModel { request } => {
                if let Some(engine) = &self.options.dictation {
                    engine.check_model(ModelSink::new(request, self.out.0.clone()));
                }
            }
            Effect::InstallDictationModel { request } => {
                if let Some(engine) = &self.options.dictation {
                    engine.install_model(ModelSink::new(request, self.out.0.clone()));
                }
            }
            Effect::RecordDictation { record } => self.record_dictation(record),
            Effect::WatchSnapShots { shortcut } => {
                let Some(engine) = &self.options.snap_shots else {
                    return;
                };
                match (&self.options.window, shortcut) {
                    (Some(seat), shortcut) => seat.watch_snap_shots(engine.as_ref(), shortcut),
                    (None, Some(shortcut)) => engine.watch(&shortcut, self.snap_shot_sink()),
                    (None, None) => engine.stop_watching(),
                }
            }
            Effect::PauseSnapShots { on, shortcut } => {
                let Some(engine) = &self.options.snap_shots else {
                    return;
                };
                match (&self.options.window, shortcut) {
                    (Some(seat), _) if on => seat.pause_snap_shots(engine),
                    (Some(seat), _) => seat.resume_snap_shots(),
                    (None, Some(_)) if on => engine.pause_watching(),
                    (None, Some(shortcut)) => engine.watch(&shortcut, self.snap_shot_sink()),
                    (None, None) => {}
                }
            }
            Effect::CaptureSnapShot { request } => {
                if let Some(engine) = &self.options.snap_shots {
                    engine.capture(request, self.snap_shot_sink());
                }
            }
            Effect::TestSnapShot { request } => {
                if let Some(engine) = &self.options.snap_shots {
                    engine.capture(request, SnapShotSink::for_test(self.out.0.clone()));
                }
            }
            Effect::OpenSnapShotSettings { permission } => {
                if let Some(engine) = &self.options.snap_shots {
                    engine.open_settings(permission);
                }
            }
            Effect::CheckSnapShotPermission { permission } => {
                if let Some(engine) = &self.options.snap_shots {
                    engine.check_permission(permission, self.snap_shot_sink());
                }
            }
            Effect::AskSnapShotPermission { permission } => {
                if let Some(engine) = &self.options.snap_shots {
                    engine.ask_permission(permission, self.snap_shot_sink());
                }
            }
            Effect::ResetSnapShotScreenRecording => {
                if let Some(engine) = &self.options.snap_shots {
                    engine.reset_screen_recording(self.snap_shot_sink());
                }
            }
            Effect::Subscribe { since } => {
                let Some(client) = self.client() else { return };
                if let Some(old) = lock(&self.subscription).take() {
                    old.abort();
                }
                let out = self.out.clone();
                let handle = tokio::spawn(async move {
                    // Task statuses and project/repository changes share one event log: both
                    // streams resume from the same cursor, and the app reloads once both are up.
                    let (mut changes, mut entities) = match async {
                        let changes = client.subscribe_status(since).await?;
                        let entities = client.subscribe_entities(since).await?;
                        Ok((changes, entities))
                    }
                    .await
                    {
                        Ok(streams) => streams,
                        Err(failure) => {
                            out.send(Event::StatusSubscribeFailed(failure));
                            return;
                        }
                    };
                    out.send(Event::StatusSubscribed);
                    loop {
                        tokio::select! {
                            change = changes.recv() => match change {
                                Some(change) => out.send(Event::StatusChanged(change)),
                                None => break,
                            },
                            change = entities.recv() => match change {
                                Some(change) => out.send(Event::EntityChanged(change)),
                                None => break,
                            },
                        }
                    }
                    // One stream closing must not drop what the other already delivered.
                    while let Ok(change) = changes.try_recv() {
                        out.send(Event::StatusChanged(change));
                    }
                    while let Ok(change) = entities.try_recv() {
                        out.send(Event::EntityChanged(change));
                    }
                    out.send(Event::StatusStreamEnded);
                });
                if let Some(old) = lock(&self.subscription).replace(handle.abort_handle()) {
                    old.abort();
                }
            }
            Effect::SubscribeChatList {
                generation,
                delay,
                view,
            } => {
                let Some(client) = self.client() else { return };
                let out = self.out.clone();
                let handle = tokio::spawn(async move {
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    match client.subscribe_chat_list(view).await {
                        Err(failure) => {
                            out.unanswered(&failure);
                            out.send(Event::ChatList(chat_list::Event::SubscribeFailed {
                                generation,
                                failure,
                            }));
                        }
                        Ok(mut items) => {
                            out.send(Event::ChatList(chat_list::Event::Subscribed { generation }));
                            while let Some(item) = items.recv().await {
                                out.send(Event::ChatList(chat_list::Event::Changed {
                                    generation,
                                    item,
                                }));
                            }
                            out.send(Event::ChatList(chat_list::Event::StreamEnded {
                                generation,
                            }));
                        }
                    }
                });
                if let Some(old) = lock(&self.chat_list_stream).replace(handle.abort_handle()) {
                    old.abort();
                }
            }
            Effect::SubscribeAutomationList { generation, delay } => {
                let Some(client) = self.client() else { return };
                let out = self.out.clone();
                let handle = tokio::spawn(async move {
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    match client.subscribe_automation_list().await {
                        Err(failure) => {
                            out.unanswered(&failure);
                            out.send(Event::Automations(automations::Event::SubscribeFailed {
                                generation,
                                failure,
                            }));
                        }
                        Ok(mut changes) => {
                            out.send(Event::Automations(automations::Event::Subscribed {
                                generation,
                            }));
                            while let Some(change) = changes.recv().await {
                                out.send(Event::Automations(automations::Event::Changed {
                                    generation,
                                    change,
                                }));
                            }
                            out.send(Event::Automations(automations::Event::StreamEnded {
                                generation,
                            }));
                        }
                    }
                });
                if let Some(old) = lock(&self.automation_list_stream).replace(handle.abort_handle())
                {
                    old.abort();
                }
            }
            Effect::SubscribeTerminals { generation, delay } => {
                let Some(client) = self.client() else { return };
                let out = self.out.clone();
                let handle = tokio::spawn(async move {
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    match client.subscribe_terminals().await {
                        Err(failure) => {
                            out.unanswered(&failure);
                            out.send(Event::Terminal(terminal::Event::SubscribeFailed {
                                generation,
                                failure,
                            }));
                        }
                        Ok(mut events) => {
                            out.send(Event::Terminal(terminal::Event::Subscribed { generation }));
                            while let Some(event) = events.recv().await {
                                out.send(Event::Terminal(terminal::Event::Changed {
                                    generation,
                                    event,
                                }));
                            }
                            out.send(Event::Terminal(terminal::Event::StreamEnded { generation }));
                        }
                    }
                });
                if let Some(old) = lock(&self.terminal_list_stream).replace(handle.abort_handle()) {
                    old.abort();
                }
            }
            Effect::SubscribeTerminalOutput {
                terminal_id,
                generation,
                from,
            } => {
                let Some(client) = self.client() else { return };
                let out = self.out.clone();
                let handle = tokio::spawn(async move {
                    tracing::debug!(target: "ot_timing", hop = "effect.output.subscribe");
                    let subscribed = client
                        .subscribe_terminal_output(terminal_id.clone(), from)
                        .await;
                    tracing::debug!(target: "ot_timing", hop = "effect.output.subscribed");
                    match subscribed {
                        Err(failure) => {
                            out.unanswered(&failure);
                            out.send(Event::Terminal(terminal::Event::OutputFailed {
                                terminal_id,
                                generation,
                                failure,
                            }));
                        }
                        Ok(mut items) => {
                            while let Some(item) = items.recv().await {
                                tracing::debug!(target: "ot_timing", hop = "effect.output.item");
                                out.send(Event::Terminal(terminal::Event::Output {
                                    terminal_id: terminal_id.clone(),
                                    generation,
                                    item,
                                }));
                            }
                            out.send(Event::Terminal(terminal::Event::OutputEnded {
                                terminal_id,
                                generation,
                            }));
                        }
                    }
                });
                if let Some(old) = lock(&self.terminal_output_stream).replace(handle.abort_handle())
                {
                    old.abort();
                }
            }
            Effect::UnsubscribeTerminalOutput => {
                if let Some(handle) = lock(&self.terminal_output_stream).take() {
                    handle.abort();
                }
            }
            Effect::SubscribeChat {
                chat_id,
                since,
                generation,
                delay,
            } => {
                let Some(client) = self.client_for(Some(chat_id)) else {
                    return;
                };
                let out = self.out.clone();
                let handle = tokio::spawn(async move {
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    match client.subscribe_chat(chat_id, since).await {
                        Err(failure) => {
                            out.unanswered(&failure);
                            out.send(Event::Conversation(conversation::Event::StreamFailed {
                                generation,
                                failure,
                            }));
                        }
                        Ok(mut items) => {
                            out.send(Event::Conversation(conversation::Event::StreamStarted {
                                generation,
                            }));
                            while let Some(item) = items.recv().await {
                                out.send(Event::Conversation(conversation::Event::Streamed {
                                    generation,
                                    item,
                                }));
                            }
                            out.send(Event::Conversation(conversation::Event::StreamEnded {
                                generation,
                            }));
                        }
                    }
                });
                if let Some(old) = lock(&self.chat_stream).replace(handle.abort_handle()) {
                    old.abort();
                }
            }
            Effect::SubscribeDeliveries { automation_id } => {
                let Some(client) = self.client() else { return };
                let out = self.out.clone();
                let handle = tokio::spawn(async move {
                    // A failed follow is not an error to show: the list is read once with the
                    // tab, and the next visit follows again.
                    if let Ok(mut changes) = client.subscribe_deliveries(automation_id).await {
                        while changes.recv().await.is_some() {
                            out.send(Event::AutomationDetail(
                                crate::automation_detail::Event::DeliveriesChanged {
                                    automation_id,
                                },
                            ));
                        }
                    }
                });
                if let Some(old) = lock(&self.deliveries_stream).replace(handle.abort_handle()) {
                    old.abort();
                }
            }
            Effect::FollowRunLog {
                run_id,
                from,
                token,
                delay,
            } => {
                let Some(client) = self.client() else { return };
                let out = self.out.clone();
                let handle = tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    if let Ok(mut events) = client.follow_command_run_log(run_id, from).await {
                        while let Some(event) = events.recv().await {
                            let ended = event == ot_client::CommandLogEvent::Ended;
                            out.command_run(run_id, CommandRunUpdate::Log { token, event });
                            if ended {
                                return;
                            }
                        }
                    }
                    out.command_run(run_id, CommandRunUpdate::LogCut { token });
                });
                if let Some(old) = lock(&self.run_log_stream).replace(handle.abort_handle()) {
                    old.abort();
                }
            }
            Effect::UnfollowRunLog => {
                if let Some(handle) = lock(&self.run_log_stream).take() {
                    handle.abort();
                }
            }
            Effect::UnsubscribeChat => {
                if let Some(handle) = lock(&self.chat_stream).take() {
                    handle.abort();
                }
            }
            Effect::Notify {
                id,
                title,
                body,
                chat_id,
            } => {
                // Every window's app sees the run settle: one posts it.
                if let Some(seat) = &self.options.window
                    && !seat.claim_notification(&id)
                {
                    return;
                }
                let notification = Notification {
                    id,
                    title,
                    body,
                    chat_id: chat_id.map(|id| id.to_string()),
                };
                match &self.options.notifier {
                    Some(notifier) => notifier.notify(notification),
                    None => LogNotifier.notify(notification),
                }
            }
            Effect::InstallCliTools => {
                if let Some(tools) = self.options.cli_tools.clone() {
                    let out = self.out.clone();
                    tokio::task::spawn_blocking(move || {
                        out.send(Event::Welcome(crate::welcome::Event::ToolsInstalled(
                            tools.install(),
                        )));
                    });
                }
            }
            Effect::ToastTimer {
                toast_id,
                generation,
                after,
            } => {
                let out = self.out.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(after).await;
                    out.send(Event::ToastExpired {
                        toast_id,
                        generation,
                    });
                });
            }
            // Never reaches the driver: `App` takes toasts into its queue.
            Effect::Toast(_) => {}
            // Only in a window group: the group shows it once, in the front window.
            Effect::NewsToast(toast) => match &self.options.window {
                Some(seat) => seat.news(toast),
                None => self.out.send(Event::Window(WindowEvent::ShowToast(toast))),
            },
            Effect::OpenLink(link) => match &self.options.window {
                Some(seat) => seat.open_link(link),
                None => self.out.send(Event::Window(WindowEvent::Show(link))),
            },
            Effect::RouteCommandPage(page) => match &self.options.window {
                Some(seat) => seat.command_page(page),
                None => self.out.send(Event::Window(WindowEvent::CommandPage(page))),
            },
            Effect::OpenWindow(tab) => match &self.options.window {
                Some(seat) => seat.open_window(tab),
                None => tracing::info!(target: "ot::platform", "no launcher to open a window"),
            },
            Effect::MoveTab { tab, to } => match &self.options.window {
                Some(seat) => seat.move_tab(tab, to),
                None => tracing::info!(target: "ot::platform", "no launcher to move a tab to"),
            },
            Effect::CloseWindow => {
                if let Some(seat) = &self.options.window {
                    seat.close_window();
                }
            }
            Effect::BringForward => {
                if let Some(seat) = &self.options.window {
                    seat.bring_forward();
                }
            }
            Effect::ShowInWindow { window, target } => {
                if let Some(seat) = &self.options.window {
                    seat.show_in(window, target);
                }
            }
            Effect::CopyText { text } => match &self.options.platform {
                Some(platform) => platform.copy_text(&text),
                None => tracing::info!(target: "ot::platform", "no clipboard to copy to"),
            },
            Effect::CopyImage { png } => match &self.options.platform {
                Some(platform) => platform.copy_image(png),
                None => tracing::info!(target: "ot::platform", "no clipboard to copy to"),
            },
            Effect::RevealPath { path } => open_with_system(&["-R"], path),
            Effect::OpenInEditor { path } => open_with_system(&["-t"], path),
            Effect::OpenUrl { url } => match &self.options.platform {
                Some(platform) => platform.open_url(&url),
                None => {
                    tracing::info!(target: "ot::platform", %url, "no browser to open a link in")
                }
            },
            Effect::OpenInPreviousBrowser { url } => match &self.options.platform {
                Some(platform) => platform.open_in_previous_browser(&url),
                None => {
                    tracing::info!(target: "ot::platform", %url, "no browser to open a link in")
                }
            },
            Effect::CycleAppearance => {
                if let Some(platform) = &self.options.platform {
                    platform.cycle_appearance();
                }
            }
            Effect::ToggleBroadcastMode => {
                if let Some(platform) = &self.options.platform {
                    platform.toggle_broadcast_mode();
                }
            }
            Effect::PrepareNotifications => {
                if let Some(notifier) = &self.options.notifier {
                    notifier.prepare();
                }
            }
            Effect::SaveNotifyPrefs { prefs } => {
                if let Some(dir) = self.options.cache_dir.clone() {
                    tokio::task::spawn_blocking(move || {
                        // A setting that cannot be written only costs the next launch's default.
                        let _ = notifications::save(&dir, &prefs);
                    });
                }
            }
            Effect::SaveLinkPrefs { prefs } => {
                if let Some(seat) = &self.options.window {
                    seat.share_link_prefs(prefs);
                }
                if let Some(dir) = self.options.cache_dir.clone() {
                    tokio::task::spawn_blocking(move || {
                        // A setting that cannot be written only costs the next launch's default.
                        let _ = link_prefs::save(&dir, &prefs);
                    });
                }
            }
            Effect::SaveEnvironmentPrefs { prefs } => {
                if let Some(dir) = self.options.cache_dir.clone() {
                    tokio::task::spawn_blocking(move || {
                        // A star that cannot be saved only costs the next launch's pins.
                        let _ = environment_prefs::save(&dir, &prefs);
                    });
                }
            }
            Effect::SaveIssuesPrefs { prefs } => {
                if let Some(dir) = self.options.cache_dir.clone() {
                    tokio::task::spawn_blocking(move || {
                        // A view that cannot be saved only costs the next launch's defaults.
                        let _ = issues_prefs::save(&dir, &prefs);
                    });
                }
            }
            Effect::SaveChatPrefs { prefs } => {
                if let Some(seat) = self.options.window.clone() {
                    // Merged with the other windows' changes, which take this one's in.
                    let merged = seat.share_chat_prefs(&prefs);
                    if let Some(dir) = self.options.cache_dir.clone() {
                        tokio::task::spawn_blocking(move || {
                            seat.write_chat_prefs(merged, |prefs| {
                                let _ = chat_prefs::save(&dir, prefs);
                            });
                        });
                    }
                } else if let Some(dir) = self.options.cache_dir.clone() {
                    tokio::task::spawn_blocking(move || {
                        // Preferences that cannot be written only cost the next launch's defaults.
                        let _ = chat_prefs::save(&dir, &prefs);
                    });
                }
            }
            // Typed bytes go out one call at a time, so two keystrokes never race each other.
            Effect::TerminalInput { terminal_id, data } => {
                let _ = self.terminal_input.send((terminal_id, data));
            }
            Effect::BrowserPane(command) => self.browser_pane(command),
            Effect::DevicesPane(command) => self.devices_pane(command),
            Effect::UploadAttachment {
                local,
                file_name,
                mime,
                bytes,
            } => self.upload(effects::AttachmentUpload {
                local,
                file_name,
                mime,
                bytes,
            }),
            Effect::CancelAttachmentUpload { local } => {
                if let Some(cancelled) = lock(&self.uploads).remove(&local) {
                    cancelled.store(true, Ordering::SeqCst);
                }
            }
            Effect::AgentTabs { slot, command } => self.agent_tabs(slot, command),
            Effect::SaveTextFile { name, text } => {
                let out = self.out.clone();
                let platform = self.options.platform.clone();
                tokio::spawn(async move {
                    let bytes = async { Ok(text.into_bytes()) };
                    let outcome =
                        crate::file_download::deliver(platform.as_deref(), &name, bytes).await;
                    if let Some(toast) = outcome.toast(&name) {
                        out.send(Event::Window(WindowEvent::ShowToast(toast)));
                    }
                });
            }
            Effect::DownloadChatFile {
                chat_id,
                checkout_id,
                path,
                name,
            } => {
                let Some(client) = self.client_for(Some(chat_id)) else {
                    return;
                };
                let out = self.out.clone();
                let platform = self.options.platform.clone();
                tokio::spawn(async move {
                    let outcome = crate::file_download::run(
                        &*client,
                        platform.as_deref(),
                        chat_id,
                        checkout_id,
                        &path,
                        &name,
                    )
                    .await;
                    if let crate::file_download::Outcome::Failed(failure) = &outcome {
                        out.failed(failure);
                    }
                    if let Some(toast) = outcome.toast(&name) {
                        out.send(Event::Window(WindowEvent::ShowToast(toast)));
                    }
                    drop(refresh);
                });
            }
            Effect::LoadHostOptions {
                token,
                repository_id,
            } => {
                let Some(primary) = self.client() else {
                    return;
                };
                let linked: Vec<_> = self
                    .linked
                    .iter()
                    .map(|env| (env.id.clone(), env.name.clone(), lock(&env.client).clone()))
                    .collect();
                let out = self.out.clone();
                tokio::spawn(async move {
                    let Ok(repositories) = primary.repository_list(false).await else {
                        return;
                    };
                    let Some(here) = repositories.into_iter().find(|r| r.id == repository_id)
                    else {
                        return;
                    };
                    let weights = effects::read_weights(&*primary, repository_id)
                        .await
                        .unwrap_or_default();
                    let mut options = Vec::new();
                    for (id, name, client) in linked {
                        // An environment that does not answer is not offered; its connection
                        // coming up asks again.
                        let Some(client) = client else { continue };
                        if let Ok(Some(option)) =
                            effects::find_on(&*client, &here, &id, &name).await
                        {
                            options.push(option);
                        }
                    }
                    out.send(Event::HostOptions {
                        token,
                        repository_id,
                        options,
                        weights,
                    });
                });
            }
            Effect::SendChat {
                token,
                chat_id,
                prompt,
                driver,
                settings,
                attachments,
                secrets,
                environment: Some(environment),
            } => {
                // A new thread on a linked environment (plan 01a2a1cb, R12): its connection runs
                // it, and every later call for the thread goes there.
                let client = self
                    .linked
                    .iter()
                    .find(|env| env.id == environment)
                    .and_then(|env| lock(&env.client).clone());
                let out = self.out.clone();
                let shared = Arc::clone(self);
                tokio::spawn(async move {
                    let result = match client {
                        Some(client) => {
                            let message = (chat_id, prompt, driver, settings, attachments);
                            effects::send_chat(&*client, message, secrets).await
                        }
                        None => Err(crate::client::ClientFailure::unreachable(
                            "That environment does not answer.",
                        )),
                    };
                    match &result {
                        Ok(sent) => {
                            lock(&shared.chat_environment).insert(sent.chat.id, environment);
                        }
                        Err(failure) => out.failed(failure),
                    }
                    out.send(Event::ChatSendFinished { token, result });
                });
            }
            Effect::ConnectSettingsEnvironments => {
                tokio::spawn(connect_settings_machines(Arc::clone(self)));
            }
            Effect::OnEnvironment { id, effect } => {
                tokio::spawn(perform_on_environment(Arc::clone(self), id, *effect));
            }
            Effect::RouteChat {
                chat_id,
                environment_id,
            } => {
                lock(&self.chat_environment).insert(chat_id, environment_id);
            }
            other => {
                let Some(client) = self.client_for(other.chat_id()) else {
                    if let Some(event) = crate::subscription_limits::unreachable(&other) {
                        self.out.send(Event::SubscriptionLimits(event));
                    }
                    return;
                };
                let out = self.out.clone();
                let avatars = Arc::clone(&self.avatars);
                let images = Arc::clone(&self.images);
                tokio::spawn(async move {
                    effects::perform(&*client, other, &out, &avatars, &images).await;
                    drop(refresh);
                });
            }
        }
    }
}

impl<K: Connector> Shared<K> {
    /// Upload a composer attachment, keeping the flag that cancels it while it runs.
    fn upload(self: &Arc<Self>, upload: effects::AttachmentUpload) {
        let Some(client) = self.client() else {
            // Said, or the chip would wait for its upload for good.
            effects::upload_unreachable(upload, &self.out, &self.images);
            return;
        };
        let local = upload.local;
        let cancelled = Arc::new(AtomicBool::new(false));
        lock(&self.uploads).insert(local, Arc::clone(&cancelled));
        let shared = Arc::clone(self);
        tokio::spawn(async move {
            effects::upload_attachment(&*client, upload, &shared.out, &shared.images, &cancelled)
                .await;
            lock(&shared.uploads).remove(&local);
        });
    }

    /// Keep `handle` as `slot`'s list (`stream` false) or stream, ending the one before.
    fn agent_tabs_task(&self, slot: AgentTabsSlot, stream: bool, handle: Option<AbortHandle>) {
        let mut tasks = lock(&self.agent_tabs_streams);
        let old = match handle {
            Some(handle) => tasks.insert((slot, stream), handle),
            None => tasks.remove(&(slot, stream)),
        };
        if let Some(old) = old {
            old.abort();
        }
    }

    /// The agent tabs' commands (plan 01a27bad): a slot's list and its watched tab's stream, whose
    /// frames are handed on at most one per [`FRAME_INTERVAL`], the newest.
    fn agent_tabs(self: &Arc<Self>, slot: AgentTabsSlot, command: AgentTabsCommand) {
        let send = move |out: &Out, event| out.send(Event::AgentTabs { slot, event });
        match command {
            AgentTabsCommand::Subscribe { owner } => {
                let Some(client) = self.client() else { return };
                let out = self.out.clone();
                let handle = tokio::spawn(async move {
                    match client.subscribe_agent_tabs(owner).await {
                        Err(failure) => send(
                            &out,
                            AgentTabsEvent::Failed {
                                message: failure.message,
                            },
                        ),
                        Ok(mut lists) => {
                            while let Some(tabs) = lists.recv().await {
                                send(&out, AgentTabsEvent::Tabs(tabs));
                            }
                        }
                    }
                });
                self.agent_tabs_task(slot, false, Some(handle.abort_handle()));
            }
            AgentTabsCommand::Unsubscribe => self.agent_tabs_task(slot, false, None),
            AgentTabsCommand::Stream {
                owner,
                target_id,
                generation,
                viewport,
            } => {
                let Some(client) = self.client() else { return };
                let out = self.out.clone();
                let handle = tokio::spawn(async move {
                    let mut items = match client.stream_agent_tab(owner, target_id, viewport).await
                    {
                        Err(failure) => {
                            send(
                                &out,
                                AgentTabsEvent::StreamFailed {
                                    generation,
                                    message: failure.message,
                                },
                            );
                            return;
                        }
                        Ok(items) => items,
                    };
                    let item = |item| AgentTabsEvent::Stream { generation, item };
                    // The newest frame not handed on yet, and when the last one was.
                    let mut held = None;
                    let mut last = Instant::now() - FRAME_INTERVAL;
                    loop {
                        let due = last + FRAME_INTERVAL;
                        tokio::select! {
                            next = items.recv() => match next {
                                None => break,
                                Some(frame @ ot_client::BrowserTabStream::Frame { .. }) => {
                                    if Instant::now() >= due {
                                        last = Instant::now();
                                        held = None;
                                        send(&out, item(frame));
                                    } else {
                                        held = Some(frame);
                                    }
                                }
                                Some(other) => send(&out, item(other)),
                            },
                            () = tokio::time::sleep_until(due), if held.is_some() => {
                                last = Instant::now();
                                if let Some(frame) = held.take() {
                                    send(&out, item(frame));
                                }
                            }
                        }
                    }
                });
                self.agent_tabs_task(slot, true, Some(handle.abort_handle()));
            }
            AgentTabsCommand::Unstream => self.agent_tabs_task(slot, true, None),
            AgentTabsCommand::Resize { viewer, viewport } => {
                let Some(client) = self.client() else { return };
                tokio::spawn(async move {
                    // A stream that ended meanwhile has nothing to resize.
                    let _ = client.resize_agent_tab(viewer, viewport).await;
                });
            }
            AgentTabsCommand::Call(call) => {
                let _ = self.agent_tab_calls.send((slot, call));
            }
        }
    }

    /// The Browser pane's commands (plan 01a27bad): its two streams here, the sign-in window on a
    /// task of its own, and every other call through the ordered queue.
    fn browser_pane(self: &Arc<Self>, command: BrowserPaneCommand) {
        let call = match command {
            BrowserPaneCommand::SubscribeTabs { chat_id } => {
                let Some(client) = self.client() else { return };
                let out = self.out.clone();
                let handle = tokio::spawn(async move {
                    match client.subscribe_browser_tabs(chat_id).await {
                        Err(failure) => out.send(Event::BrowserPane(BrowserPaneEvent::Failed {
                            message: failure.message,
                        })),
                        Ok(mut lists) => {
                            while let Some(tabs) = lists.recv().await {
                                out.send(Event::BrowserPane(BrowserPaneEvent::Tabs(tabs)));
                            }
                        }
                    }
                });
                if let Some(old) = lock(&self.browser_tabs_stream).replace(handle.abort_handle()) {
                    old.abort();
                }
                return;
            }
            BrowserPaneCommand::UnsubscribeTabs => {
                if let Some(handle) = lock(&self.browser_tabs_stream).take() {
                    handle.abort();
                }
                return;
            }
            BrowserPaneCommand::Stream {
                tab_id,
                generation,
                viewport,
            } => {
                let Some(client) = self.client() else { return };
                let out = self.out.clone();
                let handle = tokio::spawn(async move {
                    match client.stream_browser_tab(tab_id, viewport).await {
                        Err(failure) => {
                            out.send(Event::BrowserPane(BrowserPaneEvent::StreamFailed {
                                generation,
                                message: failure.message,
                            }));
                        }
                        Ok(mut items) => {
                            while let Some(item) = items.recv().await {
                                out.send(Event::BrowserPane(BrowserPaneEvent::Stream {
                                    generation,
                                    item,
                                }));
                            }
                        }
                    }
                });
                if let Some(old) = lock(&self.browser_tab_stream).replace(handle.abort_handle()) {
                    old.abort();
                }
                return;
            }
            BrowserPaneCommand::Unstream => {
                if let Some(handle) = lock(&self.browser_tab_stream).take() {
                    handle.abort();
                }
                return;
            }
            BrowserPaneCommand::OpenTunnel { tab_id, port } => {
                let Some(endpoint) = self.connector.tunnel_endpoint() else {
                    self.out
                        .send(Event::BrowserPane(BrowserPaneEvent::TunnelFailed {
                            tab_id,
                            port,
                            message: "this app reaches the daemon on its own machine".to_owned(),
                        }));
                    return;
                };
                let shared = Arc::clone(self);
                tokio::spawn(async move {
                    let event = match ot_client::open_preview_tunnel(&endpoint, tab_id, port).await
                    {
                        Ok(tunnel) => {
                            let origin = tunnel.origin();
                            lock(&shared.preview_tunnels).insert((tab_id, port), tunnel);
                            BrowserPaneEvent::TunnelOpened {
                                tab_id,
                                port,
                                origin,
                            }
                        }
                        Err(err) => BrowserPaneEvent::TunnelFailed {
                            tab_id,
                            port,
                            message: err.to_string(),
                        },
                    };
                    shared.out.send(Event::BrowserPane(event));
                });
                return;
            }
            BrowserPaneCommand::CloseTunnel { tab_id, port } => {
                lock(&self.preview_tunnels).remove(&(tab_id, port));
                return;
            }
            BrowserPaneCommand::OpenSignInWindow => {
                let Some(client) = self.client() else { return };
                let out = self.out.clone();
                tokio::spawn(async move {
                    if let Err(failure) = client.open_browser(None).await {
                        out.send(Event::BrowserPane(BrowserPaneEvent::Failed {
                            message: failure.message,
                        }));
                    }
                });
                return;
            }
            BrowserPaneCommand::Open { chat_id, url } => BrowserTabCall::Open { chat_id, url },
            BrowserPaneCommand::Reveal {
                chat_id,
                url,
                reload,
            } => BrowserTabCall::Reveal {
                chat_id,
                url,
                reload,
            },
            BrowserPaneCommand::Close { tab_id } => BrowserTabCall::Close { tab_id },
            BrowserPaneCommand::Select { tab_id } => BrowserTabCall::Select { tab_id },
            BrowserPaneCommand::Navigate { tab_id, url } => {
                BrowserTabCall::Navigate { tab_id, url }
            }
            BrowserPaneCommand::Back { tab_id } => BrowserTabCall::Back { tab_id },
            BrowserPaneCommand::Forward { tab_id } => BrowserTabCall::Forward { tab_id },
            BrowserPaneCommand::Reload { tab_id } => BrowserTabCall::Reload { tab_id },
            BrowserPaneCommand::Stop { tab_id } => BrowserTabCall::Stop { tab_id },
            BrowserPaneCommand::Input {
                tab_id,
                viewport,
                input,
            } => BrowserTabCall::Input {
                tab_id,
                viewport,
                input,
            },
            BrowserPaneCommand::Resize {
                tab_id,
                viewer,
                viewport,
            } => BrowserTabCall::Resize {
                tab_id,
                viewer,
                viewport,
            },
            BrowserPaneCommand::Find {
                tab_id,
                query,
                index,
            } => BrowserTabCall::Find {
                tab_id,
                query,
                index,
            },
            BrowserPaneCommand::Pick {
                tab_id,
                viewport,
                action,
                x,
                y,
            } => BrowserTabCall::Pick {
                tab_id,
                viewport,
                action,
                x,
                y,
            },
            BrowserPaneCommand::Capture {
                tab_id,
                viewport,
                x,
                y,
                width,
                height,
            } => BrowserTabCall::Capture {
                tab_id,
                viewport,
                x,
                y,
                width,
                height,
            },
            BrowserPaneCommand::RecordStart { tab_id } => BrowserTabCall::RecordStart { tab_id },
            BrowserPaneCommand::RecordStop { tab_id } => BrowserTabCall::RecordStop { tab_id },
            // The app attaches them to the composer; they never come here.
            BrowserPaneCommand::AttachPageChip(_) | BrowserPaneCommand::AttachRecording { .. } => {
                return;
            }
        };
        let _ = self.browser_calls.send(call);
    }

    /// The Devices pane's commands (plan 01a2a1bd): its two streams here, listing and starting on
    /// tasks of their own, as either can take a while, and the rest through the ordered queues.
    fn devices_pane(self: &Arc<Self>, command: DevicesPaneCommand) {
        let out = self.out.clone();
        let send = move |event| out.send(Event::DevicesPane(event));
        let follow = |slot: &Mutex<Option<AbortHandle>>, handle: Option<AbortHandle>| {
            if let Some(old) = std::mem::replace(&mut *lock(slot), handle) {
                old.abort();
            }
        };
        match command {
            DevicesPaneCommand::SubscribeTabs { chat_id } => {
                let Some(client) = self.client() else { return };
                let handle = tokio::spawn(async move {
                    match client.subscribe_device_tabs(chat_id).await {
                        Err(failure) => send(DevicesPaneEvent::TabsFailed {
                            message: failure.message,
                        }),
                        Ok(mut lists) => {
                            while let Some(tabs) = lists.recv().await {
                                send(DevicesPaneEvent::Tabs(tabs));
                            }
                        }
                    }
                });
                follow(&self.device_tabs_stream, Some(handle.abort_handle()));
            }
            DevicesPaneCommand::UnsubscribeTabs => follow(&self.device_tabs_stream, None),
            DevicesPaneCommand::Stream {
                device_id,
                generation,
                size,
            } => {
                let Some(client) = self.client() else { return };
                let handle = tokio::spawn(async move {
                    match client.stream_device(device_id, size).await {
                        Err(failure) => send(DevicesPaneEvent::StreamFailed {
                            generation,
                            message: failure.message,
                        }),
                        Ok(mut items) => {
                            while let Some(item) = items.recv().await {
                                send(DevicesPaneEvent::Stream { generation, item });
                            }
                        }
                    }
                });
                follow(&self.device_stream, Some(handle.abort_handle()));
            }
            DevicesPaneCommand::Unstream => follow(&self.device_stream, None),
            DevicesPaneCommand::List => {
                let Some(client) = self.client() else { return };
                tokio::spawn(async move {
                    send(match client.devices().await {
                        Ok(devices) => DevicesPaneEvent::Listed(devices),
                        Err(failure) => DevicesPaneEvent::ListFailed {
                            message: failure.message,
                        },
                    });
                });
            }
            DevicesPaneCommand::Start { device_id } => {
                let Some(client) = self.client() else { return };
                tokio::spawn(async move {
                    let call = DeviceCall::Start {
                        device_id: device_id.clone(),
                    };
                    match client.device_call(call).await {
                        Ok(DeviceAnswer::Device(device)) => {
                            send(DevicesPaneEvent::Started(device));
                        }
                        Ok(_) => {}
                        Err(failure) => send(DevicesPaneEvent::StartFailed {
                            device_id,
                            message: failure.message,
                        }),
                    }
                });
            }
            DevicesPaneCommand::OpenTab {
                chat_id,
                device_id,
                name,
                kind,
            } => {
                let _ = self.device_tab_calls.send(DeviceCall::OpenTab {
                    chat_id,
                    device_id,
                    name,
                    kind,
                });
            }
            DevicesPaneCommand::CloseTab { chat_id, device_id } => {
                let _ = self
                    .device_tab_calls
                    .send(DeviceCall::CloseTab { chat_id, device_id });
            }
            DevicesPaneCommand::SelectTab { chat_id, device_id } => {
                let _ = self
                    .device_tab_calls
                    .send(DeviceCall::SelectTab { chat_id, device_id });
            }
            DevicesPaneCommand::TakeControl { chat_id, device_id } => {
                let _ = self
                    .device_tab_calls
                    .send(DeviceCall::TakeControl { chat_id, device_id });
            }
            DevicesPaneCommand::HandBack { chat_id, device_id } => {
                let _ = self
                    .device_tab_calls
                    .send(DeviceCall::HandBack { chat_id, device_id });
            }
            DevicesPaneCommand::Resize { viewer, size } => {
                let _ = self.device_calls.send(DeviceCall::Resize { viewer, size });
            }
            DevicesPaneCommand::Stop { device_id } => {
                let Some(client) = self.client() else { return };
                tokio::spawn(async move {
                    let call = DeviceCall::Stop {
                        device_id: device_id.clone(),
                    };
                    send(match client.device_call(call).await {
                        Ok(_) => DevicesPaneEvent::Stopped { device_id },
                        Err(failure) => DevicesPaneEvent::StopFailed {
                            device_id,
                            message: failure.message,
                        },
                    });
                });
            }
            DevicesPaneCommand::Controls { device_id } => {
                let Some(client) = self.client() else { return };
                tokio::spawn(async move {
                    let call = DeviceCall::Controls {
                        device_id: device_id.clone(),
                    };
                    let controls = match client.device_call(call).await {
                        Ok(DeviceAnswer::Controls(controls)) => Ok(controls),
                        Ok(_) => return,
                        Err(failure) => Err(failure.message),
                    };
                    send(DevicesPaneEvent::ControlsRead {
                        device_id,
                        controls,
                    });
                });
            }
            DevicesPaneCommand::Inspect { device_id } => {
                let Some(client) = self.client() else { return };
                tokio::spawn(async move {
                    let call = DeviceCall::Inspect {
                        device_id: device_id.clone(),
                    };
                    let inspection = match client.device_call(call).await {
                        Ok(DeviceAnswer::Inspection(inspection)) => Ok(inspection),
                        Ok(_) => return,
                        Err(failure) => Err(failure.message),
                    };
                    send(DevicesPaneEvent::Inspected {
                        device_id,
                        inspection,
                    });
                });
            }
            // The model sends the next one when this one is done.
            DevicesPaneCommand::Change { device_id, change } => {
                let Some(client) = self.client() else { return };
                tokio::spawn(async move {
                    let call = DeviceCall::Change {
                        device_id: device_id.clone(),
                        change,
                    };
                    let result = client.device_call(call).await;
                    send(DevicesPaneEvent::Changed {
                        device_id,
                        result: result.map(|_| ()).map_err(|failure| failure.message),
                    });
                });
            }
            DevicesPaneCommand::Button { device_id, button } => {
                let _ = self
                    .device_calls
                    .send(DeviceCall::Button { device_id, button });
            }
            DevicesPaneCommand::Rotate {
                device_id,
                rotation,
            } => {
                let _ = self.device_calls.send(DeviceCall::Rotate {
                    device_id,
                    rotation,
                });
            }
            DevicesPaneCommand::Fold { device_id, folded } => {
                let _ = self
                    .device_calls
                    .send(DeviceCall::Fold { device_id, folded });
            }
            DevicesPaneCommand::Input { device_id, input } => {
                let _ = self
                    .device_calls
                    .send(DeviceCall::Input { device_id, input });
            }
        }
    }
}

/// Makes the Devices pane's calls one at a time, in the order asked (plan 01a2a1bd): a drag's steps
/// have to reach the device one after another. What piled up behind a slow answer goes as one call
/// where that does ([`DeviceCall::absorb`]). A call made with no connection is dropped. Ends when the
/// driver does.
async fn send_device_calls<K: Connector>(
    shared: Weak<Shared<K>>,
    mut calls: mpsc::UnboundedReceiver<DeviceCall>,
) {
    let mut next = None;
    loop {
        let taken = match next.take() {
            Some(call) => Some(call),
            None => calls.recv().await,
        };
        let Some(mut call) = taken else { return };
        while next.is_none()
            && let Ok(later) = calls.try_recv()
        {
            next = call.absorb(later);
        }
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let Some(client) = shared.client() else {
            continue;
        };
        let out = shared.out.clone();
        // Not held across the call: the driver may end while the daemon answers.
        drop(shared);
        let tabs = matches!(
            call,
            DeviceCall::OpenTab { .. } | DeviceCall::CloseTab { .. } | DeviceCall::SelectTab { .. }
        );
        // The stream a resize names may have ended meanwhile: nobody misses it.
        let quiet = matches!(call, DeviceCall::Resize { .. });
        let event = match client.device_call(call).await {
            Ok(DeviceAnswer::Tabs(tabs)) => DevicesPaneEvent::TabsChanged(tabs),
            Ok(_) => continue,
            Err(_) if quiet => continue,
            Err(failure) if tabs => DevicesPaneEvent::TabsFailed {
                message: failure.message,
            },
            Err(failure) => DevicesPaneEvent::Failed {
                message: failure.message,
            },
        };
        out.send(Event::DevicesPane(event));
    }
}

/// Makes the Browser pane's calls one at a time, in the order asked (plan 01a27bad), and reports
/// each answer. A call made with no connection is dropped. Ends when the driver does.
async fn send_browser_calls<K: Connector>(
    shared: Weak<Shared<K>>,
    mut calls: mpsc::UnboundedReceiver<BrowserTabCall>,
) {
    while let Some(call) = calls.recv().await {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let Some(client) = shared.client() else {
            continue;
        };
        let out = shared.out.clone();
        // Not held across the call: the driver may end while the daemon answers.
        drop(shared);
        // A pick's failure goes to the picker, which says so or tries the next point.
        let pick = match &call {
            BrowserTabCall::Pick { tab_id, action, .. } => Some((*tab_id, *action)),
            _ => None,
        };
        // So does a capture's, to the annotator, which attaches the region without its crop.
        let capture = match &call {
            BrowserTabCall::Capture { tab_id, .. } => Some(*tab_id),
            _ => None,
        };
        // And a recording's, to the recording, which ends.
        let record = match &call {
            BrowserTabCall::RecordStart { tab_id } => Some((*tab_id, true)),
            BrowserTabCall::RecordStop { tab_id } => Some((*tab_id, false)),
            _ => None,
        };
        let event = match client.browser_tab_call(call).await {
            Ok(BrowserTabAnswer::Done) => continue,
            Ok(BrowserTabAnswer::Tabs(tabs)) => BrowserPaneEvent::Tabs(tabs),
            Ok(BrowserTabAnswer::Opened(tab)) => BrowserPaneEvent::TabOpened(tab),
            Ok(BrowserTabAnswer::Revealed { tabs, reload }) => {
                BrowserPaneEvent::Revealed { tabs, reload }
            }
            Ok(BrowserTabAnswer::Found {
                tab_id,
                query,
                found,
            }) => BrowserPaneEvent::Found {
                tab_id,
                query,
                found,
            },
            Ok(BrowserTabAnswer::Picked {
                tab_id,
                action,
                picked,
            }) => BrowserPaneEvent::PickAnswered {
                tab_id,
                action,
                answer: Ok(picked),
            },
            Ok(BrowserTabAnswer::Captured { tab_id, captured }) => {
                BrowserPaneEvent::CaptureAnswered {
                    tab_id,
                    answer: Ok(captured),
                }
            }
            Ok(BrowserTabAnswer::RecordStarted { tab_id, started }) => {
                BrowserPaneEvent::RecordStarted {
                    tab_id,
                    at_ms: ot_client::domain::UnixMillis::now().0,
                    answer: Ok(started),
                }
            }
            Ok(BrowserTabAnswer::Recorded { tab_id, recording }) => {
                BrowserPaneEvent::RecordStopped {
                    tab_id,
                    answer: Ok(recording),
                }
            }
            Err(failure) => match (pick, capture, record) {
                (Some((tab_id, action)), _, _) => BrowserPaneEvent::PickAnswered {
                    tab_id,
                    action,
                    answer: Err(failure.message),
                },
                (None, Some(tab_id), _) => BrowserPaneEvent::CaptureAnswered {
                    tab_id,
                    answer: Err(failure.message),
                },
                (None, None, Some((tab_id, true))) => BrowserPaneEvent::RecordStarted {
                    tab_id,
                    at_ms: ot_client::domain::UnixMillis::now().0,
                    answer: Err(failure.message),
                },
                (None, None, Some((tab_id, false))) => BrowserPaneEvent::RecordStopped {
                    tab_id,
                    answer: Err(failure.message),
                },
                (None, None, None) => BrowserPaneEvent::Failed {
                    message: failure.message,
                },
            },
        };
        out.send(Event::BrowserPane(event));
    }
}

/// Makes the agent tabs' calls one at a time, in the order asked (plan 01a27bad): a press never
/// overtakes the move before it. A failure is said on the slot's preview. Ends when the driver does.
async fn send_agent_tab_calls<K: Connector>(
    shared: Weak<Shared<K>>,
    mut calls: mpsc::UnboundedReceiver<(AgentTabsSlot, AgentTabCall)>,
) {
    while let Some((slot, call)) = calls.recv().await {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let Some(client) = shared.client() else {
            continue;
        };
        let out = shared.out.clone();
        drop(shared);
        if let Err(failure) = client.agent_tab_call(call).await {
            out.send(Event::AgentTabs {
                slot,
                event: AgentTabsEvent::CallFailed {
                    message: failure.message,
                },
            });
        }
    }
}

/// Sends typed bytes to the daemon in the order they were typed (plan a80e5bd0). A task of its own
/// per keystroke could let a later one overtake an earlier one, so one task makes the calls, one
/// at a time; what was typed into the same terminal while a call was out goes in the next call.
/// Bytes typed with no connection are dropped, as before. Ends when the driver does.
/// On a route that is not the best, probe the better ones every `every` and move to one that
/// answers well: the new connection replaces the old and every subscription is made again on it,
/// as after a reconnect (plan 01a2a1cb, R7).
/// Keep a connection to the linked environment `at`: list the threads that need the user or
/// work there, keep them fresh from its thread feed, and say why when it does not answer (plan
/// 01a2a1cb, R12). Its own backoff: another environment being down never holds this one up.
async fn follow_environment<K: Connector>(shared: Weak<Shared<K>>, at: usize) {
    use crate::environment_set::{Event as EnvEvent, State};
    let Some(strong) = shared.upgrade() else {
        return;
    };
    let (id, name) = (strong.linked[at].id.clone(), strong.linked[at].name.clone());
    let connector = Arc::clone(&strong.linked[at].connector);
    let (out, base) = (strong.out.clone(), strong.options.reconnect_delay);
    drop(strong);
    let state = |state: State| {
        out.send(Event::Environment(EnvEvent::State {
            id: id.clone(),
            state,
        }));
    };
    let mut delay = Duration::ZERO;
    loop {
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        if out.0.is_closed() || shared.upgrade().is_none() {
            return;
        }
        let connected = connector.connect().await;
        let client = match connected {
            Ok(client) => client,
            Err(failure) => {
                let words = crate::connection::stage_words(&connector.attempts(), false, false)
                    .map(|words| in_words_of(&words, &name))
                    .unwrap_or_else(|| format!("Can't reach {name}: {}", failure.message));
                state(State::Offline(words));
                delay = next_delay(delay, base, false);
                continue;
            }
        };
        delay = Duration::ZERO;
        let Some(strong) = shared.upgrade() else {
            return;
        };
        *lock(&strong.linked[at].client) = Some(Arc::clone(&client));
        drop(strong);
        let lost = follow_environment_threads(&shared, &*client, &id, &out, &state).await;
        if let Some(strong) = shared.upgrade() {
            *lock(&strong.linked[at].client) = None;
        }
        state(State::Offline(lost));
        delay = next_delay(delay, base, false);
    }
}

/// List the machines this app's own daemon is linked to, and connect to each that is not (OT plan
/// 01a2bf4f). One that does not answer is offline until Settings asks again.
async fn connect_settings_machines<K: Connector>(shared: Arc<Shared<K>>) {
    use crate::settings_environments::Event as EnvEvent;
    let Some(local) = shared.client() else { return };
    // An older daemon has no list: no machines to choose.
    let Ok(machines) = local.machines().await else {
        return;
    };
    let machines: Vec<(String, String)> = machines
        .into_iter()
        .map(|machine| (format!("machine:{}", machine.name), machine.name))
        .collect();
    let send = |event| {
        shared
            .out
            .send(Event::Settings(crate::settings::Event::Environments(event)));
    };
    send(EnvEvent::Listed(machines.clone()));
    futures_util::future::join_all(machines.into_iter().map(|(id, name)| {
        let (shared, local) = (&shared, &local);
        async move {
            let held = lock(&shared.settings_machines).get(&id).cloned();
            let answers = match held {
                Some(client) => still_answers(&*client, PING_TIMEOUT).await,
                None => false,
            };
            let state = if answers {
                crate::environment_set::State::Online
            } else {
                match local.connect_machine(name).await {
                    Ok(client) => {
                        lock(&shared.settings_machines).insert(id.clone(), client);
                        crate::environment_set::State::Online
                    }
                    Err(failure) => {
                        lock(&shared.settings_machines).remove(&id);
                        crate::environment_set::State::Offline(failure.message)
                    }
                }
            };
            send(EnvEvent::State { id, state });
        }
    }))
    .await;
}

/// Perform a settings effect against the linked machine `id`, and hand back what its otd answered
/// as that machine's. A lost connection there never takes this app offline.
async fn perform_on_environment<K: Connector>(shared: Arc<Shared<K>>, id: String, effect: Effect) {
    use crate::settings_environments::Event as EnvEvent;
    let send = |event| {
        shared
            .out
            .send(Event::Settings(crate::settings::Event::Environments(event)));
    };
    let followed = shared.linked.iter().find(|env| env.id == id);
    let client = match followed {
        Some(env) => lock(&env.client).clone(),
        None => lock(&shared.settings_machines).get(&id).cloned(),
    };
    let offline = |reason: String| EnvEvent::State {
        id: id.clone(),
        state: crate::environment_set::State::Offline(reason),
    };
    let Some(client) = client else {
        send(offline("it does not answer".to_owned()));
        if let Some(event) = crate::subscription_limits::unreachable(&effect) {
            shared.out.send(Event::SubscriptionLimits(event));
        }
        if let Some(event) = crate::usage::unreachable(&effect) {
            shared.out.send(Event::Usage(event));
        }
        if let Some(event) = crate::usage_prices::unreachable(&effect) {
            shared.out.send(Event::UsagePrices(event.of(id)));
        }
        return;
    };
    let (tx, mut answers) = mpsc::unbounded_channel();
    // Its avatars and pictures are not this daemon's: they stay out of the shared caches.
    let (avatars, images) = (AvatarCache::default(), AttachmentImages::default());
    effects::perform(&*client, effect, &Out(tx), &avatars, &images).await;
    while let Ok(event) = answers.try_recv() {
        match event {
            Event::Settings(event) => send(EnvEvent::Of {
                id: id.clone(),
                event: Box::new(event),
            }),
            Event::Catalog(event) => send(EnvEvent::Catalog {
                id: id.clone(),
                event: Box::new(event),
            }),
            // It names the machine itself.
            event @ Event::SubscriptionLimits(_) => shared.out.send(event),
            // Each request has a number of its own, whatever machine it went to.
            event @ Event::Usage(_) => shared.out.send(event),
            Event::UsagePrices(event) => shared.out.send(Event::UsagePrices(event.of(id.clone()))),
            // A followed environment's own connection says when it is lost and back.
            Event::Connection(ConnectionEvent::Lost { reason }) if followed.is_none() => {
                let mut held = lock(&shared.settings_machines);
                if held.get(&id).is_some_and(|now| Arc::ptr_eq(now, &client)) {
                    held.remove(&id);
                    send(offline(reason));
                }
            }
            _ => {}
        }
    }
}

/// Follow the readings of the machine that holds `chat` until aborted. A machine that does not
/// answer, or whose stream ends, is asked again: its readings are cleared meanwhile.
async fn follow_host<K: Connector>(
    shared: Weak<Shared<K>>,
    chat: ChatId,
    environment: Option<String>,
) {
    loop {
        let Some(strong) = shared.upgrade() else {
            return;
        };
        let (client, out) = (strong.client_for(Some(chat)), strong.out.clone());
        drop(strong);
        let send = |stats| {
            out.send(Event::HostStats {
                environment: environment.clone(),
                stats,
            });
        };
        if let Some(client) = client
            && let Ok(mut readings) = client.subscribe_host().await
        {
            while let Some(stats) = readings.recv().await {
                send(Some(stats));
            }
            send(None);
        }
        if out.0.is_closed() {
            return;
        }
        tokio::time::sleep(HOST_RETRY).await;
    }
}

/// How long to wait before asking a machine for its readings again.
const HOST_RETRY: Duration = Duration::from_secs(10);

/// The R8 sentence, said of the environment `name` and not "your computer".
fn in_words_of(words: &str, name: &str) -> String {
    words
        .replace(
            "OpenThrottle on your computer",
            &format!("OpenThrottle on {name}"),
        )
        .replace("Reached your computer", &format!("Reached {name}"))
        .replace("your computer", name)
}

/// While `client` answers, send the environment's live threads; the reason it stopped.
async fn follow_environment_threads<K: Connector>(
    shared: &Weak<Shared<K>>,
    client: &K::Client,
    id: &str,
    out: &Out,
    state: &impl Fn(crate::environment_set::State),
) -> String {
    use crate::environment_set::{Event as EnvEvent, State};
    let mut feed = match client
        .subscribe_chat_list(ot_client::domain::ChatListView::Active)
        .await
    {
        Ok(feed) => feed,
        Err(failure) => {
            return format!(
                "Reached it, but it would not send updates: {}",
                failure.message
            );
        }
    };
    let mut every = tokio::time::interval(ENVIRONMENT_REFRESH);
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut first = true;
    loop {
        let changed = tokio::select! {
            item = feed.recv() => item.is_some().then_some(()),
            _ = every.tick() => Some(()),
        };
        if changed.is_none() {
            return "The connection was lost.".to_owned();
        }
        let items = match effects::read_live_threads(client).await {
            Ok(items) => items,
            Err(failure) => return format!("The connection was lost: {}", failure.message),
        };
        let Some(strong) = shared.upgrade() else {
            return String::new();
        };
        {
            let mut held = lock(&strong.chat_environment);
            for item in &items {
                held.insert(item.chat.id, id.to_owned());
            }
        }
        drop(strong);
        out.send(Event::Environment(EnvEvent::Threads {
            id: id.to_owned(),
            items,
        }));
        if std::mem::take(&mut first) {
            state(State::Online);
        }
        // A burst of changes is one read.
        tokio::time::sleep(ENVIRONMENT_PAUSE).await;
        while feed.try_recv().is_ok() {}
    }
}

/// How often a linked environment's threads are read whether or not its feed said anything.
const ENVIRONMENT_REFRESH: Duration = Duration::from_secs(15);
/// How long changes are gathered into one read.
const ENVIRONMENT_PAUSE: Duration = Duration::from_millis(150);

/// How long the daemon may take to answer a ping before the connection counts as lost.
const PING_TIMEOUT: Duration = Duration::from_secs(10);

/// Whether the daemon answers a ping within `wait`. A refusal is an answer.
async fn still_answers<C: AppClient>(client: &C, wait: Duration) -> bool {
    match tokio::time::timeout(wait, client.ping()).await {
        Ok(Ok(())) => true,
        Ok(Err(failure)) => !failure.is_unanswered(),
        Err(_) => false,
    }
}

async fn follow_routes<K: Connector>(shared: Weak<Shared<K>>, every: Duration) {
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let Some(shared) = shared.upgrade() else {
            return;
        };
        if shared.out.0.is_closed() {
            return;
        }
        if shared.reconnecting.load(Ordering::SeqCst)
            || shared.client().is_none()
            || shared.connector.route().is_none()
        {
            continue;
        }
        let Some(client) = shared.connector.failback().await else {
            continue;
        };
        // The connection dropped while probing: the reconnect in hand wins.
        if shared.reconnecting.load(Ordering::SeqCst) {
            continue;
        }
        shared.stop_subscription();
        *lock(&shared.client) = Some(client);
        shared.out.send(Event::Connection(ConnectionEvent::Route(
            shared.connector.route(),
        )));
        shared
            .out
            .send(Event::Connection(ConnectionEvent::Connected));
    }
}

async fn send_draft_calls<K: Connector>(
    shared: Weak<Shared<K>>,
    mut calls: mpsc::UnboundedReceiver<Effect>,
) {
    while let Some(effect) = calls.recv().await {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let Some(client) = shared.client() else {
            if let Effect::SaveDraft {
                target,
                text,
                items,
                worktree,
            } = effect
            {
                shared
                    .out
                    .send(Event::Composer(composer::Event::DraftSaveFailed {
                        target,
                        text,
                        items,
                        worktree,
                    }));
            }
            continue;
        };
        let (out, avatars) = (shared.out.clone(), Arc::clone(&shared.avatars));
        let images = Arc::clone(&shared.images);
        // Not held across the call: the driver may end while the daemon answers.
        drop(shared);
        effects::perform(&*client, effect, &out, &avatars, &images).await;
    }
}

async fn send_terminal_input<K: Connector>(
    shared: Weak<Shared<K>>,
    mut typed: mpsc::UnboundedReceiver<(TerminalId, Vec<u8>)>,
) {
    let mut waiting = None;
    loop {
        let next = match waiting.take() {
            Some(next) => Some(next),
            None => typed.recv().await,
        };
        let Some((terminal_id, mut data)) = next else {
            return;
        };
        while let Ok((id, more)) = typed.try_recv() {
            if id == terminal_id {
                data.extend(more);
            } else {
                waiting = Some((id, more));
                break;
            }
        }
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let Some(client) = shared.client() else {
            continue;
        };
        let (out, avatars) = (shared.out.clone(), Arc::clone(&shared.avatars));
        let images = Arc::clone(&shared.images);
        // Not held across the call: the driver may end while the daemon answers.
        drop(shared);
        let effect = Effect::TerminalInput { terminal_id, data };
        effects::perform(&*client, effect, &out, &avatars, &images).await;
    }
}

/// What an app event does to the bytes of a terminal the UI follows (plan a80e5bd0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BytesChange {
    /// More bytes after the ones held: the view shows nothing different, only the widget has more
    /// to pull.
    Grew,
    /// A snapshot replaced the buffer (a new epoch, and `loading` clears): the view changes too.
    Replaced,
}

/// The terminal whose buffer an event may change, and how.
fn bytes_change(event: &Event) -> Option<(&str, BytesChange)> {
    let Event::Terminal(terminal::Event::Output {
        terminal_id, item, ..
    }) = event
    else {
        return None;
    };
    match item {
        TerminalOutput::Data { .. } => Some((&terminal_id.0, BytesChange::Grew)),
        TerminalOutput::Snapshot { .. } => Some((&terminal_id.0, BytesChange::Replaced)),
        TerminalOutput::Exited { .. } => None,
    }
}

/// Keeps `terminal_bytes_ready` to one call per [`FRAME`] per terminal without ever making the
/// first call after a quiet spell wait (plan a80e5bd0): a terminal that was last signalled a frame
/// ago or more is signalled at once; one signalled sooner is held, and [`Self::due`] sends the
/// held signal when its frame is over, so the end of a burst is never left unannounced.
#[derive(Debug, Default)]
struct ReadyGate {
    last: HashMap<String, Instant>,
    held: HashSet<String>,
}

impl ReadyGate {
    /// `id` grew at `now`: whether to signal it now.
    fn grew(&mut self, id: &str, now: Instant) -> bool {
        if self
            .last
            .get(id)
            .is_some_and(|last| now.saturating_duration_since(*last) < FRAME)
        {
            self.held.insert(id.to_owned());
            return false;
        }
        self.last.insert(id.to_owned(), now);
        self.held.remove(id);
        true
    }

    /// When the earliest held signal may go out.
    fn deadline(&self) -> Option<Instant> {
        self.held
            .iter()
            .filter_map(|id| self.last.get(id))
            .map(|last| *last + FRAME)
            .min()
    }

    /// The held signals whose frame is over at `now`.
    fn due(&mut self, now: Instant) -> Vec<String> {
        let due: Vec<String> = self
            .held
            .iter()
            .filter(|id| {
                self.last
                    .get(*id)
                    .is_none_or(|last| now.saturating_duration_since(*last) >= FRAME)
            })
            .cloned()
            .collect();
        for id in &due {
            self.held.remove(id);
            self.last.insert(id.clone(), now);
        }
        due
    }
}

/// The `ot_timing` hops (plan a80e5bd0) around a terminal event the app model handles: taken, then
/// applied.
fn timed_terminal_hop(event: &Event) -> Option<(&'static str, &'static str)> {
    match event {
        Event::Intent(Intent::TerminalInput { .. }) => {
            Some(("driver.input.taken", "driver.input.applied"))
        }
        Event::Terminal(terminal::Event::Output { .. }) => {
            Some(("driver.output.taken", "driver.output.applied"))
        }
        Event::Terminal(terminal::Event::Opened(_)) => {
            Some(("driver.opened.taken", "driver.opened.applied"))
        }
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
async fn run<K: Connector>(
    connector: Arc<K>,
    config: AppConfig,
    options: Options,
    sink: Arc<dyn ViewSink>,
    tx: mpsc::UnboundedSender<Event>,
    mut rx: mpsc::UnboundedReceiver<Event>,
    stop: Arc<Notify>,
    open_run: Option<PlanId>,
    avatars: Arc<AvatarCache>,
    images: Arc<AttachmentImages>,
    active_tab: Arc<Mutex<Option<window_tabs_file::SavedTab>>>,
    linked: Vec<LinkedSource<K>>,
) {
    let mut config = config;
    config.window_group = options.window.is_some();
    config.dictation_available = options.dictation.is_some();
    config.snap_shots = options.snap_shots.as_ref().map(|engine| engine.support());
    config.default_browser = options.default_browser;
    config.notifications_available = true;
    config.notifications_log_only = options.notifier.is_none();
    config.cli_tools = options.cli_tools.is_some();
    config.appearance_commands = options.appearance_commands;
    let cache_dir = options.cache_dir.clone();
    let persist_interval = options.persist_interval;
    let cached = cache_dir.as_deref().and_then(cache::load);
    if let Some(dir) = cache_dir.as_deref() {
        // Elevated chat access does not outlive the app session unless remembered.
        config.chat_prefs = chat_prefs::load(dir).for_new_session();
        config.commander_prefs = commander_prefs::load(dir);
        config.issues_prefs = issues_prefs::load(dir);
        config.notify_prefs = notifications::load(dir);
        config.link_prefs = link_prefs::load(dir);
        config.environment_prefs = environment_prefs::load(dir);
        config.dictation_usage = dictation_usage::summarise(&dictation_usage::load(dir));
        // In a window group the launcher read the file, and hands each window its own.
        if options.window.is_none() {
            config.window_tabs = window_tabs_file::load(dir);
        }
    }
    // Alone, the driver keeps its tabs in the file unless it started on others. In a window group
    // the group writes every window's, through the primary's driver.
    let keeps_tabs = options.start_window.is_none() && options.window.is_none();
    if let Some(window) = options.start_window.clone() {
        config.window_tabs = Some(window_tabs_file::SavedWindows {
            version: window_tabs_file::VERSION,
            windows: vec![window],
            last_used: 0,
        });
    }
    // In a window group until the driver stops.
    let joined = options
        .window
        .as_ref()
        .map(|seat| seat.join(tx.clone(), &config.chat_prefs, &config.commander_prefs));
    let outbox = match &options.window {
        Some(seat) => seat.outbox(cache_dir.clone(), &config.daemon_key),
        None => Arc::new(Outbox::open(cache_dir.clone(), &config.daemon_key)),
    };
    config.offline_queue = outbox.join(
        options.window.as_ref().map_or(0, WindowSeat::window),
        tx.clone(),
    );
    config.pull_request_queue = cache_dir
        .as_deref()
        .map(|dir| crate::pull_request_offline::load(dir, &config.daemon_key))
        .unwrap_or_default();
    let daemon_key = config.daemon_key.clone();
    let mut app = App::new(config, cached, now_ms());
    if let Some(seat) = &options.window {
        seat.publish_tabs(app.saved_window());
    }
    // The avatar images the cache directory already holds: badges show them at once, stale.
    app.update(Event::Avatar(avatars::Event::Known(avatars.keys())));
    let (terminal_input, typed) = mpsc::unbounded_channel();
    let (draft_calls, draft_queue) = mpsc::unbounded_channel();
    let (browser_calls, browser_queue) = mpsc::unbounded_channel();
    let (agent_tab_calls, agent_tab_queue) = mpsc::unbounded_channel();
    let (device_calls, device_queue) = mpsc::unbounded_channel();
    let (device_tab_calls, device_tab_queue) = mpsc::unbounded_channel();
    let shared = Arc::new(Shared {
        daemon_key,
        connector,
        options,
        out: Out(tx),
        avatars,
        images,
        uploads: Mutex::default(),
        client: Mutex::new(None),
        subscription: Mutex::new(None),
        chat_list_stream: Mutex::new(None),
        chat_stream: Mutex::new(None),
        automation_list_stream: Mutex::new(None),
        deliveries_stream: Mutex::new(None),
        run_log_stream: Mutex::new(None),
        terminal_list_stream: Mutex::new(None),
        terminal_output_stream: Mutex::new(None),
        clone_stream: Mutex::new(None),
        model_stream: Mutex::new(None),
        updates_stream: Mutex::new(None),
        themes_stream: Mutex::new(None),
        machine_themes: Arc::default(),
        host_stream: Mutex::new(None),
        host_notices_stream: Mutex::new(None),
        diagnostics_stream: Mutex::new(None),
        outbox,
        queue_send: Mutex::new(None),
        reconnecting: AtomicBool::new(false),
        checking: AtomicBool::new(false),
        retry_fast: AtomicBool::new(false),
        retry_now: Notify::new(),
        commander_prefs: Mutex::new(None),
        commander_prefs_write: Mutex::new(()),
        dictation_usage_write: Mutex::new(()),
        terminal_input,
        draft_calls,
        browser_tabs_stream: Mutex::new(None),
        agent_tabs_streams: Mutex::new(HashMap::new()),
        agent_tab_calls,
        browser_tab_stream: Mutex::new(None),
        browser_calls,
        device_tabs_stream: Mutex::new(None),
        device_stream: Mutex::new(None),
        device_calls,
        device_tab_calls,
        preview_tunnels: Mutex::default(),
        port_forwards: Mutex::default(),
        linked: linked
            .into_iter()
            .map(|env| LinkedRuntime {
                id: env.id,
                name: env.name,
                connector: Arc::new(env.connector),
                client: Mutex::new(None),
            })
            .collect(),
        settings_machines: Mutex::default(),
        chat_environment: Mutex::default(),
    });
    for at in 0..shared.linked.len() {
        tokio::spawn(follow_environment(Arc::downgrade(&shared), at));
    }
    tokio::spawn(send_terminal_input(Arc::downgrade(&shared), typed));
    tokio::spawn(follow_routes(
        Arc::downgrade(&shared),
        shared.options.failback_interval,
    ));
    tokio::spawn(send_draft_calls(Arc::downgrade(&shared), draft_queue));
    tokio::spawn(send_browser_calls(Arc::downgrade(&shared), browser_queue));
    for queue in [device_queue, device_tab_queue] {
        tokio::spawn(send_device_calls(Arc::downgrade(&shared), queue));
    }
    tokio::spawn(send_agent_tab_calls(
        Arc::downgrade(&shared),
        agent_tab_queue,
    ));
    if let Some(plan_id) = open_run {
        // Offline at this point: it only builds the screen.
        app.update(Event::Intent(Intent::OpenRun {
            plan_id: plan_id.to_string(),
            run_id: None,
        }));
    }
    // Where the speech model stands, so the composer knows whether dictation can start.
    for effect in app.update(Event::Intent(Intent::CheckDictationModel)) {
        shared.perform(effect);
    }
    // And the SnapShots shortcut, when the user turned them on.
    for effect in app.start_snap_shots() {
        shared.perform(effect);
    }
    // What the cache held shows at once, stale, while the connection is made.
    sink.render(app.view_split());
    *lock(&active_tab) = Some(app.active_saved_tab());
    shared.reconnect();

    let mut frame = tokio::time::interval(FRAME);
    frame.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut persist = tokio::time::interval(persist_interval);
    persist.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // `dirty`: a change to show at the next frame. `streamed`: only streamed output changed, shown
    // once `STREAM_FRAME` has passed since the last render.
    let (mut dirty, mut streamed, mut persist_pending) = (false, false, false);
    let mut rendered = Instant::now();
    let mut ready = ReadyGate::default();
    let mut last_pushed: Option<AppView> = None;
    // When to push a view whose only change is echoed typing (see `adopt_echo`).
    let mut echo_due: Option<tokio::time::Instant> = None;
    // The newest tabs not yet written, when to write them, and the lock that keeps writes in
    // order (see `save_tabs`).
    let tabs_pending: Arc<Mutex<Option<window_tabs_file::SavedWindows>>> = Arc::default();
    let tabs_write: Arc<Mutex<()>> = Arc::default();
    let mut tabs_due: Option<tokio::time::Instant> = None;
    loop {
        let ready_at = ready.deadline();
        tokio::select! {
            () = stop.notified() => break,
            event = rx.recv() => {
                let Some(event) = event else { break };
                let is_stream = matches!(event, Event::Conversation(conversation::Event::Streamed { .. }));
                let timed = timed_terminal_hop(&event);
                // Typing and a widget's size change nothing the view shows: no render for them.
                let typed = matches!(
                    event,
                    Event::Intent(
                        Intent::TerminalInput { .. }
                            | Intent::ResizeTerminal { .. }
                            | Intent::ClaimTerminalSize { .. }
                    )
                );
                let changed = bytes_change(&event).map(|(id, change)| (id.to_owned(), change));
                if let Some((hop, _)) = timed {
                    tracing::debug!(target: "ot_timing", hop, "driver event taken");
                }
                if let Some(seat) = &shared.options.window {
                    seat.taking(&event);
                }
                if matches!(event, Event::Window(WindowEvent::SaveWindows)) {
                    tabs_due = Some(Instant::now() + TABS_SAVE_DELAY);
                }
                let effects = app.update(event);
                // A refresh's effects share one guard: its last holder ends the spin.
                let refresh = effects.iter().find_map(|effect| match effect {
                    Effect::SettleRefresh { generation } => {
                        let (generation, out) = (*generation, shared.out.clone());
                        // A second settle for the same generation changes nothing.
                        tokio::spawn(async move {
                            tokio::time::sleep(REFRESH_MAX_SPIN).await;
                            out.send(Event::RefreshSettled { generation });
                        });
                        Some(Arc::new(RefreshGuard {
                            generation,
                            started: tokio::time::Instant::now(),
                            out: shared.out.clone(),
                        }))
                    }
                    _ => None,
                });
                for effect in effects {
                    if effect == Effect::Persist {
                        persist_pending = true;
                    } else {
                        shared.perform_held(effect, refresh.clone());
                    }
                }
                drop(refresh);
                if let Some(seat) = &shared.options.window {
                    seat.publish_thread(app.pane_thread());
                }
                if let Some(tabs) = app.take_tabs_to_save() {
                    // The other windows look here for the tab that shows a thread.
                    if let Some(seat) = &shared.options.window
                        && let Some(window) = tabs.windows.first()
                    {
                        seat.publish_tabs(window.clone());
                    }
                    if keeps_tabs && cache_dir.is_some() {
                        *lock(&tabs_pending) = Some(tabs);
                        tabs_due = Some(Instant::now() + TABS_SAVE_DELAY);
                    }
                }
                if let Some((_, hop)) = timed {
                    tracing::debug!(target: "ot_timing", hop, "driver event applied");
                }
                // Output alone is not a change to the view: the widget is told to pull instead.
                // A snapshot is one (the epoch and `loading` move), and tells the widget as well.
                if let Some((id, change)) = changed {
                    if change == BytesChange::Replaced {
                        dirty = true;
                    }
                    if ready.grew(&id, Instant::now()) {
                        tracing::debug!(target: "ot_timing", hop = "driver.ready");
                        sink.terminal_bytes_ready(&id);
                    }
                } else if is_stream {
                    streamed = true;
                } else if !typed {
                    // The echo of what was typed is output, above.
                    dirty = true;
                }
            }
            () = tokio::time::sleep_until(ready_at.unwrap_or(rendered)), if ready_at.is_some() => {
                for id in ready.due(Instant::now()) {
                    tracing::debug!(target: "ot_timing", hop = "driver.ready");
                    sink.terminal_bytes_ready(&id);
                }
            }
            _ = frame.tick(), if dirty || streamed => {
                if dirty || rendered.elapsed() >= STREAM_FRAME {
                    tracing::debug!(target: "ot_timing", hop = "driver.view_start");
                    let view = app.view_split();
                    tracing::debug!(target: "ot_timing", hop = "driver.view_built");
                    // Most events change something; some change nothing on screen (a load that
                    // brought the same rows, a status poll). Pushing one of those still costs the
                    // UI a full lift of the view and a SwiftUI update, so skip it (plan f7745a8b).
                    //
                    // A frame that differs only in text a field echoes back as it is typed (the
                    // field already shows it) waits for typing to pause: each push re-lays out the
                    // screen, so pushing per keystroke costs several frames each. Anything else
                    // that changed (the menus a draft opens, whether it can be sent) pushes now.
                    let echoed = last_pushed
                        .as_mut()
                        .is_some_and(|last| crate::app::adopt_echo(&view, last));
                    if last_pushed.as_ref() != Some(&view) {
                        sink.render(view.clone());
                        last_pushed = Some(view);
                        echo_due = None;
                        *lock(&active_tab) = Some(app.active_saved_tab());
                    } else if echoed {
                        echo_due = Some(Instant::now() + ECHO_QUIET);
                    }
                    tracing::debug!(target: "ot_timing", hop = "driver.rendered");
                    rendered = Instant::now();
                    (dirty, streamed) = (false, false);
                }
            }
            () = tokio::time::sleep_until(echo_due.unwrap_or(rendered)), if echo_due.is_some() => {
                // Typing paused: bring the UI's copy of the echoed text up to date.
                echo_due = None;
                let view = app.view_split();
                sink.render(view.clone());
                last_pushed = Some(view);
                rendered = Instant::now();
            }
            () = tokio::time::sleep_until(tabs_due.unwrap_or(rendered)), if tabs_due.is_some() => {
                tabs_due = None;
                if let Some(seat) = shared.options.window.clone() {
                    tokio::task::spawn_blocking(move || seat.save_windows());
                } else if let Some(dir) = cache_dir.clone() {
                    let (pending, write) = (Arc::clone(&tabs_pending), Arc::clone(&tabs_write));
                    tokio::task::spawn_blocking(move || save_tabs(&dir, &pending, &write));
                }
            }
            _ = persist.tick(), if persist_pending => {
                // Only the primary window writes the cache; another keeps its change pending, and
                // writes it at its next tick once it is the primary.
                if !is_primary(&shared.options) {
                    continue;
                }
                persist_pending = false;
                if let Some(dir) = cache_dir.clone() {
                    let data = app.snapshot(now_ms());
                    tokio::task::spawn_blocking(move || {
                        // A cache that cannot be written only costs the offline view.
                        let _ = cache::save(&dir, &data);
                    });
                }
            }
        }
    }
    shared.stop_subscription();
    // Alone, nobody is left to hear the shortcut. A window group's others still are.
    if shared.options.window.is_none()
        && let Some(engine) = &shared.options.snap_shots
        && !app.start_snap_shots().is_empty()
    {
        engine.stop_watching();
    }
    if let Some(dir) = cache_dir.as_deref() {
        // Quitting inside the wait still keeps the tabs as they were left.
        save_tabs(dir, &tabs_pending, &tabs_write);
    }
    if persist_pending
        && is_primary(&shared.options)
        && let Some(dir) = cache_dir
    {
        let _ = cache::save(&dir, &app.snapshot(now_ms()));
    }
    drop(joined);
}

/// Whether this driver writes the shared files: alone, or the primary window of a group.
fn is_primary(options: &Options) -> bool {
    options.window.as_ref().is_none_or(WindowSeat::is_primary)
}

/// Write the newest tabs waiting in `pending`, if any. Each write takes the newest under `write`,
/// so an older one never lands last.
fn save_tabs(
    dir: &std::path::Path,
    pending: &Mutex<Option<window_tabs_file::SavedWindows>>,
    write: &Mutex<()>,
) {
    let _writing = lock(write);
    if let Some(tabs) = lock(pending).take() {
        // Tabs that cannot be written only cost the next launch its tabs.
        let _ = window_tabs_file::save(dir, &tabs);
    }
}

/// Hands `path` to macOS `open` (`-R` reveals it in Finder, `-t` opens it in the default text
/// editor). Elsewhere there is no such tool, so it is logged and dropped.
pub(crate) fn open_with_system(flags: &'static [&'static str], path: String) {
    #[cfg(target_os = "macos")]
    {
        tokio::task::spawn_blocking(move || {
            let status = std::process::Command::new("/usr/bin/open")
                .args(flags)
                .arg(&path)
                .status();
            if !status.is_ok_and(|s| s.success()) {
                tracing::warn!(target: "ot::platform", %path, "could not open the path");
            }
        });
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = flags;
        tracing::info!(target: "ot::platform", %path, "no file manager to open a path in");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_chunk_after_a_quiet_spell_is_signalled_at_once_and_a_burst_once_a_frame() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut gate = ReadyGate::default();
        assert!(gate.grew("a", t0), "the first chunk waits for nothing");
        assert_eq!(gate.deadline(), None);
        // The rest of a burst is held, however many chunks there are.
        for n in 1..10 {
            assert!(!gate.grew("a", t0 + ms(n)));
        }
        assert_eq!(gate.deadline(), Some(t0 + FRAME));
        assert!(gate.due(t0 + ms(10)).is_empty(), "the frame is not over");
        assert_eq!(gate.due(t0 + FRAME), vec!["a".to_owned()]);
        assert_eq!(gate.deadline(), None, "nothing more to announce");
        // A chunk straight after that trailing signal is held for the next frame.
        assert!(!gate.grew("a", t0 + FRAME + ms(1)));
        assert_eq!(gate.deadline(), Some(t0 + FRAME * 2));
        // After a quiet spell the next chunk goes at once again.
        assert_eq!(gate.due(t0 + FRAME * 2).len(), 1);
        assert!(gate.grew("a", t0 + ms(500)));
        // Terminals are gated apart.
        assert!(gate.grew("b", t0 + ms(500)));
    }

    #[tokio::test]
    async fn a_daemon_that_refuses_a_ping_still_answers_and_a_silent_one_does_not() {
        use crate::client::FailureKind;
        let daemon = crate::memory::MemoryDaemon::new(Demo::default());
        let wait = Duration::from_secs(5);
        assert!(still_answers(&daemon, wait).await);
        daemon.set_ping_failure(Some(FailureKind::Forbidden));
        assert!(still_answers(&daemon, wait).await, "a refusal is an answer");
        daemon.set_ping_failure(Some(FailureKind::TimedOut));
        assert!(!still_answers(&daemon, wait).await);
        daemon.set_ping_failure(Some(FailureKind::Unreachable));
        assert!(!still_answers(&daemon, wait).await);
    }

    #[test]
    fn a_starting_daemon_is_tried_often_and_an_offline_one_backed_off() {
        let base = Duration::from_secs(1);
        let ms = Duration::from_millis;
        // Starting: every 250 ms, however long it has been.
        assert_eq!(next_delay(Duration::ZERO, base, true), ms(250));
        assert_eq!(next_delay(ms(250), base, true), ms(250));
        assert_eq!(next_delay(base * 5, base, true), ms(250));
        // Offline: 1, 2, 4, 5, 5 s; and from the fast pace, the backoff starts over.
        assert_eq!(next_delay(Duration::ZERO, base, false), base);
        assert_eq!(next_delay(ms(250), base, false), base);
        assert_eq!(next_delay(base, base, false), base * 2);
        assert_eq!(next_delay(base * 4, base, false), base * 5);
        assert_eq!(next_delay(base * 5, base, false), base * 5);
        // A test's short delay is never made longer.
        assert_eq!(next_delay(Duration::ZERO, ms(10), true), ms(10));
    }
}
