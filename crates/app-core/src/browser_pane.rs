//! A thread's Browser pane (plan 01a27bad): the pages the user opened beside a chat, which `otd`
//! opens in the dedicated profile's browser and streams to every client.
//!
//! The model holds the thread's tabs (`browser.tabs.subscribe`), the selected one, the address
//! bar's text, the selected page's navigation state, its latest frame (`browser.tabs.stream`) and
//! the bot-check flag. Every change is the daemon's: the model answers each input with
//! [`BrowserPaneCommand`]s, which a driver turns into calls, and shows the result when the list or
//! the stream says so. Opening, closing and selecting a tab show at once.
//!
//! **Only while it shows.** The pane follows the tabs and streams the selected one only between
//! [`BrowserPaneInput::Show`] and [`BrowserPaneInput::Hide`]: hiding it stops both, so the browser
//! stops sending frames no one looks at, and showing it again starts them.
//!
//! **Coordinates.** The frame is drawn at the pane's size ([`BrowserViewport`]), so input in pane
//! points, from the frame's top-left corner, is what `browser.tabs.input` takes as it is.
//!
//! **Addresses.** The user may open any http or https address (the site allowlist limits agents,
//! not the user). A bare host gets `https://`, a local one (`localhost:3000`) `http://`.
//!
//! **Find on page.** ⌘F while the pane has the keyboard opens a find bar over the page
//! ([`BrowserPaneInput::OpenFind`]). Each change to the query searches again from the first match
//! (`browser.tabs.find`), Enter and ⇧Enter step through them, and Esc closes the bar, clearing the
//! highlights. An answer for an older query or another tab is dropped. Switching tabs or hiding the
//! pane closes the bar; a navigation resets its count (the daemon clears the highlights).
//!
//! **Element picker** ([`picker`]). The toolbar's button or ⇧⌘C picks an element of the
//! selected page and attaches it to the composer as a page element chip
//! ([`BrowserPaneCommand::AttachPageChip`]); Esc cancels.
//!
//! **Region annotations** ([`annotator`]). The toolbar's annotate button marks regions of the
//! selected page, each with a note, and attaches each to the composer as a page region chip.
//!
//! **Screen recordings** ([`recorder`]). The toolbar's Record button records the selected
//! streamed tab in otd until Stop, and attaches the saved file to the composer.
//!
//! **Bot checks.** A page that lands on a bot check (Cloudflare's "Just a moment...") loops forever
//! in this browser, so the pane says so and offers **Open in sign-in window** (`browser.open`).
//!
//! **Native tabs** (plan 01a27bad, [`crate::browser_engine`]). Once the UI says it can draw pages
//! itself ([`BrowserPaneInput::NativeEngine`]), a tab on a local address is drawn by the app's own
//! webview instead of being streamed: the model does not stream it, and the UI keeps a webview per
//! native tab ([`BrowserTabView::native`]) over the page's area. Each tab's engine is chosen when
//! the pane first sees it and changes only when an address is typed into it, so a streamed page
//! that redirects to `localhost` (a sign-in's callback) stays streamed. The webview reports its
//! page ([`BrowserPaneInput::NativeState`]), which the model shows and records with the daemon
//! (`browser.tabs.navigate` on a tab that is not open there only keeps the address); Back,
//! Forward, Reload, Stop and a typed address become [`BrowserNativeRequest`]s the UI performs once
//! each, in order of `seq`. A webview that cannot be made ([`BrowserPaneInput::NativeFailed`])
//! sends its tab to the streamed engine for good, and a link from a native page to a public site
//! opens in a new, streamed tab ([`BrowserPaneInput::OpenUrl`]).
//!
//! **Through the preview tunnel** (plan 01a27bad). A paired client that can draw pages itself
//! ([`BrowserPaneInput::TunnelEngine`]) draws a tab on the host's local plain-http address
//! natively too, loading it through otd: the model asks for a tunnel per native tab and port
//! ([`BrowserPaneCommand::OpenTunnel`]), and once it is open ([`BrowserPaneEvent::TunnelOpened`])
//! the tab's webview loads the tunnel's loopback origin in place of the host's
//! ([`BrowserTabView::native_url`]). Addresses the webview reports are mapped back, so the tab and
//! the address bar keep the host's address; one on another port asks for a new tunnel. A tunnel
//! that cannot open streams its tab instead. A client on otd's machine never tunnels.
//!
//! **Viewport** ([`crate::browser_viewport`]). Each tab has its own: Fill (the pane's size, the
//! default), a freeform size or a phone or tablet preset, rotated or not. A tab first seen takes
//! the thread's last choice. A streamed tab's page is laid out to it ([`BrowserPaneCommand::Stream`]
//! and `Resize` carry it, with a preset's scale and the mobile flag) and its frame is drawn where
//! [`BrowserPaneView::device`] says, input there mapped back to the page's points; a native tab's
//! webview is put there and zoomed out by the same fit.
//!
//! **Page defaults** ([`crate::browser_pages`], set with [`BrowserPaneModel::set_page_defaults`]).
//! A tab opens at the default zoom, and ⌘+, ⌘- and ⌘0 change that tab's alone. A streamed page is
//! zoomed the way a browser does it: laid out to the viewport shrunk by the zoom, at a device
//! scale grown by as much, so its frames keep their size and input is mapped back; a native
//! tab's webview is given the zoom. Pages see the colour scheme the setting says, the app's own
//! (what the UI's [`BrowserViewport::color_scheme`] carries) unless it names light or dark.
//! Address-bar text that is not an address is searched for with the chosen engine.

use std::collections::{HashMap, HashSet};

mod annotator;
mod picker;
mod recorder;
pub use annotator::{
    ANNOTATE_LABEL, BrowserAnnotationNoteView, BrowserAnnotatorView, BrowserViewPoint,
    BrowserViewRect,
};
pub use picker::{BrowserPickerView, PICKER_LABEL};
pub use recorder::{BrowserRecorderView, RECORD_LABEL, RECORD_NATIVE_LABEL, elapsed_label};

use ot_client::domain::{BrowserTabId, ChatId};
use ot_client::{
    BrowserCaptured, BrowserFound, BrowserPickAction, BrowserPicked, BrowserRecording,
    BrowserRecordingStarted, BrowserTab, BrowserTabLive, BrowserTabStream, BrowserTabs,
};

use crate::context_chips::PageChipInput;

use crate::browser_engine::{BrowserEngine, EngineHost};
use crate::browser_pages::{self, PageDefaults};
pub use crate::browser_viewport::BrowserViewportChoice;
use crate::browser_viewport::{self, DevicePlace, ViewportMode};
use ot_client::domain::{DEFAULT_PAGE_ZOOM, NewWindowTarget, PageColorScheme};
pub use ot_client::{
    BrowserColorScheme, BrowserInput, BrowserKeyKind, BrowserMouseButton, BrowserMouseKind,
    BrowserViewport,
};

/// What the user can do in the Browser pane.
#[derive(Clone, Debug, PartialEq)]
pub enum BrowserPaneInput {
    /// The pane is on screen, at `viewport`: follow the tabs and stream the selected one.
    Show {
        viewport: BrowserViewport,
    },
    /// The pane left the screen (another pane, another thread, the window closed): stop both.
    Hide,
    /// The pane's area changed size or scale.
    Resize {
        viewport: BrowserViewport,
    },
    /// The address bar's text changed.
    SetAddress {
        text: String,
    },
    /// Enter in the address bar: open the address in the selected tab, or in a new one.
    CommitAddress,
    /// Esc in the address bar: back to the page's address.
    CancelAddress,
    /// Focus the address bar (⌘L).
    FocusAddress,
    /// A new tab (⌘T, the strip's +): the address bar, empty and focused; the tab opens when an
    /// address is committed.
    NewTab,
    /// Open `url` in a new tab (a running dev server's Open, a link). Not an address: nothing.
    OpenUrl {
        url: String,
    },
    /// Show `url` in the tab that has it already, or in a new one: an action's preview (plan
    /// 01a2bf50). `reload` loads a tab found again, for a server that has just started.
    RevealUrl {
        url: String,
        reload: bool,
    },
    /// A native tab's page opened a new window (`target=_blank`, `window.open`) at `url`: a new
    /// tab, or that tab itself, as the page defaults say.
    NewWindow {
        tab_id: String,
        url: String,
    },
    /// A tab by its id (`BrowserTabView::id`); one that does not parse is ignored.
    SelectTab {
        tab_id: String,
    },
    CloseTab {
        tab_id: String,
    },
    /// Close the selected tab (⌘W while the pane has the keyboard).
    CloseSelected,
    Back,
    Forward,
    Reload,
    Stop,
    /// Mouse, wheel, key or text input on the frame, in pane points.
    Page {
        input: BrowserInput,
    },
    /// ⌘F: open the find bar over the page, or put the keyboard back in it.
    OpenFind,
    /// The find bar's text changed: search again from the first match.
    SetFindQuery {
        text: String,
    },
    /// Enter in the find bar, or its down arrow: the next match, after the last the first.
    FindNext,
    /// ⇧Enter, or its up arrow: the match before, before the first the last.
    FindPrevious,
    /// Esc in the find bar, or its ×: close it and clear the highlights.
    CloseFind,
    /// The toolbar's picker button, or ⇧⌘C: pick an element of the selected page, or stop.
    TogglePicker,
    /// A native tab's webview picked an element: `answer` is the picker script's JSON for it, or
    /// `null` when Esc cancelled.
    NativePicked {
        tab_id: String,
        answer: String,
    },
    /// The toolbar's annotate button: mark regions of the selected page, or end (Done, which adds
    /// a region still waiting for its note).
    ToggleAnnotator,
    /// The note popover's text changed.
    SetAnnotationNote {
        text: String,
    },
    /// The note popover's Add, or ↵ in it.
    AddAnnotation,
    /// The note popover's Discard, or Esc in it.
    DiscardAnnotation,
    /// A native tab's page drew a region: `answer` is the annotate script's JSON for it, or
    /// `null` when Esc was pressed.
    NativeAnnotated {
        tab_id: String,
        answer: String,
    },
    /// A native tab's webview took the snapshot a [`BrowserNativeAction::Snapshot`] asked for: a
    /// PNG, or `None` when it could not.
    NativeSnapshot {
        tab_id: String,
        png: Option<Vec<u8>>,
    },
    /// The toolbar's Record button, or the recording row's Stop: record the selected streamed
    /// tab, or stop and save the recording.
    ToggleRecording,
    /// The recording reached its length cap (the UI's count got to `max_seconds`): stop and save
    /// it. Nothing when none is going.
    RecordingLimitReached,
    /// The bot-check banner's **Open in sign-in window**.
    OpenSignInWindow,
    /// Close the error banner.
    DismissError,
    /// Whether the UI can draw local pages in its own webview: a desktop app on the daemon's
    /// machine, named `host_name`. Sent before `Show`; a change chooses every tab's engine again.
    NativeEngine {
        available: bool,
        host_name: Option<String>,
    },
    /// Whether the UI, paired with otd over the network, can draw the host's local pages in its
    /// own webview through otd's preview tunnel. Sent before `Show`, instead of `NativeEngine`.
    TunnelEngine {
        available: bool,
    },
    /// A native tab's webview reports its page.
    NativeState {
        tab_id: String,
        url: String,
        title: String,
        loading: bool,
        can_go_back: bool,
        can_go_forward: bool,
    },
    /// A native tab's webview could not be made: the tab is streamed from now on.
    NativeFailed {
        tab_id: String,
        message: String,
    },
    /// Draw the selected tab from the signed-in profile instead of the app's own webview.
    StreamSelected,
    /// The viewport menu: lay the selected tab's page out to the pane, a freeform size or a
    /// preset. The thread's new tabs start on it too.
    SetViewport {
        choice: BrowserViewportChoice,
    },
    /// Rotate the selected tab's sized viewport: its width and height swap.
    RotateViewport,
    /// A freeform viewport's handle dragged it to `width` × `height`, in the page's points.
    ResizeViewport {
        width: f64,
        height: f64,
    },
    /// ⌘+: zoom the selected tab in a step.
    ZoomIn,
    /// ⌘-: zoom the selected tab out a step.
    ZoomOut,
    /// ⌘0, or the toolbar's zoom: the selected tab back to the default zoom.
    ResetZoom,
}

