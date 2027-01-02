//! The terminal panel (plan 69db36ec): a resizable strip under the current page with one tab per
//! terminal, drawn with xterm.js. Shell terminals (plan 74423800): the + button and the empty
//! state open one; ⌘C, ⌘V, ⌘A (`select_all_shortcut`) and the line-editing chords (`terminal_chords`) work in the widget.
//!
//! xterm.js, its fit addon and its WebGL renderer are vendored (`assets/vendor/xterm/`, MIT),
//! compiled into the binary and put in the page's head as text (`head`), evaluated once when the
//! page is idle after it loads, never fetched. The widget
//! draws with WebGL2 and falls back to xterm's DOM renderer when WebGL2 is missing or its context
//! is lost. The view carries only where a
//! terminal's buffer stands (`epoch`, `end_offset`); [`TerminalPane`] pulls the bytes it has not
//! drawn with `Controller::terminal_bytes` and feeds them to the widget over the JS bridge, when
//! the driver says the buffer grew ([`TerminalReady`], with no view rendered) and when a view
//! changes, both through one `(epoch, end)` cursor; and
//! the widget sends back keystrokes (`TerminalInput`) and its grid size (`ResizeTerminal`).
//!
//! A terminal's widget is made the first time its tab is shown and then kept ([`LivePanes`], plan
//! 01a25c16): a tab switch only changes which one is displayed, and the one shown draws what it
//! missed. A hidden widget costs memory and a WebGL context, so only the [`LIVE_PANES`] shown most
//! recently are kept; an older one is made again, from the newest lines of its buffer.
//! Hiding the panel only hides it (CSS); the widget and the terminals keep running.
//!
//! The find bar ([`SearchBar`], plan 01a2445b) draws app-core's `TerminalSearchView` under the
//! tabs: ⌘F (Ctrl+Shift+F elsewhere, caught in `shortcuts.rs`) opens it, Enter and Shift+Enter
//! step, Esc closes. The current match arrives as rows above the last row; the widget turns that
//! into its own row (`buffer.active.length - 1 - up`), selects the match with `term.select` and
//! scrolls it to the middle when it is out of view. A match older than the widget's own scrollback
//! is counted but neither selected nor scrolled to.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use dioxus::prelude::*;
use ot_app_core::dev_servers::terminal_link_intent;
use ot_app_core::driver::Controller;
use ot_app_core::terminal::{
    ChordAction, TerminalMenuAction, apply_sticky_control, paste_disabled_reason, terminal_chords,
};
use ot_app_core::{
    AppearancePrefs, AppearanceScheme, Intent, StepDirection, TerminalAppearanceView,
    TerminalCloseConfirmView, TerminalPanelView, TerminalSearchHit, TerminalSearchView,
    TerminalTabView, TerminalView, ThemeCatalogue,
};
use tokio::sync::broadcast;

use crate::appearance::drawn_in;
use crate::common::{Banner, Dot, ICON_REFRESH, Icon, Modal, copy, send};
use crate::panels::use_panel;
use crate::terminal_touch::{Held, KeyRow, LAYOUT, TOUCH, TextSheet, TextSnapshot, TouchMenu};

const XTERM_JS: &str = include_str!("../assets/vendor/xterm/xterm.js");
const FIT_JS: &str = include_str!("../assets/vendor/xterm/addon-fit.js");
const WEBGL_JS: &str = include_str!("../assets/vendor/xterm/addon-webgl.js");

/// The driver's "this terminal's buffer grew" notifications (`ViewSink::terminal_bytes_ready`), as
/// a context for the pane to listen on (plan a80e5bd0).
#[derive(Clone)]
pub(crate) struct TerminalReady(pub(crate) tokio::sync::broadcast::Sender<String>);

/// How many terminals keep their widget: the focused one and those shown most recently before it.
/// `WebKit` keeps 16 WebGL contexts in a page and takes the oldest away past that.
const LIVE_PANES: usize = 6;

/// The bytes sent to the page per message, so a full 8 MiB buffer is not one IPC message.
const CHUNK: usize = 256 * 1024;

pub(crate) const ICON_TERMINAL: &str = "M4 5h16v14H4zM7 9l3 3-3 3M12 15h4";
const ICON_CLOSE: &str = "M6 6l12 12M18 6L6 18";
const ICON_HIDE: &str = "M6 9l6 6 6-6";
const ICON_PLUS: &str = "M12 5v14M5 12h14";
const ICON_FIND: &str = "M11 4a7 7 0 1 0 0 14a7 7 0 1 0 0-14zM20 20l-4-4";
const ICON_UP: &str = "M6 15l6-6 6 6";

/// Plan a80e5bd0: with `OT_TERMINAL_TIMING=1`, the terminal writes `OTT dioxus <hop> <t_us> <bytes>`
/// lines to stderr (`t_us` is microseconds since the Unix epoch, the same clock in Rust and in the
/// page) at each hop of an open and of an echo. Off, it costs one cached bool.
pub(crate) fn timing() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("OT_TERMINAL_TIMING").is_some_and(|v| v != "0"))
}

pub(crate) fn timing_log(hop: &str, bytes: usize) {
    if timing() {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_micros());
        eprintln!("OTT dioxus {hop} {t} {bytes}");
    }
}

/// What the app puts in the page's head (`Config::with_custom_head`): the vendored scripts as inert
/// text blocks, and `window.otXtermLoad()`, which evaluates them as page scripts (so they define
/// `Terminal`, `FitAddon` and `WebglAddon`) once and answers a promise for it. The page runs it
/// when it is idle after loading, so the first terminal waits for nothing: the scripts are neither
/// sent over the Rust bridge nor parsed on the open's path, and a terminal opened before the idle
/// moment just runs it then.
#[must_use]
pub fn head() -> String {
    format!(
        r#"<script type="text/plain" id="ot-xterm-src">{XTERM_JS}</script>
<script type="text/plain" id="ot-xterm-src-fit">{FIT_JS}</script>
<script type="text/plain" id="ot-xterm-src-webgl">{WEBGL_JS}</script>
<script>{LOADER}</script>"#
    )
}

/// Defines `window.otXtermLoad` and schedules it for when the page is idle.
const LOADER: &str = r"
(() => {
  let loaded;
  window.otXtermLoad = () => (loaded ??= new Promise((resolve) => {
    for (const id of ['ot-xterm-src', 'ot-xterm-src-fit', 'ot-xterm-src-webgl']) {
      const source = document.getElementById(id);
      if (!source) continue;
      const script = document.createElement('script');
      script.textContent = source.textContent;
      document.head.appendChild(script);
      script.remove();
      source.remove();
    }
    resolve();
  }));
  const idle = () => (window.requestIdleCallback || ((run) => setTimeout(run, 300)))(
    () => window.otXtermLoad(), { timeout: 3000 });
  if (document.readyState === 'complete') idle();
  else window.addEventListener('load', idle, { once: true });
})();
";

/// The drag handle: dragging the panel's top edge, with a mouse or a finger, sets `--term-height` on
/// the root (kept in `localStorage`), which the panel's CSS reads. Installed once per page.
const RESIZER: &str = r"
if (!window.otTerminalResizer) {
  window.otTerminalResizer = true;
  const key = 'ot-terminal-height';
  const root = document.documentElement;
  const saved = Number(localStorage.getItem(key));
  if (saved > 0) root.style.setProperty('--term-height', saved + 'px');
  const handleOf = (event) => event.target.closest && event.target.closest('.term-resize');
  // No text selection starts from the handle.
  document.addEventListener('mousedown', (event) => { if (handleOf(event)) event.preventDefault(); });
  document.addEventListener('pointerdown', (event) => {
    const handle = handleOf(event);
    const panel = document.getElementById('term-panel');
    if (!handle || !panel || !event.isPrimary) return;
    const startY = event.clientY;
    const startHeight = panel.getBoundingClientRect().height;
    const move = (e) => {
      if (e.pointerId !== event.pointerId) return;
      const height = Math.min(window.innerHeight * 0.8, Math.max(120, startHeight + startY - e.clientY));
      root.style.setProperty('--term-height', height + 'px');
    };
    const up = (e) => {
      if (e.pointerId !== event.pointerId) return;
      document.removeEventListener('pointermove', move);
      document.removeEventListener('pointerup', up);
      document.removeEventListener('pointercancel', up);
      localStorage.setItem(key, String(Math.round(panel.getBoundingClientRect().height)));
    };
    document.addEventListener('pointermove', move);
    document.addEventListener('pointerup', up);
    document.addEventListener('pointercancel', up);
  });
}
";

