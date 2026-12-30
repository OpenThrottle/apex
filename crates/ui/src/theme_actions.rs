//! What can be done with a theme of Settings › Appearance besides using it: the ⋯ menu of its card
//! (Edit, Duplicate, Export, Copy JSON, Delete), the question before one is deleted, and the files of
//! the themes folder that are not themes.

use dioxus::prelude::*;
use ot_app_core::theme_editor::{ThemeDraft, export_file_name};
use ot_app_core::theme_library::{BrokenTheme, THEMES_FOLDER};
use ot_app_core::{Intent, Tone};

use crate::appearance::{AppearancePrefs, SystemDark, Themes, catalogue, update};
use crate::chat_list::ICON_MORE;
use crate::common::{Banner, Icon, Modal, copy, send};
use crate::open_in_tab::{ContextMenu, return_focus};

/// An item of a card's menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ThemeAction {
    Edit,
    Duplicate,
    Export,
    CopyJson,
    Delete,
}

impl ThemeAction {
    const ALL: [Self; 5] = [
        Self::Edit,
        Self::Duplicate,
        Self::Export,
        Self::CopyJson,
        Self::Delete,
    ];

    /// `image`: the theme has a background image, which its JSON does not hold.
    /// `held_css`: its CSS waits for the user, so a copy goes without it.
    const fn label(self, image: bool, held_css: bool) -> &'static str {
        match self {
            Self::Duplicate if held_css => "Duplicate without its CSS",
            Self::Export if image => "Export without the image…",
            Self::CopyJson if image => "Copy JSON without the image",
            Self::Edit => "Edit",
            Self::Duplicate => "Duplicate",
            Self::Export => "Export…",
            Self::CopyJson => "Copy JSON",
            Self::Delete => "Delete…",
        }
    }

    /// A built-in theme can only be copied from.
    const fn needs_own(self) -> bool {
        matches!(self, Self::Edit | Self::Delete)
    }
}

/// The ⋯ button of a theme's card.
#[component]
pub(crate) fn ThemeMenu(
    id: String,
    label: String,
    own: bool,
    image: bool,
    held_css: bool,
    onaction: EventHandler<ThemeAction>,
) -> Element {
    // Where the menu is open, in the window.
    let mut open = use_signal(|| None::<(f64, f64)>);
    // An id is a slug, so it cannot end the selector or the script.
    let find = format!(
        "const button = document.querySelector('.theme-menu-btn[data-theme-id=\"{id}\"]');
         window.__otMenuReturn = button;
         const at = button.getBoundingClientRect();
         dioxus.send([at.left, at.bottom]);"
    );
    let mut close = move |()| {
        open.set(None);
        return_focus();
    };
    rsx! {
        button {
            r#type: "button",
            class: "icon-btn theme-menu-btn",
            "data-theme-id": "{id}",
            aria_haspopup: "menu",
            aria_expanded: "{open().is_some()}",
            aria_label: "Actions for {label}",
            "data-tip": "Actions",
            onclick: move |_| {
                let mut found = document::eval(&find);
                async move {
                    if let Ok(at) = found.recv::<(f64, f64)>().await {
                        open.set(Some(at));
                    }
                }
            },
            Icon { d: ICON_MORE }
        }
        if let Some((x, y)) = open() {
            ContextMenu { x, y, on_close: close,
                for action in ThemeAction::ALL.into_iter().filter(|action| own || !action.needs_own()) {
                    button {
                        key: "{action.label(image, held_css)}",
                        r#type: "button",
                        role: "menuitem",
                        class: if action == ThemeAction::Delete { "danger" },
                        onclick: move |_| {
                            close(());
                            onaction.call(action);
                        },
                        span { class: "menu-label", "{action.label(image, held_css)}" }
                    }
                }
            }
        }
    }
}

