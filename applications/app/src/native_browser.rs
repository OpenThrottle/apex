//! Native Browser tabs (plan 01a27bad): local pages drawn by the system webview (WKWebView on
//! macOS and iOS, WebView2 on Windows, WebKitGTK on Linux) as wry child webviews of the window,
//! over the Browser pane's page area. `ot_ui` decides what shows where ([`ot_ui::NativePane`]),
//! and what each webview loads: on a paired client, such as the phone, a local page comes through
//! otd's preview tunnel, so the address is a loopback stand-in for the host's. This file keeps
//! the webviews and does it.
//!
//! - One webview per native tab, made the first time the tab shows, at its address. It follows
//!   the page area, hides while the pane is hidden, a popover, sheet or the commander is open, or
//!   another tab is selected, and is dropped when its tab closes or stops being native. A pane
//!   that leaves the screen keeps its webviews hidden for when it comes back; past
//!   [`KEPT_PANES`] hidden panes the oldest are dropped, and a closed window's go with it.
//! - Each webview reports its page (address, title, loading, back and forward) as
//!   `BrowserPaneInput::NativeState`. Back, forward and the title come from a small script in the
//!   page, which also catches a single-page app's `pushState`; the address always comes from the
//!   webview itself, never from the page.
//! - A link to a public site opens in a new pane tab instead (`OpenUrl`), streamed from the
//!   signed-in profile. A page opening a new window says so (`NewWindow`), and app-core opens it
//!   in a new pane tab or this one, as Settings › Browser says.
//! - The page sees the colour scheme Settings › Browser says ([`appearance`]), and is zoomed by
//!   the tab's zoom (⌘+, ⌘-) times a sized viewport's fit.
//! - On a sized viewport (a phone or tablet preset, a freeform size) the webview is that size
//!   and centred, as `ot_ui` places it; one shrunk to fit is zoomed out by as much, so the page
//!   is still laid out to the device's width.
//! - The element picker runs in the page itself: `BrowserNativeAction::Pick` puts the picker's
//!   script in (it draws its overlay as the pointer moves and takes the click) or takes it out, and
//!   the element it picks, or Esc, comes back through the page's IPC as `NativePicked`. A
//!   navigation takes the script and its overlay with the old document.
//! - Region annotations run in the page the same way: `BrowserNativeAction::Annotate` puts the
//!   script that draws dragged-out regions in or takes it out, each region drawn (or Esc) comes
//!   back as `NativeAnnotated`, and `Snapshot` takes a PNG of the region from the webview
//!   ([`snapshot`]; macOS only), which comes back as `NativeSnapshot`.
//! - A webview that cannot be made (a Wayland window, a missing WebView2 runtime, a panic in the
//!   platform code) is reported as `NativeFailed`, and app-core streams that tab instead.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

mod appearance;
mod snapshot;

use platform::tao::window::{Window, WindowId};
use platform::wry::dpi::{LogicalPosition, LogicalSize};
use platform::wry::{NewWindowResponse, PageLoadEvent, Rect, WebView, WebViewBuilder};
// The phone's Dioxus is the same platform crate under another name.
#[cfg(feature = "desktop")]
use dioxus::desktop as platform;
#[cfg(not(feature = "desktop"))]
use dioxus::mobile as platform;
use ot_ui::{
    BrowserEngine, BrowserNativeAction, BrowserPaneInput, EngineHost, NativeBrowserHost,
    NativeEvents, NativePane, NativeRect, NativeTab,
};

/// How many panes that left the screen keep their webviews.
const KEPT_PANES: usize = 4;

/// Reports the page's title and history position, on every navigation including a single-page
/// app's own (`pushState`, `replaceState`, `popstate`, `hashchange`). The Navigation API knows
/// whether there is a page to go forward to; without it, any history means back is possible.
const PAGE_REPORT: &str = r"
(() => {
  const nav = typeof navigation !== 'undefined' ? navigation : null;
  const report = () => {
    try {
      window.ipc.postMessage(JSON.stringify({
        title: document.title || '',
        back: nav ? !!nav.canGoBack : history.length > 1,
        forward: nav ? !!nav.canGoForward : false,
      }));
    } catch (_) {}
  };
  for (const name of ['pushState', 'replaceState']) {
    const original = history[name];
    history[name] = function (...args) {
      const result = original.apply(this, args);
      setTimeout(report);
      return result;
    };
  }
  addEventListener('popstate', () => setTimeout(report));
  addEventListener('hashchange', () => setTimeout(report));
  addEventListener('pageshow', report);
  addEventListener('load', report);
  if (nav) nav.addEventListener('navigatesuccess', report);
})();
";