// `Intent` and `Effect` are `Eq`; the floats here are sizes and points, never NaN.
impl Eq for BrowserPaneInput {}
impl Eq for BrowserPaneCommand {}

/// What the daemon answered.
#[derive(Clone, Debug, PartialEq)]
pub enum BrowserPaneEvent {
    Input(BrowserPaneInput),
    /// The thread's tabs, from `browser.tabs.list` or `.subscribe`, or a change's answer.
    Tabs(BrowserTabs),
    /// `browser.tabs.open` answered.
    TabOpened(BrowserTab),
    /// [`BrowserPaneCommand::Reveal`] found a tab with the page: the thread's tabs, that one
    /// selected.
    Revealed {
        tabs: BrowserTabs,
        reload: bool,
    },
    /// `browser.tabs.find` answered the search for `query` on tab `tab_id`.
    Found {
        tab_id: BrowserTabId,
        query: String,
        found: BrowserFound,
    },
    /// `browser.tabs.pick` answered, or failed with the reason.
    PickAnswered {
        tab_id: BrowserTabId,
        action: BrowserPickAction,
        answer: Result<BrowserPicked, String>,
    },
    /// `browser.tabs.capture` answered, or failed with the reason.
    CaptureAnswered {
        tab_id: BrowserTabId,
        answer: Result<BrowserCaptured, String>,
    },
    /// `browser.tabs.recordStart` answered, at `at_ms` (Unix milliseconds), or failed with the
    /// reason.
    RecordStarted {
        tab_id: BrowserTabId,
        at_ms: i64,
        answer: Result<BrowserRecordingStarted, String>,
    },
    /// `browser.tabs.recordStop` answered with the saved file, or failed with the reason.
    RecordStopped {
        tab_id: BrowserTabId,
        answer: Result<BrowserRecording, String>,
    },
    /// An item of the stream started with `generation`.
    Stream {
        generation: u64,
        item: BrowserTabStream,
    },
    /// The stream started with `generation` could not start or broke off, with the reason.
    StreamFailed {
        generation: u64,
        message: String,
    },
    /// A call failed: the banner says so.
    Failed {
        message: String,
    },
    /// The tunnel asked for with [`BrowserPaneCommand::OpenTunnel`] is open: a webview loads
    /// `origin` (`http://127.0.0.1:61234`) for the host's port `port`.
    TunnelOpened {
        tab_id: BrowserTabId,
        port: u16,
        origin: String,
    },
    /// That tunnel could not open: the tab is streamed instead.
    TunnelFailed {
        tab_id: BrowserTabId,
        port: u16,
        message: String,
    },
}

/// What the model asks the driver to do, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum BrowserPaneCommand {
    /// Follow the thread's tabs (`browser.tabs.subscribe`), replacing any earlier follow; each
    /// list comes back as [`BrowserPaneEvent::Tabs`].
    SubscribeTabs {
        chat_id: ChatId,
    },
    UnsubscribeTabs,
    /// Stream a tab (`browser.tabs.stream`), replacing any earlier stream; each item comes back
    /// as [`BrowserPaneEvent::Stream`] with `generation`.
    Stream {
        tab_id: BrowserTabId,
        generation: u64,
        viewport: BrowserViewport,
    },
    /// Stop the stream (`browser.tabs.unstream`).
    Unstream,
    /// `browser.tabs.resize` for the stream's `viewer`.
    Resize {
        tab_id: BrowserTabId,
        viewer: u64,
        viewport: BrowserViewport,
    },
    Open {
        chat_id: ChatId,
        url: String,
    },
    /// Select the thread's tab that shows `url` ([`tab_showing`]), or open it in a new one: comes
    /// back as [`BrowserPaneEvent::Revealed`] or [`BrowserPaneEvent::TabOpened`].
    Reveal {
        chat_id: ChatId,
        url: String,
        reload: bool,
    },
    Close {
        tab_id: BrowserTabId,
    },
    Select {
        tab_id: BrowserTabId,
    },
    Navigate {
        tab_id: BrowserTabId,
        url: String,
    },
    Back {
        tab_id: BrowserTabId,
    },
    Forward {
        tab_id: BrowserTabId,
    },
    Reload {
        tab_id: BrowserTabId,
    },
    Stop {
        tab_id: BrowserTabId,
    },
    Input {
        tab_id: BrowserTabId,
        viewport: BrowserViewport,
        input: BrowserInput,
    },
    /// `browser.tabs.find`: highlight `query` on the page and mark match `index`; an empty query
    /// clears. The answer comes back as [`BrowserPaneEvent::Found`].
    Find {
        tab_id: BrowserTabId,
        query: String,
        index: u32,
    },
    /// `browser.tabs.pick` at (`x`, `y`) in the page's points: draw the overlay, pick the element
    /// there or clear. The answer comes back as [`BrowserPaneEvent::PickAnswered`].
    Pick {
        tab_id: BrowserTabId,
        viewport: BrowserViewport,
        action: BrowserPickAction,
        x: f64,
        y: f64,
    },
    /// `browser.tabs.capture`: a region at (`x`, `y`), `width` × `height` in the page's points,
    /// for its crop. The answer comes back as [`BrowserPaneEvent::CaptureAnswered`].
    Capture {
        tab_id: BrowserTabId,
        viewport: BrowserViewport,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    },
    /// Attach this picked element to the composer of the pane's thread. Not a call: the app does
    /// it.
    AttachPageChip(PageChipInput),
    /// `browser.tabs.recordStart`: record the tab; the answer comes back as
    /// [`BrowserPaneEvent::RecordStarted`].
    RecordStart {
        tab_id: BrowserTabId,
    },
    /// `browser.tabs.recordStop`: stop and save the recording; the answer comes back as
    /// [`BrowserPaneEvent::RecordStopped`].
    RecordStop {
        tab_id: BrowserTabId,
    },
    /// Attach the saved recording at `path` (on otd's machine) to thread `chat_id`'s composer, as
    /// an `@` mention of the file. Not a call: the app does it.
    AttachRecording {
        chat_id: ChatId,
        path: String,
    },
    /// `browser.open`: the profile in a visible window, where a bot check can be passed.
    OpenSignInWindow,
    /// Open a preview tunnel to `port` on the host for native tab `tab_id`; the answer comes back
    /// as [`BrowserPaneEvent::TunnelOpened`] or [`BrowserPaneEvent::TunnelFailed`].
    OpenTunnel {
        tab_id: BrowserTabId,
        port: u16,
    },
    /// Close that tunnel: its tab went, moved to the profile or to another port.
    CloseTunnel {
        tab_id: BrowserTabId,
        port: u16,
    },
}

/// What a native tab's webview is asked to do.
#[derive(Clone, Debug, PartialEq)]
pub enum BrowserNativeAction {
    Load {
        url: String,
    },
    Back,
    Forward,
    Reload,
    Stop,
    /// Run the element picker in the page (`on`), or take it out.
    Pick {
        on: bool,
    },
    /// Let the user drag regions out over the page (`on`), or take that and the regions out.
    Annotate {
        on: bool,
    },
    /// Keep the region the page drew as a numbered outline, or remove it.
    AnnotateDraft {
        keep: bool,
    },
    /// Take a PNG snapshot of the page's viewport area at (`x`, `y`), `width` × `height` CSS
    /// pixels, and report it as [`BrowserPaneInput::NativeSnapshot`] (without one where the
    /// platform cannot).
    Snapshot {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    },
}

