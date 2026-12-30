//! The commander palette (plan e563d222): an overlay over whatever screen is showing. It draws
//! `AppView.commander` as it is: every label, flag, highlight and order comes from the view.
//!
//! Cmd+K (Ctrl+K off macOS) toggles it: [`CommanderHotkey`] catches the key in the page, in the
//! capture phase so a focused text field cannot swallow it, and the desktop menu's `Go` item
//! calls [`toggle_commander`]. Both can fire for one press (a menu accelerator may or may not
//! consume the key before the page sees it), so the toggle ignores a second call in quick
//! succession. A focused terminal keeps the key: ⌘K clears it, as in Terminal.app, and the menu
//! handler asks [`crate::terminal_takes_commander_key`] before it toggles.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use dioxus::html::input_data::MouseButton;
use dioxus::prelude::*;
use ot_app_core::{
    CommanderGroupView, CommanderRowKind, CommanderRowView, CommanderView, Event, HighlightRange,
    Intent,
};

use crate::common::{Pill, send};
use crate::model_download::ModelDownloadNotice;

/// Cmd+K on macOS, Ctrl+K elsewhere, in the capture phase on the window. While a terminal has the
/// keyboard the key is the terminal's: ⌘K clears it (`window.__otTerminalClear`, set by its
/// widget, sends `Intent::ClearTerminal` so the daemon clears it for every widget), and Ctrl+K off macOS is left for the shell, where it is readline's kill-line.
const HOTKEY_LISTENER: &str = r"
const mac = /Mac|iPhone|iPad/.test(navigator.platform);
window.addEventListener('keydown', (event) => {
  const modifier = mac ? (event.metaKey && !event.ctrlKey) : (event.ctrlKey && !event.metaKey);
  if (modifier && !event.altKey && !event.shiftKey && event.key.toLowerCase() === 'k') {
    const focused = document.activeElement;
    const terminal = !!(focused && focused.closest && focused.closest('.term-host'));
    if (terminal && !mac) return;
    event.preventDefault();
    event.stopPropagation();
    if (terminal) {
      if (window.__otTerminalClear) window.__otTerminalClear();
    } else {
      dioxus.send(true);
    }
  }
}, true);
await new Promise(() => {});
";

/// Scrolls the selected row into view.
const SCROLL_SELECTED: &str = r"
// Wait for the webview to paint the new rows: the eval can run before the diff lands, when
// `.selected` is still on the old row or on none.
requestAnimationFrame(() => requestAnimationFrame(() => {
  const row = document.querySelector('.cmd-row.selected');
  if (row) row.scrollIntoView({ block: 'nearest' });
}));
";

/// Whether a click or key asks for a new tab: ⌘ on macOS, Ctrl elsewhere.
fn wants_new_tab(modifiers: Modifiers) -> bool {
    if cfg!(any(target_os = "macos", target_os = "ios")) {
        modifiers.meta() && !modifiers.ctrl()
    } else {
        modifiers.ctrl() && !modifiers.meta()
    }
}

/// Whether a click or key with the new-tab modifier asks for a new window instead: ⇧ with it.
fn wants_new_window(modifiers: Modifiers) -> bool {
    wants_new_tab(modifiers) && modifiers.shift()
}

/// A footer hint's keys as this platform writes them: Ctrl+ for ⌘ off macOS, Ctrl+Shift+ for ⇧⌘.
pub(crate) fn platform_keys(keys: &str) -> String {
    if cfg!(any(target_os = "macos", target_os = "ios")) {
        keys.to_owned()
    } else {
        keys.replace("\u{2325}\u{21e7}\u{2318}", "Ctrl+Alt+Shift+")
            .replace("\u{2325}\u{2318}", "Ctrl+Alt+")
            .replace("\u{21e7}\u{2318}", "Ctrl+Shift+")
            .replace('\u{2318}', "Ctrl+")
    }
}

/// Two toggles closer than this are one key press seen twice.
const TOGGLE_DEBOUNCE: Duration = Duration::from_millis(250);

static LAST_TOGGLE: Mutex<Option<Instant>> = Mutex::new(None);

/// Opens the commander, or closes it when it is open. Safe to call from the menu handler and the
/// page's key handler for the same press.
pub fn toggle_commander() {
    let now = Instant::now();
    if let Ok(mut last) = LAST_TOGGLE.lock() {
        if last.is_some_and(|at| now.duration_since(at) < TOGGLE_DEBOUNCE) {
            return;
        }
        *last = Some(now);
    }
    send_outside(Intent::ToggleCommander);
}

/// Ask again whether the dictation speech model is installed: the window came to the front, and
/// the OS may have installed or removed it meanwhile.
pub fn check_dictation_model() {
    send_outside(Intent::CheckDictationModel);
}

/// Read otd's permissions again if they are on screen: the window came to the front, and the user
/// may have answered the macOS prompt or changed System Settings meanwhile.
pub fn check_permissions() {
    send_outside(Intent::CheckPermissions);
}

/// Send `intent` from outside the component tree (a menu handler), to the front window's app.
pub(crate) fn send_outside(intent: Intent) {
    send_event_outside(Event::Intent(intent));
}