/// The host `ot_ui` calls.
pub(crate) fn host() -> NativeBrowserHost {
    NativeBrowserHost {
        sync,
        hide,
        host_name,
    }
}

/// A native tab's webview.
struct Tab {
    webview: Rc<WebView>,
    /// The newest request performed.
    applied: u64,
    /// Where it shows, or `None` while hidden.
    shown: Option<NativeRect>,
    /// The page zoom it was last given: the tab's zoom times a viewport preset's fit.
    zoom: f64,
    /// The colour scheme it was last given; `None` before the first.
    dark: Option<Option<bool>>,
}

/// One thread's pane in one window.
struct Pane {
    window: std::sync::Weak<Window>,
    /// The pane component that last drew it.
    owner: u64,
    tabs: HashMap<String, Tab>,
    /// When it was last drawn, on [`CLOCK`].
    used: u64,
}

impl Pane {
    fn showing(&self) -> bool {
        self.tabs.values().any(|tab| tab.shown.is_some())
    }
}

thread_local! {
    /// Every pane's webviews, by window and thread. Webviews live on the main thread only.
    static PANES: RefCell<HashMap<(WindowId, String), Pane>> = RefCell::new(HashMap::new());
    static CLOCK: Cell<u64> = const { Cell::new(0) };
}

fn sync(spec: &NativePane, events: &NativeEvents) {
    let desktop = platform::window();
    let window = &desktop.window;
    let used = CLOCK.with(|clock| {
        clock.set(clock.get() + 1);
        clock.get()
    });
    PANES.with_borrow_mut(|panes| {
        panes.retain(|_, pane| pane.window.strong_count() > 0);
        let pane = panes
            .entry((window.id(), spec.key.clone()))
            .or_insert_with(|| Pane {
                window: std::sync::Arc::downgrade(window),
                owner: spec.owner,
                tabs: HashMap::new(),
                used,
            });
        pane.owner = spec.owner;
        pane.used = used;
        // A tab closed, or no longer native.
        pane.tabs
            .retain(|id, _| spec.tabs.iter().any(|tab| &tab.id == id));
        let newest = spec.requests.iter().map(|r| r.seq).max().unwrap_or(0);
        if let (Some(selected), Some(rect)) = (&spec.selected, spec.rect)
            && !pane.tabs.contains_key(selected)
            && let Some(tab) = spec.tabs.iter().find(|tab| &tab.id == selected)
        {
            match build(window, tab, rect, spec.host_name.clone(), events) {
                Ok(webview) => {
                    // It opens at the tab's address: what was asked before is done.
                    pane.tabs.insert(
                        tab.id.clone(),
                        Tab {
                            webview,
                            applied: newest,
                            shown: Some(rect),
                            zoom: 1.0,
                            dark: None,
                        },
                    );
                }
                Err(message) => events(BrowserPaneInput::NativeFailed {
                    tab_id: tab.id.clone(),
                    message,
                }),
            }
        }
        for request in &spec.requests {
            if let Some(tab) = pane.tabs.get_mut(&request.tab_id)
                && request.seq > tab.applied
            {
                perform(&request.tab_id, tab, &request.action, events);
                tab.applied = request.seq;
            }
        }
        for (id, tab) in &mut pane.tabs {
            if tab.dark != Some(spec.dark) {
                appearance::set(&tab.webview, spec.dark);
                tab.dark = Some(spec.dark);
            }
            let selected = spec.selected.as_ref() == Some(id);
            if selected && (tab.zoom - spec.zoom).abs() > f64::EPSILON {
                let _ = tab.webview.zoom(spec.zoom);
                tab.zoom = spec.zoom;
            }
            let rect = spec.rect.filter(|_| selected);
            place(tab, rect);
        }
        evict(panes);
    });
}

fn hide(key: &str, owner: u64) {
    PANES.with_borrow_mut(|panes| {
        for ((_, pane_key), pane) in panes.iter_mut() {
            if pane_key == key && pane.owner == owner {
                for tab in pane.tabs.values_mut() {
                    place(tab, None);
                }
            }
        }
        evict(panes);
    });
}

