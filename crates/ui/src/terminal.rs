//! The terminal panel (plan 69db36ec): a resizable strip under the current page with one tab per
//! terminal, drawn with xterm.js. Shell terminals (plan 74423800): the + button and the empty
//! state open one; ⌘C, ⌘V, ⌥← and ⌥→ work in the widget.
//!
//! xterm.js, its fit addon and its WebGL renderer are vendored (`assets/vendor/xterm/`, MIT),
//! compiled into the binary and injected into the page on first use, never fetched. The widget
//! draws with WebGL2 and falls back to xterm's DOM renderer when WebGL2 is missing or its context
//! is lost. The view carries only where a
//! terminal's buffer stands (`epoch`, `end_offset`); [`TerminalPane`] pulls the bytes it has not
//! drawn with `Controller::terminal_bytes` and feeds them to the widget over the JS bridge, and
//! the widget sends back keystrokes (`TerminalInput`) and its grid size (`ResizeTerminal`). Only
//! the focused terminal has a widget: a tab switch draws the new one from the start of its buffer.
//! Hiding the panel only hides it (CSS); the widget and the terminals keep running.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use dioxus::prelude::*;
use ot_app_core::driver::Controller;
use ot_app_core::{
    AppearancePrefs, AppearanceScheme, Intent, TerminalAppearanceView, TerminalPanelView,
    TerminalTabView, TerminalView,
};

use crate::common::{Banner, Dot, Icon, send};

const XTERM_JS: &str = include_str!("../assets/vendor/xterm/xterm.js");
const FIT_JS: &str = include_str!("../assets/vendor/xterm/addon-fit.js");
const WEBGL_JS: &str = include_str!("../assets/vendor/xterm/addon-webgl.js");

/// The bytes sent to the page per message, so a full 8 MiB buffer is not one IPC message.
const CHUNK: usize = 256 * 1024;

pub(crate) const ICON_TERMINAL: &str = "M4 5h16v14H4zM7 9l3 3-3 3M12 15h4";
const ICON_CLOSE: &str = "M6 6l12 12M18 6L6 18";
const ICON_HIDE: &str = "M6 9l6 6 6-6";
const ICON_PLUS: &str = "M12 5v14M5 12h14";

/// Whether the page has xterm yet. Answers `true` or `false`.
const HAS_XTERM: &str = "dioxus.send(typeof window.Terminal !== 'undefined' && typeof window.FitAddon !== 'undefined' && typeof window.WebglAddon !== 'undefined');";

/// Evaluates the vendored scripts once, as page scripts (so they define `Terminal` and `FitAddon`).
const INJECT: &str = r"
const sources = JSON.parse(await dioxus.recv());
for (const source of sources) {
  const script = document.createElement('script');
  script.textContent = source;
  document.head.appendChild(script);
  script.remove();
}
dioxus.send(typeof window.Terminal !== 'undefined');
";

/// The drag handle: dragging the panel's top edge sets `--term-height` on the root (kept in
/// `localStorage`), which the panel's CSS reads. Installed once per page.
const RESIZER: &str = r"
if (!window.otTerminalResizer) {
  window.otTerminalResizer = true;
  const key = 'ot-terminal-height';
  const root = document.documentElement;
  const saved = Number(localStorage.getItem(key));
  if (saved > 0) root.style.setProperty('--term-height', saved + 'px');
  document.addEventListener('mousedown', (event) => {
    const handle = event.target.closest && event.target.closest('.term-resize');
    const panel = document.getElementById('term-panel');
    if (!handle || !panel) return;
    event.preventDefault();
    const startY = event.clientY;
    const startHeight = panel.getBoundingClientRect().height;
    const move = (e) => {
      const height = Math.min(window.innerHeight * 0.8, Math.max(120, startHeight + startY - e.clientY));
      root.style.setProperty('--term-height', height + 'px');
    };
    const up = () => {
      document.removeEventListener('mousemove', move);
      document.removeEventListener('mouseup', up);
      localStorage.setItem(key, String(Math.round(panel.getBoundingClientRect().height)));
    };
    document.addEventListener('mousemove', move);
    document.addEventListener('mouseup', up);
  });
}
";