/// Send `event` from outside the component tree, from any thread, to the front window's app
/// (`app_windows`). Dropped before an app starts.
pub(crate) fn send_event_outside(event: Event) -> bool {
    crate::app_windows::send_to_front(event)
}

/// Catches Cmd/Ctrl+K anywhere in the page. Draws nothing.
#[component]
pub fn CommanderHotkey() -> Element {
    let window = crate::app_windows::use_this_window();
    use_future(move || async move {
        let mut listener = document::eval(HOTKEY_LISTENER);
        while listener.recv::<bool>().await.is_ok() {
            // The key reached this window's page: it is the one in front.
            crate::app_windows::set_front_window(window);
            toggle_commander();
        }
    });
    rsx! {}
}

/// The (text, highlighted) runs of `text` given the `char`-index ranges to highlight.
fn runs(text: &str, ranges: &[HighlightRange]) -> Vec<(String, bool)> {
    let mut runs: Vec<(String, bool)> = Vec::new();
    for (index, ch) in text.chars().enumerate() {
        let on = ranges.iter().any(|r| {
            usize::try_from(r.start).is_ok_and(|s| s <= index)
                && usize::try_from(r.end).is_ok_and(|e| index < e)
        });
        match runs.last_mut() {
            Some((run, flag)) if *flag == on => run.push(ch),
            _ => runs.push((ch.to_string(), on)),
        }
    }
    runs
}

#[component]
pub(crate) fn Highlighted(text: String, ranges: Vec<HighlightRange>) -> Element {
    rsx! {
        for (run , on) in runs(&text, &ranges) {
            if on {
                mark { "{run}" }
            } else {
                "{run}"
            }
        }
    }
}

const fn icon_path(kind: CommanderRowKind) -> &'static str {
    match kind {
        CommanderRowKind::Command => "M5 8l4 4-4 4M12 17h7",
        CommanderRowKind::Plan => "M4 6h16M4 12h16M4 18h10",
        CommanderRowKind::Task => "M5 12l4 4 10-10",
        CommanderRowKind::Note => "M6 3h9l4 4v14H6zM9 12h7M9 16h7",
        CommanderRowKind::Chat => "M4 5h16v11H9l-5 4z",
        CommanderRowKind::Context => "M12 3l9 5-9 5-9-5zM3 13l9 5 9-5",
        CommanderRowKind::SearchFallback => "M11 4a7 7 0 1 0 0 14a7 7 0 0 0 0-14zM20 20l-4-4",
    }
}

#[component]
fn Row(row: CommanderRowView, selected: bool) -> Element {
    let id = row.id.clone();
    let project = ot_app_core::commander::project_of_row(&row.id).map(str::to_owned);
    let mut class = String::from("cmd-row");
    if selected {
        class.push_str(" selected");
    }
    if !row.enabled {
        class.push_str(" disabled");
    }
    let subtitle = if row.enabled {
        row.subtitle.clone()
    } else {
        row.disabled_reason.clone().or_else(|| row.subtitle.clone())
    };
    rsx! {
        li {
            div {
                class: "{class}",
                role: "option",
                aria_selected: "{selected}",
                aria_disabled: "{!row.enabled}",
                // ⇧⌘P pins the selected row's project (`shortcuts.rs`).
                "data-project": project,
                onclick: {
                    let id = id.clone();
                    move |event: MouseEvent| {
                        let row_id = id.clone();
                        if wants_new_window(event.modifiers()) {
                            send(Intent::ActivateCommanderRowInNewWindow { row_id });
                        } else if wants_new_tab(event.modifiers()) {
                            send(Intent::ActivateCommanderRowInNewTab { row_id });
                        } else {
                            send(Intent::ActivateCommanderRow { row_id });
                        }
                    }
                },
                // The middle button: no autoscroll on press, and the click opens a new tab.
                onmousedown: move |event| {
                    if event.trigger_button() == Some(MouseButton::Auxiliary) {
                        event.prevent_default();
                    }
                },
                onauxclick: move |event: PointerEvent| {
                    if event.trigger_button() == Some(MouseButton::Auxiliary) {
                        event.prevent_default();
                        send(Intent::ActivateCommanderRowInNewTab { row_id: id.clone() });
                    }
                },
                svg {
                    class: "cmd-icon",
                    view_box: "0 0 24 24",
                    fill: "none",
                    stroke: "currentColor",
                    stroke_width: "2",
                    stroke_linecap: "round",
                    stroke_linejoin: "round",
                    path { d: icon_path(row.kind) }
                }
                div { class: "cmd-main",
                    div { class: "cmd-title",
                        Highlighted { text: row.title.clone(), ranges: row.title_highlights.clone() }
                    }
                    if let Some(id_text) = row.id_text.clone() {
                        div { class: "cmd-id",
                            Highlighted {
                                text: id_text,
                                ranges: row.id_highlight.into_iter().collect::<Vec<_>>(),
                            }
                        }
                    }
                    if let Some(subtitle) = subtitle {
                        div { class: "cmd-sub", "{subtitle}" }
                    }
                }
                if let Some(open_tab) = &row.open_tab {
                    span { class: "cmd-open-tab", "{open_tab.label}" }
                }
                if let (Some(status), Some(tone)) = (row.status.clone(), row.status_tone) {
                    Pill { label: status, tone }
                }
                if let Some(hint) = row.shortcut_hint.clone() {
                    kbd { class: "cmd-hint", {crate::theme_picker::chord_hint(&hint)} }
                }
            }
        }
    }
}

