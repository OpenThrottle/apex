//! A thread's Browser pane (plan 01a27bad): the pages the user opened beside a chat, streamed
//! from the dedicated profile's browser by `otd`. A tab strip with + and ×, Back, Forward, Reload
//! or Stop, the address bar, the bot-check banner and the page's latest frame, drawn at the pane's
//! size. Everything shown comes from the `BrowserPaneView`; this file draws it and sends intents.
//!
//! **Input.** One page script ([`PAGE_INPUT`]) listens on the frame: it reports the frame's size
//! and the screen's scale, and turns mouse, wheel, keys and text into `BrowserInput`s, in frame
//! points, which go to app-core as they are. Keys go through a hidden text field that takes the
//! focus when the frame is clicked, so an input method composes there and its text is sent once
//! committed, and a paste arrives as text.
//!
//! **Touch** (a phone or a tablet). A tap is a click, two quick taps a double-click; a drag
//! scrolls the page with wheel events, and keeps going for a moment after a flick; a long press
//! is a right-click. The page never scrolls or zooms the app itself. The keyboard button in the
//! bar (shown only for a coarse pointer) brings the on-screen keyboard up or down: it has to be
//! the page script that focuses the field, inside the tap, or iOS keeps the keyboard down. Its
//! text arrives through the same field, so it is sent as `Input.insertText`.
//!
//! **Frame size.** The frame is the pane's size in points at the screen's scale, at most 2: a 3×
//! phone gets 2× frames, which look the same at arm's length and weigh half as much over the
//! paired connection.
//!
//! **Shortcuts.** ⌘L focuses the address bar while the pane is on screen; ⌘T and ⌘W open and
//! close one of its tabs while the keyboard is in the pane, and the window's tabs otherwise
//! (`shortcuts.rs` and the app's menu ask [`browser_pane_has_focus`]). ⌘F while the keyboard is in
//! the pane opens the find bar over the page ([`FindBar`]); elsewhere it keeps its meaning.
//!
//! **Native tabs.** With a launcher's [`NativeBrowserHost`](crate::native_browser) on the daemon's
//! machine, a local page is drawn by the system webview over the page area instead
//! (`native_browser`). The page script reports where that area is in the window every frame it
//! moves (a resize, the split, scrolling) and whether a popover, sheet, menu or the commander is
//! open, in which case the webview hides so it never draws over one. The address bar marks the
//! selected tab's engine.
//!
//! **Element picker.** The bar's picker button (⇧⌘C while the keyboard is in the pane) picks an
//! element of the page for the composer. While it is on, a row under the bar says so, names the
//! hovered element and cancels; the frame shows a crosshair and the keyboard goes to the page, so
//! Esc cancels there. app-core turns the pointer on a streamed frame into the picker's calls; a
//! native page runs the picker itself.
//!
//! **Region annotations.** The bar's annotate button marks regions of the page for the composer.
//! While it is on, a row under the bar says so, counts the regions added and ends it (Done). Over
//! a streamed frame app-core turns a drag into a region, drawn here with its note popover
//! ([`AnnotationNote`]) beside it and the regions added outlined and numbered; a native page draws
//! its own, and the popover sits in the row, as nothing drawn here can cover the webview.
//!
//! **Viewport.** The bar's viewport menu ([`ViewportMenu`]) lays the selected tab's page out to
//! the pane (Fill), a freeform size or a phone or tablet preset, and rotates a sized one.
//! ⌘+, ⌘- and ⌘0 while the keyboard is in the pane zoom its selected page rather than the app's
//! text (the menu and the ⌘+ listener ask [`browser_pane_has_focus`]); a page not at 100% shows
//! its zoom in the bar, which resets it. The app's own light or dark scheme rides on the
//! viewport the pane reports, for pages set to follow the app.
//! A sized
//! page is drawn where app-core places it ([`BrowserDeviceView`]): the frame there, or the native
//! webview there, zoomed out by as much as it is shrunk. A freeform page has handles on its right
//! and bottom edges and corner; dragging one resizes it about its centre, so a side moves by half
//! the change, and the bar shows the size as it goes.

use dioxus::prelude::*;
use ot_app_core::browser_pane::{
    BrowserAnnotationNoteView, BrowserColorScheme, BrowserDeviceView, BrowserFindView,
    BrowserInput, BrowserNativeRequest, BrowserPaneInput, BrowserPaneView, BrowserRecorderView,
    BrowserViewRect, BrowserViewport, BrowserViewportView, elapsed_label,
};
use ot_app_core::driver::Controller;
use ot_app_core::{AppearanceScheme, Intent};

use crate::appearance::AppearancePrefs;
use crate::common::Icon;
use crate::native_browser::{self, NativeEvents, NativePane, NativeRect, NativeTab, SameMachine};

const ICON_BACK: &str = "M15 6l-6 6 6 6";
const ICON_FORWARD: &str = "M9 6l6 6-6 6";
const ICON_RELOAD: &str = "M20 12a8 8 0 1 1-2.3-5.7M20 4v5h-5";
const ICON_STOP: &str = "M7 7l10 10M17 7L7 17";
const ICON_PLUS: &str = "M12 5v14M5 12h14";
const ICON_CLOSE: &str = "M7 7l10 10M17 7L7 17";
pub(crate) const ICON_GLOBE: &str = "M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18zM3 12h18M12 3c2.5 2.6 3.8 5.6 3.8 9s-1.3 6.4-3.8 9c-2.5-2.6-3.8-5.6-3.8-9s1.3-6.4 3.8-9z";
const ICON_UP: &str = "M6 15l6-6 6 6";
const ICON_DOWN: &str = "M6 9l6 6 6-6";
const ICON_KEYBOARD: &str = "M3 7h18v10H3zM7 10h.01M11 10h.01M15 10h.01M7 14h10";
const ICON_SHIELD: &str = "M12 3l8 3v6c0 4.5-3.4 8.3-8 9-4.6-.7-8-4.5-8-9V6zM12 8v5M12 16h.01";
const ICON_LAPTOP: &str = "M5 5h14v10H5zM3 19h18";
const ICON_DEVICE: &str =
    "M8 3h8a1 1 0 0 1 1 1v16a1 1 0 0 1-1 1H8a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1zM11 18h2";
const ICON_ROTATE: &str = "M4 12a8 8 0 0 1 14-5.3M18 3v4h-4M20 12a8 8 0 0 1-14 5.3M6 21v-4h4";
const ICON_CHEVRON: &str = "M7 10l5 5 5-5";
/// A pointer over a dashed box: the element picker.
const ICON_PICK: &str =
    "M9 3H5a2 2 0 0 0-2 2v4M3 15v4a2 2 0 0 0 2 2h4M15 3h4a2 2 0 0 1 2 2v4M12 12l8 3-3.5 1.5L15 20z";