/// One terminal widget. `__ID__` is its element's id and `__LOOK__` its first look ([`look`]).
/// Rust sends `{k: 'write', reset, d}` (base64 bytes), `{k: 'input', on}`, `{k: 'focus'}`,
/// `{k: 'show'}` and `{k: 'hide'}` (its tab took or lost the focus; the CSS does the hiding),
/// `{k: 'find', hit}` (the find bar's current match as [`find_message`] words it, or `null` to
/// drop the highlight) and
/// `{k: 'look', ...}` when the terminal's font, size or theme changes; the widget sends
/// `{k: 'data', d}`, `{k: 'size', rows, cols}`, `{k: 'claim', rows, cols}` (it is being used here) and
/// `{k: 'clear'}` (⌘K). `{k: 'key', d, application}` is a key of the key row, in both cursor-key modes.
/// A long-press sends `{k: 'menu', x, y, selected}`; `{k: 'copy'}` and `{k: 'text'}` ask for the selection and
/// for the whole text ([`TextSnapshot`]), each answered with the same `k`.
/// `__TOUCH__` is [`TOUCH`]. The look carries app-core's resolved
/// `TerminalAppearanceView` for both schemes, which the widget only picks from, and app-core's line-editing
/// chords (`chords`: `key`, `meta`, `alt` and either base64 `bytes` or a `scroll` of `top` or `bottom`).
const PANE: &str = r"
const hostId = '__ID__';
let look = __LOOK__;
// `OT_TERMINAL_TIMING`: each hop is sent to Rust to print, stamped here in epoch microseconds.
const timing = __TIMING__;
const tlog = (hop, bytes) => {
  if (timing) dioxus.send({ k: 'timing', hop, bytes: bytes || 0,
    t: Math.round((performance.timeOrigin + performance.now()) * 1000) });
};
tlog('pane.script');
// The scripts (loaded already when the page was idle, else now), then the host element, which the
// page has not drawn yet when this runs: wait for the page to add it.
await window.otXtermLoad();
if (!document.getElementById(hostId)) {
  await new Promise((resolve) => {
    const watch = new MutationObserver(() => {
      if (document.getElementById(hostId)) { watch.disconnect(); resolve(); }
    });
    watch.observe(document.body, { childList: true, subtree: true });
  });
}
tlog('pane.xterm_ready');
const host = document.getElementById(hostId);
const scheme = window.matchMedia('(prefers-color-scheme: dark)');
const ansiNames = ['black', 'red', 'green', 'yellow', 'blue', 'magenta', 'cyan', 'white',
  'brightBlack', 'brightRed', 'brightGreen', 'brightYellow', 'brightBlue', 'brightMagenta',
  'brightCyan', 'brightWhite'];
// The look for the scheme in force: forced by the app, else the system's.
const shown = () => (look.scheme === 'dark' || (look.scheme === 'system' && scheme.matches))
  ? look.dark : look.light;
const theme = (v) => {
  const t = { background: v.background, foreground: v.foreground, cursor: v.cursor,
    cursorAccent: v.background, selectionBackground: v.selection };
  ansiNames.forEach((name, i) => { t[name] = v.ansi[i]; });
  return t;
};
// A click on a link asks the app to open it: a local one in the thread's Browser pane, another web
// address in the system browser (app-core's `terminal_link_intent` decides). OSC 8 links come
// through `linkHandler`; the dev-server URLs the daemon found are marked by the provider below.
const openLink = (event, url) => { event?.preventDefault?.(); dioxus.send({ k: 'link', url }); };
const term = new window.Terminal({
  theme: theme(shown()), fontSize: shown().fontSize, fontFamily: shown().fontStack,
  cursorBlink: false, cursorInactiveStyle: 'none', scrollback: 5000, disableStdin: true, allowProposedApi: false,
  linkHandler: { activate: openLink, allowNonHttpProtocols: false },
});
// The terminal's local URLs as the daemon found them on its parsed screen (plan 01a27bad).
let urls = [];
// A buffer row's text and the cell column of each of its characters (a wide one covers two cells).
const rowText = (line) => {
  let text = '';
  const cols = [];
  for (let x = 0; x < line.length; x++) {
    const cell = line.getCell(x);
    if (!cell || cell.getWidth() === 0) continue;
    const chars = cell.getChars() || ' ';
    text += chars;
    for (let i = 0; i < chars.length; i++) cols.push(x);
  }
  return { text, cols };
};
term.registerLinkProvider({
  provideLinks(y, callback) {
    const line = urls.length ? term.buffer.active.getLine(y - 1) : undefined;
    if (!line) { callback(undefined); return; }
    const { text, cols } = rowText(line);
    const links = [];
    for (const url of urls) {
      for (let at = text.indexOf(url); at >= 0; at = text.indexOf(url, at + url.length)) {
        links.push({
          text: url,
          range: { start: { x: cols[at] + 1, y }, end: { x: cols[at + url.length - 1] + 1, y } },
          decorations: { underline: true, pointerCursor: true },
          activate: openLink,
        });
      }
    }
    callback(links.length ? links : undefined);
  },
});
// Whether there is a selection for Add to chat: said when it changes.
let selected = false;
term.onSelectionChange(() => {
  if (term.hasSelection() === selected) return;
  selected = !selected;
  dioxus.send({ k: 'selected', on: selected });
});
const fit = new window.FitAddon.FitAddon();
term.loadAddon(fit);
term.open(host);
tlog('pane.term_open');
// WebGL2 when the page has it; xterm's DOM renderer when it does not, or once the GPU context is
// lost (disposing the addon hands drawing back to the DOM renderer).
let webgl = null;
// Asked once per page, and the asking's own context given back: a page has only so many.
if (window.otWebgl2 === undefined) {
  const probe = document.createElement('canvas').getContext('webgl2');
  window.otWebgl2 = !!probe;
  probe?.getExtension('WEBGL_lose_context')?.loseContext();
}
if (window.WebglAddon && window.otWebgl2) {
  try {
    webgl = new window.WebglAddon.WebglAddon();
    webgl.onContextLoss(() => { webgl.dispose(); webgl = null; });
    term.loadAddon(webgl);
  } catch (error) {
    webgl = null;
  }
}
host.dataset.renderer = webgl ? 'webgl' : 'dom';
tlog('pane.' + host.dataset.renderer + '_ready');
// Paint: the first render ever, and the first render after each write.
let unpainted = false;
let firstRender = true;
if (timing) {
  term.onRender(() => {
    if (firstRender) { firstRender = false; tlog('first_render'); }
    if (unpainted) { unpainted = false; tlog('painted'); }
  });
}
const bytesOf = (text) => {
  const bytes = new TextEncoder().encode(text);
  let binary = '';
  for (let i = 0; i < bytes.length; i += 0x8000) binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(binary);
};
let input = false;
// Whether the app has said yet if the terminal takes input, and whether the cursor is hidden by us.
let inputKnown = false;
let cursorHidden = false;
// A terminal that takes no input (ended, or stopping) shows no cursor, blinking or not (plan
// a80e5bd0): `ESC [ ? 25 l` is written locally, and never reaches the process.
const showCursor = (on) => {
  term.options.cursorBlink = on;
  term.options.cursorInactiveStyle = on ? 'outline' : 'none';
  if (on && cursorHidden) term.write('\x1b[?25h');
  if (!on) term.write('\x1b[?25l');
  cursorHidden = !on;
};
const mac = /Mac|iPhone|iPad/.test(navigator.platform);
// The line-editing chords (app-core's `terminal_chords`, in the look) come first: ⌘← ⌘→ ⌘⌫ ⌥⌫ send
// readline bytes, ⌥← ⌥→ move by word, ⌘↑ ⌘↓ scroll. Every other ⌘ chord belongs to the app (the menu,
// the palette, action shortcuts): ⌘C and ⌘V reach xterm's own copy and paste handlers through the
// Edit menu, with bracketed paste when the shell asked for it, and ⌘K comes back as `clearScreen`. Option stays Option otherwise. Ctrl
// chords go to the shell untouched.
const chordOf = (event) => {
  if (event.ctrlKey || event.shiftKey || (event.metaKey && !mac)) return undefined;
  return look.chords.find((c) => c.key === event.key && c.meta === event.metaKey
    && c.alt === event.altKey);
};
// Select all: ⌘A on macOS and iPadOS, Ctrl+Shift+A elsewhere (Ctrl+A is the shell's). The page sees
// the key before the Edit menu, so claiming it here keeps the menu's Select All off the page.
const isSelectAll = (event) => event.key.toLowerCase() === 'a' && !event.altKey && (mac
  ? event.metaKey && !event.ctrlKey && !event.shiftKey
  : event.ctrlKey && event.shiftKey && !event.metaKey);
