//! Change theme (plan 01a2c5ba decision 13): a small picker over the screen that previews each
//! theme on the whole app as it is highlighted. What it lists and keeps is app-core's
//! [`ThemePicker`]; whether it is open is `AppView::theme_picker`.
//!
//! It is also the way out of a theme that hides the app: while [`Previewing`] is set the page
//! leaves out custom CSS (see [`crate::use_appearance`]), and nothing previewed is saved. However it
//! closes (Esc, a click outside, ⌘K, the chord again), a theme that was not kept is put back.

use dioxus::prelude::*;
use ot_app_core::theme_picker::{ThemePicker as Picker, ThemePickerRow};
use ot_app_core::{AppearancePrefs, Intent};

use crate::appearance::{Previewing, SystemDark, Themes, catalogue, update};
use crate::commander::platform_keys;
use crate::common::send;

/// Focuses the filter, remembering what had the keyboard: a terminal or the composer gets it back.
/// A theme's CSS goes first: nothing on a page it hides can take the keyboard, and the effect that
/// leaves it out runs later. Opened with a finger the panel is focused, not the filter, whose on-screen
/// keyboard would cover the themes.
const TAKE_FOCUS: &str = r"
const css = document.getElementById('ot-theme-css');
if (css) css.textContent = '';
const tapped = window.otThemePickerTapped && matchMedia('(pointer: coarse)').matches;
window.otThemePickerTapped = false;
const input = document.getElementById(tapped ? 'theme-picker-panel' : 'theme-picker-filter');
if (input && document.activeElement !== input) {
  window.otThemePickerFrom = document.activeElement;
  input.focus();
}
";

/// Gives the keyboard back once the picker is off the page, unless something took it meanwhile
/// (the commander, when ⌘K closed the picker).
const RETURN_FOCUS: &str = r"
const from = window.otThemePickerFrom;
window.otThemePickerFrom = null;
requestAnimationFrame(() => requestAnimationFrame(() => {
  const active = document.activeElement;
  if (from && from.isConnected && (!active || active === document.body)) from.focus();
}));
";

const SCROLL_HIGHLIGHTED: &str = r"
requestAnimationFrame(() => requestAnimationFrame(() => {
  const row = document.querySelector('.theme-picker .cmd-row.selected');
  if (row) row.scrollIntoView({ block: 'nearest' });
}));
";

fn row_id(theme: &str) -> String {
    format!("theme-pick-{theme}")
}

#[component]
pub(crate) fn ThemePicker() -> Element {
    // Provided together by `use_appearance`; without it there is no appearance to change.
    let (Some(appearance), Some(previewing), Some(system_dark)) = (
        try_use_context::<Signal<AppearancePrefs>>(),
        try_use_context::<Previewing>(),
        try_use_context::<SystemDark>(),
    ) else {
        return rsx! {};
    };
    rsx! {
        OpenPicker { appearance, previewing, system_dark }
    }
}