/// A request to one native tab's webview. The UI performs each once, in order of `seq`, and only
/// those newer than its webview (a webview made later already opens at the tab's address).
#[derive(Clone, Debug, PartialEq)]
pub struct BrowserNativeRequest {
    pub seq: u64,
    pub tab_id: String,
    pub action: BrowserNativeAction,
}

/// How many native requests the view keeps: more than can pile up between two views.
const NATIVE_REQUESTS_KEPT: usize = 16;

/// One screencast frame: a base64 JPEG of a page whose viewport is `page_width` × `page_height`
/// CSS pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct BrowserFrame {
    pub data: String,
    pub page_width: f64,
    pub page_height: f64,
}

/// A tab in the pane's strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserTabView {
    pub id: String,
    /// The page's title, else its host, else "New tab".
    pub title: String,
    pub url: String,
    pub selected: bool,
    pub loading: bool,
    /// Drawn by the app's own webview rather than streamed: the UI keeps one for this tab.
    pub native: bool,
    /// What a native tab's webview loads: the tab's address, or through the preview tunnel its
    /// loopback stand-in. `None` while the tunnel opens, and for a streamed tab.
    pub native_url: Option<String>,
}

/// The banner over a page that is a bot check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotCheckView {
    pub message: String,
    /// "Open in sign-in window": sends [`BrowserPaneInput::OpenSignInWindow`].
    pub action_label: String,
}

/// The find bar over the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserFindView {
    pub query: String,
    /// "2 of 7", "No matches", or empty before the first answer.
    pub count_label: String,
    /// There are matches to step through.
    pub can_step: bool,
    /// Bumped each time the field should take the keyboard (each ⌘F).
    pub focus: u64,
    pub placeholder: String,
    pub next_label: String,
    pub previous_label: String,
    pub close_label: String,
}

/// What the Browser pane draws.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BrowserPaneView {
    pub tabs: Vec<BrowserTabView>,
    pub selected: Option<String>,
    /// The address bar's text: what the user is typing, else the selected page's address.
    pub address: String,
    /// Why the typed address cannot open.
    pub address_error: Option<String>,
    /// Bumped each time the address bar should take the focus (⌘L, a new tab).
    pub focus_address: u64,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    /// The page is loading, or its first frame has not come yet: the bar's Stop shows in place of
    /// Reload while the page itself loads.
    pub loading: bool,
    /// The page itself is loading (Stop, not Reload).
    pub can_stop: bool,
    /// The selected page's latest frame, drawn at the pane's size.
    pub frame: Option<BrowserFrame>,
    pub bot_check: Option<BotCheckView>,
    /// The find bar, while it is open.
    pub find: Option<BrowserFindView>,
    /// No tabs yet: what to do.
    pub empty_message: Option<String>,
    pub error: Option<String>,
    /// The selected tab is drawn by the app's own webview: no frame comes for it.
    pub native: bool,
    /// The selected tab's engine, for the mark in the address bar ("Local", "Signed-in profile"),
    /// and what it means for the page; `None` without a selected tab.
    pub engine_label: Option<String>,
    pub engine_detail: Option<String>,
    /// What native tabs' webviews are asked to do, oldest first.
    pub native_requests: Vec<BrowserNativeRequest>,
    /// The toolbar's viewport menu, for the selected tab.
    pub viewport: BrowserViewportView,
    /// Where the selected tab's page is drawn in the page area when it is sized (not Fill).
    pub device: Option<BrowserDeviceView>,
    /// The address bar's hint: "Search Google or type an address".
    pub address_placeholder: String,
    /// The selected tab's zoom when it is not 100%: "125%", a button that resets it.
    pub zoom_label: Option<String>,
    /// What the zoom button does: "Reset zoom (⌘0)".
    pub zoom_reset_label: String,
    /// The selected tab's page zoom, 1 at 100%: a native webview's zoom is this times the fit.
    pub page_zoom: f64,
    /// The colour scheme native pages see: dark, light, or `None` for the system's.
    pub page_dark: Option<bool>,
    /// The picker's toolbar button: "Pick an element (⇧⌘C)".
    pub picker_label: String,
    /// The selected page can be picked from now.
    pub can_pick: bool,
    /// The element picker, while it is on.
    pub picker: Option<BrowserPickerView>,
    /// The annotate button: "Annotate regions of the page".
    pub annotate_label: String,
    /// Region annotations, while they are on.
    pub annotator: Option<BrowserAnnotatorView>,
    /// The Record button: "Record this tab", or why a native tab cannot be.
    pub record_label: String,
    /// The selected tab can be recorded now.
    pub can_record: bool,
    /// The recording row, from Record until the file is saved.
    pub recorder: Option<BrowserRecorderView>,
}

/// The toolbar's viewport menu.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BrowserViewportView {
    /// The button: "Fill", "Freeform" or the preset's name.
    pub label: String,
    /// The page's size when it is not the pane's: "375 × 667".
    pub size_label: Option<String>,
    pub options: Vec<BrowserViewportOption>,
    /// A sized viewport can turn: its width and height swap.
    pub can_rotate: bool,
    pub rotate_label: String,
    /// There is a selected tab to size.
    pub enabled: bool,
}

/// One choice in the viewport menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserViewportOption {
    pub choice: BrowserViewportChoice,
    pub label: String,
    /// A preset's size, in portrait: "375 × 667".
    pub detail: Option<String>,
    pub selected: bool,
    /// The first of a group (phones, tablets): a rule above it.
    pub group_start: bool,
}

/// Where a sized viewport's page is drawn: in the page area's points from its top-left corner,
/// shrunk by `zoom` (at most 1) to fit.
#[derive(Clone, Debug, PartialEq)]
pub struct BrowserDeviceView {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub zoom: f64,
    /// The page's size, in its own points: "375 × 667".
    pub size_label: String,
    /// Freeform: the handles around it drag its size.
    pub resizable: bool,
}

/// The stream of the selected tab.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Streaming {
    tab_id: BrowserTabId,
    generation: u64,
    /// The viewport the daemon lays the page out to.
    viewport: BrowserViewport,
    /// From the stream's `attached`; `browser.tabs.resize` needs it.
    viewer: Option<u64>,
}

/// The open find bar: its query, on which tab, and the daemon's last answer for that query.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Finding {
    query: String,
    tab_id: BrowserTabId,
    found: Option<BrowserFound>,
}

/// The Browser pane's model, one per thread.
#[derive(Debug, Default)]
pub struct BrowserPaneModel {
    chat_id: Option<ChatId>,
    tabs: Vec<BrowserTab>,
    /// The pane is on screen at this size.
    viewport: Option<BrowserViewport>,
    generation: u64,
    stream: Option<Streaming>,
    frame: Option<BrowserFrame>,
    /// What the user typed, while they edit the address bar.
    typed: Option<String>,
    address_error: Option<String>,
    focus_address: u64,
    /// The next committed address opens a new tab.
    new_tab: bool,
    error: Option<String>,
    find: Option<Finding>,
    focus_find: u64,
    /// Where pages may be drawn natively; remote (everything streamed) until the UI says.
    engine_host: EngineHost,
    /// Each tab's engine, chosen when it was first seen or an address was typed into it.
    engines: HashMap<BrowserTabId, BrowserEngine>,
    /// Tabs whose native webview could not be made, or that the user sent to the profile.
    streamed_only: HashSet<BrowserTabId>,
    /// What native tabs' webviews last reported: their state and title.
    native_live: HashMap<BrowserTabId, (BrowserTabLive, String)>,
    native_seq: u64,
    native_requests: Vec<BrowserNativeRequest>,
    /// Each native tab's preview tunnel, on a client that loads them through one.
    tunnels: HashMap<BrowserTabId, Tunnel>,
    /// Each tab's viewport, from its thread's last choice when it was first seen.
    viewports: HashMap<BrowserTabId, ViewportMode>,
    /// Each thread's last viewport choice: its new tabs start on it.
    thread_viewports: HashMap<ChatId, ViewportMode>,
    /// The page defaults: zoom, colour scheme, new windows and search.
    defaults: PageDefaults,
    /// Each tab's zoom, in percent, once ⌘+ or ⌘- changed it; others are at the default.
    zooms: HashMap<BrowserTabId, u16>,
    /// The element picker, while it is on.
    picking: Option<picker::Picking>,
    /// Region annotations, while they are on.
    annotating: Option<annotator::Annotating>,
    /// Regions added and waiting for their crops.
    pending_regions: annotator::PendingRegions,
    /// A recording of a tab, from Record until it is saved.
    recording: Option<recorder::Recording>,
}

/// A native tab's preview tunnel.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Tunnel {
    port: u16,
    /// The host's origin it stands for, as the tab's address writes it (`http://localhost:5173`).
    host_origin: String,
    /// The loopback origin a webview loads, once open.
    origin: Option<String>,
}

/// The label of a bot check's way out.
pub const OPEN_SIGN_IN_WINDOW: &str = "Open in sign-in window";

impl BrowserPaneModel {
    /// The pane of thread `chat_id` (none for a thread not started yet: it has no tabs).
    #[must_use]
    pub fn new(chat_id: Option<ChatId>) -> Self {
        Self {
            chat_id,
            ..Self::default()
        }
    }

    /// The thread whose tabs these are.
    #[must_use]
    pub const fn chat_id(&self) -> Option<ChatId> {
        self.chat_id
    }

    /// Follow thread `chat_id` instead: the pane of the thread before is hidden (what that takes
    /// is returned) and forgotten. Stream generations keep counting, so an item of the old stream
    /// that arrives late is never taken for the new one's.
    pub fn retarget(&mut self, chat_id: Option<ChatId>) -> Vec<BrowserPaneCommand> {
        if chat_id == self.chat_id {
            return Vec::new();
        }
        let mut commands = self.hide();
        commands.extend(self.close_tunnels());
        // A recording stops with the pane; its file still goes to its own thread's composer.
        commands.extend(self.stop_recording());
        *self = Self {
            chat_id,
            generation: self.generation,
            engine_host: std::mem::take(&mut self.engine_host),
            engines: std::mem::take(&mut self.engines),
            streamed_only: std::mem::take(&mut self.streamed_only),
            native_seq: self.native_seq,
            viewports: std::mem::take(&mut self.viewports),
            thread_viewports: std::mem::take(&mut self.thread_viewports),
            defaults: std::mem::take(&mut self.defaults),
            zooms: std::mem::take(&mut self.zooms),
            recording: self.recording.take(),
            ..Self::default()
        };
        commands
    }

