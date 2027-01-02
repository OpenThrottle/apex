//! Views over app-core, in Dioxus (the ADR-08 candidate).
//!
//! [`App`] starts the app model once, keeps the latest `AppView` in a signal and renders it:
//! [`shell`] draws the chrome (tabs, header, connection pill, connection and problem banner) and one module per
//! screen draws its view struct. Nothing here decides anything: buttons follow the view's `can_*`
//! flags, show the `*_disabled_reason`, and send `Intent`s. Colours and sizes come from the
//! generated `tokens.css`.

mod actions_editor;
mod agent_clients;
mod agent_feedback;
mod agent_preview;
mod agent_switches;
mod app_windows;
mod appearance;
mod attach_visual;
mod attachment;
mod attachment_preview;
mod automation_detail;
mod automation_editor;
mod automation_items;
mod automation_runs;
mod automation_webhook;
mod automations;
mod avatar;
mod badge;
mod broadcast_mode;
mod browser_pane;
mod changes;
mod chat;
mod chat_list;
mod cite;
mod command_run;
mod commander;
mod common;
mod composer;
mod connection_state;
mod context_preview;
mod continue_on;
mod crash;
mod credential;
mod default_browser;
mod detail;
mod devices_pane;
mod devices_settings;
mod diagnostics;
mod dock;
mod drawer;
mod drop_zone;
mod feedback;
mod file_icon;
mod file_pick;
mod files;
mod front;
mod goal;
mod history;
mod host_stop;
mod inspector;
mod issue_settings;
mod issues;
mod licenses;
mod list_anchor;
mod list_toolbar;
mod loop_validation;
mod loops;
mod machine_themes;
mod machines;
mod markdown;
mod markup;
mod mcp;
mod mcp_skills;
mod model_download;
mod native_browser;
mod needs_you;
mod new_thread;
mod open_in_tab;
mod page;
mod page_scroll;
mod pair_phone;
mod pairing;
mod panels;
mod pasted_keys;
mod permission_settings;
mod phone;
mod picker;
mod plans;
mod popover_list;
mod popover_place;
mod power_settings;
mod project_context;
mod project_folders;
mod projects;
mod properties;
mod pull_request;
mod pull_request_filters;
mod pull_requests;
mod remote_picture;
mod repositories;
mod repository_browser;
mod repository_sheets;
mod request_card;
mod rewind;
mod run;
mod run_status;
mod sandbox;
mod scope_bar;
mod script;
mod search;
mod secrets_settings;
mod session_import;
mod setting_layers;
mod settings;
mod settings_nav;
mod settings_rows;
mod shared_actions;
mod shell;
mod shortcuts;
mod sidebar_resize;
mod sign_in_import;
mod skill_detail;
mod skill_library;
mod skills_tab;
#[cfg(test)]
mod slots;
mod snap_shot_settings;
mod source_control;
mod source_switch;
mod split_panes;
mod stepper;
mod subscription_limits;
mod table_copy;
mod target_picker;
mod task;
mod task_rail;
mod terminal;
mod terminal_touch;
mod text_menu;
mod text_scale;
mod theme_actions;
mod theme_cards;
mod theme_editor;
mod theme_image;
mod theme_import;
mod theme_picker;
mod thread_find;
mod thread_settings;
mod toasts;
mod tooltip;
mod usage;
mod usage_consent;
mod usage_prices;
mod usage_sources;
mod welcome;
mod window_tabs;
mod worktree_picker;

use std::sync::{Arc, OnceLock};