/// A region's corners around a plus: region annotations.
const ICON_ANNOTATE: &str = "M4 8V5a1 1 0 0 1 1-1h3M16 4h3a1 1 0 0 1 1 1v3M20 16v3a1 1 0 0 1-1 1h-3M8 20H5a1 1 0 0 1-1-1v-3M9 12h6M12 9v6";
/// A ring around a dot: record the tab.
const ICON_RECORD: &str = "M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18zM12 9a3 3 0 1 0 0 6a3 3 0 0 0 0-6z";
const ICON_PROFILE: &str = "M12 12a4 4 0 1 0 0-8a4 4 0 0 0 0 8zM4 20c1.5-3.5 4.4-5 8-5s6.5 1.5 8 5";

/// The id of the address bar: ⌘L focuses it.
pub(crate) const ADDRESS_ID: &str = "browser-address";

/// The id of the find bar's field.
const FIND_ID: &str = "browser-find";

/// Reports the frame's size and turns input on it into `BrowserInput`s (see the module docs).
/// `__VIEW__`, `__KEYS__` and `__KEYBOARD__` are the ids of the frame, of its hidden text field
/// and of the bar's keyboard button.
pub(crate) const PAGE_INPUT: &str = r"
let view, keys, keyboard;
while (!(view = document.getElementById('__VIEW__')) || !(keys = document.getElementById('__KEYS__'))
  || !(keyboard = document.getElementById('__KEYBOARD__'))) {
  await new Promise((done) => requestAnimationFrame(done));
}
const send = (message) => dioxus.send(message);
const mods = (e) => (e.altKey ? 1 : 0) | (e.ctrlKey ? 2 : 0) | (e.metaKey ? 4 : 0) | (e.shiftKey ? 8 : 0);
const at = (e) => { const r = view.getBoundingClientRect(); return { x: e.clientX - r.left, y: e.clientY - r.top }; };
const BUTTONS = ['left', 'middle', 'right', 'back', 'forward'];
const button = (e) => BUTTONS[e.button] || 'none';
const held = (e) => (e.buttons & 1) ? 'left' : (e.buttons & 4) ? 'middle' : (e.buttons & 2) ? 'right' : 'none';
// The size the page is laid out to, in points, and the screen's scale.
let last = '';
const size = () => {
  const r = view.getBoundingClientRect();
  const viewport = { width: Math.round(r.width), height: Math.round(r.height), scale: Math.min(window.devicePixelRatio || 1, 2) };
  const text = JSON.stringify(viewport);
  if (viewport.width > 0 && viewport.height > 0 && text !== last) {
    last = text;
    send({ viewport });
  }
};
new ResizeObserver(size).observe(view);
matchMedia(`(resolution: ${window.devicePixelRatio}dppx)`).addEventListener('change', size);
size();
const input = (input) => send({ input });
// Where the page area is in the window, and whether anything is open over the app, every frame
// it changes: a native webview over the area follows it, and hides while it would cover a
// popover, a sheet, a menu or the commander.
const OVERLAYS = '[role=dialog],[role=alertdialog],[role=menu],.popover,.composer-popover,.cmd-overlay,'
  + '.menu-backdrop,.drawer-backdrop,.modal-overlay,.modal-backdrop,.more-sheet,.view-sheet,.welcome';