term.attachCustomKeyEventHandler((event) => {
  if (isSelectAll(event)) {
    event.preventDefault();
    if (event.type === 'keydown') term.selectAll();
    return false;
  }
  const chord = chordOf(event);
  if (chord) {
    event.preventDefault();
    if (event.type !== 'keydown') return false;
    if (chord.scroll === 'top') term.scrollToTop();
    else if (chord.scroll === 'bottom') term.scrollToBottom();
    else if (input) dioxus.send({ k: 'data', d: chord.bytes });
    return false;
  }
  if (mac && event.metaKey) return false;
  return true;
});
term.onData((text) => {
  if (!input) return;
  tlog('keydown', text.length);
  dioxus.send({ k: 'data', d: bytesOf(text) });
});
term.onBinary((text) => {
  if (!input) return;
  let binary = '';
  for (let i = 0; i < text.length; i++) binary += String.fromCharCode(text.charCodeAt(i) & 0xff);
  dioxus.send({ k: 'data', d: btoa(binary) });
});
let size = '';
const sized = () => host.isConnected && host.clientWidth >= 8 && host.clientHeight >= 8;
// While a panel slides (panels.rs) the room changes every frame, and each fit resizes the process's
// terminal: it is fitted, and claimed, once the panels are still.
const sliding = () => document.documentElement.hasAttribute('data-panels-moving');
const measure = () => {
  if (!sized() || sliding()) return;
  fit.fit();
  const now = term.rows + 'x' + term.cols;
  if (now !== size) {
    size = now;
    dioxus.send({ k: 'size', rows: term.rows, cols: term.cols });
  }
};
// Whether this terminal's tab is the focused one. The others stay laid out but invisible, and are
// fitted only when they are shown again: not once each per frame of a panel drag.
let active = true;
// A hidden element cannot take the keyboard, so a focus asked of one waits until it is drawn.
let wantFocus = false;
const tryFocus = () => {
  // No size: the panel is hidden, and the resize observer tries again when it is shown.
  if (!wantFocus || !sized()) return;
  if (getComputedStyle(host).visibility === 'hidden') {
    requestAnimationFrame(tryFocus);
    return;
  }
  wantFocus = false;
  term.focus();
};
const focus = () => { wantFocus = true; tryFocus(); };
let queued = false;
const observer = new ResizeObserver(() => {
  tryFocus();
  if (!active || queued) return;
  queued = true;
  requestAnimationFrame(() => { queued = false; if (active) measure(); });
});
observer.observe(host);
let claimLater = false;
const panelsSettled = () => {
  if (!active) return;
  measure();
  if (claimLater) { claimLater = false; claim(); }
};
window.addEventListener('ot-panels-settled', panelsSettled);
// Follow the look, and the system's light or dark scheme when the app follows it.
const retheme = () => {
  const v = shown();
  term.options.theme = theme(v);
  term.options.fontSize = v.fontSize;
  term.options.fontFamily = v.fontStack;
  if (active) measure();
};
scheme.addEventListener('change', retheme);
// ⌘K while this terminal has the keyboard (the commander's key handler and the menu call it): ask
// the app to clear this terminal. Nothing is cleared here: the daemon drops its scrollback and
// everything above the cursor's line, and the cleared screen comes back as a new buffer epoch that
// every widget on the terminal redraws from (an exited terminal, or vim on the alternate screen,
// stays as it is).
const clearScreen = () => { term.clearSelection(); dioxus.send({ k: 'clear' }); };
const watch = setInterval(() => {
  if (host.isConnected) return;
  clearInterval(watch);
  if (window.__otTerminalClear === clearScreen) delete window.__otTerminalClear;
  if (window.__otTerminalPaste === paste) delete window.__otTerminalPaste;
  observer.disconnect();
  window.removeEventListener('focus', returned);
  window.removeEventListener('ot-panels-settled', panelsSettled);
  scheme.removeEventListener('change', retheme);
  // Give the GPU context back now, not when the garbage collector gets to it: a page out of contexts
  // takes one from a widget that is still drawing.
  const contexts = webgl
    ? Array.from(host.querySelectorAll('canvas'), (canvas) => canvas.getContext('webgl2')) : [];
  term.dispose();
  for (const gl of contexts) gl?.getExtension('WEBGL_lose_context')?.loseContext();
}, 1000);
measure();
__TOUCH__
while (true) {
  const message = await dioxus.recv();
  if (message.k === 'write') {
    tlog('write.received', message.d ? message.d.length : 0);
    if (message.reset) term.reset();
    if (message.d) {
      const binary = atob(message.d);
      const bytes = new Uint8Array(binary.length);
      for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
      tlog('write.decoded', bytes.length);
      unpainted = true;
      term.write(bytes, timing ? () => tlog('fed', bytes.length) : undefined);
    }
    // The bytes may show the cursor again (a replayed snapshot): hide it once more.
    if (inputKnown && !input) showCursor(false);
  } else if (message.k === 'input') {
    input = message.on;
    inputKnown = true;
    term.options.disableStdin = !message.on;
    showCursor(message.on);
  } else if (message.k === 'show') {
    active = true;
    // ⌘K clears the terminal that is shown.
    window.__otTerminalClear = clearScreen;
    window.__otTerminalPaste = paste;
    unpainted = true;
    measure();
    // Picking a tab is using it; a tab that comes up in a window nobody is in is not.
    if (document.hasFocus()) { claimedAt = -Infinity; claim(); }
    term.refresh(0, term.rows - 1);
    focus();
  } else if (message.k === 'hide') {
    active = false;
    wantFocus = false;
    term.blur();
    // Say the size again when it is next shown: the app forgets it when it reconnects.
    size = '';
  } else if (message.k === 'focus') {
    focus();
  } else if (message.k === 'find') {
    // Rows count up from the last row, which is the daemon's last screen row too.
    const hit = message.hit;
    const buffer = term.buffer.active;
    const row = hit ? buffer.length - 1 - hit.up : -1;
    if (row < 0) {
      // No match, or one older than this widget's scrollback: counted, not shown.
      term.clearSelection();
    } else {
      const endRow = buffer.length - 1 - hit.endUp;
      term.select(hit.col, row, Math.max(1, (endRow - row) * term.cols + hit.endCol - hit.col + 1));
      const top = buffer.viewportY;
      if (row < top || endRow >= top + term.rows) {
        term.scrollToLine(Math.max(0, row - Math.floor(term.rows / 2)));
      }
    }
  } else if (message.k === 'look') {
    look = message;
    retheme();
  } else if (message.k === 'excerpt') {
    // Add to chat: the selection's text as xterm has it (no escape codes), then let it go.
    dioxus.send({ k: 'excerpt', text: term.getSelection() });
    term.clearSelection();
  } else if (message.k === 'copy') {
    dioxus.send({ k: 'copy', text: term.getSelection() });
  } else if (message.k === 'text') {
    dioxus.send(snapshot());
  } else if (message.k === 'key') {
    claim();
    if (input) dioxus.send({ k: 'data', d: term.modes.applicationCursorKeysMode ? message.application : message.d });
    term.scrollToBottom();
  } else if (message.k === 'urls') {
    urls = message.urls || [];
  }
}
";