pub use app_windows::{
    AppWindow, WindowRequest, WindowState, move_tab_to_new_window, set_front_window,
    use_window_state, window_active_tab, window_group, window_requests,
};
pub use appearance::{AppearancePrefs, use_appearance};
pub use browser_pane::browser_pane_has_focus;
pub use commander::{check_dictation_model, check_permissions, toggle_commander};
pub use connection_state::{
    ConnectionState, DaemonHost, report_daemon_lifecycle, report_daemon_replaced, send_intent,
    set_daemon_host, use_connection_state,
};
pub use crash::log_panics;
pub use default_browser::{DefaultBrowserHost, open_opened_links, set_default_browser_host};
use dioxus::prelude::*;
pub use front::InFront;
pub use history::{HistoryState, history_back, history_forward, use_history_state};
pub use native_browser::{
    NativeBrowserHost, NativeEvents, NativePane, NativeRect, NativeTab, set_native_browser_host,
};
use ot_app_core::AppView;
pub use ot_app_core::browser_engine::{BrowserEngine, EngineHost, url_host};
pub use ot_app_core::browser_pane::{BrowserNativeAction, BrowserNativeRequest, BrowserPaneInput};
pub use ot_app_core::default_browser::{DefaultBrowserStatus, PreviousBrowser};
pub use ot_app_core::domain::{annotate_expression, pick_expression};
pub use ot_app_core::driver;
use ot_app_core::driver::{Controller, Options, Source, ViewSink};
pub use ot_app_core::environments::configure as configure_environments;
pub use ot_app_core::script::Script;
pub use ot_app_core::snap_shot;
/// What a launcher does with [`PairingScreen`]'s credentials: keep them, then connect.
pub use ot_app_core::source::{
    SOURCE_DAEMON, SOURCE_REMOTE, can_use_this_mac, default_source, load_credentials_with,
    remote_source, save_credentials, save_credentials_with, saved_source, set_saved_source,
    with_credentials_path,
};
/// The windows kept from the last launch in a cache folder; `None` when there are none to read.
pub use ot_app_core::window_tabs_file::load as load_saved_windows;
/// One window's tabs, as a window starts on them (`Launch::start_window`), and every window's,
/// as a launcher restores them at launch (`load_saved_windows`).
pub use ot_app_core::window_tabs_file::{SavedFrame, SavedTab, SavedWindow, SavedWindows};
pub use ot_app_core::{
    ActionsInput, AddAction, AddRepositoryInput, ConnectionStatus, Credentials, DaemonLifecycle,
    DictationEngine, DictationSink, FileInput, Intent, IssueCredentialInput, IssuePickerKind,
    IssueSettingsInput, IssuesInput, McpImportInput, McpInput, ModelAvailability, ModelSink,
    ProjectDetailInput, ProjectTab, PublishInput, RepositoryDetailInput, RepositorySkillsInput,
    RepositoryTab, RewindInput, SettingsPage, SkillLibraryInput, SnapShotEngine, SourceError, Tab,
    TaskTab, ThreadRepositoriesInput, TokenStore, WidthClass, demo_tracker_intents,
    source_from_env, source_from_env_with,
};
pub use ot_app_core::{CliTools, CliToolsOutcome};
pub use ot_app_core::{Notification, Notifier};
pub use pair_phone::{PairingScreen, QrScanner};
pub use repository_sheets::{FolderPanel, PanelFuture, WorkspacePanel};
pub use script::{set_window_focuser, set_window_opener, set_window_sizer};
pub use shell::NARROW_MAX_WIDTH;
pub use shortcuts::{
    change_appearance, change_theme, close_browser_tab, close_focused_terminal, close_window_tab,
    new_browser_tab, new_terminal, new_window_tab, next_window_tab, open_welcome,
    previous_window_tab, reopen_window_tab, take_snap_shot, terminal_close_confirm_open,
    terminal_has_focus, terminal_takes_commander_key, toggle_maximized_pane,
    toggle_session_details, toggle_sidebar, toggle_terminal,
};
pub use source_switch::{SourceHost, set_source_host};
pub use table_copy::{CopyPng, ImageClipboard};
pub use terminal::head as terminal_head;
pub use text_scale::{TextScale, TextZoom, use_text_scale, zoom, zoom_text_or_page};
use tokio::sync::{broadcast, mpsc};

// Placeholder edge: tokens reach this crate as generated CSS, not through the Rust API.
use ot_design_tokens as _;

const TOKENS_CSS: Asset = asset!("/assets/tokens.css");
const APP_CSS: Asset = asset!("/assets/app.css");

