//! Import theme on Settings › Appearance: choose files or paste JSON, then see each theme as it will
//! be saved. What is read, asked and written is app-core's [`ThemeImport`].

use dioxus::prelude::*;
use ot_app_core::Tone;
use ot_app_core::theme_import::{
    ImportKey, ImportProblem, ImportSource, ImportedThemeView, ThemeImport,
};
use ot_app_core::themes::{ImportError, MAX_IMPORT_BYTES};

use crate::appearance::{AppearancePrefs, Themes, update};
use crate::common::{Banner, Modal};
use crate::file_pick::{FilePick, PickError, PickedFile};
use crate::theme_cards::ThemeWindow;

/// The chosen files as the import reads them; one that cannot be read says why in its place.
fn sources(files: Vec<PickedFile>) -> Vec<ImportSource> {
    files
        .into_iter()
        .map(|file| ImportSource {
            file: Some(file.name),
            text: match file.bytes {
                Ok(bytes) => String::from_utf8(bytes)
                    .map_err(|_| "This is not a theme: it is not a text file.".to_owned()),
                Err(PickError::TooLarge(size)) => Err(ImportError::TooLarge(size).to_string()),
                Err(PickError::Unreadable(why)) => {
                    Err(format!("The file could not be read: {why}"))
                }
            },
        })
        .collect()
}

#[component]
pub(crate) fn ImportThemes(
    themes: Themes,
    appearance: Signal<AppearancePrefs>,
    onclose: EventHandler<()>,
) -> Element {
    let mut text = use_signal(String::new);
    // What was read last, which is shown once a theme came out of it.
    let mut import = use_signal(|| None::<ThemeImport>);
    let mut error = use_signal(|| None::<String>);
    let mut read = move |sources| {
        error.set(None);
        import.set(Some(ThemeImport::read(sources)));
    };
    let mut change = move |edit: &dyn Fn(&mut ThemeImport)| {
        if let Some(import) = import.write().as_mut() {
            edit(import);
        }
    };
    let library = themes.library();
    let shown = import
        .read()
        .as_ref()
        .filter(|import| !import.is_empty())
        .map(|import| import.view(&library));
    let Some(view) = shown else {
        let problems = import
            .read()
            .as_ref()
            .map(|import| import.problems().to_vec())
            .unwrap_or_default();
        let blank = text.read().trim().is_empty();
        return rsx! {
            Modal {
                title: "Import theme",
                focus: ".theme-import-text".to_owned(),
                onclose,
                footer: rsx! {
                    span { class: "spacer" }
                    button {
                        r#type: "button",
                        class: "btn theme-import-cancel",
                        "data-slot": "button",
                        onclick: move |_| onclose.call(()),
                        "Cancel"
                    }
                    button {
                        r#type: "button",
                        class: "btn primary theme-import-read",
                        "data-slot": "button",
                        disabled: blank,
                        onclick: move |_| {
                            let pasted = text.peek().clone();
                            read(vec![ImportSource { file: None, text: Ok(pasted) }]);
                        },
                        "Preview"
                    }
                },
                div { class: "theme-import-step",
                    p {
                        "Choose OpenThrottle, T3 Code or VS Code color themes, or paste one below. You see each theme before it is saved. "
                        "A light and a dark file of the same theme can be imported as one."
                    }
                    // A form, because the files of an input outside one do not reach the app.
                    form { onsubmit: move |event| event.prevent_default(),
                        label { class: "btn file", "data-slot": "button",
                            "Choose files…"
                            FilePick {
                                id: "theme-import-files",
                                name: "themes",
                                class: "theme-import-files",
                                accept: ".json,.jsonc",
                                multiple: true,
                                limit: MAX_IMPORT_BYTES,
                                onpick: move |files| read(sources(files)),
                            }
                        }
                    }
                    textarea {
                        class: "field theme-import-text",
                        aria_label: "Theme JSON",
                        placeholder: "Paste a theme's JSON",
                        spellcheck: false,
                        autocomplete: "off",
                        value: "{text}",
                        oninput: move |event| {
                            text.set(event.value());
                            import.set(None);
                        },
                    }
                    Problems { problems }
                }
            }
        };
    };
    let save = move |_| {
        let Some(mut edited) = import.peek().clone() else {
            return;
        };
        let saved = edited.save(&themes.peek_library(), appearance.peek().clone());
        themes.set_library(saved.library);
        update(appearance, |_| saved.prefs);
        match saved.error {
            None => onclose.call(()),
            Some(reason) => {
                import.set(Some(edited));
                error.set(Some(reason));
            }
        }
    };
    rsx! {
        Modal {
            title: "Import theme",
            focus: ".theme-import-save".to_owned(),
            onclose,
            footer: rsx! {
                button {
                    r#type: "button",
                    class: "btn theme-import-back",
                    "data-slot": "button",
                    onclick: move |_| {
                        error.set(None);
                        import.set(None);
                    },
                    "Back"
                }
                span { class: "spacer" }
                button {
                    r#type: "button",
                    class: "btn theme-import-cancel",
                    "data-slot": "button",
                    onclick: move |_| onclose.call(()),
                    "Cancel"
                }
                button {
                    r#type: "button",
                    class: "btn primary theme-import-save",
                    "data-slot": "button",
                    onclick: save,
                    "{view.save_label}"
                }
            },
            div { class: "theme-import-step",
                for pair in view.pairs {
                    div { key: "{pair.index}", class: "theme-import-pair",
                        span { id: "theme-pair-{pair.index}", "{pair.question}" }
                        div {
                            class: "segmented",
                            role: "group",
                            aria_labelledby: "theme-pair-{pair.index}",
                            for (joined, label) in [(true, "One theme"), (false, "Two themes")] {
                                button {
                                    key: "{label}",
                                    r#type: "button",
                                    class: if pair.joined == joined { "seg selected" } else { "seg" },
                                    "data-join": "{joined}",
                                    aria_pressed: "{pair.joined == joined}",
                                    onclick: move |_| change(&|import| import.join(pair.index, joined)),
                                    "{label}"
                                }
                            }
                        }
                    }
                }
                for theme in view.themes {
                    ImportedTheme {
                        key: "{theme.key:?}",
                        theme,
                        onreplace: move |(key, replace): (ImportKey, bool)| {
                            change(&|import| import.set_replace(key, replace));
                        },
                    }
                }
                Problems { problems: view.problems }
                if let Some(error) = error() {
                    Banner { text: error, tone: Tone::Danger }
                }
            }
        }
    }
}