/// One terminal widget. `__ID__` is its element's id and `__LOOK__` its first look ([`look`]).
/// Rust sends `{k: 'write', reset, d}` (base64 bytes), `{k: 'input', on}`, `{k: 'focus'}` and
/// `{k: 'look', ...}` when the terminal's font, size or theme changes; the widget sends
/// `{k: 'data', d}` and `{k: 'size', rows, cols}`. The look carries app-core's resolved
/// `TerminalAppearanceView` for both schemes; the widget only picks the one in force.
const PANE: &str = r"
const hostId = '__ID__';
let look = __LOOK__;
const until = (ready) => new Promise((resolve) => {
  const tick = () => (ready() ? resolve() : requestAnimationFrame(tick));
  tick();
});
await until(() => window.Terminal && window.FitAddon && document.getElementById(hostId));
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
const term = new window.Terminal({
  theme: theme(shown()), fontSize: shown().fontSize, fontFamily: shown().fontStack,
  cursorBlink: true, scrollback: 5000, disableStdin: true, allowProposedApi: false,
});
const fit = new window.FitAddon.FitAddon();
term.loadAddon(fit);
term.open(host);
// WebGL2 when the page has it; xterm's DOM renderer when it does not, or once the GPU context is
// lost (disposing the addon hands drawing back to the DOM renderer).
let webgl = null;
if (window.WebglAddon && document.createElement('canvas').getContext('webgl2')) {
  try {
    webgl = new window.WebglAddon.WebglAddon();
    webgl.onContextLoss(() => { webgl.dispose(); webgl = null; });
    term.loadAddon(webgl);
  } catch (error) {
    webgl = null;
  }
}
host.dataset.renderer = webgl ? 'webgl' : 'dom';
const bytesOf = (text) => {
  const bytes = new TextEncoder().encode(text);
  let binary = '';
  for (let i = 0; i < bytes.length; i += 0x8000) binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(binary);
};
let input = false;
const mac = /Mac|iPhone|iPad/.test(navigator.platform);
// Command chords belong to the app (the menu, the palette, action shortcuts), not the terminal:
// ⌘C and ⌘V reach xterm's own copy and paste handlers through the Edit menu, with bracketed paste
// when the shell asked for it. Option stays Option, except ⌥← and ⌥→, which move by word as in
// Terminal.app (ESC b, ESC f). Ctrl chords go to the shell untouched.
term.attachCustomKeyEventHandler((event) => {
  if (mac && event.metaKey) return false;
  if (event.type === 'keydown' && event.altKey && !event.metaKey && !event.ctrlKey && !event.shiftKey
      && (event.key === 'ArrowLeft' || event.key === 'ArrowRight')) {
    event.preventDefault();
    if (input) dioxus.send({ k: 'data', d: btoa(event.key === 'ArrowLeft' ? '\x1bb' : '\x1bf') });
    return false;
  }
  return true;
});
term.onData((text) => { if (input) dioxus.send({ k: 'data', d: bytesOf(text) }); });
term.onBinary((text) => {
  if (!input) return;
  let binary = '';
  for (let i = 0; i < text.length; i++) binary += String.fromCharCode(text.charCodeAt(i) & 0xff);
  dioxus.send({ k: 'data', d: btoa(binary) });
});
let size = '';
const measure = () => {
  if (!host.isConnected || host.clientWidth < 8 || host.clientHeight < 8) return;
  fit.fit();
  const now = term.rows + 'x' + term.cols;
  if (now !== size) {
    size = now;
    dioxus.send({ k: 'size', rows: term.rows, cols: term.cols });
  }
};
let queued = false;
const observer = new ResizeObserver(() => {
  if (queued) return;
  queued = true;
  requestAnimationFrame(() => { queued = false; measure(); });
});
observer.observe(host);
// Follow the look, and the system's light or dark scheme when the app follows it.
const retheme = () => {
  const v = shown();
  term.options.theme = theme(v);
  term.options.fontSize = v.fontSize;
  term.options.fontFamily = v.fontStack;
  measure();
};
scheme.addEventListener('change', retheme);
const watch = setInterval(() => {
  if (host.isConnected) return;
  clearInterval(watch);
  observer.disconnect();
  scheme.removeEventListener('change', retheme);
  term.dispose();
}, 1000);
measure();
while (true) {
  const message = await dioxus.recv();
  if (message.k === 'write') {
    if (message.reset) term.reset();
    if (message.d) {
      const binary = atob(message.d);
      const bytes = new Uint8Array(binary.length);
      for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
      term.write(bytes);
    }
  } else if (message.k === 'input') {
    input = message.on;
    term.options.disableStdin = !message.on;
  } else if (message.k === 'focus') {
    term.focus();
  } else if (message.k === 'look') {
    look = message;
    retheme();
  }
}
";

