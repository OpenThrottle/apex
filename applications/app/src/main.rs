//! The desktop and mobile app shell: launches the Dioxus UI.
//!
//! Environment (desktop):
//! - `OT_SOURCE=daemon` (with `OTD_SOCKET`, default `~/.openthrottle/apex/otd.sock`) shows a real
//!   daemon; anything else shows demo data, and always does on iOS for now.
//! - `OT_APP_START_TAB=plans|search|settings`, `OT_APP_OPEN_PLAN=<id>` (plus `OT_APP_OPEN_RUN=1`
//!   for its live run) and `OT_APP_QUERY=<text>` open that first (screenshots, demos).
//! - `OT_DEMO_AUTOSTART`, `OT_DEMO_LINES_PER_SECOND`, `OT_DEMO_START_ON_RUN` shape the demo.

use std::path::PathBuf;

use dioxus::prelude::*;
use ot_ui::driver::{Demo, Source};
use ot_ui::{App, Intent, Launch, OptionsSpec, Tab};

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

fn source() -> Source {
    if std::env::var("OT_SOURCE").as_deref() == Ok("daemon") {
        let socket = std::env::var_os("OTD_SOCKET")
            .map_or_else(|| home().join(".openthrottle/apex/otd.sock"), PathBuf::from);
        return Source::Daemon { socket };
    }
    Source::Demo(Demo {
        autostart: std::env::var_os("OT_DEMO_AUTOSTART").is_some(),
        start_on_run: std::env::var_os("OT_DEMO_START_ON_RUN").is_some(),
        lines_per_second: std::env::var("OT_DEMO_LINES_PER_SECOND")
            .ok()
            .and_then(|n| n.parse().ok())
            .unwrap_or(200),
        ..Demo::default()
    })
}

/// The offline cache: the app sandbox's caches folder on iOS, `~/.openthrottle/apex/app-cache`
/// elsewhere.
fn cache_dir() -> PathBuf {
    if cfg!(target_os = "ios") {
        home().join("Library/Caches/app-cache")
    } else {
        home().join(".openthrottle/apex/app-cache")
    }
}

fn start_intents() -> Vec<Intent> {
    let var = |name: &str| std::env::var(name).ok();
    let mut intents = Vec::new();
    if let Some(tab) = var("OT_APP_START_TAB") {
        let tab = match tab.as_str() {
            "search" => Tab::Search,
            "settings" => Tab::Settings,
            _ => Tab::Plans,
        };
        intents.push(Intent::OpenTab { tab });
    }
    if let Some(plan_id) = var("OT_APP_OPEN_PLAN") {
        intents.push(Intent::OpenPlan {
            plan_id: plan_id.clone(),
        });
        if var("OT_APP_OPEN_RUN").is_some() {
            intents.push(Intent::OpenRun {
                plan_id,
                run_id: None,
            });
        }
    }
    if let Some(query) = var("OT_APP_QUERY") {
        intents.push(Intent::SetQuery { query });
        intents.push(Intent::SubmitQuery);
    }
    intents
}

fn main() {
    let launch = Launch {
        source: source(),
        options: OptionsSpec {
            cache_dir: Some(cache_dir()),
        },
        start_intents: start_intents(),
    };
    let builder = dioxus::LaunchBuilder::new().with_context(launch);
    #[cfg(feature = "desktop")]
    let builder = builder.with_cfg(
        dioxus::desktop::Config::new().with_window(
            dioxus::desktop::WindowBuilder::new()
                .with_title("OpenThrottle")
                .with_inner_size(dioxus::desktop::LogicalSize::new(980.0, 700.0)),
        ),
    );
    builder.launch(Root);
}

#[component]
fn Root() -> Element {
    let launch: Launch = use_context();
    rsx! { App { launch } }
}
