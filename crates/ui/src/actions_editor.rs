//! Settings → Repositories → a repository → Actions (plan 69db36ec): the repository's project
//! actions in order with their shortcuts, and the form to add or change one. Every string, error
//! and `can_*` flag arrives in the [`ActionsSettingsView`]; this file only draws and sends
//! [`Intent::Actions`].

use dioxus::prelude::*;
use ot_app_core::{ActionFormView, ActionSettingsRowView, ActionsInput, ActionsSettingsView};
use ot_app_core::{Intent, Tone};

use crate::common::{ActionButton, Banner, Empty, Icon, send};

const ICON_UP: &str = "M6 15l6-6 6 6";
const ICON_DOWN: &str = "M6 9l6 6 6-6";
const ICON_DELETE: &str = "M6 6l12 12M18 6L6 18";

fn actions(repository_id: &str, input: ActionsInput) {
    send(Intent::Actions {
        repository_id: repository_id.to_owned(),
        input,
    });
}

/// The Actions section of a repository's screen.
#[component]
pub fn ActionsBlock(view: ActionsSettingsView) -> Element {
    let repository_id = view.repository_id.clone();
    rsx! {
        h3 { class: "section",
            "Actions"
            span { class: "tag", "{view.count_label}" }
        }
        if let Some(banner) = &view.banner {
            Banner { text: banner.clone(), tone: view.banner_tone }
        }
        if view.loading {
            Empty { text: "Loading actions…" }
        } else if view.rows.is_empty() && view.form.is_none() {
            Empty { text: "No actions yet: add a command to run in this repository's checkout" }
        } else if !view.rows.is_empty() {
            ul { class: "card list",
                for row in view.rows.iter() {
                    ActionRow {
                        key: "{row.action_id}",
                        repository_id: repository_id.clone(),
                        row: row.clone(),
                    }
                }
            }
        }
        if let Some(form) = &view.form {
            ActionForm {
                key: "{form.action_id.clone().unwrap_or_default()}",
                repository_id: repository_id.clone(),
                form: form.clone(),
                working: view.working,
            }
        } else {
            div { class: "actions",
                ActionButton {
                    label: "Add action",
                    enabled: view.can_add,
                    reason: view.add_disabled_reason.clone(),
                    onclick: move |()| actions(&repository_id, ActionsInput::New),
                }
            }
        }
    }
}

#[component]
fn ActionRow(repository_id: String, row: ActionSettingsRowView) -> Element {
    let (edit_repo, up_repo, down_repo, delete_repo) = (
        repository_id.clone(),
        repository_id.clone(),
        repository_id.clone(),
        repository_id,
    );
    let (edit_id, up_id, down_id, delete_id) = (
        row.action_id.clone(),
        row.action_id.clone(),
        row.action_id.clone(),
        row.action_id.clone(),
    );
    rsx! {
        li { class: "row split",
            button {
                class: "row-open",
                disabled: !row.can_edit,
                title: "Edit {row.name}",
                onclick: move |_| actions(&edit_repo, ActionsInput::Edit { action_id: edit_id.clone() }),
                span { class: "row-title",
                    "{row.name}"
                    if let Some(hint) = &row.shortcut_hint {
                        kbd { class: "keys", title: "{row.shortcut.clone().unwrap_or_default()}", "{hint}" }
                    }
                }
                span { class: "row-sub cmd", "{row.command}" }
            }
            div { class: "row-controls",
                button {
                    class: "icon-btn",
                    aria_label: "Move {row.name} up",
                    title: "Move up",
                    disabled: !row.can_move_up,
                    onclick: move |_| actions(&up_repo, ActionsInput::MoveUp { action_id: up_id.clone() }),
                    Icon { d: ICON_UP }
                }
                button {
                    class: "icon-btn",
                    aria_label: "Move {row.name} down",
                    title: "Move down",
                    disabled: !row.can_move_down,
                    onclick: move |_| actions(&down_repo, ActionsInput::MoveDown { action_id: down_id.clone() }),
                    Icon { d: ICON_DOWN }
                }
                button {
                    class: "icon-btn",
                    aria_label: "Delete {row.name}",
                    title: "Delete",
                    disabled: !row.can_delete,
                    onclick: move |_| actions(&delete_repo, ActionsInput::Delete { action_id: delete_id.clone() }),
                    Icon { d: ICON_DELETE }
                }
            }
        }
    }
}

#[component]
fn ActionForm(repository_id: String, form: ActionFormView, working: bool) -> Element {
    let (name_repo, command_repo, shortcut_repo, save_repo, cancel_repo) = (
        repository_id.clone(),
        repository_id.clone(),
        repository_id.clone(),
        repository_id.clone(),
        repository_id,
    );
    rsx! {
        section { class: "card pad form",
            h4 { class: "h2", "{form.title}" }
            label { class: "form-field",
                span { class: "field-label", "Name" }
                input {
                    class: "input",
                    // Uncontrolled: the view lags typing by a frame, and re-setting the value would move the caret.
                    initial_value: "{form.name}",
                    placeholder: "Run tests",
                    autofocus: true,
                    oninput: move |e| actions(&name_repo, ActionsInput::SetName { text: e.value() }),
                }
                if let Some(error) = &form.name_error {
                    span { class: "caption error", "{error}" }
                }
            }
            label { class: "form-field",
                span { class: "field-label", "Command" }
                textarea {
                    class: "input code area",
                    rows: "3",
                    spellcheck: false,
                    initial_value: "{form.command}",
                    placeholder: "cargo nextest run",
                    oninput: move |e| actions(&command_repo, ActionsInput::SetCommand { text: e.value() }),
                }
                if let Some(error) = &form.command_error {
                    span { class: "caption error", "{error}" }
                } else {
                    span { class: "caption", "Runs in a shell, in the repository's checkout." }
                }
            }
            label { class: "form-field",
                span { class: "field-label", "Shortcut" }
                div { class: "colour-row",
                    input {
                        class: "input shortcut",
                        initial_value: "{form.shortcut}",
                        placeholder: "cmd+alt+r",
                        spellcheck: false,
                        oninput: move |e| actions(&shortcut_repo, ActionsInput::SetShortcut { text: e.value() }),
                    }
                    if let Some(preview) = &form.shortcut_preview {
                        kbd { class: "keys", "{preview}" }
                    }
                }
                if let Some(error) = &form.shortcut_error {
                    span { class: "caption error", "{error}" }
                } else {
                    span { class: "caption", "Optional: ⌘ plus ⌥, ⇧ or ⌃ and a key, such as cmd+alt+r." }
                }
            }
            if let Some(error) = &form.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            div { class: "actions",
                button {
                    class: "btn primary",
                    disabled: !form.can_save || working,
                    title: form.save_disabled_reason.clone().unwrap_or_default(),
                    onclick: move |_| actions(&save_repo, ActionsInput::Save),
                    "Save"
                }
                button {
                    class: "btn",
                    onclick: move |_| actions(&cancel_repo, ActionsInput::Cancel),
                    "Cancel"
                }
            }
            if !form.can_save && let Some(reason) = &form.save_disabled_reason {
                div { class: "caption", "{reason}" }
            }
        }
    }
}