let lastPlace = '';
const place = () => {
  if (!view.isConnected) return;
  const r = view.getBoundingClientRect();
  const x = Math.max(r.left, 0), y = Math.max(r.top, 0);
  const width = Math.max(Math.min(r.right, innerWidth) - x, 0);
  const height = Math.max(Math.min(r.bottom, innerHeight) - y, 0);
  let covered = document.visibilityState === 'hidden';
  for (const el of document.querySelectorAll(OVERLAYS)) {
    if (el.getClientRects().length > 0) { covered = true; break; }
  }
  const rect = { x, y, width, height, covered };
  const text = JSON.stringify(rect);
  if (text !== lastPlace) { lastPlace = text; send({ rect }); }
  requestAnimationFrame(place);
};
place();
// The find bar sits over the frame: what happens in it is its own.
const bar = (e) => !!(e.target && e.target.closest && e.target.closest('.bp-find, .bp-note, .bp-handle, .bp-drag'));
view.addEventListener('mousedown', (e) => {
  if (e.target === keys || bar(e)) return;
  e.preventDefault();
  keys.focus({ preventScroll: true });
  input({ kind: 'mouse', event: 'press', ...at(e), button: button(e), clickCount: e.detail || 1, modifiers: mods(e) });
});
view.addEventListener('contextmenu', (e) => e.preventDefault());
// A press inside the frame is released wherever the pointer goes.
window.addEventListener('mouseup', (e) => {
  if (document.activeElement !== keys && (!view.contains(e.target) || bar(e))) return;
  input({ kind: 'mouse', event: 'release', ...at(e), button: button(e), clickCount: e.detail || 1, modifiers: mods(e) });
});
// Moves: at most one a frame.
let moved = null;
view.addEventListener('mousemove', (e) => {
  if (bar(e)) return;
  const first = moved === null;
  moved = { kind: 'mouse', event: 'move', ...at(e), button: held(e), clickCount: 0, modifiers: mods(e) };
  if (first) requestAnimationFrame(() => { input(moved); moved = null; });
});
view.addEventListener('wheel', (e) => {
  if (bar(e)) return;
  e.preventDefault();
  const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? view.clientHeight : 1;
  input({ kind: 'wheel', ...at(e), deltaX: e.deltaX * unit, deltaY: e.deltaY * unit, modifiers: mods(e) });
}, { passive: false });
// Touch. One finger only: a second one ends what the first was doing.
const TAP_SLOP = 10, LONG_PRESS = 500, DOUBLE_TAP = 300;
let touch = null, lastTap = null, fling = 0;
const point = (t) => at(t);
const click = (p, button, clickCount) => {
  input({ kind: 'mouse', event: 'press', ...p, button, clickCount, modifiers: 0 });
  input({ kind: 'mouse', event: 'release', ...p, button, clickCount, modifiers: 0 });
};
// A drag's scroll, sent at most once a frame.
let pending = null;
const scroll = (p, dx, dy) => {
  const first = pending === null;
  pending = pending ? { ...p, dx: pending.dx + dx, dy: pending.dy + dy } : { ...p, dx, dy };
  if (first) requestAnimationFrame(() => {
    const s = pending; pending = null;
    if (s.dx || s.dy) input({ kind: 'wheel', x: s.x, y: s.y, deltaX: s.dx, deltaY: s.dy, modifiers: 0 });
  });
};
view.addEventListener('touchstart', (e) => {
  if (e.target === keys || bar(e)) return;
  e.preventDefault();
  cancelAnimationFrame(fling);
  if (touch) clearTimeout(touch.timer);
  if (e.touches.length !== 1) { touch = null; return; }
  const p = point(e.touches[0]);
  touch = { start: p, last: p, time: e.timeStamp, velocity: { x: 0, y: 0 }, dragging: false, pressed: false };
  const mine = touch;
  touch.timer = setTimeout(() => {
    if (touch !== mine || mine.dragging) return;
    mine.pressed = true;
    click(mine.start, 'right', 1);
  }, LONG_PRESS);
}, { passive: false });
view.addEventListener('touchmove', (e) => {
  if (!touch || bar(e)) return;
  e.preventDefault();
  if (e.touches.length !== 1 || touch.pressed) return;
  const p = point(e.touches[0]);
  if (!touch.dragging && Math.hypot(p.x - touch.start.x, p.y - touch.start.y) < TAP_SLOP) return;
  touch.dragging = true;
  clearTimeout(touch.timer);
  const dx = touch.last.x - p.x, dy = touch.last.y - p.y;
  const dt = Math.max(e.timeStamp - touch.time, 1);
  touch.velocity = { x: dx / dt, y: dy / dt };
  touch.last = p; touch.time = e.timeStamp;
  scroll(p, dx, dy);
}, { passive: false });
view.addEventListener('touchend', (e) => {
  if (!touch || bar(e)) return;
  e.preventDefault();
  const done = touch; touch = null;
  clearTimeout(done.timer);
  if (e.touches.length > 0 || done.pressed) return;
  if (done.dragging) {
    // A flick goes on for a moment, slowing down; a finger that stopped before lifting does not.
    let v = e.timeStamp - done.time > 100 ? { x: 0, y: 0 } : done.velocity;
    const step = () => {
      if (Math.hypot(v.x, v.y) < 0.05) return;
      scroll(done.last, v.x * 16, v.y * 16);
      v = { x: v.x * 0.95, y: v.y * 0.95 };
      fling = requestAnimationFrame(step);
    };
    fling = requestAnimationFrame(step);
    return;
  }
  const again = lastTap && e.timeStamp - lastTap.time < DOUBLE_TAP
    && Math.hypot(done.start.x - lastTap.at.x, done.start.y - lastTap.at.y) < TAP_SLOP * 2;
  click(done.start, 'left', again ? 2 : 1);
  lastTap = again ? null : { at: done.start, time: e.timeStamp };
}, { passive: false });
view.addEventListener('touchcancel', () => {
  if (touch) clearTimeout(touch.timer);
  touch = null;
});
// The keyboard button: brings the on-screen keyboard up (the hidden field focused, inside the
// tap) or puts it away. A press on it never takes the focus from the field.
keyboard.addEventListener('mousedown', (e) => e.preventDefault());
keyboard.addEventListener('touchstart', (e) => e.preventDefault(), { passive: false });
const toggleKeyboard = () => {
  if (document.activeElement === keys) keys.blur();
  else keys.focus({ preventScroll: true });
};
keyboard.addEventListener('touchend', (e) => { e.preventDefault(); toggleKeyboard(); }, { passive: false });
keyboard.addEventListener('click', toggleKeyboard);
// Keys. The page's own shortcuts (⌘W, ⌘T, ⌘L, ⌘K…) are claimed before this sees them; ⌘V pastes
// into the field, which sends the text.
const key = (e, event, text) => ({ kind: 'key', event, key: e.key, code: e.code, text, keyCode: e.keyCode || undefined, modifiers: mods(e) });
keys.addEventListener('keydown', (e) => {
  if (e.isComposing || e.keyCode === 229) return;
  if (e.metaKey && !e.ctrlKey && !e.altKey && e.code === 'KeyV') return;
  e.preventDefault();
  const typed = e.key.length === 1 && !e.metaKey && !e.ctrlKey;
  if (typed) input(key(e, 'down', e.key));
  else if (e.key === 'Enter') input(key(e, 'down', '\r'));
  else input(key(e, 'rawDown'));
});
keys.addEventListener('keyup', (e) => {
  if (e.isComposing || e.keyCode === 229) return;
  input(key(e, 'up'));
});
keys.addEventListener('compositionend', (e) => {
  if (e.data) input({ kind: 'text', text: e.data });
  keys.value = '';
});
keys.addEventListener('input', (e) => {
  if (e.isComposing) return;
  if (keys.value) input({ kind: 'text', text: keys.value });
  keys.value = '';
});
await new Promise(() => {});
";

/// The page area as the page script reports it: where it is, and whether something is open over
/// the app.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    rect: NativeRect,
    covered: bool,
}

fn place_of(value: &serde_json::Value) -> Option<Place> {
    let number = |name: &str| value.get(name).and_then(serde_json::Value::as_f64);
    Some(Place {
        rect: NativeRect {
            x: number("x")?,
            y: number("y")?,
            width: number("width")?,
            height: number("height")?,
        },
        covered: value
            .get("covered")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
    })
}

/// What the native host needs of the view, compared to decide when to sync it again.
#[derive(Clone, Debug, PartialEq)]
struct NativeShape {
    tabs: Vec<NativeTab>,
    selected: Option<String>,
    requests: Vec<BrowserNativeRequest>,
    device: Option<BrowserDeviceView>,
    page_zoom: f64,
    page_dark: Option<bool>,
}

fn native_shape(view: &BrowserPaneView) -> NativeShape {
    NativeShape {
        tabs: view
            .tabs
            .iter()
            .filter(|tab| tab.native)
            // Through the preview tunnel a tab has no address to load until its tunnel opens.
            .filter_map(|tab| {
                Some(NativeTab {
                    id: tab.id.clone(),
                    url: tab.native_url.clone()?,
                })
            })
            .collect(),
        selected: view.selected.clone().filter(|_| view.native),
        requests: view.native_requests.clone(),
        device: view.device.clone().filter(|_| view.native),
        page_zoom: view.page_zoom,
        page_dark: view.page_dark,
    }
}

/// The scheme the app draws in, as pages that follow it see it: `None` follows the system.
fn app_color_scheme(prefs: Option<Signal<AppearancePrefs>>) -> Option<BrowserColorScheme> {
    match prefs?().scheme {
        AppearanceScheme::System => None,
        AppearanceScheme::Light => Some(BrowserColorScheme::Light),
        AppearanceScheme::Dark => Some(BrowserColorScheme::Dark),
    }
}

fn pane(chat_id: Option<String>, input: BrowserPaneInput) {
    let controller: Controller = consume_context();
    controller.intent(Intent::BrowserPane { chat_id, input });
}

/// Whether the keyboard is in the Browser pane, so ⌘T and ⌘W act on its tabs rather than the
/// window's.
pub async fn browser_pane_has_focus() -> bool {
    let mut ask = document::eval(
        "const a = document.activeElement; dioxus.send(!!(a && a.closest && a.closest('.browser-pane')));",
    );
    ask.recv::<bool>().await.unwrap_or(false)
}