#[component]
fn ImportedTheme(theme: ImportedThemeView, onreplace: EventHandler<(ImportKey, bool)>) -> Element {
    let key = theme.key;
    rsx! {
        div { class: "theme-import-item", role: "group", aria_label: "{theme.name}",
            div { class: "theme-import-windows",
                for colors in [theme.light, theme.dark] {
                    if !colors.is_empty() {
                        ThemeWindow { colors }
                    }
                }
            }
            div { class: "theme-import-about",
                div { class: "theme-import-name", "{theme.name}" }
                div { class: "theme-import-detail", "{theme.detail}" }
                for note in theme.notes {
                    div { key: "{note}", class: "theme-import-note", "{note}" }
                }
                if let Some(conflict) = theme.conflict {
                    div { class: "theme-import-conflict", role: "status", "{conflict.text}" }
                    if conflict.can_replace {
                        div {
                            class: "segmented",
                            role: "group",
                            aria_label: "A theme with this name exists",
                            for (replace, label) in [(false, "Keep both"), (true, "Replace")] {
                                button {
                                    key: "{label}",
                                    r#type: "button",
                                    class: if conflict.replaces == replace { "seg selected" } else { "seg" },
                                    "data-replace": "{replace}",
                                    aria_pressed: "{conflict.replaces == replace}",
                                    onclick: move |_| onreplace.call((key, replace)),
                                    "{label}"
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The files, or the pasted text, that gave no theme.
#[component]
fn Problems(problems: Vec<ImportProblem>) -> Element {
    rsx! {
        for (index, problem) in problems.into_iter().enumerate() {
            div { key: "{index}", role: "alert",
                Banner {
                    text: match problem.file {
                        Some(file) => format!("{file}: {}", problem.error),
                        None => problem.error,
                    },
                    tone: Tone::Danger,
                }
            }
        }
    }
}