#[component]
fn OpenPicker(
    appearance: Signal<AppearancePrefs>,
    previewing: Previewing,
    system_dark: SystemDark,
) -> Element {
    let mut picker = use_signal(|| {
        let prefs = appearance.peek();
        let side = prefs.scheme.side(*system_dark.0.peek());
        Picker::open(&prefs, &catalogue(), side)
    });
    let mut kept = use_signal(|| false);
    // Before the first preview, so that none is saved.
    use_hook(move || {
        let mut previewing = previewing;
        previewing.0.set(true);
        if let Some(Themes {
            editing,
            mut css_paused,
            ..
        }) = try_consume_context::<Themes>()
            && *editing.peek()
        {
            css_paused.set(true);
        }
    });
    use_drop(move || {
        let (mut appearance, mut previewing) = (appearance, previewing);
        if !*kept.peek()
            && let Ok(mut prefs) = appearance.try_write()
        {
            *prefs = picker.peek().restore(prefs.clone());
        }
        // The app itself may be going away, and its signals with it.
        if let Ok(mut previewing) = previewing.0.try_write() {
            *previewing = false;
        }
        document::eval(RETURN_FOCUS);
    });
    // The side on screen follows the scheme and the system while the picker is open.
    let side = use_memo(move || appearance.read().scheme.side(system_dark.0()));
    use_effect(move || {
        let side = side();
        picker.write().set_side(&catalogue(), side);
    });
    use_effect(move || {
        let picker = picker();
        update(appearance, |prefs| picker.preview(prefs, &catalogue()));
        document::eval(SCROLL_HIGHLIGHTED);
    });
    let mut keep = move |both: bool| {
        let chosen = picker
            .peek()
            .keep(appearance.peek().clone(), &catalogue(), both);
        if let Some(chosen) = chosen {
            kept.set(true);
            update(appearance, |_| chosen);
            send(Intent::CloseThemePicker);
        }
    };
    let view = picker.read().view(&catalogue());
    let highlighted = view
        .rows
        .iter()
        .find(|row| row.highlighted)
        .map(|row| row_id(&row.id));
    rsx! {
        div { class: "cmd-overlay theme-picker",
            // No scrim: the screen behind is the preview.
            div { class: "theme-picker-outside", onclick: move |_| send(Intent::CloseThemePicker) }
            div {
                id: "theme-picker-panel",
                class: "cmd-panel",
                tabindex: "-1",
                role: "dialog",
                aria_modal: "true",
                aria_label: "Change theme",
                onkeydown: move |e| {
                    match e.key() {
                        Key::ArrowDown => {
                            e.prevent_default();
                            picker.write().step(&catalogue(), 1);
                        }
                        Key::ArrowUp => {
                            e.prevent_default();
                            picker.write().step(&catalogue(), -1);
                        }
                        Key::Escape => {
                            e.prevent_default();
                            e.stop_propagation();
                            send(Intent::CloseThemePicker);
                        }
                        _ => {}
                    }
                },
                div { class: "cmd-search",
                    input {
                        id: "theme-picker-filter",
                        class: "cmd-input",
                        r#type: "text",
                        role: "combobox",
                        aria_label: "{view.placeholder}",
                        aria_expanded: "true",
                        aria_controls: "theme-picker-list",
                        aria_activedescendant: highlighted,
                        placeholder: "{view.placeholder}",
                        spellcheck: "false",
                        autocomplete: "off",
                        onmounted: move |_| {
                            document::eval(TAKE_FOCUS);
                        },
                        oninput: move |e| picker.write().set_query(&catalogue(), &e.value()),
                        // Only here: Return on a button presses that button.
                        onkeydown: move |e| {
                            if e.key() == Key::Enter && !e.is_composing() {
                                e.prevent_default();
                                keep(e.modifiers().shift());
                            }
                        },
                    }
                }
                div { id: "theme-picker-list", class: "cmd-list", role: "listbox", aria_label: "Themes",
                    for row in view.rows {
                        PickerRow {
                            key: "{row.id}",
                            row,
                            onpick: move |id: String| picker.write().highlight(&catalogue(), &id),
                        }
                    }
                    if let Some(empty) = view.empty {
                        div { class: "theme-picker-empty", role: "status", "{empty}" }
                    }
                }
                div { class: "cmd-footer theme-picker-actions",
                    button {
                        r#type: "button",
                        class: "theme-picker-action",
                        disabled: !view.can_keep,
                        onclick: move |_| keep(false),
                        kbd { class: "cmd-kbd", "\u{21b5}" }
                        " {view.keep_label}"
                    }
                    button {
                        r#type: "button",
                        class: "theme-picker-action",
                        disabled: !view.can_keep,
                        onclick: move |_| keep(true),
                        kbd { class: "cmd-kbd", "\u{21e7}\u{21b5}" }
                        " {view.keep_both_label}"
                    }
                    button {
                        r#type: "button",
                        class: "theme-picker-action",
                        onclick: move |_| send(Intent::CloseThemePicker),
                        kbd { class: "cmd-kbd", "Esc" }
                        " Cancel"
                    }
                }
            }
        }
    }
}

#[component]
fn PickerRow(row: ThemePickerRow, onpick: EventHandler<String>) -> Element {
    let id = row.id.clone();
    let fill = |index: usize| {
        row.colors
            .get(index)
            .map(|hex| format!("background: {hex};"))
            .unwrap_or_default()
    };
    rsx! {
        div {
            id: row_id(&row.id),
            class: if row.highlighted { "cmd-row selected" } else { "cmd-row" },
            role: "option",
            aria_selected: "{row.highlighted}",
            // The filter keeps the keyboard.
            onmousedown: move |e| e.prevent_default(),
            onclick: move |_| onpick.call(id.clone()),
            // Surface, then text, active and success tones on it.
            span { class: "theme-swatch", style: fill(0), aria_hidden: "true",
                for index in 2..5 {
                    span { key: "{index}", style: fill(index) }
                }
            }
            span { class: "cmd-main", "{row.label}" }
            if let Some(machine) = &row.machine {
                span { class: "cmd-hint", "From {machine}" }
            }
            if row.in_use {
                span { class: "cmd-hint", "In use" }
            }
        }
    }
}

/// "⌥⌘A" as this platform writes it, for a palette row's hint. Only chords that begin with ⌥: the
/// others are drawn as app-core words them.
pub(crate) fn chord_hint(hint: &str) -> String {
    if hint.starts_with('\u{2325}') {
        platform_keys(hint)
    } else {
        hint.to_owned()
    }
}