/// The pane of thread `chat_id`. Keyed by the thread: a new thread's pane is a new component.
#[component]
pub fn BrowserPane(
    view: BrowserPaneView,
    chat_id: String,
    agent: Option<ot_app_core::agent_preview::AgentPreviewView>,
    /// A standalone Browser page (plan 01a27bad), not a thread's pane: it has no composer, so
    /// the tools that attach to one (pick, annotate, record) are left out.
    #[props(default)]
    standalone: bool,
) -> Element {
    let controller: Controller = use_context();
    let ids = use_hook(|| {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        (
            format!("bp-view-{n}"),
            format!("bp-keys-{n}"),
            format!("bp-keyboard-{n}"),
        )
    });
    let (view_id, keys_id, keyboard_id) = ids.clone();
    // The launcher's native webviews, on the daemon's machine only. Said before the pane shows,
    // so its tabs' engines are chosen knowing it.
    // A paired client's webviews load the host's local pages through otd's preview tunnel
    // instead, and never treat this device's own name as the host's.
    let (native_host, same_machine) = use_hook(|| {
        let same_machine = try_consume_context::<SameMachine>().is_some_and(|same| same.0);
        let host = native_browser::host();
        let input = if same_machine || host.is_none() {
            BrowserPaneInput::NativeEngine {
                available: host.is_some(),
                host_name: host.and_then(|host| (host.host_name)()),
            }
        } else {
            BrowserPaneInput::TunnelEngine { available: true }
        };
        controller.intent(Intent::BrowserPane {
            chat_id: Some(chat_id.clone()),
            input,
        });
        (host, same_machine)
    });
    let mut place = use_signal(|| None::<Place>);
    // The page area's size as the page script measured it; with the app's scheme, what the pane
    // shows at.
    let mut measured = use_signal(|| None::<BrowserViewport>);
    {
        let appearance = try_use_context::<Signal<AppearancePrefs>>();
        let chat_id = chat_id.clone();
        let shown = use_hook(|| std::rc::Rc::new(std::cell::Cell::new(false)));
        use_effect(move || {
            let Some(viewport) = measured() else {
                return;
            };
            let viewport = BrowserViewport {
                color_scheme: app_color_scheme(appearance),
                ..viewport
            };
            let input = if shown.replace(true) {
                BrowserPaneInput::Resize { viewport }
            } else {
                BrowserPaneInput::Show { viewport }
            };
            pane(Some(chat_id.clone()), input);
        });
    }
    // The frame's size and the input on it, from the page script, until the pane goes.
    {
        let chat_id = chat_id.clone();
        let (view_id, keys_id, keyboard_id) = ids.clone();
        use_future(move || {
            let chat_id = chat_id.clone();
            let script = PAGE_INPUT
                .replace("__VIEW__", &view_id)
                .replace("__KEYS__", &keys_id)
                .replace("__KEYBOARD__", &keyboard_id);
            async move {
                let mut listener = document::eval(&script);
                while let Ok(message) = listener.recv::<serde_json::Value>().await {
                    if let Some(rect) = message.get("rect") {
                        let next = place_of(rect);
                        if *place.peek() != next {
                            place.set(next);
                        }
                        continue;
                    }
                    let input = if let Some(viewport) = message.get("viewport") {
                        if let Some(viewport) = viewport_of(viewport) {
                            measured.set(Some(viewport));
                        }
                        continue;
                    } else if let Some(input) = message.get("input") {
                        match serde_json::from_value::<BrowserInput>(input.clone()) {
                            Ok(input) => BrowserPaneInput::Page { input },
                            Err(_) => continue,
                        }
                    } else {
                        continue;
                    };
                    pane(Some(chat_id.clone()), input);
                }
            }
        });
    }
    // The native tabs' webviews follow the view and the page area, and hide while anything is
    // open over the app.
    if let Some(host) = native_host {
        let shape = native_shape(&view);
        let key = chat_id.clone();
        let events: NativeEvents = use_hook(|| {
            let controller = controller.clone();
            let chat_id = chat_id.clone();
            std::sync::Arc::new(move |input| {
                controller.intent(Intent::BrowserPane {
                    chat_id: Some(chat_id.clone()),
                    input,
                });
            })
        });
        let host_name = use_hook(|| same_machine.then(|| (host.host_name)()).flatten());
        let owner = use_hook(|| {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        });
        use_effect(use_reactive!(|shape| {
            let rect = place()
                .filter(|place| !place.covered && place.rect.width > 0.0 && place.rect.height > 0.0)
                .map(|place| device_rect(place.rect, shape.device.as_ref()));
            let zoom = shape.device.as_ref().map_or(1.0, |device| device.zoom) * shape.page_zoom;
            (host.sync)(
                &NativePane {
                    key: key.clone(),
                    owner,
                    tabs: shape.tabs,
                    selected: shape.selected,
                    rect,
                    zoom,
                    dark: shape.page_dark,
                    requests: shape.requests,
                    host_name: host_name.clone(),
                },
                &events,
            );
        }));
        let key = chat_id.clone();
        use_drop(move || (host.hide)(&key, owner));
    }
    // Gone from the screen: stop the tabs and the stream.
    {
        let chat_id = chat_id.clone();
        use_drop(move || {
            controller.intent(Intent::BrowserPane {
                chat_id: Some(chat_id),
                input: BrowserPaneInput::Hide,
            });
        });
    }
    // ⌘L, the strip's + and ⌘T focus the address bar.
    let focus = view.focus_address;
    use_effect(use_reactive!(|focus| {
        if focus > 0 {
            document::eval(&format!(
                "const a = document.getElementById('{ADDRESS_ID}'); if (a) {{ a.focus(); a.select(); }}"
            ));
        }
    }));

    // Picking or annotating: the keyboard goes to the page, where Esc cancels.
    let picking = view.picker.is_some();
    let annotating = view.annotator.is_some();
    {
        let keys_id = keys_id.clone();
        let pointing = picking || annotating;
        use_effect(use_reactive!(|pointing| {
            if pointing {
                document::eval(&format!(
                    "const k = document.getElementById('{keys_id}'); if (k) k.focus({{ preventScroll: true }});"
                ));
            }
        }));
    }

    // A tab's right-click menu: the tab, its address, and where the pointer was.
    let mut tab_menu = use_signal(|| None::<(String, String, f64, f64)>);

    let id = chat_id.clone();
    let send = move |input: BrowserPaneInput| pane(Some(id.clone()), input);
    let frame_src = view
        .frame
        .as_ref()
        .map(|frame| format!("data:image/jpeg;base64,{}", frame.data));
    let placeholder = if view.empty_message.is_some() {
        view.empty_message.clone()
    } else if view.selected.is_some() && view.frame.is_none() && !view.native {
        Some("Loading\u{2026}".to_owned())
    } else {
        None
    };
    let reload_or_stop = if view.can_stop {
        ("Stop", ICON_STOP, BrowserPaneInput::Stop)
    } else {
        ("Reload", ICON_RELOAD, BrowserPaneInput::Reload)
    };
    rsx! {
        section { class: "browser-pane", aria_label: "Browser",
            // The agent's tab, when it opens here rather than floating over the chat.
            if let Some(agent) = agent {
                crate::agent_preview::DockedPreview {
                    view: agent,
                    slot: ot_app_core::agent_preview::AgentTabsSlot::Thread,
                    owner_id: chat_id.clone(),
                }
            }
            div { class: "bp-tabs", role: "tablist", aria_label: "Browser tabs",
                for tab in view.tabs.clone() {
                    div {
                        key: "{tab.id}",
                        class: if tab.selected { "bp-tab active" } else { "bp-tab" },
                        role: "tab",
                        tabindex: if tab.selected { "0" } else { "-1" },
                        aria_selected: "{tab.selected}",
                        title: "{tab.url}",
                        onclick: {
                            let send = send.clone();
                            let tab_id = tab.id.clone();
                            move |_| send(BrowserPaneInput::SelectTab { tab_id: tab_id.clone() })
                        },
                        oncontextmenu: {
                            let tab_id = tab.id.clone();
                            let url = tab.url.clone();
                            move |event: MouseEvent| {
                                event.prevent_default();
                                let at = event.client_coordinates();
                                tab_menu.set(Some((tab_id.clone(), url.clone(), at.x, at.y)));
                            }
                        },
                        span { class: if tab.loading { "bp-tab-icon loading" } else { "bp-tab-icon" },
                            Icon { d: ICON_GLOBE }
                        }
                        span { class: "bp-tab-title", "{tab.title}" }
                        button {
                            class: "bp-tab-close",
                            tabindex: "-1",
                            aria_label: "Close {tab.title}",
                            "data-tip": "Close tab",
                            onclick: {
                                let send = send.clone();
                                let tab_id = tab.id.clone();
                                move |event: MouseEvent| {
                                    event.stop_propagation();
                                    send(BrowserPaneInput::CloseTab { tab_id: tab_id.clone() });
                                }
                            },
                            Icon { d: ICON_CLOSE }
                        }
                    }
                }
                if let Some((tab_id, url, x, y)) = tab_menu() {
                    crate::open_in_tab::ContextMenu {
                        key: "{x},{y}",
                        x,
                        y,
                        on_close: move |()| tab_menu.set(None),
                        TabMenuItems {
                            url,
                            on_close_tab: {
                                let send = send.clone();
                                move |()| send(BrowserPaneInput::CloseTab { tab_id: tab_id.clone() })
                            },
                            on_done: move |()| tab_menu.set(None),
                        }
                    }
                }
                button {
                    class: "bp-new",
                    aria_label: "New tab",
                    "data-tip": "New tab ({crate::shortcuts::tab_key_hint(\"T\")})",
                    onclick: {
                        let send = send.clone();
                        move |_| send(BrowserPaneInput::NewTab)
                    },
                    Icon { d: ICON_PLUS }
                }
            }
            div { class: "bp-bar", role: "toolbar", aria_label: "Page",
                button {
                    class: "icon-btn",
                    aria_label: "Back",
                    "data-tip": "Back",
                    disabled: !view.can_go_back,
                    onclick: {
                        let send = send.clone();
                        move |_| send(BrowserPaneInput::Back)
                    },
                    Icon { d: ICON_BACK }
                }
                button {
                    class: "icon-btn",
                    aria_label: "Forward",
                    "data-tip": "Forward",
                    disabled: !view.can_go_forward,
                    onclick: {
                        let send = send.clone();
                        move |_| send(BrowserPaneInput::Forward)
                    },
                    Icon { d: ICON_FORWARD }
                }
                button {
                    class: "icon-btn",
                    aria_label: reload_or_stop.0,
                    "data-tip": reload_or_stop.0,
                    disabled: view.selected.is_none(),
                    onclick: {
                        let send = send.clone();
                        let input = reload_or_stop.2.clone();
                        move |_| send(input.clone())
                    },
                    Icon { d: reload_or_stop.1 }
                }
                if !standalone {
                button {
                    class: "icon-btn bp-pick",
                    aria_label: "{view.picker_label}",
                    aria_pressed: "{picking}",
                    "data-tip": "{view.picker_label}",
                    disabled: !picking && !view.can_pick,
                    onclick: {
                        let send = send.clone();
                        move |_| send(BrowserPaneInput::TogglePicker)
                    },
                    Icon { d: ICON_PICK }
                }
                button {
                    class: "icon-btn bp-pick",
                    aria_label: "{view.annotate_label}",
                    aria_pressed: "{annotating}",
                    "data-tip": "{view.annotate_label}",
                    disabled: !annotating && !view.can_pick,
                    onclick: {
                        let send = send.clone();
                        move |_| send(BrowserPaneInput::ToggleAnnotator)
                    },
                    Icon { d: ICON_ANNOTATE }
                }
                button {
                    class: "icon-btn bp-pick bp-record",
                    aria_label: "{view.record_label}",
                    aria_pressed: "{view.recorder.is_some()}",
                    "data-tip": "{view.record_label}",
                    disabled: view.recorder.is_none() && !view.can_record,
                    onclick: {
                        let send = send.clone();
                        move |_| send(BrowserPaneInput::ToggleRecording)
                    },
                    Icon { d: ICON_RECORD }
                }
                }
                ViewportMenu { viewport: view.viewport.clone(), chat_id: chat_id.clone() }
                if let Some(label) = view.engine_label.clone() {
                    span {
                        class: if view.native { "bp-engine native" } else { "bp-engine" },
                        "data-tip": "{view.engine_detail.clone().unwrap_or_default()}",
                        Icon { d: if view.native { ICON_LAPTOP } else { ICON_PROFILE } }
                        span { class: "bp-engine-label", "{label}" }
                    }
                }
                input {
                    id: ADDRESS_ID,
                    class: if view.address_error.is_some() { "field bp-address invalid" } else { "field bp-address" },
                    r#type: "text",
                    aria_label: "Address",
                    placeholder: "{view.address_placeholder}",
                    "data-tip": "Address ({crate::shortcuts::tab_key_hint(\"L\")})",
                    spellcheck: "false",
                    autocomplete: "off",
                    autocapitalize: "off",
                    value: "{view.address}",
                    oninput: {
                        let send = send.clone();
                        move |event: FormEvent| send(BrowserPaneInput::SetAddress { text: event.value() })
                    },
                    onkeydown: {
                        let send = send.clone();
                        move |event: KeyboardEvent| match event.key() {
                            Key::Enter => {
                                event.prevent_default();
                                send(BrowserPaneInput::CommitAddress);
                            }
                            Key::Escape => send(BrowserPaneInput::CancelAddress),
                            _ => {}
                        }
                    },
                }
                if let Some(zoom) = view.zoom_label.clone() {
                    button {
                        class: "btn bp-zoom",
                        "data-slot": "button",
                        aria_label: "{view.zoom_reset_label}",
                        "data-tip": "{view.zoom_reset_label}",
                        onclick: {
                            let send = send.clone();
                            move |_| send(BrowserPaneInput::ResetZoom)
                        },
                        "{zoom}"
                    }
                }
                // Touch only (CSS hides it for a fine pointer); the page script handles the tap.
                button {
                    id: "{keyboard_id}",
                    class: "icon-btn bp-keyboard",
                    aria_label: "Keyboard",
                    "data-tip": "Show or hide the keyboard",
                    disabled: view.frame.is_none(),
                    Icon { d: ICON_KEYBOARD }
                }
            }
            if let Some(error) = &view.address_error {
                div { class: "caption bp-note", "{error}" }
            }
            if let Some(error) = &view.error {
                div { class: "banner t-danger bp-banner", role: "alert",
                    span { class: "bp-banner-text", "{error}" }
                    button {
                        class: "btn",
                        "data-slot": "button",
                        onclick: {
                            let send = send.clone();
                            move |_| send(BrowserPaneInput::DismissError)
                        },
                        "Dismiss"
                    }
                }
            }
            if let Some(check) = &view.bot_check {
                div { class: "banner t-warning bp-banner", role: "status",
                    Icon { d: ICON_SHIELD }
                    span { class: "bp-banner-text", "{check.message}" }
                    button {
                        class: "btn",
                        "data-slot": "button",
                        onclick: {
                            let send = send.clone();
                            move |_| send(BrowserPaneInput::OpenSignInWindow)
                        },
                        "{check.action_label}"
                    }
                }
            }
            if let Some(picker) = view.picker.clone() {
                div { class: "bp-picker", role: "status",
                    Icon { d: ICON_PICK }
                    span { class: "bp-picker-hint", "{picker.hint}" }
                    if let Some(hover) = picker.hover_label.clone() {
                        span { class: "bp-picker-hover", "{hover}" }
                    }
                    button {
                        class: "btn",
                        "data-slot": "button",
                        onclick: {
                            let send = send.clone();
                            move |_| send(BrowserPaneInput::TogglePicker)
                        },
                        "{picker.cancel_label}"
                    }
                }
            }
            if let Some(recorder) = view.recorder.clone() {
                RecorderRow { recorder, chat_id: chat_id.clone() }
            }
            if let Some(annotator) = view.annotator.clone() {
                div { class: "bp-picker bp-annotator", role: "status",
                    Icon { d: ICON_ANNOTATE }
                    span { class: "bp-picker-hint", "{annotator.hint}" }
                    if let Some(added) = annotator.added_label.clone() {
                        span { class: "bp-picker-hover", "{added}" }
                    }
                    button {
                        class: "btn",
                        "data-slot": "button",
                        onclick: {
                            let send = send.clone();
                            move |_| send(BrowserPaneInput::ToggleAnnotator)
                        },
                        "{annotator.done_label}"
                    }
                }
                // A native page: the note waits here, as nothing can cover the webview.
                if let Some(note) = annotator.note.clone().filter(|note| note.at.is_none()) {
                    AnnotationNote {
                        key: "{note.focus}",
                        note,
                        chat_id: chat_id.clone(),
                        keys_id: keys_id.clone(),
                    }
                }
            }
            div {
                id: "{view_id}",
                class: match (view.device.is_some(), picking || annotating) {
                    (true, true) => "bp-view sized picking",
                    (true, false) => "bp-view sized",
                    (false, true) => "bp-view picking",
                    (false, false) => "bp-view",
                },
                match view.device.clone() {
                    Some(device) => rsx! {
                        Device {
                            device,
                            frame_src,
                            native: view.native,
                            chat_id: chat_id.clone(),
                        }
                    },
                    None => rsx! {
                        if let Some(src) = frame_src {
                            img { class: "bp-frame", src, alt: "", draggable: "false" }
                        }
                    },
                }
                if let Some(text) = placeholder {
                    div { class: "bp-placeholder", "{text}" }
                }
                if let Some(find) = view.find.clone() {
                    FindBar { find, chat_id: chat_id.clone(), keys_id: keys_id.clone() }
                }
                if let Some(annotator) = view.annotator.clone() {
                    div { class: "bp-regions", aria_hidden: "true",
                        for (index, rect) in annotator.outlines.iter().enumerate() {
                            div {
                                key: "{index}",
                                class: "bp-region",
                                style: "{region_style(rect)}",
                                span { class: "bp-region-num", "{index + 1}" }
                            }
                        }
                        if let Some(rect) = annotator.drawing.as_ref() {
                            div { class: "bp-region draft", style: "{region_style(rect)}" }
                        }
                    }
                    if let Some(note) = annotator.note.clone().filter(|note| note.at.is_some()) {
                        AnnotationNote {
                            key: "{note.focus}",
                            note,
                            chat_id: chat_id.clone(),
                            keys_id: keys_id.clone(),
                        }
                    }
                }
                textarea {
                    id: "{keys_id}",
                    class: "bp-keys",
                    aria_label: "Page",
                    tabindex: if view.frame.is_some() { "0" } else { "-1" },
                    autocomplete: "off",
                    spellcheck: "false",
                }
            }
        }
    }
}

