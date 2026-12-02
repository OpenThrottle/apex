//! Views over app-core, in Dioxus (the ADR-08 candidate).
//!
//! [`App`] starts the app model once, keeps the latest `AppView` in a signal and renders it:
//! [`shell`] draws the chrome (tabs, header, connection pill, stale banner) and one module per
//! screen draws its view struct. Nothing here decides anything: buttons follow the view's `can_*`
//! flags, show the `*_disabled_reason`, and send `Intent`s. Colours and sizes come from the
//! generated `tokens.css`.

mod avatar;
mod badge;
mod chat;
mod chat_list;
mod commander;
mod common;
mod composer;
mod detail;
mod drawer;
mod history;
mod inspector;
mod markdown;
mod mcp;
mod pairing;
mod phone;
mod plans;
mod projects;
mod run;
mod sandbox;
mod schedule_editor;
mod scheduled;
mod search;
mod settings;
mod settings_rows;
mod shell;
mod shortcuts;
mod source_control;
mod target_picker;
mod task;
mod text_scale;
mod usage;

use std::sync::{Arc, OnceLock};

pub use commander::{check_dictation_model, toggle_commander};
use dioxus::prelude::*;
pub use history::{HistoryState, history_back, history_forward, use_history_state};
use ot_app_core::AppView;
pub use ot_app_core::driver;
use ot_app_core::driver::{Controller, Options, Source, ViewSink};
pub use ot_app_core::{
    DictationEngine, DictationSink, Intent, ModelAvailability, ModelSink, SourceError, Tab,
    source_from_env,
};
pub use shortcuts::{toggle_session_details, toggle_sidebar};
pub use text_scale::{TextScale, TextZoom, use_text_scale, zoom};
use tokio::sync::mpsc;

// Placeholder edge: tokens reach this crate as generated CSS, not through the Rust API.
use ot_design_tokens as _;

const TOKENS_CSS: Asset = asset!("/assets/tokens.css");
const APP_CSS: Asset = asset!("/assets/app.css");

/// The same two stylesheets compiled into the binary. `asset!` links resolve only when `dx` serves or
/// bundles the app, so a plain `cargo run -p ot-app` would otherwise open unstyled.
const TOKENS_CSS_INLINE: &str = include_str!("../assets/tokens.css");
const APP_CSS_INLINE: &str = include_str!("../assets/app.css");

/// Link the stylesheets as `dx` assets under `dx serve`, which hot-reloads them, and inline them
/// everywhere else: `cargo run`, tests and a `dx`-built bundle launched on its own.
#[component]
fn Stylesheets() -> Element {
    if dioxus::cli_config::is_cli_enabled() {
        rsx! {
            document::Stylesheet { href: TOKENS_CSS }
            document::Stylesheet { href: APP_CSS }
        }
    } else {
        rsx! {
            document::Style { {TOKENS_CSS_INLINE} }
            document::Style { {APP_CSS_INLINE} }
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

/// Forwards the driver's views (on a driver thread) to the UI task.
struct ChannelSink(mpsc::UnboundedSender<AppView>);

impl ViewSink for ChannelSink {
    fn render(&self, view: AppView) {
        let _ = self.0.send(view);
    }
}

/// What a UI needs to start: where the data comes from, where to cache it, and what to open first.
#[derive(Clone, Debug, PartialEq)]
pub struct Launch {
    pub source: Source,
    pub options: OptionsSpec,
    /// Sent once at startup: open a tab, a plan or a query (screenshots and demos).
    pub start_intents: Vec<Intent>,
}

/// The cloneable, comparable part of the driver's [`Options`] a launcher sets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OptionsSpec {
    pub cache_dir: Option<std::path::PathBuf>,
    /// The platform's dictation engine; none hides the composer's mic.
    pub dictation: Option<Dictation>,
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

/// The root component.
#[component]
pub fn App(launch: Launch) -> Element {
    let mut view = use_signal(|| None::<AppView>);
    // A launcher's menu follows the history, when it asked to (`use_history_state`).
    let history = try_use_context::<Signal<history::HistoryState>>();
    let controller: Controller = use_hook(|| {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let _guard = runtime().enter();
        let controller = driver::spawn(
            launch.source.clone(),
            Options {
                cache_dir: launch.options.cache_dir.clone(),
                dictation: launch.options.dictation.as_ref().map(|d| Arc::clone(&d.0)),
                ..Options::default()
            },
            Arc::new(ChannelSink(tx)),
        );
        // Spaced out, so each screen is drawn once before the next intent replaces it (a detail
        // opened at once would never show the list beneath it).
        let starter = controller.clone();
        let intents = launch.start_intents.clone();
        runtime().spawn(async move {
            for (index, intent) in intents.into_iter().enumerate() {
                if index > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                }
                starter.intent(intent);
            }
        });
        // "Today" starts at local midnight: tell the sidebar the local offset, seconds east of UTC.
        let for_offset = controller.clone();
        spawn(async move {
            let mut offset = document::eval("dioxus.send(-new Date().getTimezoneOffset() * 60);");
            if let Ok(seconds) = offset.recv::<i32>().await {
                for_offset.intent(Intent::SetUtcOffset { seconds });
            }
        });
        spawn(async move {
            while let Some(next) = rx.recv().await {
                if let Some(mut history) = history {
                    let now = history::HistoryState::of(&next);
                    if *history.peek() != now {
                        history.set(now);
                    }
                }
                view.set(Some(next));
            }
        });
        controller
    });
    commander::register(&controller);
    use_context_provider(|| controller);
    use_effect(move || {
        if view.read().is_some() {
            ot_app_core::mark_first_frame();
        }
    });
    rsx! {
        // Frames load nothing and never navigate: the sandboxed surfaces are `srcdoc` documents.
        document::Meta { http_equiv: "Content-Security-Policy", content: sandbox::PAGE_POLICY }
        Stylesheets {}
        match view() {
            Some(view) => rsx! {
                // On desktop this is the native window's title (Dock, Mission Control, ⌘`).
                document::Title { "{view.window_title}" }
                shell::Shell { view }
            },
            None => rsx! { div { class: "boot", "Connecting…" } },
        }
    }
}