/// The widget's look: the app's scheme (`light`, `dark` or `system`) and the terminal's resolved
/// appearance in each, as app-core gives it.
fn look(prefs: &AppearancePrefs) -> serde_json::Value {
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
        "scheme": scheme,
        "light": side(prefs.terminal_view(false)),
        "dark": side(prefs.terminal_view(true)),
    })
}

/// What the widget says.
enum Heard {
    Data(Vec<u8>),
    Size { rows: u16, cols: u16 },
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
        _ => None,
    }
}

/// Puts xterm.js in the page if it is not there yet.
async fn ensure_xterm() {
    let mut check = document::eval(HAS_XTERM);
    if check.recv::<bool>().await.unwrap_or(false) {
        return;
    }
    let mut inject = document::eval(INJECT);
    if let Ok(sources) = serde_json::to_string(&[XTERM_JS, FIT_JS, WEBGL_JS])
        && inject.send(sources).is_ok()
    {
        let _ = inject.recv::<bool>().await;
    }
}

/// The panel under the page: tabs, the focused terminal's controls and its widget. Draws nothing
/// until there is a terminal or the panel is opened.
#[component]
pub fn TerminalPanel(panel: TerminalPanelView) -> Element {
    use_hook(|| {
        document::eval(RESIZER);
    });
    if !panel.open && panel.tabs.is_empty() {
        return rsx! {};
    }
    let class = if panel.open {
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
                ot_app_core::terminal::new_terminal_shortcut(cfg!(target_os = "macos"))
            )
        });
    rsx! {
        section { id: "term-panel", class: "{class}", aria_label: "Terminal", aria_hidden: "{!panel.open}",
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
                    title: "{new_terminal_title}",
                    disabled: !panel.can_new_terminal,
                    onclick: move |_| send(Intent::NewTerminal),
                    Icon { d: ICON_PLUS }
                }
                if let Some(terminal) = &panel.terminal {
                    Controls { terminal: terminal.clone() }
                }
                button {
                    class: "icon-btn",
                    aria_label: "Hide terminal",
                    title: "Hide terminal (Cmd+J)",
                    onclick: move |_| send(Intent::ToggleTerminalPanel),
                    Icon { d: ICON_HIDE }
                }
            }
            if let Some(banner) = &panel.banner {
                Banner { text: banner.clone(), tone: ot_app_core::Tone::Danger }
            }
            match &panel.terminal {
                Some(terminal) => rsx! {
                    TerminalPane { key: "{terminal.terminal_id}", view: terminal.clone() }
                    Status { terminal: terminal.clone() }
                },
                None => rsx! {
                    div { class: "term-empty",
                        span { "{panel.empty_text}" }
                        button {
                            class: "btn primary",
                            title: "{new_terminal_title}",
                            disabled: !panel.can_new_terminal,
                            onclick: move |_| send(Intent::NewTerminal),
                            "{panel.new_terminal_label}"
                        }
                    }
                },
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
    rsx! {
        div { class: "{class}", role: "tab", aria_selected: "{tab.focused}",
            button {
                class: "term-tab-main",
                title: "{detail}",
                onclick: move |_| send(Intent::FocusTerminal { terminal_id: focus_id.clone() }),
                Dot { tone: tab.tone, active: tab.running }
                span { class: "term-tab-title", "{tab.title}" }
            }
            button {
                class: "term-tab-close",
                aria_label: "Close {tab.title}",
                title: "Close",
                disabled: !tab.can_dismiss,
                onclick: move |_| send(Intent::DismissTerminal { terminal_id: dismiss_id.clone() }),
                Icon { d: ICON_CLOSE }
            }
        }
    }
}