/// The row under the toolbar while a tab is recorded: a red dot, the time so far, how it records
/// and Stop; "Saving the recording…" once stopped.
#[component]
fn RecorderRow(recorder: BrowserRecorderView, chat_id: String) -> Element {
    let send = {
        let chat_id = chat_id.clone();
        move |input: BrowserPaneInput| pane(Some(chat_id.clone()), input)
    };
    rsx! {
        div {
            class: if recorder.on { "bp-picker bp-recorder on" } else { "bp-picker bp-recorder" },
            role: "status",
            span { class: "bp-rec-dot", aria_hidden: "true" }
            span { class: "bp-picker-hint", "{recorder.status}" }
            if let Some(started) = recorder.started_at_ms {
                RecordingClock {
                    key: "{started}",
                    started_at_ms: started,
                    max_seconds: recorder.max_seconds,
                    chat_id: chat_id.clone(),
                }
            }
            if let Some(detail) = recorder.detail.clone() {
                span { class: "bp-rec-detail", "{detail}" }
            }
            if let Some(stop) = recorder.stop_label.clone() {
                button {
                    class: "btn",
                    "data-slot": "button",
                    onclick: move |_| send(BrowserPaneInput::ToggleRecording),
                    "{stop}"
                }
            }
        }
    }
}