/// The same two stylesheets compiled into the binary. `asset!` links resolve only when `dx` serves or
/// bundles the app, so a plain `cargo run -p ot-app` would otherwise open unstyled.
const TOKENS_CSS_INLINE: &str = include_str!("../assets/tokens.css");
const APP_CSS_INLINE: &str = include_str!("../assets/app.css");
/// The OpenThrottle mark the sidebar's brand row shows: two colours on a transparent ground, cropped
/// to the artwork. Linked and inlined as the stylesheets are.
const LOGO_SVG: Asset = asset!("/assets/logo.svg");
const LOGO_SVG_INLINE: &str = include_str!("../assets/logo.svg");

/// The mark's `src`: the `dx` asset under `dx serve`, else a `data:` URL of the compiled-in file.
pub(crate) fn logo_src() -> String {
    if dioxus::cli_config::is_cli_enabled() {
        LOGO_SVG.to_string()
    } else {
        use base64::Engine as _;
        let encoded = base64::engine::general_purpose::STANDARD.encode(LOGO_SVG_INLINE);
        format!("data:image/svg+xml;base64,{encoded}")
    }
}

/// xterm.js's stylesheet (vendored, MIT; see `assets/vendor/xterm/`), always inline: the terminal
/// script is inlined too, so nothing is fetched at runtime.
const XTERM_CSS_INLINE: &str = include_str!("../assets/vendor/xterm/xterm.css");

/// Link the stylesheets as `dx` assets under `dx serve`, which hot-reloads them, and inline them
/// everywhere else: `cargo run`, tests and a `dx`-built bundle launched on its own.
#[component]
fn Stylesheets() -> Element {
    if dioxus::cli_config::is_cli_enabled() {
        rsx! {
            document::Stylesheet { href: TOKENS_CSS }
            document::Stylesheet { href: APP_CSS }
            document::Style { {XTERM_CSS_INLINE} }
        }
    } else {
        rsx! {
            document::Style { {TOKENS_CSS_INLINE} }
            document::Style { {APP_CSS_INLINE} }
            document::Style { {XTERM_CSS_INLINE} }
        }
    }
}

/// The runtime the app driver runs on, separate from the UI's own executor.
fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap_or_else(|err| panic!("cannot start the app runtime: {err}"))
    })
}

/// Forwards the driver's views (on a driver thread) to the UI task, and its "this terminal has
/// bytes to pull" notifications straight to the terminal widget, past the view (plan a80e5bd0).
struct ChannelSink {
    views: mpsc::UnboundedSender<AppView>,
    terminal_ready: broadcast::Sender<String>,
}

impl ViewSink for ChannelSink {
    fn render(&self, view: AppView) {
        let _ = self.views.send(view);
    }

    fn terminal_bytes_ready(&self, terminal_id: &str) {
        // Nobody listens while no terminal widget is mounted: nothing to pull for.
        let _ = self.terminal_ready.send(terminal_id.to_owned());
    }
}

/// What a UI needs to start: where the data comes from, where to cache it, and what to open first.
#[derive(Clone, Debug, PartialEq)]
pub struct Launch {
    pub source: Source,
    pub options: OptionsSpec,
    /// Sent once at startup: open a tab, a plan or a query (screenshots and demos).
    pub start_intents: Vec<Intent>,
    /// A pause before each start intent, so one can wait for what the one before it loads
    /// (screenshots of the multi-step flows); zero sends them all at once.
    pub start_intent_delay: std::time::Duration,
    /// Open a conversation's changes panel at once instead of folded (screenshots, demos).
    pub changes_open: bool,
    /// `OT_APP_SCRIPT`, run once the start intents are sent (profiling: `cargo xtask profile-app`).
    pub script: Option<Script>,
    /// The window starts on these tabs and sidebar: one New Window opened, or one the launcher
    /// restored (`driver::Options::start_window`). `None`: one tab on Plans with several windows
    /// (the launcher restores them), the saved tabs with one.
    pub start_window: Option<SavedWindow>,
}

