//! Native Browser tabs (plan 01a27bad): the launcher's way to draw a local page in the system
//! webview, over the Browser pane's page area, instead of streaming it.
//!
//! A launcher registers a [`NativeBrowserHost`] once ([`set_native_browser_host`]); the pane then
//! tells app-core it can draw natively and hands the host a [`NativePane`] whenever what it shows
//! changes: the native tabs to keep a webview for, each with the address to load, the selected
//! one, where the page area is in the window (`None` while it must not show: the pane is hidden or
//! a popover, sheet or the commander is open over it) and the requests to perform. The host
//! reports pages back as `BrowserPaneInput`s through [`NativeEvents`]. On the daemon's machine a
//! tab loads its local address directly; on a paired client (the phone, a desktop reaching
//! another machine) it loads through otd's preview tunnel, and the address the host is given is
//! the tunnel's loopback stand-in. Without a host every tab is streamed.

use std::sync::{Arc, OnceLock};

use ot_app_core::browser_pane::{BrowserNativeRequest, BrowserPaneInput};

/// The page area in the window's content, in points from its top-left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativeRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// A tab drawn natively: its id and the address a new webview opens at (through the preview
/// tunnel, its loopback stand-in).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeTab {
    pub id: String,
    pub url: String,
}

/// What one thread's Browser pane, in this window, wants drawn natively.
#[derive(Clone, Debug, PartialEq)]
pub struct NativePane {
    /// The thread whose pane it is: the host keeps its webviews under this key.
    pub key: String,
    /// The pane component that drew this, so a pane that is going hides nothing a newer one for
    /// the same thread shows.
    pub owner: u64,
    /// The tabs to keep a webview for; any other this pane had is dropped.
    pub tabs: Vec<NativeTab>,
    /// The tab to show, when the selected tab is native.
    pub selected: Option<String>,
    /// Where to show it; `None` hides every webview of the pane. On a sized viewport, the page's
    /// own area, centred in the pane's.
    pub rect: Option<NativeRect>,
    /// The selected webview's page zoom: below 1 when a sized viewport is shrunk to fit, so the
    /// page keeps the device's width. Times the tab's own page zoom (⌘+, ⌘-).
    pub zoom: f64,
    /// The colour scheme the pages see: dark, light, or `None` for the system's.
    pub dark: Option<bool>,
    /// Requests to the webviews, oldest first: each is performed once, by its `seq`.
    pub requests: Vec<BrowserNativeRequest>,
    /// This machine's name, which also counts as a local host.
    pub host_name: Option<String>,
}

/// Where a webview's reports go: the pane's model.
pub type NativeEvents = Arc<dyn Fn(BrowserPaneInput) + Send + Sync>;

/// A launcher's native webviews.
#[derive(Clone, Copy, Debug)]
pub struct NativeBrowserHost {
    /// Make, place, show, hide and drop the pane's webviews to match, and perform new requests.
    /// Called on the window's own thread, inside its Dioxus runtime.
    pub sync: fn(&NativePane, &NativeEvents),
    /// The pane `(key, owner)` left the screen: hide its webviews (they are kept for when it comes
    /// back), unless a newer pane for the same thread drew them since.
    pub hide: fn(&str, u64),
    /// This machine's name, if known.
    pub host_name: fn() -> Option<String>,
}

static HOST: OnceLock<NativeBrowserHost> = OnceLock::new();

/// Register the launcher's native webviews; the first call wins.
pub fn set_native_browser_host(host: NativeBrowserHost) {
    let _ = HOST.set(host);
}

pub(crate) fn host() -> Option<NativeBrowserHost> {
    HOST.get().copied()
}

/// Whether this app runs on the daemon's machine (a local socket or the demo), so a local
/// address means the same server for it as for the user. Provided by `App`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SameMachine(pub bool);