    /// The page defaults changed (Settings › Browser): a tab not zoomed by hand takes the new
    /// zoom, and every page the new colour scheme.
    pub fn set_page_defaults(&mut self, defaults: PageDefaults) -> Vec<BrowserPaneCommand> {
        if self.defaults == defaults {
            return Vec::new();
        }
        self.defaults = defaults;
        self.resize_stream()
    }

    /// Where the client runs, as the engine rule sees it.
    #[must_use]
    pub const fn engine_host(&self) -> &EngineHost {
        &self.engine_host
    }

    /// The pane shows.
    #[must_use]
    pub const fn visible(&self) -> bool {
        self.viewport.is_some()
    }

    fn selected(&self) -> Option<&BrowserTab> {
        self.tabs.iter().find(|tab| tab.selected)
    }

    /// The selected tab's page title (a native page's as its webview reported it), else its
    /// host: what a Browser page's window tab is called (plan 01a27bad).
    #[must_use]
    pub fn selected_title(&self) -> Option<String> {
        let tab = self.selected()?;
        let title = self
            .native_live
            .get(&tab.id)
            .map(|(_, title)| title.trim())
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| tab.title.trim());
        if !title.is_empty() {
            return Some(title.to_owned());
        }
        let rest = tab
            .url
            .split_once("://")
            .map_or(tab.url.as_str(), |(_, r)| r);
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        (!host.is_empty()).then(|| host.to_owned())
    }

    fn selected_id(&self) -> Option<BrowserTabId> {
        self.selected().map(|tab| tab.id)
    }

    /// The engine that draws `tab`: streamed on a client that cannot draw natively, for a tab
    /// sent to the profile, and for one never seen with a local address.
    fn engine(&self, tab: &BrowserTab) -> BrowserEngine {
        if !self.engine_host.draws_natively() || self.streamed_only.contains(&tab.id) {
            return BrowserEngine::Streamed;
        }
        self.engines
            .get(&tab.id)
            .copied()
            .unwrap_or_else(|| self.engine_host.engine_for(&tab.url))
    }

    /// Choose the engine of each tab not seen before, from its address now, and its viewport,
    /// the thread's last.
    fn pin_engines(&mut self) {
        let last = self
            .chat_id
            .and_then(|chat_id| self.thread_viewports.get(&chat_id).copied())
            .unwrap_or_default();
        for tab in &self.tabs {
            self.engines
                .entry(tab.id)
                .or_insert_with(|| self.engine_host.engine_for(&tab.url));
            self.viewports.entry(tab.id).or_insert(last);
        }
        let known: HashSet<BrowserTabId> = self.tabs.iter().map(|tab| tab.id).collect();
        self.native_live.retain(|id, _| known.contains(id));
    }

    /// The selected tab, when it is drawn natively.
    fn native_selected(&self) -> Option<BrowserTabId> {
        self.selected()
            .filter(|tab| self.engine(tab) == BrowserEngine::Native)
            .map(|tab| tab.id)
    }

    /// Ask the native webview of `tab_id` to do `action`.
    fn request_native(&mut self, tab_id: BrowserTabId, action: BrowserNativeAction) {
        self.native_seq += 1;
        self.native_requests.push(BrowserNativeRequest {
            seq: self.native_seq,
            tab_id: tab_id.to_string(),
            action,
        });
        let extra = self
            .native_requests
            .len()
            .saturating_sub(NATIVE_REQUESTS_KEPT);
        self.native_requests.drain(..extra);
    }

    /// Back, Forward, Reload or Stop: the native webview's when the selected tab is native, else
    /// the daemon's.
    fn on_page(
        &mut self,
        action: BrowserNativeAction,
        command: impl FnOnce(BrowserTabId) -> BrowserPaneCommand,
    ) -> Vec<BrowserPaneCommand> {
        if let Some(tab_id) = self.native_selected() {
            self.request_native(tab_id, action);
            return Vec::new();
        }
        self.on_selected(command)
    }

    /// Apply an input or an answer; what to call, in order.
    pub fn update(&mut self, event: BrowserPaneEvent) -> Vec<BrowserPaneCommand> {
        let mut commands = self.apply(event);
        commands.extend(self.check_picking());
        commands.extend(self.check_annotating());
        commands.extend(self.check_recording());
        commands.extend(self.sync_tunnels());
        commands
    }

    /// Close every tunnel.
    fn close_tunnels(&mut self) -> Vec<BrowserPaneCommand> {
        self.tunnels
            .drain()
            .map(|(tab_id, tunnel)| BrowserPaneCommand::CloseTunnel {
                tab_id,
                port: tunnel.port,
            })
            .collect()
    }

    /// On a client that tunnels, a tunnel for each native tab, to its address's port: open the
    /// missing ones and close those of tabs that went, left the native engine or changed port.
    fn sync_tunnels(&mut self) -> Vec<BrowserPaneCommand> {
        if !self.engine_host.via_tunnel() {
            return self.close_tunnels();
        }
        let wanted: HashMap<BrowserTabId, (u16, String)> = self
            .tabs
            .iter()
            .filter(|tab| self.engine(tab) == BrowserEngine::Native)
            .filter_map(|tab| {
                let (_, port) = ot_client::http_host_port(&tab.url)?;
                Some((tab.id, (port, origin_of(&tab.url)?.to_owned())))
            })
            .collect();
        let mut commands = Vec::new();
        self.tunnels.retain(|tab_id, tunnel| {
            let keep = wanted
                .get(tab_id)
                .is_some_and(|(port, _)| *port == tunnel.port);
            if !keep {
                commands.push(BrowserPaneCommand::CloseTunnel {
                    tab_id: *tab_id,
                    port: tunnel.port,
                });
            }
            keep
        });
        for (tab_id, (port, host_origin)) in wanted {
            match self.tunnels.get_mut(&tab_id) {
                Some(tunnel) => tunnel.host_origin = host_origin,
                None => {
                    self.tunnels.insert(
                        tab_id,
                        Tunnel {
                            port,
                            host_origin,
                            origin: None,
                        },
                    );
                    commands.push(BrowserPaneCommand::OpenTunnel { tab_id, port });
                }
            }
        }
        commands
    }

    /// What a native tab's webview loads for `url`: `url` itself, or through the tab's open
    /// tunnel its loopback stand-in. `None` while the tunnel is not open for `url`'s port.
    fn native_url(&self, tab_id: BrowserTabId, url: &str) -> Option<String> {
        if !self.engine_host.via_tunnel() {
            return Some(url.to_owned());
        }
        let tunnel = self.tunnels.get(&tab_id)?;
        let origin = tunnel.origin.as_deref()?;
        let (_, port) = ot_client::http_host_port(url)?;
        (port == tunnel.port).then(|| with_origin(url, origin))
    }

    fn apply(&mut self, event: BrowserPaneEvent) -> Vec<BrowserPaneCommand> {
        match event {
            BrowserPaneEvent::Input(input) => self.input(input),
            BrowserPaneEvent::Tabs(tabs) => {
                if Some(tabs.chat_id) != self.chat_id {
                    return Vec::new();
                }
                self.tabs = tabs.tabs;
                self.pin_engines();
                self.follow_selected()
            }
            BrowserPaneEvent::TabOpened(tab) => {
                if Some(tab.chat_id) != self.chat_id {
                    return Vec::new();
                }
                // The daemon selects a new tab; the list that follows says so too.
                for other in &mut self.tabs {
                    other.selected = false;
                }
                let tab = BrowserTab {
                    selected: true,
                    ..tab
                };
                match self.tabs.iter_mut().find(|t| t.id == tab.id) {
                    Some(known) => *known = tab,
                    None => self.tabs.push(tab),
                }
                self.pin_engines();
                self.follow_selected()
            }
            BrowserPaneEvent::Revealed { tabs, reload } => {
                let ours = Some(tabs.chat_id) == self.chat_id;
                let mut commands = self.apply(BrowserPaneEvent::Tabs(tabs));
                let shown = self.selected().map(|tab| (tab.id, tab.url.clone()));
                // Its own address, not Reload: a page that failed to load has nothing to reload.
                if ours
                    && reload
                    && let Some((tab_id, url)) = shown
                {
                    commands.extend(self.navigate_tab(tab_id, url));
                }
                commands
            }
            BrowserPaneEvent::Found {
                tab_id,
                query,
                found,
            } => {
                if let Some(find) = self
                    .find
                    .as_mut()
                    .filter(|find| find.tab_id == tab_id && find.query == query)
                {
                    find.found = Some(found);
                }
                Vec::new()
            }
            BrowserPaneEvent::PickAnswered {
                tab_id,
                action,
                answer,
            } => self.pick_answered(tab_id, action, answer),
            BrowserPaneEvent::CaptureAnswered { tab_id, answer } => {
                self.capture_answered(tab_id, answer)
            }
            BrowserPaneEvent::RecordStarted {
                tab_id,
                at_ms,
                answer,
            } => self.record_started(tab_id, at_ms, answer),
            BrowserPaneEvent::RecordStopped { tab_id, answer } => {
                self.record_stopped(tab_id, answer)
            }
            BrowserPaneEvent::Stream { generation, item } => self.stream_item(generation, item),
            BrowserPaneEvent::StreamFailed {
                generation,
                message,
            } => {
                if self.stream.is_some_and(|s| s.generation == generation) {
                    self.stream = None;
                    self.error = Some(message);
                }
                Vec::new()
            }
            BrowserPaneEvent::Failed { message } => {
                self.error = Some(message);
                Vec::new()
            }
            BrowserPaneEvent::TunnelOpened {
                tab_id,
                port,
                origin,
            } => {
                if let Some(tunnel) = self
                    .tunnels
                    .get_mut(&tab_id)
                    .filter(|tunnel| tunnel.port == port)
                {
                    tunnel.origin = Some(origin);
                }
                Vec::new()
            }
            BrowserPaneEvent::TunnelFailed {
                tab_id,
                port,
                message,
            } => {
                if self
                    .tunnels
                    .get(&tab_id)
                    .is_none_or(|tunnel| tunnel.port != port)
                {
                    return Vec::new();
                }
                self.tunnels.remove(&tab_id);
                self.streamed_only.insert(tab_id);
                self.native_live.remove(&tab_id);
                self.error = Some(format!(
                    "The page could not be loaded from the host through its preview tunnel, so it \
                     is streamed from the browser profile instead: {message}"
                ));
                self.follow_selected()
            }
        }
    }

    fn input(&mut self, input: BrowserPaneInput) -> Vec<BrowserPaneCommand> {
        match input {
            BrowserPaneInput::Show { viewport } => self.show(viewport),
            BrowserPaneInput::Hide => self.hide(),
            BrowserPaneInput::Resize { viewport } => self.resize(viewport),
            BrowserPaneInput::SetAddress { text } => {
                self.typed = Some(text);
                self.address_error = None;
                Vec::new()
            }
            BrowserPaneInput::CommitAddress => self.commit_address(),
            BrowserPaneInput::CancelAddress => {
                self.typed = None;
                self.address_error = None;
                self.new_tab = false;
                Vec::new()
            }
            BrowserPaneInput::FocusAddress => {
                self.focus_address += 1;
                Vec::new()
            }
            BrowserPaneInput::NewTab => {
                if self.chat_id.is_none() {
                    return Vec::new();
                }
                self.new_tab = true;
                self.typed = Some(String::new());
                self.address_error = None;
                self.focus_address += 1;
                Vec::new()
            }
            BrowserPaneInput::OpenUrl { url } => match (self.chat_id, normalize_address(&url)) {
                (Some(chat_id), Ok(url)) => {
                    self.new_tab = false;
                    self.typed = None;
                    vec![BrowserPaneCommand::Open { chat_id, url }]
                }
                (_, Err(message)) => {
                    self.error = Some(message);
                    Vec::new()
                }
                (None, Ok(_)) => Vec::new(),
            },
            BrowserPaneInput::RevealUrl { url, reload } => {
                match (self.chat_id, normalize_address(&url)) {
                    (Some(chat_id), Ok(url)) => {
                        self.new_tab = false;
                        self.typed = None;
                        vec![BrowserPaneCommand::Reveal {
                            chat_id,
                            url,
                            reload,
                        }]
                    }
                    (_, Err(message)) => {
                        self.error = Some(message);
                        Vec::new()
                    }
                    (None, Ok(_)) => Vec::new(),
                }
            }
            BrowserPaneInput::NewWindow { tab_id, url } => self.new_window(&tab_id, &url),
            BrowserPaneInput::SelectTab { tab_id } => match tab_id.parse() {
                Ok(tab_id) => self.select(tab_id),
                Err(_) => Vec::new(),
            },
            BrowserPaneInput::CloseTab { tab_id } => match tab_id.parse() {
                Ok(tab_id) => self.close(tab_id),
                Err(_) => Vec::new(),
            },
            BrowserPaneInput::CloseSelected => match self.selected_id() {
                Some(tab_id) => self.close(tab_id),
                None => Vec::new(),
            },
            BrowserPaneInput::Back => self.on_page(BrowserNativeAction::Back, |tab_id| {
                BrowserPaneCommand::Back { tab_id }
            }),
            BrowserPaneInput::Forward => self.on_page(BrowserNativeAction::Forward, |tab_id| {
                BrowserPaneCommand::Forward { tab_id }
            }),
            BrowserPaneInput::Reload => {
                let mut commands = self.on_page(BrowserNativeAction::Reload, |tab_id| {
                    BrowserPaneCommand::Reload { tab_id }
                });
                // A tab the browser closed opens again when it is streamed again.
                if self.stream.is_none() {
                    commands.extend(self.follow_selected());
                }
                commands
            }
            BrowserPaneInput::Stop => self.on_page(BrowserNativeAction::Stop, |tab_id| {
                BrowserPaneCommand::Stop { tab_id }
            }),
            BrowserPaneInput::Page { input } => {
                // While picking, the pointer is the picker's.
                if let Some(commands) = self.pick_input(&input) {
                    return commands;
                }
                // While annotating, a drag marks a region.
                if let Some(commands) = self.annotate_input(&input) {
                    return commands;
                }
                // Input needs the tab open in the browser: a stream that is attached. On a sized
                // viewport it is in the page's points, from the page's corner.
                match (self.stream, self.page_viewport()) {
                    (Some(stream), Some(viewport)) if stream.viewer.is_some() => {
                        let input = on_page(input, self.device_place(), self.zoom_factor());
                        vec![BrowserPaneCommand::Input {
                            tab_id: stream.tab_id,
                            viewport,
                            input,
                        }]
                    }
                    _ => Vec::new(),
                }
            }
            BrowserPaneInput::OpenFind => {
                let Some(tab_id) = self.stream.map(|stream| stream.tab_id) else {
                    return Vec::new();
                };
                match &mut self.find {
                    Some(find) if find.tab_id == tab_id => {}
                    _ => {
                        self.find = Some(Finding {
                            query: String::new(),
                            tab_id,
                            found: None,
                        });
                    }
                }
                self.focus_find += 1;
                Vec::new()
            }
            BrowserPaneInput::SetFindQuery { text } => {
                let Some(find) = self.find.as_mut() else {
                    return Vec::new();
                };
                if find.query == text {
                    return Vec::new();
                }
                find.query = text;
                find.found = None;
                vec![BrowserPaneCommand::Find {
                    tab_id: find.tab_id,
                    query: find.query.clone(),
                    index: 0,
                }]
            }
            BrowserPaneInput::FindNext => self.step_find(true),
            BrowserPaneInput::FindPrevious => self.step_find(false),
            BrowserPaneInput::CloseFind => self.end_find(),
            BrowserPaneInput::TogglePicker => {
                let mut commands = self.end_annotating();
                commands.extend(self.toggle_picker());
                commands
            }
            BrowserPaneInput::ToggleAnnotator => self.toggle_annotator(),
            BrowserPaneInput::ToggleRecording => self.toggle_recording(),
            BrowserPaneInput::RecordingLimitReached => self.stop_recording(),
            BrowserPaneInput::SetAnnotationNote { text } => self.set_annotation_note(text),
            BrowserPaneInput::AddAnnotation => self.add_annotation(),
            BrowserPaneInput::DiscardAnnotation => self.discard_annotation(),
            BrowserPaneInput::NativeAnnotated { tab_id, answer } => {
                self.native_annotated(&tab_id, &answer)
            }
            BrowserPaneInput::NativeSnapshot { tab_id, png } => self.native_snapshot(&tab_id, png),
            BrowserPaneInput::NativePicked { tab_id, answer } => {
                self.native_picked(&tab_id, &answer)
            }
            BrowserPaneInput::OpenSignInWindow => vec![BrowserPaneCommand::OpenSignInWindow],
            BrowserPaneInput::DismissError => {
                self.error = None;
                Vec::new()
            }
            BrowserPaneInput::NativeEngine {
                available,
                host_name,
            } => {
                let host = if available {
                    EngineHost::local(host_name)
                } else {
                    EngineHost::remote()
                };
                if host == self.engine_host {
                    return Vec::new();
                }
                self.engine_host = host;
                self.engines.clear();
                self.pin_engines();
                self.follow_selected()
            }
            BrowserPaneInput::TunnelEngine { available } => {
                let host = if available {
                    EngineHost::tunneled()
                } else {
                    EngineHost::remote()
                };
                if host == self.engine_host {
                    return Vec::new();
                }
                self.engine_host = host;
                self.engines.clear();
                self.pin_engines();
                self.follow_selected()
            }
            BrowserPaneInput::NativeState {
                tab_id,
                url,
                title,
                loading,
                can_go_back,
                can_go_forward,
            } => self.native_state(
                &tab_id,
                url,
                title,
                BrowserTabLive {
                    loading,
                    can_go_back,
                    can_go_forward,
                    bot_check: false,
                },
            ),
            BrowserPaneInput::NativeFailed { tab_id, message } => {
                let Ok(tab_id) = tab_id.parse::<BrowserTabId>() else {
                    return Vec::new();
                };
                if !self.streamed_only.insert(tab_id) {
                    return Vec::new();
                }
                self.native_live.remove(&tab_id);
                self.error = Some(format!(
                    "This app could not draw the page itself, so it is streamed from the browser \
                     profile instead: {message}"
                ));
                self.follow_selected()
            }
            BrowserPaneInput::StreamSelected => match self.native_selected() {
                Some(tab_id) => {
                    self.streamed_only.insert(tab_id);
                    self.native_live.remove(&tab_id);
                    self.follow_selected()
                }
                None => Vec::new(),
            },
            BrowserPaneInput::SetViewport { choice } => self.set_viewport(&choice),
            BrowserPaneInput::RotateViewport => match self.selected_id() {
                Some(tab_id) => {
                    let mode = self.viewport_mode(tab_id).rotated();
                    self.use_viewport(tab_id, mode)
                }
                None => Vec::new(),
            },
            BrowserPaneInput::ResizeViewport { width, height } => match self.selected_id() {
                Some(tab_id)
                    if matches!(self.viewport_mode(tab_id), ViewportMode::Freeform { .. }) =>
                {
                    self.use_viewport(tab_id, ViewportMode::freeform(width, height))
                }
                _ => Vec::new(),
            },
            BrowserPaneInput::ZoomIn => self.zoom(|zoom| browser_pages::step_zoom(zoom, true)),
            BrowserPaneInput::ZoomOut => self.zoom(|zoom| browser_pages::step_zoom(zoom, false)),
            BrowserPaneInput::ResetZoom => {
                let Some(tab_id) = self.selected_id() else {
                    return Vec::new();
                };
                self.zooms.remove(&tab_id);
                self.resize_stream()
            }
        }
    }

    /// Tab `tab_id`'s zoom, in percent.
    fn zoom_of(&self, tab_id: BrowserTabId) -> u16 {
        self.zooms
            .get(&tab_id)
            .copied()
            .unwrap_or(self.defaults.zoom)
    }

    /// The selected tab's zoom as a factor, 1 at 100%.
    fn zoom_factor(&self) -> f64 {
        self.selected_id()
            .map_or(1.0, |tab_id| f64::from(self.zoom_of(tab_id)) / 100.0)
    }

    /// Zoom the selected tab to what `change` makes of its zoom now.
    fn zoom(&mut self, change: impl FnOnce(u16) -> u16) -> Vec<BrowserPaneCommand> {
        let Some(tab_id) = self.selected_id() else {
            return Vec::new();
        };
        let zoom = change(self.zoom_of(tab_id));
        if zoom == self.defaults.zoom {
            self.zooms.remove(&tab_id);
        } else {
            self.zooms.insert(tab_id, zoom);
        }
        self.resize_stream()
    }

    /// The colour scheme pages see: the setting's, or the app's own as the UI reports it.
    fn color_scheme(&self) -> Option<BrowserColorScheme> {
        match self.defaults.color_scheme {
            PageColorScheme::App => self.viewport.and_then(|pane| pane.color_scheme),
            PageColorScheme::Light => Some(BrowserColorScheme::Light),
            PageColorScheme::Dark => Some(BrowserColorScheme::Dark),
        }
    }

    /// The viewport of tab `tab_id`.
    fn viewport_mode(&self, tab_id: BrowserTabId) -> ViewportMode {
        self.viewports.get(&tab_id).copied().unwrap_or_default()
    }

    /// The viewport menu's choice, for the selected tab. Freeform starts at the size the page
    /// has now; a preset keeps the orientation of the one before.
    fn set_viewport(&mut self, choice: &BrowserViewportChoice) -> Vec<BrowserPaneCommand> {
        let Some(tab_id) = self.selected_id() else {
            return Vec::new();
        };
        let now = self.viewport_mode(tab_id);
        let mode = match choice {
            BrowserViewportChoice::Fill => ViewportMode::Fill,
            BrowserViewportChoice::Freeform => match (now, now.size(), self.viewport) {
                (ViewportMode::Freeform { .. }, _, _) => now,
                (_, Some(size), _) => ViewportMode::Freeform {
                    width: size.width,
                    height: size.height,
                },
                (_, None, Some(pane)) => ViewportMode::freeform(
                    pane.width - 2.0 * browser_viewport::MARGIN,
                    pane.height - 2.0 * browser_viewport::MARGIN,
                ),
                (_, None, None) => ViewportMode::Freeform {
                    width: 1024,
                    height: 768,
                },
            },
            BrowserViewportChoice::Preset { id } => {
                let Some(preset) = browser_viewport::preset(id) else {
                    return Vec::new();
                };
                ViewportMode::Preset {
                    id: preset.id,
                    rotated: matches!(now, ViewportMode::Preset { rotated: true, .. }),
                }
            }
        };
        self.use_viewport(tab_id, mode)
    }

    /// Lay tab `tab_id` out to `mode`, and remember it for the thread's new tabs.
    fn use_viewport(
        &mut self,
        tab_id: BrowserTabId,
        mode: ViewportMode,
    ) -> Vec<BrowserPaneCommand> {
        self.viewports.insert(tab_id, mode);
        if let Some(chat_id) = self.chat_id {
            self.thread_viewports.insert(chat_id, mode);
        }
        self.resize_stream()
    }

    /// The viewport the selected tab's page is laid out to: the pane's, or a sized one's at a
    /// preset's scale (the screen's otherwise). `None` while the pane does not show.
    ///
    /// Zoomed, the page is laid out to that size shrunk by the zoom, at a device scale grown by
    /// as much: what a browser's own zoom does to a page.
    fn page_viewport(&self) -> Option<BrowserViewport> {
        let pane = self.viewport?;
        let zoom = self.zoom_factor();
        let (width, height, scale, mobile) = match self
            .selected_id()
            .and_then(|tab_id| self.viewport_mode(tab_id).size())
        {
            Some(size) => (
                f64::from(size.width),
                f64::from(size.height),
                size.scale.unwrap_or(pane.scale),
                size.mobile,
            ),
            None => (pane.width, pane.height, pane.scale, pane.mobile),
        };
        Some(BrowserViewport {
            width: width / zoom,
            height: height / zoom,
            scale: scale * zoom,
            mobile,
            color_scheme: self.color_scheme(),
        })
    }

    /// Where the selected tab's sized page is drawn in the pane; `None` on Fill.
    fn device_place(&self) -> Option<DevicePlace> {
        let pane = self.viewport?;
        let size = self.viewport_mode(self.selected_id()?).size()?;
        Some(browser_viewport::place(
            size.width,
            size.height,
            pane.width,
            pane.height,
        ))
    }

    fn viewport_view(&self) -> BrowserViewportView {
        let selected = self.selected_id();
        let mode = selected
            .map(|tab_id| self.viewport_mode(tab_id))
            .unwrap_or_default();
        let current = match mode {
            ViewportMode::Fill => BrowserViewportChoice::Fill,
            ViewportMode::Freeform { .. } => BrowserViewportChoice::Freeform,
            ViewportMode::Preset { id, .. } => BrowserViewportChoice::Preset { id: id.to_owned() },
        };
        let mut options = vec![
            BrowserViewportOption {
                choice: BrowserViewportChoice::Fill,
                label: "Fill".to_owned(),
                detail: Some("Fit the pane".to_owned()),
                selected: false,
                group_start: false,
            },
            BrowserViewportOption {
                choice: BrowserViewportChoice::Freeform,
                label: "Freeform".to_owned(),
                detail: Some("Drag to size".to_owned()),
                selected: false,
                group_start: false,
            },
        ];
        let mut kind = None;
        for preset in browser_viewport::PRESETS {
            options.push(BrowserViewportOption {
                choice: BrowserViewportChoice::Preset {
                    id: preset.id.to_owned(),
                },
                label: preset.name.to_owned(),
                detail: Some(size_label(preset.width, preset.height)),
                selected: false,
                group_start: kind != Some(preset.kind),
            });
            kind = Some(preset.kind);
        }
        for option in &mut options {
            option.selected = option.choice == current;
        }
        BrowserViewportView {
            label: mode.label(),
            size_label: mode.size().map(|size| size_label(size.width, size.height)),
            options,
            can_rotate: selected.is_some() && mode != ViewportMode::Fill,
            rotate_label: "Rotate".to_owned(),
            enabled: selected.is_some(),
        }
    }

    fn device_view(&self) -> Option<BrowserDeviceView> {
        let place = self.device_place()?;
        let mode = self.viewport_mode(self.selected_id()?);
        let size = mode.size()?;
        Some(BrowserDeviceView {
            x: place.x,
            y: place.y,
            width: place.width,
            height: place.height,
            zoom: place.zoom,
            size_label: size_label(size.width, size.height),
            resizable: matches!(mode, ViewportMode::Freeform { .. }),
        })
    }

    /// A native webview's report: show it, and keep a new address with the daemon so the tab
    /// opens there again.
    fn native_state(
        &mut self,
        tab_id: &str,
        url: String,
        title: String,
        live: BrowserTabLive,
    ) -> Vec<BrowserPaneCommand> {
        let Ok(tab_id) = tab_id.parse::<BrowserTabId>() else {
            return Vec::new();
        };
        let native = self
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .is_some_and(|tab| self.engine(tab) == BrowserEngine::Native);
        if !native {
            return Vec::new();
        }
        self.native_live.insert(tab_id, (live, title));
        // Through a tunnel the webview is on its loopback stand-in: the tab keeps the host's.
        let url = match self.tunnels.get(&tab_id) {
            Some(Tunnel {
                origin: Some(origin),
                host_origin,
                ..
            }) if origin_of(&url) == Some(origin.as_str()) => with_origin(&url, host_origin),
            _ => url,
        };
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
            return Vec::new();
        };
        if url.is_empty() || tab.url == url || normalize_address(&url).is_err() {
            return Vec::new();
        }
        tab.url.clone_from(&url);
        vec![BrowserPaneCommand::Navigate { tab_id, url }]
    }

    /// The next or previous match of the open find, wrapping; before any answer, the first.
    fn step_find(&mut self, next: bool) -> Vec<BrowserPaneCommand> {
        let Some(find) = self.find.as_mut().filter(|find| !find.query.is_empty()) else {
            return Vec::new();
        };
        let index = match find.found {
            Some(BrowserFound { count: 0, .. }) => return Vec::new(),
            Some(BrowserFound {
                count,
                current: Some(current),
            }) => {
                if next {
                    (current + 1) % count
                } else {
                    (current + count - 1) % count
                }
            }
            _ => 0,
        };
        vec![BrowserPaneCommand::Find {
            tab_id: find.tab_id,
            query: find.query.clone(),
            index,
        }]
    }

    /// Close the find bar, clearing its highlights from the page.
    fn end_find(&mut self) -> Vec<BrowserPaneCommand> {
        match self.find.take() {
            Some(find) if !find.query.is_empty() => vec![BrowserPaneCommand::Find {
                tab_id: find.tab_id,
                query: String::new(),
                index: 0,
            }],
            _ => Vec::new(),
        }
    }

    fn on_selected(
        &self,
        command: impl FnOnce(BrowserTabId) -> BrowserPaneCommand,
    ) -> Vec<BrowserPaneCommand> {
        self.selected_id().map(command).into_iter().collect()
    }

    fn show(&mut self, viewport: BrowserViewport) -> Vec<BrowserPaneCommand> {
        if self.visible() {
            return self.resize(viewport);
        }
        self.viewport = Some(viewport);
        let Some(chat_id) = self.chat_id else {
            return Vec::new();
        };
        let mut commands = vec![BrowserPaneCommand::SubscribeTabs { chat_id }];
        commands.extend(self.follow_selected());
        commands
    }

    fn hide(&mut self) -> Vec<BrowserPaneCommand> {
        if !self.visible() {
            return Vec::new();
        }
        let mut commands = self.end_picking();
        commands.extend(self.end_annotating());
        self.viewport = None;
        commands.extend(self.end_find());
        if self.stream.take().is_some() {
            commands.push(BrowserPaneCommand::Unstream);
        }
        if self.chat_id.is_some() {
            commands.push(BrowserPaneCommand::UnsubscribeTabs);
        }
        commands
    }

    fn resize(&mut self, viewport: BrowserViewport) -> Vec<BrowserPaneCommand> {
        if !self.visible() || self.viewport == Some(viewport) {
            return Vec::new();
        }
        self.viewport = Some(viewport);
        self.resize_stream()
    }

    /// Tell an attached stream the page's size when the daemon lays the page out to another.
    fn resize_stream(&mut self) -> Vec<BrowserPaneCommand> {
        let viewport = self.page_viewport();
        let (Some(stream), Some(viewport)) = (self.stream.as_mut(), viewport) else {
            return Vec::new();
        };
        let Some(viewer) = stream.viewer else {
            // Sent once it is attached.
            return Vec::new();
        };
        if stream.viewport == viewport {
            return Vec::new();
        }
        stream.viewport = viewport;
        vec![BrowserPaneCommand::Resize {
            tab_id: stream.tab_id,
            viewer,
            viewport,
        }]
    }

    /// Stream the selected tab while the pane shows: start, switch or stop the stream.
    fn follow_selected(&mut self) -> Vec<BrowserPaneCommand> {
        // A native tab is drawn by the UI: nothing to stream.
        let selected = self
            .selected()
            .filter(|tab| self.engine(tab) == BrowserEngine::Streamed)
            .map(|tab| tab.id);
        let Some(viewport) = self.page_viewport() else {
            return Vec::new();
        };
        if self.stream.map(|s| s.tab_id) == selected {
            return Vec::new();
        }
        self.frame = None;
        // The find bar was for the page before.
        let mut commands = self.end_find();
        match selected {
            Some(tab_id) => {
                self.generation += 1;
                self.stream = Some(Streaming {
                    tab_id,
                    generation: self.generation,
                    viewport,
                    viewer: None,
                });
                commands.push(BrowserPaneCommand::Stream {
                    tab_id,
                    generation: self.generation,
                    viewport,
                });
            }
            None => {
                if self.stream.take().is_some() {
                    commands.push(BrowserPaneCommand::Unstream);
                }
            }
        }
        commands
    }

    fn select(&mut self, tab_id: BrowserTabId) -> Vec<BrowserPaneCommand> {
        if !self.tabs.iter().any(|tab| tab.id == tab_id) {
            return Vec::new();
        }
        self.new_tab = false;
        self.typed = None;
        self.address_error = None;
        if self.selected_id() == Some(tab_id) {
            return Vec::new();
        }
        for tab in &mut self.tabs {
            tab.selected = tab.id == tab_id;
        }
        let mut commands = vec![BrowserPaneCommand::Select { tab_id }];
        commands.extend(self.follow_selected());
        commands
    }

    fn close(&mut self, tab_id: BrowserTabId) -> Vec<BrowserPaneCommand> {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == tab_id) else {
            return Vec::new();
        };
        let closed = self.tabs.remove(index);
        // As the daemon does: the next tab, else the one before, takes the selection.
        let next = index.min(self.tabs.len().saturating_sub(1));
        if closed.selected
            && let Some(next) = self.tabs.get_mut(next)
        {
            next.selected = true;
            self.typed = None;
        }
        let mut commands = vec![BrowserPaneCommand::Close { tab_id }];
        commands.extend(self.follow_selected());
        commands
    }

    fn commit_address(&mut self) -> Vec<BrowserPaneCommand> {
        let Some(chat_id) = self.chat_id else {
            return Vec::new();
        };
        let text = self.typed.clone().unwrap_or_else(|| {
            self.selected()
                .map(|tab| tab.url.clone())
                .unwrap_or_default()
        });
        let url = match browser_pages::address_or_search(&text, &self.defaults.search) {
            Ok(url) => url,
            Err(message) => {
                self.address_error = Some(message);
                return Vec::new();
            }
        };
        self.typed = None;
        self.address_error = None;
        match self.selected_id().filter(|_| !self.new_tab) {
            Some(tab_id) => self.navigate_tab(tab_id, url),
            None => {
                self.new_tab = false;
                vec![BrowserPaneCommand::Open { chat_id, url }]
            }
        }
    }

    /// Load `url` in tab `tab_id`, choosing its engine again: a public address moves a native tab
    /// to the profile, a local one brings it back.
    fn navigate_tab(&mut self, tab_id: BrowserTabId, url: String) -> Vec<BrowserPaneCommand> {
        let is_native = |model: &Self| {
            model
                .tabs
                .iter()
                .find(|tab| tab.id == tab_id)
                .is_some_and(|tab| model.engine(tab) == BrowserEngine::Native)
        };
        // The bar shows the address at once; the page's own follows from the stream.
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
            tab.url.clone_from(&url);
        }
        let was = is_native(self);
        if !self.streamed_only.contains(&tab_id) {
            self.engines
                .insert(tab_id, self.engine_host.engine_for(&url));
        }
        let native = is_native(self);
        if native {
            self.request_native(tab_id, BrowserNativeAction::Load { url: url.clone() });
        }
        let mut commands = vec![BrowserPaneCommand::Navigate { tab_id, url }];
        if was != native {
            self.native_live.remove(&tab_id);
            commands.extend(self.follow_selected());
        }
        commands
    }

    /// A native page's new window at `url`: in its own tab with "Same tab", else a new one.
    /// Through a tunnel the address is the tunnel's stand-in: the host's is opened.
    fn new_window(&mut self, tab_id: &str, url: &str) -> Vec<BrowserPaneCommand> {
        let (Some(chat_id), Ok(tab_id)) = (self.chat_id, tab_id.parse::<BrowserTabId>()) else {
            return Vec::new();
        };
        let url = match self.tunnels.get(&tab_id) {
            Some(Tunnel {
                origin: Some(origin),
                host_origin,
                ..
            }) if origin_of(url) == Some(origin.as_str()) => with_origin(url, host_origin),
            _ => url.to_owned(),
        };
        let Ok(url) = normalize_address(&url) else {
            return Vec::new();
        };
        let known = self.tabs.iter().any(|tab| tab.id == tab_id);
        if known && self.defaults.new_window == NewWindowTarget::SameTab {
            return self.navigate_tab(tab_id, url);
        }
        vec![BrowserPaneCommand::Open { chat_id, url }]
    }

    fn stream_item(&mut self, generation: u64, item: BrowserTabStream) -> Vec<BrowserPaneCommand> {
        let Some(stream) = self.stream.as_mut().filter(|s| s.generation == generation) else {
            return Vec::new();
        };
        let tab_id = stream.tab_id;
        match item {
            BrowserTabStream::Attached { viewer } => {
                stream.viewer = Some(viewer);
                // The pane may have changed size while the stream was starting.
                self.resize_stream()
            }
            BrowserTabStream::State { url, title, live } => {
                // A navigation cleared the highlights: the bar keeps its query, with no count.
                if let Some(find) = self.find.as_mut().filter(|find| find.tab_id == tab_id)
                    && self
                        .tabs
                        .iter()
                        .find(|tab| tab.id == tab_id)
                        .is_some_and(|tab| tab.url != url)
                {
                    find.found = None;
                }
                if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
                    tab.url = url;
                    tab.title = title;
                    tab.live = Some(live);
                }
                Vec::new()
            }
            BrowserTabStream::Frame {
                data,
                page_width,
                page_height,
                ..
            } => {
                self.frame = Some(BrowserFrame {
                    data,
                    page_width,
                    page_height,
                });
                Vec::new()
            }
            BrowserTabStream::Closed => {
                self.stream = None;
                self.frame = None;
                self.find = None;
                if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
                    tab.live = None;
                }
                Vec::new()
            }
        }
    }

    /// What the pane draws.
    #[must_use]
    pub fn view(&self) -> BrowserPaneView {
        let selected = self.selected();
        let engine = selected.map(|tab| self.engine(tab));
        let native = engine == Some(BrowserEngine::Native);
        let native_live = selected
            .filter(|_| native)
            .and_then(|tab| self.native_live.get(&tab.id));
        let live = match native_live {
            Some((live, _)) => *live,
            None if native => BrowserTabLive::default(),
            None => selected.and_then(|tab| tab.live).unwrap_or_default(),
        };
        let address = match (&self.typed, selected) {
            (Some(typed), _) => typed.clone(),
            (None, Some(tab)) if !self.new_tab => tab.url.clone(),
            _ => String::new(),
        };
        let waiting = (self.stream.is_some() && self.frame.is_none())
            || selected.is_some_and(|tab| native && self.native_url(tab.id, &tab.url).is_none());
        BrowserPaneView {
            tabs: self.tabs.iter().map(|tab| self.tab_view(tab)).collect(),
            selected: selected.map(|tab| tab.id.to_string()),
            address,
            address_error: self.address_error.clone(),
            focus_address: self.focus_address,
            can_go_back: live.can_go_back,
            can_go_forward: live.can_go_forward,
            loading: live.loading || waiting,
            can_stop: live.loading,
            frame: self.frame.clone(),
            bot_check: live.bot_check.then(|| BotCheckView {
                message: "This site checks that you are human, which never finishes in this \
                          pane. Pass the check in the sign-in window, then reload."
                    .to_owned(),
                action_label: OPEN_SIGN_IN_WINDOW.to_owned(),
            }),
            find: self.find.as_ref().map(|find| self.find_view(find)),
            empty_message: (self.chat_id.is_some() && self.tabs.is_empty())
                .then(|| "Type an address above to open a page beside this thread.".to_owned()),
            error: self.error.clone(),
            native,
            engine_label: engine.map(|engine| engine.label().to_owned()),
            engine_detail: engine.map(|engine| self.engine_host.detail(engine).to_owned()),
            native_requests: self.native_view_requests(),
            viewport: self.viewport_view(),
            device: self.device_view(),
            address_placeholder: format!(
                "Search {} or type an address",
                self.defaults.search.name()
            ),
            zoom_label: selected
                .map(|tab| self.zoom_of(tab.id))
                .filter(|zoom| *zoom != DEFAULT_PAGE_ZOOM)
                .map(browser_pages::zoom_label),
            zoom_reset_label: "Reset zoom (\u{2318}0)".to_owned(),
            page_zoom: self.zoom_factor(),
            page_dark: self
                .color_scheme()
                .map(|scheme| scheme == BrowserColorScheme::Dark),
            picker_label: PICKER_LABEL.to_owned(),
            can_pick: self.can_pick(),
            picker: self.picker_view(),
            annotate_label: ANNOTATE_LABEL.to_owned(),
            annotator: self.annotator_view(),
            record_label: if native {
                RECORD_NATIVE_LABEL
            } else {
                RECORD_LABEL
            }
            .to_owned(),
            can_record: self.can_record(),
            recorder: self.recorder_view(),
        }
    }
}