/// The widget's look: the app's scheme (`light`, `dark` or `system`) and the terminal's resolved
/// appearance in each, as app-core gives it.
fn look(prefs: &AppearancePrefs, catalogue: &ThemeCatalogue) -> serde_json::Value {
    let side = |view: TerminalAppearanceView| {
        serde_json::json!({
            "fontStack": view.font_stack,
            "fontSize": view.font_size,
            "foreground": view.foreground,
            "background": view.background,
            "cursor": view.cursor,
            "selection": view.selection,
            "ansi": view.ansi,
        })
    };
    let scheme = match prefs.scheme {
        AppearanceScheme::System => "system",
        AppearanceScheme::Light => "light",
        AppearanceScheme::Dark => "dark",
    };
    serde_json::json!({
        "k": "look",
        "chords": chords(),
        "scheme": scheme,
        "light": side(prefs.terminal_view(catalogue, false)),
        "dark": side(prefs.terminal_view(catalogue, true)),
    })
}

/// app-core's line-editing chords for the widget: bytes in base64, as the widget sends them back.
fn chords() -> Vec<serde_json::Value> {
    terminal_chords()
        .into_iter()
        .map(|chord| {
            let mut value = serde_json::json!({
                "key": chord.key.dom_key(),
                "meta": chord.meta,
                "alt": chord.alt,
            });
            match chord.action {
                ChordAction::Send { bytes } => value["bytes"] = STANDARD.encode(bytes).into(),
                ChordAction::ScrollToTop => value["scroll"] = "top".into(),
                ChordAction::ScrollToBottom => value["scroll"] = "bottom".into(),
            }
            value
        })
        .collect()
}

/// The widget's `find` message for the find bar's current match: `up` and `endUp` are rows above
/// the last row, `col` and `endCol` cell columns (`endCol` inclusive). `null` drops the highlight.
fn find_message(hit: Option<&TerminalSearchHit>) -> serde_json::Value {
    let hit = hit.map(|hit| {
        serde_json::json!({
            "up": hit.rows_from_bottom,
            "col": hit.start_col,
            "endUp": hit.end_rows_from_bottom,
            "endCol": hit.end_col,
        })
    });
    serde_json::json!({ "k": "find", "hit": hit })
}

/// What the widget says.
enum Heard {
    Data(Vec<u8>),
    Size {
        rows: u16,
        cols: u16,
    },
    /// The widget is being used, with this grid.
    Claim {
        rows: u16,
        cols: u16,
    },
    /// ⌘K while the widget had the keyboard.
    Clear,
    /// Whether the terminal has a selection.
    Selected(bool),
    /// The selection's text, asked for by Add to chat.
    Excerpt(String),
    /// A click on a link: an OSC 8 target or a local URL the daemon found.
    Link(String),
    /// A long-press: open the menu there.
    Menu(Held),
    /// The selection's text, asked for by the menu's Copy.
    Copy(String),
    /// The whole text, asked for by Select Text.
    Text(TextSnapshot),
    /// A hop the widget stamped (`OT_TERMINAL_TIMING`).
    Timing,
}

fn heard(message: &serde_json::Value) -> Option<Heard> {
    match message.get("k")?.as_str()? {
        "data" => STANDARD
            .decode(message.get("d")?.as_str()?)
            .ok()
            .map(Heard::Data),
        "size" => Some(Heard::Size {
            rows: u16::try_from(message.get("rows")?.as_u64()?).ok()?,
            cols: u16::try_from(message.get("cols")?.as_u64()?).ok()?,
        }),
        "claim" => Some(Heard::Claim {
            rows: u16::try_from(message.get("rows")?.as_u64()?).ok()?,
            cols: u16::try_from(message.get("cols")?.as_u64()?).ok()?,
        }),
        "clear" => Some(Heard::Clear),
        "selected" => Some(Heard::Selected(message.get("on")?.as_bool()?)),
        "excerpt" => Some(Heard::Excerpt(message.get("text")?.as_str()?.to_owned())),
        "link" => Some(Heard::Link(message.get("url")?.as_str()?.to_owned())),
        "menu" => Some(Heard::Menu(Held {
            x: message.get("x")?.as_f64()?,
            y: message.get("y")?.as_f64()?,
            selected: message.get("selected")?.as_bool()?,
        })),
        "copy" => Some(Heard::Copy(message.get("text")?.as_str()?.to_owned())),
        "text" => TextSnapshot::parse(message).map(Heard::Text),
        "timing" => {
            if timing() {
                eprintln!(
                    "OTT dioxus {} {} {}",
                    message.get("hop")?.as_str()?,
                    message.get("t")?.as_u64()?,
                    message
                        .get("bytes")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0)
                );
            }
            Some(Heard::Timing)
        }
        _ => None,
    }
}

/// A terminal with a widget on the page.
struct LivePane {
    /// As the panel last had it in focus: the view carries no other terminal's state.
    view: TerminalView,
    /// When it was last shown, by [`LivePanes::clock`].
    shown_at: u64,
}

/// The terminals whose widgets the page keeps, in the order they were made: that order never
/// changes, so a tab switch moves no element.
#[derive(Default)]
struct LivePanes {
    panes: Vec<LivePane>,
    clock: u64,
}

impl LivePanes {
    /// Bring the panes up to date with the panel: `focused` has one, a terminal that is not among
    /// the `open` ones has none, and no more than [`LIVE_PANES`] stay. The same call again changes
    /// nothing.
    fn update(&mut self, open: &[&str], focused: Option<&TerminalView>) {
        self.panes
            .retain(|pane| open.contains(&pane.view.terminal_id.as_str()));
        let Some(view) = focused else { return };
        self.clock += 1;
        let shown_at = self.clock;
        if let Some(pane) = self
            .panes
            .iter_mut()
            .find(|pane| pane.view.terminal_id == view.terminal_id)
        {
            pane.view.clone_from(view);
            pane.shown_at = shown_at;
        } else {
            self.panes.push(LivePane {
                view: view.clone(),
                shown_at,
            });
        }
        if self.panes.len() > LIVE_PANES {
            let oldest = self.panes.iter().map(|pane| pane.shown_at).min();
            self.panes.retain(|pane| Some(pane.shown_at) != oldest);
        }
    }

    fn views(&self) -> Vec<TerminalView> {
        self.panes.iter().map(|pane| pane.view.clone()).collect()
    }
}