/// A recording's time so far, counted here from its start; at the length cap it asks to stop.
#[component]
fn RecordingClock(started_at_ms: i64, max_seconds: u32, chat_id: String) -> Element {
    let mut now = use_signal(crate::common::now_ms);
    use_future(move || {
        let chat_id = chat_id.clone();
        async move {
            let cap = i64::from(max_seconds) * 1_000;
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                let at = crate::common::now_ms();
                now.set(at);
                if cap > 0 && at - started_at_ms >= cap {
                    pane(
                        Some(chat_id.clone()),
                        BrowserPaneInput::RecordingLimitReached,
                    );
                    return;
                }
            }
        }
    });
    let label = elapsed_label(now() - started_at_ms);
    rsx! {
        span { class: "bp-rec-time", "{label}" }
    }
}

/// Where a region is drawn over the page area.
fn region_style(rect: &BrowserViewRect) -> String {
    format!(
        "left: {}px; top: {}px; width: {}px; height: {}px;",
        rect.x, rect.y, rect.width, rect.height
    )
}

/// The popover that takes a region's note: beside the region over a streamed page, in the
/// annotator's row for a native one. ↵ adds the region, Esc discards it; either gives the keyboard
/// back to the page. It keeps its own draft so typing never waits on a view; each new region
/// makes a new one (its key is the region's focus count).
#[component]
fn AnnotationNote(note: BrowserAnnotationNoteView, chat_id: String, keys_id: String) -> Element {
    let mut draft = use_signal(|| note.note.clone());
    let field_id = "browser-annotation-note";
    let focus = note.focus;
    use_effect(use_reactive!(|focus| {
        let _ = focus;
        document::eval(&format!(
            "requestAnimationFrame(() => {{ const f = document.getElementById('{field_id}'); \
             if (f) f.focus(); }});"
        ));
    }));
    let send = move |input: BrowserPaneInput| pane(Some(chat_id.clone()), input);
    let done = {
        let send = send.clone();
        move |input: BrowserPaneInput| {
            send(input);
            document::eval(&format!(
                "const k = document.getElementById('{keys_id}'); if (k) k.focus({{ preventScroll: true }});"
            ));
        }
    };
    let (class, style) = match note.at {
        Some(at) => ("bp-note", format!("left: {}px; top: {}px;", at.x, at.y)),
        None => ("bp-note docked", String::new()),
    };
    rsx! {
        div { class, style, role: "group", aria_label: "{note.title}",
            div { class: "bp-note-title", "{note.title}" }
            textarea {
                id: field_id,
                class: "field bp-note-field",
                rows: "2",
                aria_label: "{note.placeholder}",
                placeholder: "{note.placeholder}",
                value: "{draft}",
                oninput: {
                    let send = send.clone();
                    move |event: FormEvent| {
                        draft.set(event.value());
                        send(BrowserPaneInput::SetAnnotationNote { text: event.value() });
                    }
                },
                onkeydown: {
                    let done = done.clone();
                    move |event: KeyboardEvent| {
                        event.stop_propagation();
                        match event.key() {
                            Key::Enter if !event.modifiers().shift() => {
                                event.prevent_default();
                                done(BrowserPaneInput::AddAnnotation);
                            }
                            Key::Escape => {
                                event.prevent_default();
                                done(BrowserPaneInput::DiscardAnnotation);
                            }
                            _ => {}
                        }
                    }
                },
            }
            div { class: "bp-note-actions",
                button {
                    class: "btn",
                    "data-slot": "button",
                    onclick: {
                        let done = done.clone();
                        move |_| done(BrowserPaneInput::DiscardAnnotation)
                    },
                    "{note.discard_label}"
                }
                button {
                    class: "btn primary",
                    "data-slot": "button",
                    onclick: move |_| done(BrowserPaneInput::AddAnnotation),
                    "{note.add_label}"
                }
            }
        }
    }
}