/// Carries out `action` on the theme `id`; `deleting` is where Delete asks first.
pub(crate) fn act(
    id: &str,
    action: ThemeAction,
    appearance: Signal<AppearancePrefs>,
    mut themes: Themes,
    system_dark: SystemDark,
    mut deleting: Signal<Option<String>>,
) {
    let side = appearance.peek().scheme.side(*system_dark.0.peek());
    let catalogue = catalogue();
    let Some(theme) = catalogue.get(id) else {
        return;
    };
    match action {
        ThemeAction::Edit => {
            if let Some(own) = themes.library().get(id) {
                themes.draft.set(Some(ThemeDraft::edit(own, side)));
            }
        }
        ThemeAction::Duplicate => {
            // A copy is the user's own, whose CSS applies at once: what they have not allowed stays out.
            let allowed = match appearance.peek().held_css(theme) {
                Some(_) => theme.without_css(),
                None => theme.clone(),
            };
            themes
                .draft
                .set(Some(ThemeDraft::duplicate(&allowed, &catalogue, side)));
        }
        ThemeAction::Export | ThemeAction::CopyJson => match theme.theme().to_json() {
            Ok(text) if action == ThemeAction::Export => send(Intent::SaveTextFile {
                name: export_file_name(theme.theme()),
                text,
            }),
            Ok(text) => copy(&text, "theme JSON"),
            // Every theme of the catalogue was read from such a file.
            Err(err) => eprintln!("ot-app: cannot export the theme {id}: {err}"),
        },
        ThemeAction::Delete => deleting.set(Some(id.to_owned())),
    }
}

/// Asks before the theme `id` is deleted.
#[component]
pub(crate) fn DeleteTheme(id: String, onclose: EventHandler<()>) -> Element {
    let mut error = use_signal(|| None::<String>);
    let (Some(themes), Some(appearance)) = (
        try_use_context::<Themes>(),
        try_use_context::<Signal<AppearancePrefs>>(),
    ) else {
        return rsx! {};
    };
    let library = themes.library();
    let Some(own) = library.get(&id) else {
        // Another window deleted it first.
        return rsx! {
            Modal {
                title: "Delete theme",
                small: true,
                onclose,
                footer: rsx! {
                    span { class: "spacer" }
                    button { class: "btn", "data-slot": "button", onclick: move |_| onclose.call(()), "Close" }
                },
                p { "This theme is already deleted." }
            }
        };
    };
    let name = own.theme.name.clone();
    let in_use = {
        let prefs = appearance.read();
        prefs.light_theme == id || prefs.dark_theme == id
    };
    rsx! {
        Modal {
            title: "Delete {name}?",
            small: true,
            focus: ".theme-delete-cancel".to_owned(),
            onclose,
            footer: rsx! {
                span { class: "spacer" }
                button {
                    r#type: "button",
                    class: "btn theme-delete-cancel",
                    "data-slot": "button",
                    onclick: move |_| onclose.call(()),
                    "Cancel"
                }
                button {
                    r#type: "button",
                    class: "btn danger theme-delete-confirm",
                    "data-slot": "button",
                    onclick: {
                        let id = id.clone();
                        move |_| match themes.library().delete(&id) {
                            Ok(library) => {
                                update(appearance, |prefs| prefs.without_theme(&id));
                                themes.set_library(library);
                                onclose.call(());
                            }
                            Err(reason) => error.set(Some(reason)),
                        }
                    },
                    "Delete"
                }
            },
            if in_use {
                p { "You are using this theme. The app goes back to the OpenThrottle theme." }
            }
            if let Some(image) = &own.image {
                p { "Its files, {own.file} and {image.name()}, are deleted from this device. An export keeps a copy of everything but the image." }
            } else {
                p { "Its file, {own.file}, is deleted from this device. Export it first to keep a copy." }
            }
            if let Some(error) = error() {
                Banner { text: error, tone: Tone::Danger }
            }
        }
    }
}

/// The files of the themes folder that could not be read, each with why. `machine` is whose folder it
/// is when it is `otd`'s, which keeps the last good theme of a file while it runs.
#[component]
pub(crate) fn BrokenThemes(files: Vec<BrokenTheme>, machine: Option<String>) -> Element {
    if files.is_empty() {
        return rsx! {};
    }
    rsx! {
        div { class: "theme-broken", role: "group", aria_label: "Theme files with a problem",
            div { class: "theme-broken-title",
                if let Some(machine) = machine {
                    "These theme files on {machine} could not be read. A theme that was fine before stays as it was."
                } else {
                    "Not shown: these files in {THEMES_FOLDER} could not be read. They were left as they are."
                }
            }
            for broken in files {
                div { key: "{broken.file}", class: "theme-broken-file",
                    span { class: "mono", "{broken.file}" }
                    span { class: "theme-broken-error", "{broken.error}" }
                }
            }
        }
    }
}