/// The panel under the page: tabs, the focused terminal's controls and its widget. Draws nothing
/// until there is a terminal or the panel is opened.
#[component]
pub fn TerminalPanel(panel: TerminalPanelView) -> Element {
    use_hook(|| {
        document::eval(RESIZER);
    });
    let is_open = panel.open;
    use_effect(use_reactive!(|is_open| {
        let _ = is_open;
        document::eval(LAYOUT);
    }));
    // A strip with more tabs than fit scrolls: a tab that takes the focus comes into view, and stays
    // there when its title grows.
    let focused_tab = panel.tabs.iter().find(|tab| tab.focused).map(|tab| {
        (
            tab.terminal_id.clone(),
            tab.title.clone(),
            tab.program.clone(),
        )
    });
    use_effect(use_reactive!(|focused_tab, is_open| {
        if focused_tab.is_some() && is_open {
            document::eval(
                "requestAnimationFrame(() => document.querySelector('.term-tab.focused')\
                 ?.scrollIntoView({ block: 'nearest', inline: 'nearest' }));",
            );
        }
    }));
    let live = use_hook(|| Rc::new(RefCell::new(LivePanes::default())));
    let open: Vec<&str> = panel.tabs.iter().map(|t| t.terminal_id.as_str()).collect();
    live.borrow_mut().update(&open, panel.terminal.as_ref());
    let panes = live.borrow().views();
    let phase = use_panel(panel.open, "", true);
    if !phase.drawn() && panel.tabs.is_empty() {
        return rsx! {};
    }
    let class = if phase.drawn() {
        "term-panel"
    } else {
        "term-panel hidden"
    };
    // The view's shortcut is written for macOS; elsewhere it is Ctrl+Shift+`.
    let new_terminal_title = panel
        .new_terminal_disabled_reason
        .clone()
        .unwrap_or_else(|| {
            format!(
                "{} ({})",
                panel.new_terminal_label,
                ot_app_core::terminal::new_terminal_shortcut(ot_app_core::host_os::os().is_apple())
            )
        });
    let find_shortcut = ot_app_core::terminal::find_shortcut(ot_app_core::host_os::os().is_apple());
    rsx! {
        section {
            id: "term-panel",
            class: "{class}",
            "data-slot": "terminal-panel",
            aria_label: "Terminal",
            aria_hidden: "{!panel.open}",
            "data-panel": "bottom",
            "data-panel-state": phase.name(),
            "inert": phase.inert(),
            div { class: "term-resize", role: "separator", aria_orientation: "horizontal", title: "Drag to resize" }
            div { class: "term-bar",
                div { class: "term-tabs", role: "tablist",
                    for tab in panel.tabs.iter().cloned() {
                        Tab { key: "{tab.terminal_id}", tab }
                    }
                }
                button {
                    class: "icon-btn",
                    aria_label: "{panel.new_terminal_label}",
                    "data-tip": "{new_terminal_title}",
                    disabled: !panel.can_new_terminal,
                    onclick: move |_| send(Intent::NewTerminal),
                    Icon { d: ICON_PLUS }
                }
                button {
                    class: if panel.search.is_some() { "icon-btn pressed" } else { "icon-btn" },
                    aria_label: "Find",
                    aria_pressed: "{panel.search.is_some()}",
                    "data-tip": "Find ({find_shortcut})",
                    disabled: !panel.can_find,
                    onclick: move |_| send(Intent::OpenTerminalSearch),
                    Icon { d: ICON_FIND }
                }
                if let Some(terminal) = &panel.terminal {
                    Controls { terminal: terminal.clone() }
                }
                button {
                    class: "icon-btn",
                    aria_label: "Hide terminal",
                    "data-tip": "Hide terminal (Cmd+J)",
                    onclick: move |_| send(Intent::ToggleTerminalPanel),
                    Icon { d: ICON_HIDE }
                }
            }
            if let Some(banner) = &panel.banner {
                Banner { text: banner.clone(), tone: ot_app_core::Tone::Danger }
            }
            if let (Some(search), Some(_)) = (&panel.search, &panel.terminal) {
                SearchBar { search: search.clone() }
            }
            match &panel.terminal {
                Some(terminal) => rsx! {
                    div { class: "term-bodies",
                        for (view, shown) in panes.into_iter().map(|view| {
                            let shown = view.terminal_id == terminal.terminal_id;
                            (view, shown)
                        }) {
                            TerminalPane {
                                key: "{view.terminal_id}",
                                view,
                                shown,
                                hit: panel.search.as_ref().filter(|_| shown).and_then(|s| s.current.clone()),
                                finding: shown && panel.search.is_some(),
                                confirming: shown && panel.close_confirm.is_some(),
                                can_add: shown && panel.can_add_to_chat,
                            }
                        }
                    }
                    if let (false, Some(exit)) = (terminal.running, &terminal.exit_label) {
                        Ended { terminal: terminal.clone(), exit: exit.clone() }
                    }
                    Status { terminal: terminal.clone() }
                },
                None => rsx! {
                    div { class: "term-empty",
                        span { "{panel.empty_text}" }
                        button {
                            class: "btn primary",
                            "data-slot": "button",
                            "data-tip": "{new_terminal_title}",
                            disabled: !panel.can_new_terminal,
                            onclick: move |_| send(Intent::NewTerminal),
                            "{panel.new_terminal_label}"
                        }
                    }
                },
            }
        }
        if let Some(confirm) = &panel.close_confirm {
            CloseConfirm { key: "{confirm.terminal_id}", confirm: confirm.clone() }
        }
    }
}

/// The confirm before closing a shell that is running a job (plan 01a2445b): Terminate is
/// destructive and has the keyboard, so Return closes the tab; Cancel, Esc or a click outside keep
/// it. It sits outside the panel so a hidden panel still shows it.
#[component]
fn CloseConfirm(confirm: TerminalCloseConfirmView) -> Element {
    let (cancel_id, confirm_id, close_id) = (
        confirm.terminal_id.clone(),
        confirm.terminal_id.clone(),
        confirm.terminal_id.clone(),
    );
    rsx! {
        Modal {
            title: confirm.title.clone(),
            small: true,
            focus: ".term-close-terminate",
            onclose: move |()| send(Intent::CancelCloseTerminal { terminal_id: close_id.clone() }),
            footer: rsx! {
                span { class: "spacer" }
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    onclick: move |_| send(Intent::CancelCloseTerminal { terminal_id: cancel_id.clone() }),
                    "{confirm.cancel_label}"
                }
                button {
                    r#type: "button",
                    class: "btn danger term-close-terminate",
                    "data-slot": "button",
                    onclick: move |_| send(Intent::ConfirmCloseTerminal { terminal_id: confirm_id.clone() }),
                    "{confirm.confirm_label}"
                }
            },
            p { class: "para", "{confirm.message}" }
            // A tab retitled to its job (`vim`) would only repeat the message.
            if confirm.process.as_deref() != Some(confirm.detail.as_str()) {
                p { class: "para muted", "{confirm.detail}" }
            }
        }
    }
}

/// The find bar under the tabs: the field, the count, Match case, older and newer, and close. The
/// field keeps its own draft so typing never waits on a view; app-core debounces the search.
#[component]
fn SearchBar(search: TerminalSearchView) -> Element {
    let mut draft = use_signal(|| search.query.clone());
    let focus = search.focus_request;
    // Every ⌘F puts the keyboard in the field, its text selected.
    use_effect(use_reactive!(|focus| {
        let _ = focus;
        document::eval(
            "requestAnimationFrame(() => { const f = document.getElementById('term-find'); \
             if (f) { f.focus(); f.select(); } });",
        );
    }));
    let case_on = search.case_sensitive;
    let (status, status_class) = match &search.error {
        Some(error) => (error.clone(), "term-find-count error"),
        None => (search.count_label.clone(), "term-find-count"),
    };
    rsx! {
        div { class: "term-find", role: "search",
            input {
                id: "term-find",
                class: "term-find-input",
                r#type: "text",
                aria_label: "Find in terminal",
                placeholder: "{search.placeholder}",
                spellcheck: "false",
                autocomplete: "off",
                value: "{draft}",
                oninput: move |event| {
                    draft.set(event.value());
                    send(Intent::SetTerminalSearchQuery { query: event.value() });
                },
                onkeydown: move |event| {
                    event.stop_propagation();
                    match event.key() {
                        Key::Enter => {
                            event.prevent_default();
                            let direction = if event.modifiers().shift() {
                                StepDirection::Previous
                            } else {
                                StepDirection::Next
                            };
                            send(Intent::StepTerminalSearch { direction });
                        }
                        Key::Escape => {
                            event.prevent_default();
                            send(Intent::CloseTerminalSearch);
                        }
                        _ => {}
                    }
                },
            }
            span { class: "{status_class}", aria_live: "polite", "{status}" }
            button {
                class: if case_on { "btn term-find-case pressed" } else { "btn term-find-case" },
                "data-slot": "button",
                aria_pressed: "{case_on}",
                aria_label: "{search.case_label}",
                "data-tip": "{search.case_label}",
                onclick: move |_| send(Intent::SetTerminalSearchCaseSensitive { case_sensitive: !case_on }),
                "Aa"
            }
            button {
                class: "icon-btn",
                aria_label: "{search.next_label}",
                "data-tip": "{search.next_label}",
                disabled: !search.can_step,
                onclick: move |_| send(Intent::StepTerminalSearch { direction: StepDirection::Next }),
                Icon { d: ICON_UP }
            }
            button {
                class: "icon-btn",
                aria_label: "{search.previous_label}",
                "data-tip": "{search.previous_label}",
                disabled: !search.can_step,
                onclick: move |_| send(Intent::StepTerminalSearch { direction: StepDirection::Previous }),
                Icon { d: ICON_HIDE }
            }
            button {
                class: "icon-btn term-find-close",
                aria_label: "{search.close_label}",
                "data-tip": "{search.close_label}",
                onclick: move |_| send(Intent::CloseTerminalSearch),
                Icon { d: ICON_CLOSE }
            }
        }
    }
}