/// The find bar over the page (⌘F): the field, the count, previous and next, and close. The field
/// keeps its own draft so typing never waits on a view; each change searches from the first match.
#[component]
fn FindBar(find: BrowserFindView, chat_id: String, keys_id: String) -> Element {
    let mut draft = use_signal(|| find.query.clone());
    let focus = find.focus;
    // Every ⌘F puts the keyboard in the field, its text selected.
    use_effect(use_reactive!(|focus| {
        let _ = focus;
        document::eval(&format!(
            "requestAnimationFrame(() => {{ const f = document.getElementById('{FIND_ID}'); \
             if (f) {{ f.focus(); f.select(); }} }});"
        ));
    }));
    let send = move |input: BrowserPaneInput| pane(Some(chat_id.clone()), input);
    // Closed: the keyboard goes back to the page.
    let close = {
        let send = send.clone();
        move || {
            send(BrowserPaneInput::CloseFind);
            document::eval(&format!(
                "const k = document.getElementById('{keys_id}'); if (k) k.focus({{ preventScroll: true }});"
            ));
        }
    };
    let status_class = if find.count_label == "No matches" {
        "bp-find-count none"
    } else {
        "bp-find-count"
    };
    rsx! {
        div { class: "bp-find", role: "search",
            input {
                id: FIND_ID,
                class: "bp-find-input",
                r#type: "text",
                aria_label: "{find.placeholder}",
                placeholder: "{find.placeholder}",
                spellcheck: "false",
                autocomplete: "off",
                value: "{draft}",
                oninput: {
                    let send = send.clone();
                    move |event: FormEvent| {
                        draft.set(event.value());
                        send(BrowserPaneInput::SetFindQuery { text: event.value() });
                    }
                },
                onkeydown: {
                    let send = send.clone();
                    let close = close.clone();
                    move |event: KeyboardEvent| {
                        event.stop_propagation();
                        match event.key() {
                            Key::Enter => {
                                event.prevent_default();
                                send(if event.modifiers().shift() {
                                    BrowserPaneInput::FindPrevious
                                } else {
                                    BrowserPaneInput::FindNext
                                });
                            }
                            Key::Escape => {
                                event.prevent_default();
                                close();
                            }
                            _ => {}
                        }
                    }
                },
            }
            span { class: "{status_class}", aria_live: "polite", "{find.count_label}" }
            button {
                class: "icon-btn",
                aria_label: "{find.previous_label}",
                "data-tip": "{find.previous_label}",
                disabled: !find.can_step,
                onclick: {
                    let send = send.clone();
                    move |_| send(BrowserPaneInput::FindPrevious)
                },
                Icon { d: ICON_UP }
            }
            button {
                class: "icon-btn",
                aria_label: "{find.next_label}",
                "data-tip": "{find.next_label}",
                disabled: !find.can_step,
                onclick: {
                    let send = send.clone();
                    move |_| send(BrowserPaneInput::FindNext)
                },
                Icon { d: ICON_DOWN }
            }
            button {
                class: "icon-btn",
                aria_label: "{find.close_label}",
                "data-tip": "{find.close_label}",
                onclick: move |_| close(),
                Icon { d: ICON_CLOSE }
            }
        }
    }
}

/// The page area `area` narrowed to where a sized page is drawn in it.
fn device_rect(area: NativeRect, device: Option<&BrowserDeviceView>) -> NativeRect {
    match device {
        Some(device) => NativeRect {
            x: area.x + device.x,
            y: area.y + device.y,
            width: device.width,
            height: device.height,
        },
        None => area,
    }
}

/// A browser tab's right-click menu: **Open in <the other browser>** (the one before OpenThrottle
/// while the app is the default browser, else the default; plan 01a27bad), Copy Address and
/// Close Tab. A tab with no address yet offers Close Tab only.
#[component]
fn TabMenuItems(url: String, on_close_tab: EventHandler<()>, on_done: EventHandler<()>) -> Element {
    let has_url = !url.trim().is_empty();
    let open_in = has_url
        .then(crate::default_browser::open_in_other_label)
        .flatten();
    let open_url = url.clone();
    rsx! {
        if let Some(label) = open_in {
            button {
                role: "menuitem",
                onclick: move |_| {
                    on_done.call(());
                    crate::default_browser::open_in_other_browser(&open_url);
                },
                span { class: "menu-label", "{label}" }
            }
        }
        if has_url {
            button {
                role: "menuitem",
                onclick: move |_| {
                    on_done.call(());
                    crate::common::copy_text(&url);
                },
                span { class: "menu-label", "Copy Address" }
            }
        }
        button {
            role: "menuitem",
            class: if has_url { "menu-sep-above" } else { "" },
            onclick: move |_| {
                on_done.call(());
                on_close_tab.call(());
            },
            span { class: "menu-label", "Close Tab" }
        }
    }
}