impl BrowserPaneModel {
    fn find_view(&self, find: &Finding) -> BrowserFindView {
        let count_label = match find.found {
            _ if find.query.is_empty() => String::new(),
            None => String::new(),
            Some(BrowserFound { count: 0, .. }) => "No matches".to_owned(),
            Some(BrowserFound {
                count,
                current: Some(current),
            }) => format!("{} of {count}", current + 1),
            Some(BrowserFound { count, .. }) => format!("{count} matches"),
        };
        BrowserFindView {
            query: find.query.clone(),
            count_label,
            can_step: find.found.is_some_and(|found| found.count > 0),
            focus: self.focus_find,
            placeholder: "Find on page".to_owned(),
            next_label: "Next match (\u{21a9})".to_owned(),
            previous_label: "Previous match (\u{21e7}\u{21a9})".to_owned(),
            close_label: "Close (Esc)".to_owned(),
        }
    }
}

impl BrowserPaneModel {
    fn tab_view(&self, tab: &BrowserTab) -> BrowserTabView {
        let native = self.engine(tab) == BrowserEngine::Native;
        let native_live = self.native_live.get(&tab.id).filter(|_| native);
        let tab = match native_live {
            Some((live, title)) => &BrowserTab {
                title: title.clone(),
                live: Some(*live),
                ..tab.clone()
            },
            None => tab,
        };
        BrowserTabView {
            native,
            native_url: native.then(|| self.native_url(tab.id, &tab.url)).flatten(),
            ..tab_view(tab)
        }
    }

