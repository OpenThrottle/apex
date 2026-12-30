//! The theme editor, in place of Settings › Appearance's sections while a theme is edited. What it
//! lists and what it does to the app is app-core's [`ThemeDraft`]; the draft is held by
//! [`Themes`], which [`crate::appearance::drawn_in`] draws the app in while this is on screen.
//!
//! Leaving the page puts the app back and keeps the edits for the way back; Cancel drops them.

use dioxus::prelude::*;
use ot_app_core::Tone;
use ot_app_core::theme_editor::{
    ColorGroupView, ColorKey, ColorRowView, THEME_NAME_MAX, ThemeDraft, color_from_text,
};
use ot_app_core::themes::Color;

use crate::appearance::{AppearancePrefs, Themes, update};
use crate::common::Banner;
use crate::settings_rows::{PlainRow, SettingsSection};
use crate::theme_image::ImageSection;

/// `preview` is the page's own Preview card.
#[component]
pub(crate) fn ThemeEditor(
    themes: Themes,
    appearance: Signal<AppearancePrefs>,
    preview: Element,
) -> Element {
    let mut draft = themes.draft;
    let mut error = use_signal(|| None::<String>);
    use_hook(move || {
        let mut editing = themes.editing;
        editing.set(true);
        let mut paused = themes.css_paused;
        paused.set(false);
        document::eval("document.querySelector('.screen.settings')?.scrollTo(0, 0);");
    });
    use_drop(move || {
        let mut editing = themes.editing;
        // The window itself may be going away, and its signals with it.
        if let Ok(mut editing) = editing.try_write() {
            *editing = false;
        }
    });
    let Some(view) = draft.read().as_ref().map(|d| d.view(&appearance.read())) else {
        return rsx! {};
    };
    let mut change = move |edit: &dyn Fn(&mut ThemeDraft)| {
        if let Some(draft) = draft.write().as_mut() {
            edit(draft);
        }
    };
    let save = move |_| {
        let Some(edited) = draft.peek().clone() else {
            return;
        };
        match themes
            .library()
            .save_with_image(edited.id(), &edited.theme(), edited.image())
        {
            Ok((library, id)) => {
                themes.set_library(library);
                update(appearance, |prefs| edited.chosen(prefs, &id));
                draft.set(None);
            }
            Err(reason) => error.set(Some(reason)),
        }
    };
    let two_sides = view.sides.iter().all(|side| side.on);
    rsx! {
        div { class: "ws-page appearance-page theme-editor",
            SettingsSection {
                title: view.title.clone(),
                description: "The app is drawn in this theme while you edit it.".to_owned(),
                PlainRow {
                    id: "te-name",
                    label: "Name",
                    description: view.name_problem.clone().unwrap_or_default(),
                    input {
                        id: "te-name-field",
                        r#type: "text",
                        class: "field ws-input",
                        value: "{view.name}",
                        maxlength: "{THEME_NAME_MAX}",
                        spellcheck: false,
                        autocomplete: "off",
                        aria_labelledby: "te-name-title",
                        aria_invalid: "{view.name_problem.is_some()}",
                        onmounted: move |event| async move {
                            let _ = event.set_focus(true).await;
                        },
                        oninput: move |event| {
                            let name = event.value();
                            change(&|draft| draft.set_name(&name));
                        },
                    }
                }
                for side in view.sides.iter() {
                    {
                        let which = side.side;
                        rsx! {
                            PlainRow {
                                key: "{side.label}",
                                id: format!("te-has-{}", side.label.to_lowercase()),
                                label: format!("{} colors", side.label),
                                description: if side.can_switch {
                                    format!("Lets the theme be used for {}.", side.label.to_lowercase())
                                } else {
                                    "A theme needs light colors, dark colors or both.".to_owned()
                                },
                                input {
                                    r#type: "checkbox",
                                    class: "ws-switch",
                                    role: "switch",
                                    checked: side.on,
                                    "data-has-side": "{side.label.to_lowercase()}",
                                    aria_checked: "{side.on}",
                                    aria_labelledby: "te-has-{side.label.to_lowercase()}-title",
                                    disabled: !side.can_switch,
                                    onchange: move |event| {
                                        let on = event.checked();
                                        change(&|draft| draft.switch_side(which, on));
                                    },
                                }
                            }
                        }
                    }
                }
                if two_sides {
                    PlainRow {
                        id: "te-side",
                        label: "Colors to edit",
                        description: "The app switches with it.",
                        div { class: "segmented", role: "group", aria_labelledby: "te-side-title",
                            for side in view.sides.iter() {
                                {
                                    let which = side.side;
                                    rsx! {
                                        button {
                                            key: "{side.label}",
                                            r#type: "button",
                                            class: if side.selected { "seg selected" } else { "seg" },
                                            "data-edit-side": "{side.label.to_lowercase()}",
                                            aria_pressed: "{side.selected}",
                                            onclick: move |_| change(&|draft| draft.select_side(which)),
                                            "{side.label}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(note) = &view.accent_note {
                    div { class: "ws-note theme-accent-note", "{note}" }
                }
            }
            ImageSection { image: view.image.clone(), draft }
            {preview}
            for group in view.groups.iter().cloned() {
                ColorGroup {
                    key: "{group.title}",
                    group,
                    oncolor: move |(key, color): (ColorKey, Color)| change(&|draft| draft.set_color(key, color)),
                    onreset: move |key: ColorKey| {
                        if let ColorKey::Syntax(part) = key {
                            change(&|draft| draft.reset_syntax(part));
                        }
                    },
                }
            }
            SettingsSection {
                title: "Custom CSS",
                description: "Changes the app\u{2019}s own page, not visuals or the terminal\u{2019}s text. It cannot load files.".to_owned(),
                div { class: "theme-css",
                    if (themes.css_paused)() {
                        div { class: "ws-note theme-css-paused", role: "status",
                            "The CSS is off since you opened the theme picker."
                            button {
                                r#type: "button",
                                class: "link theme-css-resume",
                                onclick: move |_| {
                                    let mut paused = themes.css_paused;
                                    paused.set(false);
                                },
                                "Turn it on"
                            }
                        }
                    }
                    textarea {
                        id: "te-css-text",
                        class: "field mono theme-css-text",
                        rows: "8",
                        // Set once: what is typed is the text, and a write back would move the caret.
                        initial_value: "{view.css}",
                        placeholder: "[data-slot=\"header\"] {{ border-bottom-width: 2px; }}",
                        spellcheck: false,
                        autocomplete: "off",
                        autocapitalize: "off",
                        aria_label: "Custom CSS",
                        aria_invalid: "{view.css_problem.is_some()}",
                        aria_describedby: "te-css-help",
                        oninput: move |event| {
                            let css = event.value();
                            change(&|draft| draft.set_css(&css));
                        },
                    }
                    if let Some(problem) = &view.css_problem {
                        div { class: "theme-color-warning theme-css-problem", role: "alert", "{problem}" }
                    }
                    div { id: "te-css-help", class: "ws-row-desc",
                        "If it hides something you need, press {crate::commander::platform_keys(\"\u{2325}\u{2318}A\")}: the theme picker opens without it."
                        if cfg!(target_os = "ios") {
                            " Without a keyboard, close the app and open it again: changes you have not saved are gone."
                        }
                    }
                }
            }
            div { class: "theme-editor-foot",
                if let Some(error) = error() {
                    Banner { text: error, tone: Tone::Danger }
                }
                div { class: "theme-editor-actions",
                    span { class: "theme-editor-status", role: "status",
                        if let Some(hard) = &view.hard_to_read {
                            "{hard}"
                        }
                    }
                    button {
                        r#type: "button",
                        class: "btn theme-editor-cancel",
                        "data-slot": "button",
                        onclick: move |_| draft.set(None),
                        "Cancel"
                    }
                    button {
                        r#type: "button",
                        class: "btn primary theme-editor-save",
                        "data-slot": "button",
                        disabled: !view.can_save,
                        onclick: save,
                        "Save theme"
                    }
                }
            }
        }
    }
}

#[component]
fn ColorGroup(
    group: ColorGroupView,
    oncolor: EventHandler<(ColorKey, Color)>,
    onreset: EventHandler<ColorKey>,
) -> Element {
    rsx! {
        SettingsSection { title: group.title.clone(), description: group.help.clone(),
            for row in group.rows {
                ColorRow { key: "{row.id}", row, oncolor, onreset }
            }
        }
    }
}

#[component]
fn ColorRow(
    row: ColorRowView,
    oncolor: EventHandler<(ColorKey, Color)>,
    onreset: EventHandler<ColorKey>,
) -> Element {
    let key = row.key;
    let id = format!("te-{}", row.id);
    let value = row.value.clone();
    // What is typed, which is not a colour until it is whole.
    let mut text = use_signal(|| value.clone());
    use_effect(use_reactive!(|value| {
        if color_from_text(&text.peek()) != color_from_text(&value) {
            text.set(value);
        }
    }));
    let resets = matches!(key, ColorKey::Syntax(_)) && row.borrowed.is_none();
    let shown = row.value.clone();
    rsx! {
        div { class: "ws-row theme-color", "data-row": "{id}",
            div { class: "ws-row-text",
                div { id: "{id}-title", class: "ws-row-title", "{row.label}" }
                if let Some(borrowed) = &row.borrowed {
                    div { class: "ws-row-desc", "{borrowed}" }
                }
                if let Some(warning) = &row.warning {
                    div { id: "{id}-warning", class: "theme-color-warning", "{warning}" }
                }
                if resets {
                    div { class: "ws-row-meta",
                        button {
                            r#type: "button",
                            class: "ws-reset",
                            aria_describedby: "{id}-title",
                            onclick: move |_| onreset.call(key),
                            "Reset"
                        }
                    }
                }
            }
            div { class: "ws-inline",
                input {
                    r#type: "color",
                    class: "ap-color",
                    value: "{row.value}",
                    aria_labelledby: "{id}-title",
                    oninput: move |event| {
                        if let Some(color) = color_from_text(&event.value()) {
                            oncolor.call((key, color));
                        }
                    },
                }
                input {
                    id: "{id}-hex",
                    r#type: "text",
                    class: "field ws-input theme-color-hex",
                    value: "{text}",
                    maxlength: "7",
                    spellcheck: false,
                    autocomplete: "off",
                    aria_label: "{row.label}, as hex",
                    aria_invalid: "{color_from_text(&text.read()).is_none()}",
                    aria_describedby: row.warning.is_some().then(|| format!("{id}-warning")),
                    oninput: move |event| {
                        text.set(event.value());
                        if let Some(color) = color_from_text(&event.value()) {
                            oncolor.call((key, color));
                        }
                    },
                    // Half a colour goes back to the one in force.
                    onblur: move |_| text.set(shown.clone()),
                }
            }
        }
    }
}