/// The bar's viewport menu: the selected tab's viewport and its size, the choices, and Rotate.
#[component]
fn ViewportMenu(viewport: BrowserViewportView, chat_id: String) -> Element {
    let mut open = use_signal(|| false);
    let send = move |input: BrowserPaneInput| pane(Some(chat_id.clone()), input);
    let tip = match &viewport.size_label {
        Some(size) => format!("Viewport: {} ({size})", viewport.label),
        None => format!("Viewport: {}", viewport.label),
    };
    rsx! {
        div { class: "bp-viewport",
            button {
                class: "bp-viewport-btn",
                aria_label: "{tip}",
                aria_haspopup: "menu",
                aria_expanded: "{open()}",
                "data-tip": "{tip}",
                disabled: !viewport.enabled,
                onclick: move |_| open.toggle(),
                Icon { d: ICON_DEVICE }
                span { class: "bp-viewport-label", "{viewport.label}" }
                if let Some(size) = &viewport.size_label {
                    span { class: "bp-viewport-size", "{size}" }
                }
                Icon { d: ICON_CHEVRON }
            }
            if viewport.can_rotate {
                button {
                    class: "icon-btn",
                    aria_label: "{viewport.rotate_label}",
                    "data-tip": "{viewport.rotate_label}",
                    onclick: {
                        let send = send.clone();
                        move |_| send(BrowserPaneInput::RotateViewport)
                    },
                    Icon { d: ICON_ROTATE }
                }
            }
            if open() {
                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                div {
                    class: "menu bp-viewport-menu",
                    role: "menu",
                    aria_label: "Viewport",
                    onkeydown: move |event: KeyboardEvent| {
                        if event.key() == Key::Escape {
                            open.set(false);
                        }
                    },
                    for option in viewport.options.clone() {
                        button {
                            key: "{option.label}",
                            class: if option.group_start { "menu-sep-above" } else { "" },
                            role: "menuitemradio",
                            aria_checked: "{option.selected}",
                            onclick: {
                                let send = send.clone();
                                let choice = option.choice.clone();
                                move |_| {
                                    open.set(false);
                                    send(BrowserPaneInput::SetViewport { choice: choice.clone() });
                                }
                            },
                            span { class: "menu-check", if option.selected { "\u{2713}" } }
                            span { class: "menu-label", "{option.label}" }
                            if let Some(detail) = &option.detail {
                                span { class: "bp-viewport-detail", "{detail}" }
                            }
                        }
                    }
                    button {
                        class: "menu-sep-above",
                        role: "menuitem",
                        disabled: !viewport.can_rotate,
                        onclick: {
                            let send = send.clone();
                            move |_| {
                                open.set(false);
                                send(BrowserPaneInput::RotateViewport);
                            }
                        },
                        span { class: "menu-check",
                            Icon { d: ICON_ROTATE }
                        }
                        span { class: "menu-label", "{viewport.rotate_label}" }
                    }
                }
            }
        }
    }
}

/// Which freeform handle is dragged: the right edge, the bottom edge or the corner.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Edge {
    Right,
    Bottom,
    Corner,
}

/// A freeform drag: where it started, in client points, and the page's size then.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Drag {
    edge: Edge,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    zoom: f64,
}

/// A sized page in the page area: the frame where app-core places it (a native webview is put
/// there by the host instead), with a freeform page's handles around it.
#[component]
fn Device(
    device: BrowserDeviceView,
    frame_src: Option<String>,
    native: bool,
    chat_id: String,
) -> Element {
    let mut drag = use_signal(|| None::<Drag>);
    let style = format!(
        "left: {}px; top: {}px; width: {}px; height: {}px;",
        device.x, device.y, device.width, device.height
    );
    let (width, height, zoom) = (device.width, device.height, device.zoom);
    let mut start = move |edge: Edge, event: MouseEvent| {
        event.prevent_default();
        event.stop_propagation();
        let at = event.client_coordinates();
        drag.set(Some(Drag {
            edge,
            x: at.x,
            y: at.y,
            width: width / zoom,
            height: height / zoom,
            zoom,
        }));
    };
    let send = move |input: BrowserPaneInput| pane(Some(chat_id.clone()), input);
    rsx! {
        div {
            class: if native { "bp-device native" } else { "bp-device" },
            style: "{style}",
            if let Some(src) = frame_src.filter(|_| !native) {
                img { class: "bp-frame", src, alt: "", draggable: "false" }
            }
        }
        if device.resizable {
            div {
                class: "bp-handle right",
                style: "left: {device.x + device.width}px; top: {device.y}px; height: {device.height}px;",
                aria_hidden: "true",
                onmousedown: move |event| start(Edge::Right, event),
            }
            div {
                class: "bp-handle bottom",
                style: "left: {device.x}px; top: {device.y + device.height}px; width: {device.width}px;",
                aria_hidden: "true",
                onmousedown: move |event| start(Edge::Bottom, event),
            }
            div {
                class: "bp-handle corner",
                style: "left: {device.x + device.width}px; top: {device.y + device.height}px;",
                aria_hidden: "true",
                onmousedown: move |event| start(Edge::Corner, event),
            }
        }
        if let Some(active) = drag() {
            div {
                class: match active.edge {
                    Edge::Right => "bp-drag right",
                    Edge::Bottom => "bp-drag bottom",
                    Edge::Corner => "bp-drag corner",
                },
                onmousemove: {
                    let send = send.clone();
                    move |event: MouseEvent| {
                        let at = event.client_coordinates();
                        // Centred: each side moves by half the change.
                        let grow = |delta: f64| 2.0 * delta / active.zoom;
                        let width = match active.edge {
                            Edge::Bottom => active.width,
                            _ => active.width + grow(at.x - active.x),
                        };
                        let height = match active.edge {
                            Edge::Right => active.height,
                            _ => active.height + grow(at.y - active.y),
                        };
                        send(BrowserPaneInput::ResizeViewport { width, height });
                    }
                },
                onmouseup: move |_| drag.set(None),
                onmouseleave: move |_| drag.set(None),
            }
        }
    }
}

/// A `{ width, height, scale }` the page script measured.
fn viewport_of(value: &serde_json::Value) -> Option<BrowserViewport> {
    let number = |name: &str| value.get(name).and_then(serde_json::Value::as_f64);
    Some(BrowserViewport {
        width: number("width")?,
        height: number("height")?,
        scale: number("scale").unwrap_or(1.0),
        mobile: false,
        color_scheme: None,
    })
}