/// Drop the webviews of the panes that left the screen longest ago, past [`KEPT_PANES`].
fn evict(panes: &mut HashMap<(WindowId, String), Pane>) {
    let mut hidden: Vec<(u64, (WindowId, String))> = panes
        .iter()
        .filter(|(_, pane)| !pane.showing())
        .map(|(key, pane)| (pane.used, key.clone()))
        .collect();
    if hidden.len() <= KEPT_PANES {
        return;
    }
    hidden.sort_unstable_by_key(|(used, _)| *used);
    let extra = hidden.len() - KEPT_PANES;
    for (_, key) in hidden.into_iter().take(extra) {
        panes.remove(&key);
    }
}

/// Show `tab` at `rect`, or hide it; only what changed reaches the webview.
fn place(tab: &mut Tab, rect: Option<NativeRect>) {
    if tab.shown == rect {
        return;
    }
    match rect {
        Some(rect) => {
            let _ = tab.webview.set_bounds(bounds(rect));
            if tab.shown.is_none() {
                let _ = tab.webview.set_visible(true);
            }
        }
        None => {
            let _ = tab.webview.set_visible(false);
        }
    }
    tab.shown = rect;
}

fn bounds(rect: NativeRect) -> Rect {
    Rect {
        position: LogicalPosition::new(rect.x, rect.y).into(),
        size: LogicalSize::new(rect.width, rect.height).into(),
    }
}

fn perform(tab_id: &str, tab: &Tab, action: &BrowserNativeAction, events: &NativeEvents) {
    let webview = &tab.webview;
    let _ = match action {
        BrowserNativeAction::Load { url } => webview.load_url(url),
        BrowserNativeAction::Back => webview.evaluate_script("history.back()"),
        BrowserNativeAction::Forward => webview.evaluate_script("history.forward()"),
        BrowserNativeAction::Reload => webview.reload(),
        BrowserNativeAction::Stop => webview.evaluate_script("window.stop()"),
        BrowserNativeAction::Pick { on } => {
            let mode = if *on { "listen" } else { "unlisten" };
            webview.evaluate_script(&ot_ui::pick_expression(mode, 0.0, 0.0))
        }
        BrowserNativeAction::Annotate { on } => {
            let mode = if *on { "listen" } else { "unlisten" };
            webview.evaluate_script(&ot_ui::annotate_expression(mode))
        }
        BrowserNativeAction::AnnotateDraft { keep } => {
            let mode = if *keep { "keep" } else { "drop" };
            webview.evaluate_script(&ot_ui::annotate_expression(mode))
        }
        BrowserNativeAction::Snapshot {
            x,
            y,
            width,
            height,
        } => {
            // CSS pixels to the webview's points: its page zoom.
            let zoom = if tab.zoom > 0.0 { tab.zoom } else { 1.0 };
            let (events, tab_id) = (events.clone(), tab_id.to_owned());
            snapshot::take(
                webview,
                (x * zoom, y * zoom, width * zoom, height * zoom),
                move |png| events(BrowserPaneInput::NativeSnapshot { tab_id, png }),
            );
            Ok(())
        }
    };
}

/// What a webview last said about its page.
#[derive(Clone, Debug, Default)]
struct PageState {
    url: String,
    title: String,
    loading: bool,
    back: bool,
    forward: bool,
}

/// Tell the pane's model what `state` is now.
fn report(events: &NativeEvents, tab_id: &str, state: &PageState) {
    events(BrowserPaneInput::NativeState {
        tab_id: tab_id.to_owned(),
        url: state.url.clone(),
        title: state.title.clone(),
        loading: state.loading,
        can_go_back: state.back,
        can_go_forward: state.forward,
    });
}

/// Whether `url` is a public http or https address: one for the signed-in profile.
fn is_public(url: &str, engine: &EngineHost) -> bool {
    ot_ui::url_host(url).is_some() && engine.engine_for(url) == BrowserEngine::Streamed
}