    /// The native requests as the webviews take them: an address to load is the tunnel's stand-in
    /// for it. A load the tunnel cannot carry yet (another port) is left out: the tab's webview is
    /// made again at its new address once that tunnel opens.
    fn native_view_requests(&self) -> Vec<BrowserNativeRequest> {
        self.native_requests
            .iter()
            .filter_map(|request| {
                let BrowserNativeAction::Load { url } = &request.action else {
                    return Some(request.clone());
                };
                let tab_id = request.tab_id.parse().ok()?;
                let url = self.native_url(tab_id, url)?;
                Some(BrowserNativeRequest {
                    action: BrowserNativeAction::Load { url },
                    ..request.clone()
                })
            })
            .collect()
    }
}

/// "375 × 667".
fn size_label(width: u32, height: u32) -> String {
    format!("{width} \u{d7} {height}")
}

/// Mouse and wheel input in the pane's points as the page's own: from a sized page's corner, and
/// shrunk by the page's zoom.
fn on_page(input: BrowserInput, place: Option<DevicePlace>, zoom: f64) -> BrowserInput {
    let to_page = |x: f64, y: f64| {
        let (x, y) = place.map_or((x, y), |place| place.to_page(x, y));
        (x / zoom, y / zoom)
    };
    match input {
        BrowserInput::Mouse {
            event,
            x,
            y,
            button,
            click_count,
            modifiers,
        } => {
            let (x, y) = to_page(x, y);
            BrowserInput::Mouse {
                event,
                x,
                y,
                button,
                click_count,
                modifiers,
            }
        }
        BrowserInput::Wheel {
            x,
            y,
            delta_x,
            delta_y,
            modifiers,
        } => {
            let (x, y) = to_page(x, y);
            BrowserInput::Wheel {
                x,
                y,
                delta_x,
                delta_y,
                modifiers,
            }
        }
        other => other,
    }
}