#[component]
fn Tab(tab: TerminalTabView) -> Element {
    let class = if tab.focused {
        "term-tab focused"
    } else {
        "term-tab"
    };
    let (focus_id, dismiss_id) = (tab.terminal_id.clone(), tab.terminal_id.clone());
    let detail = tab.subtitle.as_ref().map_or_else(
        || tab.status_label.clone(),
        |s| format!("{s} · {}", tab.status_label),
    );
    let detail = tab
        .program
        .as_ref()
        .map_or_else(|| detail.clone(), |p| format!("{p} · {detail}"));
    rsx! {
        div { class: "{class}", role: "tab", aria_selected: "{tab.focused}",
            button {
                class: "term-tab-main",
                "data-tip": "{detail}",
                onclick: move |_| send(Intent::FocusTerminal { terminal_id: focus_id.clone() }),
                Dot { tone: tab.tone, active: tab.busy }
                span { class: "term-tab-title", "{tab.title}" }
                if let Some(program) = &tab.program {
                    span { class: "term-tab-program", "{program}" }
                }
            }
            button {
                class: "term-tab-close",
                aria_label: "Close {tab.title}",
                "data-tip": "Close",
                disabled: !tab.can_dismiss,
                onclick: move |_| send(Intent::DismissTerminal { terminal_id: dismiss_id.clone() }),
                Icon { d: ICON_CLOSE }
            }
        }
    }
}

/// Stop and Restart for the focused terminal while it runs. A shell has no Stop button (closing
/// its tab stops it), and an ended action's Restart is in [`Ended`] under its output (plan
/// a80e5bd0).
#[component]
fn Controls(terminal: TerminalView) -> Element {
    if !terminal.running {
        return rsx! {};
    }
    let (stop_id, restart_id) = (terminal.terminal_id.clone(), terminal.terminal_id.clone());
    rsx! {
        div { class: "term-controls",
            OpenPreview { terminal: terminal.clone() }
            if !terminal.is_shell {
                button {
                    class: "btn",
                    "data-slot": "button",
                    disabled: !terminal.can_stop,
                    "data-tip": terminal.stop_disabled_reason.clone().unwrap_or_default(),
                    onclick: move |_| send(Intent::StopTerminal { terminal_id: stop_id.clone() }),
                    if terminal.stopping { "Stopping…" } else { "Stop" }
                }
            }
            button {
                class: "btn",
                "data-slot": "button",
                disabled: !terminal.can_restart,
                "data-tip": terminal.restart_disabled_reason.clone().unwrap_or_default(),
                aria_label: "Restart",
                onclick: move |_| send(Intent::RestartTerminal { terminal_id: restart_id.clone() }),
                // A narrow window shows the icon, a wide one the word.
                span { class: "term-restart-label", "Restart" }
                Icon { d: ICON_REFRESH, class: "term-restart-icon" }
            }
        }
    }
}

/// Open: the preview URL of the action the terminal runs, when it has one (plan 01a2bf50).
#[component]
fn OpenPreview(terminal: TerminalView) -> Element {
    let Some(open) = terminal.preview else {
        return rsx! {};
    };
    rsx! {
        button {
            class: "btn term-open-preview",
            "data-slot": "button",
            "data-tip": open.tooltip.clone().unwrap_or_default(),
            onclick: move |_| send(open.intent.clone()),
            "{open.label}"
        }
    }
}

/// The bar under an ended project action's output: how it ended, with Restart and Close (plan
/// a80e5bd0). A shell never shows it: its tab closes when it ends.
#[component]
fn Ended(terminal: TerminalView, exit: String) -> Element {
    let (restart_id, close_id) = (terminal.terminal_id.clone(), terminal.terminal_id.clone());
    rsx! {
        div { class: "term-ended",
            span { class: "term-ended-label", "{exit}" }
            div { class: "term-controls",
                OpenPreview { terminal: terminal.clone() }
                button {
                    class: "btn",
                    "data-slot": "button",
                    disabled: !terminal.can_restart,
                    "data-tip": terminal.restart_disabled_reason.clone().unwrap_or_default(),
                    onclick: move |_| send(Intent::RestartTerminal { terminal_id: restart_id.clone() }),
                    "Restart"
                }
                button {
                    class: "btn",
                    "data-slot": "button",
                    disabled: terminal.stale,
                    onclick: move |_| send(Intent::DismissTerminal { terminal_id: close_id.clone() }),
                    "Close"
                }
            }
        }
    }
}

/// The line under the widget: the command, and how it ended once it has.
#[component]
fn Status(terminal: TerminalView) -> Element {
    rsx! {
        div { class: if terminal.stale { "term-status stale" } else { "term-status" },
            Dot { tone: terminal.tone, active: terminal.busy }
            span { class: "term-status-label", "{terminal.status_label}" }
            span { class: "term-status-command", title: "{terminal.cwd}", "{terminal.command}" }
            if terminal.stale {
                span { class: "term-status-exit", "Out of date: OpenThrottle is not connected" }
            }
        }
    }
}

/// Sends the page the bytes of terminal `id` after the `(epoch, end)` it has drawn, as one message
/// (more only past [`CHUNK`]), and moves the cursor. The page takes JSON only, so the bytes travel
/// as base64.
fn feed(controller: &Controller, id: &str, drawn: &Cell<(u64, u64)>, widget: document::Eval) {
    let (epoch, from) = drawn.get();
    let Some(bytes) = controller.terminal_bytes(id, epoch, from) else {
        return;
    };
    if bytes.epoch == epoch && bytes.end == from && !bytes.reset {
        return;
    }
    timing_log("feed.start", bytes.bytes.len());
    let mut reset = bytes.reset;
    let mut chunks = bytes.bytes.chunks(CHUNK).peekable();
    if chunks.peek().is_none() && reset {
        let _ = widget.send(serde_json::json!({ "k": "write", "reset": true }));
    }
    for chunk in chunks {
        let _ = widget.send(serde_json::json!({
            "k": "write",
            "reset": reset,
            "d": STANDARD.encode(chunk),
        }));
        reset = false;
    }
    timing_log("feed.sent", bytes.bytes.len());
    drawn.set((bytes.epoch, bytes.end));
}