/// The cloneable, comparable part of the driver's [`Options`] a launcher sets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OptionsSpec {
    pub cache_dir: Option<std::path::PathBuf>,
    /// The platform's dictation engine; none hides the composer's mic.
    pub dictation: Option<Dictation>,
    /// The platform's window capture; none hides SnapShots.
    pub snap_shots: Option<SnapShotsHandle>,
    /// The platform's native folder panel (Add folder); none leaves the sheet to report it dismissed.
    pub folder_panel: Option<FolderPanel>,
    /// The platform's native file panel for a `.code-workspace` (Import workspace on a project).
    pub workspace_panel: Option<WorkspacePanel>,
    /// The platform's image clipboard; none leaves out "Copy as image" on a table.
    pub image_clipboard: Option<ImageClipboard>,
    /// The platform's save panel (Save a copy of a file); none saves into the Downloads folder.
    pub save_panel: Option<SavePanel>,
    /// The platform's desktop notifications; none leaves them in the log.
    pub notifier: Option<NotifierHandle>,
    /// Show the Welcome page to a new data folder.
    pub welcome: bool,
    /// Installs the command-line tools for the Welcome page.
    pub cli_tools: Option<CliToolsHandle>,
}

/// The platform's command-line tools installer, compared by identity like [`NotifierHandle`].
#[derive(Clone)]
pub struct CliToolsHandle(pub Arc<dyn CliTools>);

impl PartialEq for CliToolsHandle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for CliToolsHandle {}

impl std::fmt::Debug for CliToolsHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CliToolsHandle")
    }
}

/// A platform notifier, compared by identity so [`OptionsSpec`] stays comparable.
#[derive(Clone)]
pub struct NotifierHandle(pub Arc<dyn Notifier>);

impl PartialEq for NotifierHandle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for NotifierHandle {}

impl std::fmt::Debug for NotifierHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NotifierHandle")
    }
}

/// A dictation engine, compared by identity so [`OptionsSpec`] stays comparable.
#[derive(Clone)]
pub struct Dictation(pub Arc<dyn DictationEngine>);

impl PartialEq for Dictation {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Dictation {}

impl std::fmt::Debug for Dictation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Dictation")
    }
}

/// A SnapShots engine, compared by identity like [`Dictation`].
#[derive(Clone)]
pub struct SnapShotsHandle(pub Arc<dyn SnapShotEngine>);

impl PartialEq for SnapShotsHandle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for SnapShotsHandle {}

impl std::fmt::Debug for SnapShotsHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SnapShotsHandle")
    }
}

#[cfg(target_os = "ios")]
mod share_sheet;
#[cfg(target_os = "ios")]
mod status_bar;

/// The platform's save panel behind Save a copy: given the file's name, it resolves to the place
/// chosen, or `None` when it was cancelled.
#[derive(Clone)]
pub struct SavePanel(pub Arc<dyn Fn(String) -> ot_app_core::SaveFuture + Send + Sync>);

impl PartialEq for SavePanel {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for SavePanel {}

impl std::fmt::Debug for SavePanel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SavePanel")
    }
}

/// What the driver asked of the page: `Effect::CopyText`, `Effect::CopyImage` and `Effect::OpenUrl`.
enum PlatformRequest {
    Copy(String),
    CopyImage(Vec<u8>),
    Open(String),
    /// `Effect::OpenInPreviousBrowser`: a scheme the app does not handle.
    OpenInPrevious(String),
    /// `Platform::share_file`: the system share sheet (iOS).
    Share(std::path::PathBuf),
    /// `Effect::CycleAppearance`: the next color scheme.
    CycleAppearance,
    /// `Effect::ToggleBroadcastMode`.
    ToggleBroadcastMode,
    /// `Platform::machine_themes`: what `otd` publishes now.
    MachineThemes(Box<ot_app_core::published_themes::MachineThemes>),
}

/// Hands the driver's clipboard and link requests to the UI thread.
struct ChannelPlatform(mpsc::UnboundedSender<PlatformRequest>, Option<SavePanel>);