/// Stop and Restart for the focused terminal.
#[component]
fn Controls(terminal: TerminalView) -> Element {
    let (stop_id, restart_id) = (terminal.terminal_id.clone(), terminal.terminal_id.clone());
    rsx! {
        div { class: "term-controls",
            button {
                class: "btn",
                disabled: !terminal.can_stop,
                title: terminal.stop_disabled_reason.clone().unwrap_or_default(),
                onclick: move |_| send(Intent::StopTerminal { terminal_id: stop_id.clone() }),
                "Stop"
            }
            button {
                class: "btn",
                disabled: !terminal.can_restart,
                title: terminal.restart_disabled_reason.clone().unwrap_or_default(),
                onclick: move |_| send(Intent::RestartTerminal { terminal_id: restart_id.clone() }),
                "Restart"
            }
        }
    }
}

/// The line under the widget: the command, and how it ended once it has.
#[component]
fn Status(terminal: TerminalView) -> Element {
    rsx! {
        div { class: "term-status",
            Dot { tone: terminal.tone, active: terminal.running }
            span { class: "term-status-label", "{terminal.status_label}" }
            if let Some(exit) = &terminal.exit_label {
                span { class: "term-status-exit", "{exit}" }
            }
            span { class: "term-status-command", title: "{terminal.cwd}", "{terminal.command}" }
            if terminal.stale {
                span { class: "term-status-exit", "Out of date: OpenThrottle is not connected" }
            }
        }
    }
}

/// One xterm widget for `view.terminal_id` (keyed by the parent, so a switch remounts it).
#[component]
fn TerminalPane(view: TerminalView) -> Element {
    let controller: Controller = use_context();
    let appearance = try_use_context::<Signal<AppearancePrefs>>();
    let current_look = appearance.map_or_else(|| look(&AppearancePrefs::default()), |a| look(&a()));
    let dom_id = format!("term-{}", view.terminal_id);
    let widget = use_hook(|| {
        spawn(ensure_xterm());
        // The id is a UUID and the look is JSON, so neither can break out of the script.
        document::eval(
            &PANE
                .replace("__ID__", &dom_id)
                .replace("__LOOK__", &current_look.to_string()),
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
    {
        let (listener, id) = (widget, view.terminal_id.clone());
        use_future(move || {
            let (id, mut listener) = (id.clone(), listener);
            async move {
                while let Ok(message) = listener.recv::<serde_json::Value>().await {
                    match heard(&message) {
                        Some(Heard::Data(data)) => send(Intent::TerminalInput {
                            terminal_id: id.clone(),
                            data,
                        }),
                        Some(Heard::Size { rows, cols }) => send(Intent::ResizeTerminal {
                            terminal_id: id.clone(),
                            rows,
                            cols,
                        }),
                        None => {}
                    }
                }
            }
        });
    }
    {
        let (drawn, id) = (Rc::clone(&drawn), view.terminal_id.clone());
        use_effect(use_reactive!(|view| {
            let (epoch, from) = drawn.get();
            let Some(bytes) = controller.terminal_bytes(&id, epoch, from) else {
                return;
            };
            if bytes.epoch == epoch && bytes.end == from && !bytes.reset {
                return;
            }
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
            drawn.set((bytes.epoch, bytes.end));
            let _ = &view;
        }));
    }
    {
        let on = view.can_input;
        use_effect(use_reactive!(|on| {
            let _ = widget.send(serde_json::json!({ "k": "input", "on": on }));
        }));
    }
    use_hook(move || {
        let _ = widget.send(serde_json::json!({ "k": "focus" }));
    });
    rsx! {
        div { class: "term-body",
            if view.loading {
                div { class: "term-note", "Connecting…" }
            }
            if let Some(error) = &view.error {
                div { class: "term-note error", "{error}" }
            }
            div { id: "{dom_id}", class: "term-host" }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let look = look(&prefs);
        assert_eq!(look["k"], "look");
        assert_eq!(look["scheme"], "dark");
        assert_eq!(look["dark"]["fontSize"], 16);
        assert_eq!(look["light"]["ansi"].as_array().map(Vec::len), Some(16));
        assert_eq!(
            look["dark"]["background"],
            prefs.terminal_view(true).background
        );
        assert_eq!(
            look["light"]["selection"],
            prefs.terminal_view(false).selection
        );
    }

    #[test]
    fn the_widget_reads_no_design_tokens() {
        assert!(!PANE.contains("--ot-"));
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