/// One xterm widget for `view.terminal_id` (keyed by the parent). `shown` is whether its tab is the
/// focused one: the others stay mounted, hidden. `hit` is the find bar's current match, `finding`
/// whether the bar is open and `confirming` whether the close confirm is.
#[component]
fn TerminalPane(
    view: TerminalView,
    shown: bool,
    hit: Option<TerminalSearchHit>,
    finding: bool,
    confirming: bool,
    can_add: bool,
) -> Element {
    let mut selected = use_signal(|| false);
    // The key row's Ctrl, pressed until the next key.
    let mut control = use_signal(|| false);
    // The long-press menu, and Select Text's sheet.
    let mut menu = use_signal(|| None::<Held>);
    let mut sheet = use_signal(|| None::<TextSnapshot>);
    let controller: Controller = use_context();
    let appearance = try_use_context::<Signal<AppearancePrefs>>();
    let current_look = {
        let (prefs, catalogue) = appearance.map_or_else(
            || drawn_in(&AppearancePrefs::default()),
            |appearance| drawn_in(&appearance.read()),
        );
        look(&prefs, &catalogue)
    };
    let dom_id = format!("term-{}", view.terminal_id);
    let widget = use_hook(|| {
        timing_log("pane.mounted", 0);
        // The id is a UUID and the look is JSON, so neither can break out of the script.
        document::eval(
            &PANE
                .replace("__TOUCH__", TOUCH)
                .replace("__ID__", &dom_id)
                .replace("__LOOK__", &current_look.to_string())
                .replace("__TIMING__", if timing() { "true" } else { "false" }),
        )
    });
    {
        // The look the widget has, so a change is sent once.
        let sent = use_hook(|| Rc::new(RefCell::new(current_look.clone())));
        use_effect(use_reactive!(|current_look| {
            let mut last = sent.borrow_mut();
            if *last != current_look {
                let _ = widget.send(current_look.clone());
                *last = current_look;
            }
        }));
    }
    // What has been drawn: (epoch, end offset).
    let drawn = use_hook(|| Rc::new(Cell::new((0_u64, 0_u64))));
    // Feeds the widget what it has not drawn: on a notification and on a view, through one cursor.
    let pull = {
        let (drawn, id, controller) = (
            Rc::clone(&drawn),
            view.terminal_id.clone(),
            controller.clone(),
        );
        use_hook(|| Rc::new(move || feed(&controller, &id, &drawn, widget)))
    };
    {
        // Bytes arrive here without a view: the driver's notification is the whole path.
        let (pull, id) = (Rc::clone(&pull), view.terminal_id.clone());
        let ready = try_use_context::<TerminalReady>();
        use_future(move || {
            let (pull, id) = (Rc::clone(&pull), id.clone());
            let ready = ready.as_ref().map(|ready| ready.0.subscribe());
            async move {
                let Some(mut ready) = ready else { return };
                loop {
                    match ready.recv().await {
                        Ok(ready_id) if ready_id != id => {}
                        // A lag only means notifications were missed: pulling is idempotent.
                        Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {
                            timing_log("ready.heard", 0);
                            pull();
                        }
                        Err(broadcast::error::RecvError::Closed) => return,
                    }
                }
            }
        });
    }
    {
        let (listener, id) = (widget, view.terminal_id.clone());
        use_future(move || {
            let (id, mut listener) = (id.clone(), listener);
            async move {
                while let Ok(message) = listener.recv::<serde_json::Value>().await {
                    match heard(&message) {
                        Some(Heard::Data(data)) => {
                            timing_log("input.heard", data.len());
                            let data = if *control.peek() {
                                let (data, held) = apply_sticky_control(data);
                                control.set(held);
                                data
                            } else {
                                data
                            };
                            send(Intent::TerminalInput {
                                terminal_id: id.clone(),
                                data,
                            });
                        }
                        Some(Heard::Size { rows, cols }) => send(Intent::ResizeTerminal {
                            terminal_id: id.clone(),
                            rows,
                            cols,
                        }),
                        Some(Heard::Claim { rows, cols }) => send(Intent::ClaimTerminalSize {
                            terminal_id: id.clone(),
                            rows,
                            cols,
                        }),
                        Some(Heard::Clear) => send(Intent::ClearTerminal {
                            terminal_id: id.clone(),
                        }),
                        Some(Heard::Selected(on)) => selected.set(on),
                        Some(Heard::Excerpt(text)) => send(Intent::AddTerminalExcerpt {
                            terminal_id: id.clone(),
                            text,
                        }),
                        Some(Heard::Link(url)) => {
                            if let Some(intent) = terminal_link_intent(&url) {
                                send(intent);
                            }
                        }
                        Some(Heard::Menu(held)) => menu.set(Some(held)),
                        Some(Heard::Copy(text)) => copy(&text, "selection"),
                        Some(Heard::Text(snapshot)) => sheet.set(Some(snapshot)),
                        Some(Heard::Timing) | None => {}
                    }
                }
            }
        });
    }
    {
        let pull = Rc::clone(&pull);
        use_effect(use_reactive!(|view| {
            pull();
            let _ = &view;
        }));
    }
    {
        let urls = view.urls.clone();
        use_effect(use_reactive!(|urls| {
            let _ = widget.send(serde_json::json!({ "k": "urls", "urls": urls }));
        }));
    }
    {
        let on = view.can_input;
        use_effect(use_reactive!(|on| {
            let _ = widget.send(serde_json::json!({ "k": "input", "on": on }));
        }));
    }
    // Showing it gives it the keyboard.
    let was_shown = use_hook(|| Rc::new(Cell::new(false)));
    if shown && !was_shown.get() {
        timing_log("pane.shown", 0);
    }
    was_shown.set(shown);
    use_effect(use_reactive!(|shown| {
        let _ = widget.send(serde_json::json!({ "k": if shown { "show" } else { "hide" } }));
        // Another tab was picked: neither waits behind it.
        if !shown {
            menu.set(None);
            sheet.set(None);
        }
    }));
    {
        // The highlight follows the current match (a new `seq` shows it again); closing the bar
        // drops it and gives the keyboard back to the terminal.
        let was_finding = use_hook(|| Rc::new(Cell::new(false)));
        use_effect(use_reactive!(|hit, finding, shown| {
            if hit.is_some() || was_finding.get() {
                let _ = widget.send(find_message(hit.as_ref()));
            }
            if was_finding.get() && !finding && shown {
                let _ = widget.send(serde_json::json!({ "k": "focus" }));
            }
            was_finding.set(finding);
        }));
    }
    {
        // Cancel in the close confirm gives the keyboard back to the shell it kept.
        let was_confirming = use_hook(|| Rc::new(Cell::new(false)));
        use_effect(use_reactive!(|confirming, shown| {
            if was_confirming.get() && !confirming && shown {
                let _ = widget.send(serde_json::json!({ "k": "focus" }));
            }
            was_confirming.set(confirming);
        }));
    }
    let select_all = ot_app_core::terminal::select_all_shortcut(cfg!(any(
        target_os = "macos",
        target_os = "ios"
    )));
    rsx! {
        div { class: if shown { "term-body" } else { "term-body hidden" },
            if view.loading {
                div { class: "term-note", "Connecting…" }
            }
            if let Some(error) = &view.error {
                div { class: "term-note error", "{error}" }
            }
            div { class: "term-screen",
                div { id: "{dom_id}", class: "term-host" }
                if can_add && selected() {
                    button {
                        r#type: "button",
                        class: "btn term-add",
                        "data-slot": "button",
                        "data-tip": "Add the selection to the chat ({select_all} selects everything)",
                        // The terminal keeps the keyboard and its selection through the press.
                        onmousedown: move |event| event.prevent_default(),
                        onclick: move |_| {
                            let _ = widget.send(serde_json::json!({ "k": "excerpt" }));
                        },
                        "Add to chat"
                    }
                }
            }
            if let Some(at) = menu() {
                TouchMenu {
                    at,
                    terminal: view.clone(),
                    can_add,
                    onclose: move |()| menu.set(None),
                    onpick: move |action| {
                        let ask = match action {
                            TerminalMenuAction::Copy => "copy",
                            TerminalMenuAction::AddToChat => "excerpt",
                            TerminalMenuAction::SelectText => "text",
                            // The page did it, in the tap.
                            TerminalMenuAction::Paste => return,
                        };
                        let _ = widget.send(serde_json::json!({ "k": ask }));
                    },
                }
            }
            if let Some(snapshot) = sheet() {
                TextSheet {
                    snapshot,
                    onclose: move |()| {
                        sheet.set(None);
                        let _ = widget.send(serde_json::json!({ "k": "focus" }));
                    },
                }
            }
            KeyRow {
                control,
                paste_off: paste_disabled_reason(&view),
                onkey: move |message: serde_json::Value| {
                    let _ = widget.send(message);
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terminal(id: &str) -> TerminalView {
        TerminalView {
            terminal_id: id.to_owned(),
            title: String::new(),
            subtitle: None,
            command: String::new(),
            cwd: String::new(),
            running: true,
            busy: false,
            is_shell: true,
            stopping: false,
            status_label: String::new(),
            tone: ot_app_core::Tone::Neutral,
            exit_label: None,
            exit_code: None,
            loading: false,
            error: None,
            epoch: 1,
            start_offset: 0,
            end_offset: 0,
            can_input: true,
            input_disabled_reason: None,
            can_stop: true,
            stop_disabled_reason: None,
            can_restart: true,
            restart_disabled_reason: None,
            stale: false,
            urls: Vec::new(),
            preview: None,
        }
    }

    fn ids(live: &LivePanes) -> Vec<String> {
        live.views().into_iter().map(|v| v.terminal_id).collect()
    }

    #[test]
    fn a_terminal_keeps_its_widget_and_its_place_when_another_is_shown() {
        let mut live = LivePanes::default();
        for id in ["a", "b", "a", "b", "b"] {
            live.update(&["a", "b", "c"], Some(&terminal(id)));
        }
        // `c` was never shown.
        assert_eq!(ids(&live), ["a", "b"]);
        // A shown terminal's newest state is the one drawn.
        let mut ended = terminal("a");
        ended.running = false;
        live.update(&["a", "b", "c"], Some(&ended));
        assert!(!live.views()[0].running);
        assert_eq!(ids(&live), ["a", "b"]);
    }

    #[test]
    fn a_closed_terminal_loses_its_widget() {
        let mut live = LivePanes::default();
        for id in ["a", "b"] {
            live.update(&["a", "b"], Some(&terminal(id)));
        }
        live.update(&["a"], Some(&terminal("a")));
        assert_eq!(ids(&live), ["a"]);
        live.update(&[], None);
        assert!(ids(&live).is_empty());
    }

    #[test]
    fn only_the_terminals_shown_last_keep_a_widget() {
        let open = ["0", "1", "2", "3", "4", "5", "6"];
        let mut live = LivePanes::default();
        for id in &open[..LIVE_PANES] {
            live.update(&open, Some(&terminal(id)));
        }
        // "0" is shown again, so "1" is now the one unseen the longest.
        live.update(&open, Some(&terminal("0")));
        live.update(&open, Some(&terminal("6")));
        assert_eq!(ids(&live), ["0", "2", "3", "4", "5", "6"]);
    }

    #[test]
    fn keystrokes_arrive_as_bytes() {
        let message = serde_json::json!({ "k": "data", "d": STANDARD.encode(b"ls\r") });
        assert!(matches!(heard(&message), Some(Heard::Data(d)) if d == b"ls\r"));
    }

    #[test]
    fn a_grid_size_arrives_as_rows_and_columns() {
        let message = serde_json::json!({ "k": "size", "rows": 24, "cols": 80 });
        assert!(matches!(
            heard(&message),
            Some(Heard::Size { rows: 24, cols: 80 })
        ));
    }

    #[test]
    fn a_use_of_the_widget_claims_its_grid() {
        let message = serde_json::json!({ "k": "claim", "rows": 20, "cols": 48 });
        assert!(matches!(
            heard(&message),
            Some(Heard::Claim { rows: 20, cols: 48 })
        ));
    }

    #[test]
    fn nonsense_is_ignored() {
        assert!(heard(&serde_json::json!({ "k": "data", "d": "***" })).is_none());
        assert!(heard(&serde_json::json!({ "k": "size", "rows": 70000, "cols": 1 })).is_none());
        assert!(heard(&serde_json::json!({ "k": "other" })).is_none());
        assert!(heard(&serde_json::json!(3)).is_none());
    }

    #[test]
    fn the_look_carries_both_schemes_as_app_core_resolves_them() {
        let prefs = AppearancePrefs::default()
            .with_scheme(AppearanceScheme::Dark)
            .with_terminal_font_size(16);
        let look = look(&prefs, ThemeCatalogue::built_in());
        assert_eq!(look["k"], "look");
        assert_eq!(look["scheme"], "dark");
        assert_eq!(look["dark"]["fontSize"], 16);
        assert_eq!(look["light"]["ansi"].as_array().map(Vec::len), Some(16));
        assert_eq!(
            look["dark"]["background"],
            prefs
                .terminal_view(ThemeCatalogue::built_in(), true)
                .background
        );
        assert_eq!(
            look["light"]["selection"],
            prefs
                .terminal_view(ThemeCatalogue::built_in(), false)
                .selection
        );
    }

    #[test]
    fn the_look_carries_the_line_editing_chords() {
        let look = look(&AppearancePrefs::default(), ThemeCatalogue::built_in());
        let chords = look["chords"].as_array().expect("chords");
        assert_eq!(chords.len(), terminal_chords().len());
        let left = chords
            .iter()
            .find(|c| c["key"] == "ArrowLeft" && c["meta"] == true)
            .expect("command left");
        assert_eq!(left["bytes"], STANDARD.encode(b"\x01"));
        assert!(chords.iter().any(|c| c["scroll"] == "top"));
        assert!(chords.iter().any(|c| c["scroll"] == "bottom"));
    }

    #[test]
    fn the_widget_does_not_drop_every_meta_chord() {
        // The table is read before the catch-all that hands ⌘ chords to the app.
        let table = PANE.find("chordOf(event)").expect("table lookup");
        let catch_all = PANE
            .find("mac && event.metaKey")
            .expect("meta chords to the app");
        assert!(table < catch_all);
        assert!(!PANE.contains("if (mac && event.metaKey) return false;\n  if (event.type"));
    }

    #[test]
    fn the_select_all_key_is_claimed_before_the_shell_and_the_menu_see_it() {
        let handler = PANE
            .find("attachCustomKeyEventHandler")
            .expect("key handler");
        let claimed = PANE.find("if (isSelectAll(event))").expect("select all");
        let catch_all = PANE
            .find("mac && event.metaKey) return")
            .expect("meta chords to the app");
        assert!(handler < claimed && claimed < catch_all);
        assert!(PANE.contains("term.selectAll()"));
        assert_eq!(ot_app_core::terminal::select_all_shortcut(true), "⌘A");
        assert_eq!(
            ot_app_core::terminal::select_all_shortcut(false),
            "Ctrl+Shift+A"
        );
    }

    #[test]
    fn the_head_carries_the_scripts_as_text_that_cannot_end_its_own_block() {
        let head = head();
        for source in [XTERM_JS, FIT_JS, WEBGL_JS] {
            assert!(head.contains(source));
            assert!(!source.contains("</script") && !source.contains("<!--"));
        }
        assert!(head.contains("window.otXtermLoad"));
        assert!(PANE.contains("await window.otXtermLoad()"));
        assert!(!PANE.contains("requestAnimationFrame(tick)"));
    }

    #[test]
    fn the_find_message_carries_rows_above_the_last_row() {
        let hit = TerminalSearchHit {
            rows_from_bottom: 12,
            start_col: 4,
            end_rows_from_bottom: 11,
            end_col: 2,
            seq: 7,
        };
        let message = find_message(Some(&hit));
        assert_eq!(message["k"], "find");
        assert_eq!(message["hit"]["up"], 12);
        assert_eq!(message["hit"]["col"], 4);
        assert_eq!(message["hit"]["endUp"], 11);
        assert_eq!(message["hit"]["endCol"], 2);
        assert!(find_message(None)["hit"].is_null());
        // The widget maps from its own last row and selects with xterm's own API.
        assert!(PANE.contains("buffer.length - 1 - hit.up"));
        assert!(PANE.contains("term.select(") && PANE.contains("term.clearSelection()"));
    }

    #[test]
    fn the_focused_widget_offers_its_clear_to_the_commander_key() {
        // ⌘K reaches the widget through this hook, which asks the app to clear this terminal and
        // clears nothing itself: the daemon's cleared screen arrives as a new epoch.
        assert!(PANE.contains("window.__otTerminalClear = clearScreen"));
        assert!(PANE.contains("dioxus.send({ k: 'clear' })"));
        assert!(!PANE.contains("term.clear()"));
        assert!(matches!(
            heard(&serde_json::json!({ "k": "clear" })),
            Some(Heard::Clear)
        ));
        // A widget that went away takes its hook with it, unless a newer widget owns it.
        assert!(PANE.contains("if (window.__otTerminalClear === clearScreen) delete"));
    }

    #[test]
    fn the_widget_reads_no_design_tokens() {
        assert!(!PANE.contains("--ot-") && !TOUCH.contains("--ot-"));
        assert!(PANE.contains("__LOOK__"));
    }

    #[test]
    fn the_vendored_scripts_define_what_the_widget_uses() {
        assert!(XTERM_JS.contains("Terminal"));
        assert!(FIT_JS.contains("FitAddon"));
        assert!(WEBGL_JS.contains("WebglAddon"));
        assert!(!WEBGL_JS.contains("sourceMappingURL"));
        assert!(!XTERM_JS.contains("sourceMappingURL"));
    }
}