impl ot_app_core::Platform for ChannelPlatform {
    fn save_file(&self, suggested_name: &str) -> Option<ot_app_core::SaveFuture> {
        self.1
            .as_ref()
            .map(|panel| (panel.0)(suggested_name.to_owned()))
    }

    fn copy_text(&self, text: &str) {
        // The page is gone when the receiver is: nothing left to copy to.
        let _ = self.0.send(PlatformRequest::Copy(text.to_owned()));
    }

    fn copy_image(&self, png: Vec<u8>) {
        let _ = self.0.send(PlatformRequest::CopyImage(png));
    }

    fn share_file(&self, path: &std::path::Path) -> bool {
        cfg!(target_os = "ios")
            && self
                .0
                .send(PlatformRequest::Share(path.to_path_buf()))
                .is_ok()
    }

    fn open_url(&self, url: &str) {
        let _ = self.0.send(PlatformRequest::Open(url.to_owned()));
    }

    fn open_in_previous_browser(&self, url: &str) {
        let _ = self.0.send(PlatformRequest::OpenInPrevious(url.to_owned()));
    }

    fn cycle_appearance(&self) {
        let _ = self.0.send(PlatformRequest::CycleAppearance);
    }

    fn toggle_broadcast_mode(&self) {
        let _ = self.0.send(PlatformRequest::ToggleBroadcastMode);
    }

    fn machine_themes(&self, themes: ot_app_core::published_themes::MachineThemes) {
        let _ = self
            .0
            .send(PlatformRequest::MachineThemes(Box::new(themes)));
    }
}

/// Carries out one request from the driver; links go to `opener` (the system browser in the app,
/// a stand-in in tests) and a failure to `failed`.
fn perform(
    request: PlatformRequest,
    opener: common::Opener,
    failed: impl FnOnce(String) + Send + 'static,
) {
    match request {
        PlatformRequest::Copy(text) => common::copy_text(&text),
        // Handled by the caller, which holds the launcher's image clipboard.
        PlatformRequest::CopyImage(_) => {}
        // Handled by the caller too, which can reach the appearance.
        PlatformRequest::CycleAppearance
        | PlatformRequest::ToggleBroadcastMode
        | PlatformRequest::MachineThemes(_) => {}
        PlatformRequest::Share(path) => {
            #[cfg(target_os = "ios")]
            if !share_sheet::present(&path) {
                failed(format!("Could not share {}", path.display()));
            }
            #[cfg(not(target_os = "ios"))]
            let _ = (path, failed);
        }
        PlatformRequest::Open(url) => common::open_with(&url, opener, failed),
        // The browser before OpenThrottle, when the launcher knows one; else the system's opener.
        PlatformRequest::OpenInPrevious(url) => {
            if !default_browser::open_in_other_browser(&url) {
                common::open_with(&url, opener, failed);
            }
        }
    }
}