/// A webview for `tab`, a child of `window` at `rect`.
fn build(
    window: &Window,
    tab: &NativeTab,
    rect: NativeRect,
    host_name: Option<String>,
    events: &NativeEvents,
) -> Result<Rc<WebView>, String> {
    let engine = EngineHost::local(host_name);
    let state = Rc::new(RefCell::new(PageState {
        url: tab.url.clone(),
        ..PageState::default()
    }));
    // The webview itself, for its handlers, once made.
    let this: Rc<OnceCell<Weak<WebView>>> = Rc::default();
    let tab_id = tab.id.clone();

    let on_ipc = {
        let (state, this, events, tab_id) = (
            Rc::clone(&state),
            Rc::clone(&this),
            events.clone(),
            tab_id.clone(),
        );
        move |request: platform::wry::http::Request<String>| {
            let Ok(page) = serde_json::from_str::<serde_json::Value>(request.body()) else {
                return;
            };
            // Region annotations: a region drawn, or `null` for Esc.
            if let Some(answer) = page.get("otRegion") {
                events(BrowserPaneInput::NativeAnnotated {
                    tab_id: tab_id.clone(),
                    answer: answer.to_string(),
                });
                return;
            }
            // The element picker's answer: the picked element, or `null` for Esc.
            if let Some(answer) = page.get("otPick") {
                events(BrowserPaneInput::NativePicked {
                    tab_id: tab_id.clone(),
                    answer: answer.to_string(),
                });
                return;
            }
            let mut state = state.borrow_mut();
            if let Some(url) = this
                .get()
                .and_then(Weak::upgrade)
                .and_then(|webview| webview.url().ok())
            {
                state.url = url;
            }
            if let Some(title) = page.get("title").and_then(serde_json::Value::as_str) {
                title.clone_into(&mut state.title);
            }
            state.back = page
                .get("back")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            state.forward = page
                .get("forward")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            report(&events, &tab_id, &state);
        }
    };
    let on_title = {
        let (state, events, tab_id) = (Rc::clone(&state), events.clone(), tab_id.clone());
        move |title: String| {
            let mut state = state.borrow_mut();
            state.title = title;
            report(&events, &tab_id, &state);
        }
    };
    let on_load = {
        let (state, this, events, tab_id) = (
            Rc::clone(&state),
            Rc::clone(&this),
            events.clone(),
            tab_id.clone(),
        );
        let engine = engine.clone();
        move |event: PageLoadEvent, url: String| {
            // The main frame is leaving for a public site: stay, and open it in the profile.
            if matches!(event, PageLoadEvent::Started) && is_public(&url, &engine) {
                if let Some(webview) = this.get().and_then(Weak::upgrade) {
                    let _ = webview.evaluate_script("window.stop()");
                }
                events(BrowserPaneInput::OpenUrl { url });
                let mut state = state.borrow_mut();
                state.loading = false;
                report(&events, &tab_id, &state);
                return;
            }
            let mut state = state.borrow_mut();
            state.loading = matches!(event, PageLoadEvent::Started);
            if !url.is_empty() {
                state.url = url;
            }
            report(&events, &tab_id, &state);
        }
    };
    let on_new_window = {
        let (events, tab_id) = (events.clone(), tab_id.clone());
        move |url: String, _features| {
            // `target=_blank` and `window.open`: a pane tab or this one, as app-core decides,
            // never a window of its own.
            if ot_ui::url_host(&url).is_some() {
                events(BrowserPaneInput::NewWindow {
                    tab_id: tab_id.clone(),
                    url,
                });
            }
            NewWindowResponse::Deny
        }
    };

    let builder = WebViewBuilder::new()
        .with_url(&tab.url)
        .with_bounds(bounds(rect))
        .with_accept_first_mouse(true)
        .with_initialization_script_for_main_only(PAGE_REPORT, true)
        .with_ipc_handler(on_ipc)
        .with_document_title_changed_handler(on_title)
        .with_on_page_load_handler(on_load)
        .with_new_window_req_handler(on_new_window);
    let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        builder.build_as_child(window)
    }));
    match built {
        Ok(Ok(webview)) => {
            let webview = Rc::new(webview);
            let _ = this.set(Rc::downgrade(&webview));
            Ok(webview)
        }
        Ok(Err(err)) => Err(err.to_string()),
        Err(_) => Err("the system webview failed while it was being made".to_owned()),
    }
}

/// This machine's name, which a dev server may be reached by too: asked once.
fn host_name() -> Option<String> {
    static NAME: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        // A phone is never the daemon's machine, and may not run `hostname`.
        let name = if cfg!(target_os = "ios") {
            None
        } else if cfg!(windows) {
            std::env::var("COMPUTERNAME").ok()
        } else {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .filter(|out| out.status.success())
                .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        };
        name.filter(|name| !name.is_empty())
    })
    .clone()
}