/// The scheme and authority of an absolute address (`http://localhost:5173`).
fn origin_of(url: &str) -> Option<&str> {
    let (scheme, rest) = url.split_once("://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    (!scheme.is_empty() && end > 0).then(|| &url[..scheme.len() + 3 + end])
}

/// `url` with its scheme and authority replaced by `origin`.
fn with_origin(url: &str, origin: &str) -> String {
    match origin_of(url) {
        Some(own) => format!("{origin}{}", &url[own.len()..]),
        None => url.to_owned(),
    }
}

/// The tab of `tabs` that shows `url`: one at that address, else one the page there moved on to,
/// on the same origin and under its path. An empty path is `/`.
pub(crate) fn tab_showing(tabs: &[BrowserTab], url: &str) -> Option<BrowserTabId> {
    let parts = |url: &str| {
        let url = crate::dev_servers::browsable_url(url.trim());
        let origin = origin_of(&url)?;
        let rest = &url[origin.len()..];
        let path = rest.split(['?', '#']).next().unwrap_or_default();
        let whole = if path.is_empty() {
            format!("/{rest}")
        } else {
            rest.to_owned()
        };
        Some((
            origin.to_ascii_lowercase(),
            path.trim_end_matches('/').to_owned(),
            whole,
        ))
    };
    let (origin, path, whole) = parts(url)?;
    let same_origin = || {
        tabs.iter()
            .filter_map(|tab| Some((tab, parts(&tab.url)?)))
            .filter(|(_, tab)| tab.0 == origin)
    };
    let at = same_origin().find(|(_, tab)| tab.2 == whole);
    at.or_else(|| {
        same_origin().find(|(_, tab)| {
            tab.1
                .strip_prefix(path.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    })
    .map(|(tab, _)| tab.id)
}

fn tab_view(tab: &BrowserTab) -> BrowserTabView {
    let title = if !tab.title.trim().is_empty() {
        tab.title.trim().to_owned()
    } else if let Some(host) = host_of(&tab.url).filter(|host| !host.is_empty()) {
        host.to_owned()
    } else {
        "New tab".to_owned()
    };
    BrowserTabView {
        id: tab.id.to_string(),
        title,
        url: tab.url.clone(),
        selected: tab.selected,
        loading: tab.live.is_some_and(|live: BrowserTabLive| live.loading),
        native: false,
        native_url: None,
    }
}

/// The host (with any port) of an http or https address.
pub(crate) fn host_of(url: &str) -> Option<&str> {
    let (_, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    Some(
        authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host),
    )
}

/// The host of `authority` without its port.
pub(crate) fn host_name(authority: &str) -> &str {
    if let Some(end) = authority.strip_prefix('[').and_then(|rest| rest.find(']')) {
        return &authority[..end + 2];
    }
    authority.split(':').next().unwrap_or_default()
}

/// A host on this machine, where dev servers listen over plain http.
pub(crate) fn is_local(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || host.starts_with("127.")
        || host == "0.0.0.0"
        || host == "[::1]"
}

/// Why an address with another scheme (`file:`, `javascript:`) does not open.
pub(crate) const ONLY_WEB: &str = "Only http and https addresses open here";

/// What the address bar opens for `text`: an http or https address as typed, or a bare host with
/// `https://` (`http://` for a local one, such as `localhost:3000`). Anything else, a reason.
pub fn normalize_address(text: &str) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Type an address".to_owned());
    }
    if text.chars().any(char::is_whitespace) {
        return Err("Not an address: type one such as example.com".to_owned());
    }
    let lower = text.to_ascii_lowercase();
    if let Some((scheme, rest)) = lower.split_once("://") {
        if scheme != "http" && scheme != "https" {
            return Err(ONLY_WEB.to_owned());
        }
        if host_name(host_of(text).unwrap_or_default()).is_empty() || rest.is_empty() {
            return Err("The address has no host".to_owned());
        }
        return Ok(text.to_owned());
    }
    // `mailto:…`, `about:blank`, `javascript:…`: a scheme, not a host with a port.
    if let Some((scheme, rest)) = lower.split_once(':')
        && !scheme.contains('.')
        && !scheme.starts_with('[')
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-".contains(c))
        && !rest.starts_with(|c: char| c.is_ascii_digit())
    {
        return Err(ONLY_WEB.to_owned());
    }
    let authority = text.split(['/', '?', '#']).next().unwrap_or_default();
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = host_name(authority);
    if is_local(host) {
        return Ok(format!("http://{text}"));
    }
    if host.is_empty() || !(host.contains('.') || host.starts_with('[')) {
        return Err("Not an address: type one such as example.com".to_owned());
    }
    Ok(format!("https://{text}"))
}

#[cfg(test)]
mod tests;