/// The root component.
#[component]
pub fn App(launch: Launch) -> Element {
    let mut view = use_signal(|| None::<AppView>);
    // A launcher's menu follows the history, when it asked to (`use_history_state`).
    let history = try_use_context::<Signal<history::HistoryState>>();
    // And its status item follows the connection (`use_connection_state`).
    let connection = try_use_context::<Signal<ConnectionState>>();
    // And its window's tabs and title, with several windows (`use_window_state`).
    let window_state = try_use_context::<Signal<app_windows::WindowState>>();
    let window = app_windows::use_this_window();
    let controller: Controller = use_hook(|| {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (platform_tx, mut platform_rx) = mpsc::unbounded_channel::<PlatformRequest>();
        let (terminal_ready, _) = broadcast::channel(64);
        // Told of each new view while a script runs, so a waiting step looks again.
        // Every window's while a script runs anywhere: `inwindow` can hand it to any of them.
        let view_changed = (launch.script.is_some() || script::scripted())
            .then(|| Arc::new(tokio::sync::Notify::new()));
        provide_context(terminal::TerminalReady(terminal_ready.clone()));
        // A local address means the same server to this app as to the daemon (native Browser
        // tabs) only on the daemon's own machine.
        provide_context(native_browser::SameMachine(!matches!(
            launch.source,
            Source::Remote { .. }
        )));
        let _guard = runtime().enter();
        let controller = driver::spawn(
            launch.source.clone(),
            Options {
                cache_dir: launch.options.cache_dir.clone(),
                dictation: launch.options.dictation.as_ref().map(|d| Arc::clone(&d.0)),
                snap_shots: launch.options.snap_shots.as_ref().map(|s| Arc::clone(&s.0)),
                notifier: launch
                    .options
                    .notifier
                    .as_ref()
                    .map(|n| broadcast_mode::masking(&n.0)),
                welcome: launch.options.welcome,
                cli_tools: launch.options.cli_tools.as_ref().map(|t| Arc::clone(&t.0)),
                appearance_commands: true,
                platform: Some(Arc::new(ChannelPlatform(
                    platform_tx,
                    launch.options.save_panel.clone(),
                ))),
                default_browser: default_browser::status_probe(),
                start_window: launch.start_window.clone(),
                // A launcher with several windows names each: their drivers share one group.
                window: try_consume_context::<AppWindow>().map(app_windows::seat),
                ..Options::default()
            },
            Arc::new(ChannelSink {
                views: tx,
                terminal_ready,
            }),
        );
        // What the launcher reported about the daemon before this app started.
        app_windows::register(window, &controller);
        connection_state::replay_daemon_lifecycle(&controller);
        // Links macOS opened the app with, before it was up.
        default_browser::replay_opened_links(&controller);
        let starter = controller.clone();
        if launch.start_intent_delay.is_zero() {
            for intent in launch.start_intents.iter().cloned() {
                starter.intent(intent);
            }
        } else {
            let (intents, delay) = (launch.start_intents.clone(), launch.start_intent_delay);
            runtime().spawn(async move {
                for intent in intents {
                    tokio::time::sleep(delay).await;
                    starter.intent(intent);
                }
            });
        }
        // "Today" starts at local midnight: tell the sidebar the local offset, seconds east of UTC.
        let for_offset = controller.clone();
        spawn(async move {
            let mut offset = document::eval("dioxus.send(-new Date().getTimezoneOffset() * 60);");
            if let Ok(seconds) = offset.recv::<i32>().await {
                for_offset.intent(Intent::SetUtcOffset { seconds });
            }
            // Its name too: a snooze until "tomorrow 9:00" has to know when the clocks change.
            let mut zone = document::eval(
                "dioxus.send(Intl.DateTimeFormat().resolvedOptions().timeZone || '');",
            );
            if let Ok(timezone) = zone.recv::<String>().await {
                for_offset.intent(Intent::SetDeviceTimezone { timezone });
            }
        });
        // The clipboard and the browser are reached through the page, which only this thread can
        // talk to: the driver's calls arrive here.
        let images = launch.options.image_clipboard.clone();
        spawn(async move {
            while let Some(request) = platform_rx.recv().await {
                let controller: Controller = consume_context();
                if let PlatformRequest::CopyImage(png) = &request {
                    let error = match &images {
                        Some(clipboard) => (clipboard.0)(png).err(),
                        None => Some("This device cannot copy images".to_owned()),
                    };
                    controller.intent(Intent::ImageCopied { error });
                    continue;
                }
                if let PlatformRequest::MachineThemes(published) = request {
                    if let Some(themes) = try_consume_context::<appearance::Themes>() {
                        themes.set_published(*published);
                    }
                    continue;
                }
                if matches!(request, PlatformRequest::CycleAppearance) {
                    if let Some(appearance) = try_consume_context::<Signal<AppearancePrefs>>() {
                        let scheme = appearance.peek().scheme.next();
                        appearance::update(appearance, |prefs| prefs.with_scheme(scheme));
                        controller.intent(Intent::AppearanceCycled { scheme });
                    }
                    continue;
                }
                if matches!(request, PlatformRequest::ToggleBroadcastMode) {
                    if let Some(on) = broadcast_mode::toggle() {
                        controller.intent(Intent::BroadcastModeChanged { on });
                    }
                    continue;
                }
                perform(request, common::native_open, move |reason| {
                    controller.intent(Intent::LinkNotOpened { reason });
                });
            }
        });
        let script_changed = view_changed.clone();
        spawn(async move {
            while let Some(next) = rx.recv().await {
                if let Some(mut history) = history {
                    let now = history::HistoryState::of(&next);
                    if *history.peek() != now {
                        history.set(now);
                    }
                }
                if let Some(mut connection) = connection {
                    let now = ConnectionState::of(&next);
                    if *connection.peek() != now {
                        connection.set(now);
                    }
                }
                view.set(Some(next));
                if let Some(changed) = &script_changed {
                    changed.notify_one();
                }
            }
        });
        if let Some(changed) = view_changed {
            script::start(
                launch.script.clone(),
                view,
                controller.clone(),
                changed,
                window,
            );
        }
        controller
    });
    if let Some(panel) = launch.options.folder_panel.clone() {
        use_hook(|| provide_context(panel));
    }
    if let Some(panel) = launch.options.workspace_panel.clone() {
        use_hook(|| provide_context(panel));
    }
    if let Some(clipboard) = launch.options.image_clipboard.clone() {
        use_hook(|| provide_context(clipboard));
    }
    let hiding = broadcast_mode::use_hiding();
    use_effect(move || {
        if let (Some(mut state), Some(view)) = (window_state, view.read().as_ref()) {
            let mut now = app_windows::WindowState::of(view);
            now.title = broadcast_mode::shown(&now.title, hiding());
            if *state.peek() != now {
                state.set(now);
            }
        }
    });
    let changes_open = launch.changes_open;
    use_hook(|| provide_context(changes::ChangesOpen(changes_open)));
    app_windows::register(window, &controller);
    use_drop(move || app_windows::unregister(window));
    use_context_provider(|| controller);
    use_effect(move || {
        if view.read().is_some() {
            ot_app_core::mark_first_frame();
        }
    });
    rsx! {
        // Nothing here loads from the network, and frames load nothing at all.
        document::Meta { http_equiv: "Content-Security-Policy", content: sandbox::PAGE_POLICY }
        Stylesheets {}
        match view() {
            Some(view) => rsx! {
                // On desktop this is the native window's title (Dock, Mission Control, ⌘`).
                document::Title { {broadcast_mode::shown(&view.window_title, hiding())} }
                // A panic in a screen stops at the guard: this app, its tabs and its window go on.
                crash::Guard { shell::Shell { view } }
            },
            None => rsx! { div { class: "boot", "Connecting…" } },
        }
    }
}

#[cfg(test)]
mod platform_tests {
    use super::{PlatformRequest, perform};
    use std::sync::mpsc;
    use std::time::Duration;

    static SEEN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    fn record(url: &str) -> Result<(), String> {
        SEEN.lock().map_err(|e| e.to_string())?.push(url.to_owned());
        Ok(())
    }

    fn refuse(_: &str) -> Result<(), String> {
        Err("no browser".to_owned())
    }

    #[test]
    fn an_open_request_reaches_the_opener_with_the_url_unchanged() {
        let url = "https://github.com/openthrottle/apex/issues/new?title=a%20b&labels=bug";
        perform(PlatformRequest::Open(url.to_owned()), record, |_| {});
        // The opener runs on its own thread.
        for _ in 0..500 {
            if !SEEN.lock().expect("lock").is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(*SEEN.lock().expect("lock"), vec![url.to_owned()]);
    }

    #[test]
    fn a_failed_open_is_reported() {
        let (tx, rx) = mpsc::channel();
        perform(
            PlatformRequest::Open("https://x.test/".to_owned()),
            refuse,
            move |r| {
                let _ = tx.send(r);
            },
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)).as_deref(),
            Ok("no browser")
        );
    }
}
