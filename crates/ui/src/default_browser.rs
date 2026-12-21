//! OpenThrottle as the system's default browser (plan 01a27bad): the links macOS hands the app,
//! and the Settings › Browser row that asks macOS to make the app the default.
//!
//! The launcher reports each opened link with [`open_opened_links`], from any thread, before or
//! after [`crate::App`] starts: one that comes before an app is up waits here and is handed to the
//! first that starts, which in turn holds it until otd answers (`Intent::OpenOpenedLink`). So a
//! link that launched the app still lands once it is up.
//!
//! What macOS says and does lives in the launcher, behind [`DefaultBrowserHost`]; without one (iOS,
//! Linux, Windows) the Default browser row is not drawn, and **Open links in** calls the other
//! choice "System browser".

use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use dioxus::prelude::*;
use ot_app_core::default_browser::{
    DefaultBrowserStatus, open_in_label, open_links_row, other_browser, row,
};
use ot_app_core::driver::Controller;
use ot_app_core::{Event, Intent, OpenLinksIn};

use crate::settings_rows::{PlainRow, RowButton, RowButtonKind, SegmentedRow};

/// Links no app has taken yet, in the order they came.
static WAITING: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Open links macOS handed the app (it is the default browser, or a link was opened with it), in
/// the front window. Callable from any thread, before or after [`crate::App`] starts.
pub fn open_opened_links(urls: impl IntoIterator<Item = String>) {
    let Ok(mut waiting) = WAITING.lock() else {
        return;
    };
    for url in urls {
        // Behind links still waiting, so they open in the order they came.
        if !waiting.is_empty()
            || !crate::app_windows::send_to_front(Event::Intent(Intent::OpenOpenedLink {
                url: url.clone(),
            }))
        {
            waiting.push(url);
        }
    }
}

/// Hand a newly started app the links that came before it. Call after registering its controller.
pub(crate) fn replay_opened_links(controller: &Controller) {
    let Ok(mut waiting) = WAITING.lock() else {
        return;
    };
    for url in waiting.drain(..) {
        controller.send(Event::Intent(Intent::OpenOpenedLink { url }));
    }
}

/// What the launcher does with the system's default browser.
#[derive(Clone, Copy, Debug)]
pub struct DefaultBrowserHost {
    /// What opens web links now, and the browser before OpenThrottle.
    pub status: fn() -> DefaultBrowserStatus,
    /// Ask macOS to make OpenThrottle the default for http and https (it confirms in its own
    /// dialog), remembering the browser that is the default now.
    pub make_default: fn(),
    /// Open `url` in the browser [`other_browser`] names: the one before OpenThrottle while the
    /// app is the default, else the default. `false` when there is none to open it in.
    pub open_in_other: fn(&str) -> bool,
}

static HOST: OnceLock<DefaultBrowserHost> = OnceLock::new();

/// Register the launcher's [`DefaultBrowserHost`]; the first call wins.
pub fn set_default_browser_host(host: DefaultBrowserHost) {
    let _ = HOST.set(host);
}

/// What the driver asks about the default browser ([`DefaultBrowserHost::status`]); `None`
/// without a host.
pub(crate) fn status_probe() -> Option<fn() -> DefaultBrowserStatus> {
    HOST.get().map(|host| host.status)
}

/// A browser tab's **Open in …** item: its label ("Open in Safari"), or `None` with no other
/// browser to hand a page to (no host, or the one before OpenThrottle is unknown).
pub(crate) fn open_in_other_label() -> Option<String> {
    let host = HOST.get()?;
    other_browser(&(host.status)()).map(|name| open_in_label(&name))
}

/// Hand `url` to the other browser ([`open_in_other_label`]). `false` when there is none.
pub(crate) fn open_in_other_browser(url: &str) -> bool {
    HOST.get().is_some_and(|host| (host.open_in_other)(url))
}

/// How often the row asks again while it shows, so it follows the user's answer in macOS's
/// dialog and a change made in another browser.
const POLL: Duration = Duration::from_secs(2);

/// What [`DefaultBrowserHost::status`] says, asked again every [`POLL`]; `None` without a host.
fn use_status() -> Option<DefaultBrowserStatus> {
    let host = HOST.get().copied();
    let mut status = use_signal(|| host.map(|host| (host.status)()));
    use_future(move || async move {
        let Some(host) = host else {
            return;
        };
        loop {
            tokio::time::sleep(POLL).await;
            let now = (host.status)();
            if status.peek().as_ref() != Some(&now) {
                status.set(Some(now));
            }
        }
    });
    status()
}

/// Settings › Browser's **Open links in** row (plan 01a29767): OpenThrottle or the system's
/// browser, by name when known. Drawn with and without a [`DefaultBrowserHost`].
#[component]
pub(crate) fn OpenLinksRow(current: OpenLinksIn) -> Element {
    let controller: Controller = use_context();
    let row = open_links_row(current, use_status().as_ref());
    let choices = row.options.each_ref().map(|option| option.0);
    rsx! {
        SegmentedRow {
            id: "browser-open-links-in".to_owned(),
            label: row.label.clone(),
            description: row.description.clone(),
            items: row
                .options
                .iter()
                .map(|(_, label, selected)| (label.clone(), *selected))
                .collect::<Vec<_>>(),
            onpick: move |index: usize| {
                if let Some(&open_links_in) = choices.get(index) {
                    controller.intent(Intent::SetOpenLinksIn { open_links_in });
                }
            },
        }
    }
}

/// Settings › Browser's Default browser row: what opens links now, and **Make OpenThrottle the
/// default browser** while it is not. Nothing without a [`DefaultBrowserHost`].
#[component]
pub(crate) fn DefaultBrowserRow() -> Element {
    let host = HOST.get().copied();
    let (Some(host), Some(now)) = (host, use_status()) else {
        return rsx! {};
    };
    let row = row(&now);
    rsx! {
        PlainRow {
            id: "browser-default".to_owned(),
            label: row.label.clone(),
            description: row.description.clone(),
            div { class: "ws-inline",
                span { class: "ws-value", title: "{row.value}", "{row.value}" }
                if let Some(action) = row.action.clone() {
                    RowButton {
                        label: action,
                        kind: RowButtonKind::Primary,
                        onclick: move |()| (host.make_default)(),
                    }
                }
            }
        }
    }
}