#[component]
fn Group(group: CommanderGroupView, selected: Option<String>) -> Element {
    rsx! {
        section { class: "cmd-group",
            h3 { class: "cmd-heading", "{group.title}" }
            ul { role: "presentation",
                for row in group.rows.iter() {
                    Row {
                        key: "{row.id}",
                        row: row.clone(),
                        selected: selected.as_deref() == Some(row.id.as_str()),
                    }
                }
            }
        }
    }
}

/// The open palette over a dimmed backdrop.
#[component]
pub fn Commander(view: CommanderView) -> Element {
    let rows: Vec<String> = view
        .groups
        .iter()
        .flat_map(|g| g.rows.iter().map(|r| r.id.clone()))
        .collect();
    // Also keyed on the rows: results arriving rebuild the list and the selected row can move.
    let selected = (view.selected.clone(), rows.clone());
    use_effect(use_reactive!(|selected| {
        let _ = &selected;
        document::eval(SCROLL_SELECTED);
    }));
    rsx! {
        div { class: "cmd-overlay",
            div { class: "cmd-backdrop", onclick: move |_| send(Intent::CloseCommander) }
            div { class: "cmd-panel", role: "dialog", aria_label: "Commander",
                div { class: "cmd-search",
                    input {
                        class: "cmd-input",
                        r#type: "text",
                        placeholder: "Type a command, search, or paste an id",
                        spellcheck: "false",
                        autocomplete: "off",
                        // Uncontrolled: the view lags typing by a frame, and re-setting the value would move the caret.
                        initial_value: "{view.query}",
                        onmounted: move |e| async move {
                            let _ = e.set_focus(true).await;
                        },
                        oninput: move |e| send(Intent::SetCommanderQuery { query: e.value() }),
                        onkeydown: move |e| {
                            let modifiers = e.modifiers();
                            let command = modifiers.meta() || modifiers.ctrl();
                            let key = e.key();
                            match key {
                                Key::ArrowDown => {
                                    e.prevent_default();
                                    send(Intent::MoveCommanderSelection { delta: 1 });
                                }
                                Key::ArrowUp => {
                                    e.prevent_default();
                                    send(Intent::MoveCommanderSelection { delta: -1 });
                                }
                                Key::Enter if !e.is_composing() => {
                                    e.prevent_default();
                                    if wants_new_window(modifiers) {
                                        send(Intent::ActivateCommanderSelectionInNewWindow);
                                    } else if wants_new_tab(modifiers) {
                                        send(Intent::ActivateCommanderSelectionInNewTab);
                                    } else {
                                        send(Intent::ActivateCommanderSelection);
                                    }
                                }
                                Key::Escape => {
                                    e.prevent_default();
                                    send(Intent::CloseCommander);
                                }
                                Key::Character(ref text) if modifiers.ctrl() && !modifiers.meta() && text.eq_ignore_ascii_case("n") => {
                                    e.prevent_default();
                                    send(Intent::MoveCommanderSelection { delta: 1 });
                                }
                                Key::Character(ref text) if modifiers.ctrl() && !modifiers.meta() && text.eq_ignore_ascii_case("p") => {
                                    e.prevent_default();
                                    send(Intent::MoveCommanderSelection { delta: -1 });
                                }
                                Key::Character(ref text) if command => {
                                    let nth = text.parse::<usize>().ok().filter(|n| (1..=9).contains(n));
                                    if let Some(row_id) = nth.and_then(|n| rows.get(n - 1)) {
                                        e.prevent_default();
                                        send(Intent::ActivateCommanderRow { row_id: row_id.clone() });
                                    }
                                }
                                _ => {}
                            }
                        },
                    }
                    if view.id_lookup_pending {
                        span { class: "spinner", "Finding ids…" }
                    }
                    if view.search_pending {
                        span { class: "spinner", "Searching…" }
                    }
                }
                div { class: "cmd-list", role: "listbox",
                    for group in view.groups.iter() {
                        Group {
                            key: "{group.title}",
                            group: group.clone(),
                            selected: view.selected.clone(),
                        }
                    }
                }
                div { class: "cmd-footer",
                    div { class: "cmd-keys",
                        for hint in view.hints.iter() {
                            span { key: "{hint.keys}",
                                kbd { class: "cmd-kbd", "{platform_keys(&hint.keys)}" }
                                " {hint.label}"
                            }
                        }
                    }
                    if view.stale {
                        div { "OpenThrottle is not connected. Commands still work; lookups are skipped." }
                    }
                    if let Some(note) = &view.search_mode_note {
                        div { "{note}" }
                    }
                    if let Some(model) = &view.model_download {
                        ModelDownloadNotice { view: model.clone() }
                    }
                }
            }
        }
    }
}
