//! Settings → Repositories → a repository → Actions (plan 69db36ec): the repository's project
//! actions in order with their shortcuts, and the form to add or change one. Every string, error
//! and `can_*` flag arrives in the [`ActionsSettingsView`]; this file only draws and sends
//! [`Intent::Actions`].

use dioxus::prelude::*;
use ot_app_core::{
    ActionFormView, ActionSettingsRowView, ActionSuggestionsView, ActionsInput, ActionsLabelsView,
    ActionsSettingsView,
};
use ot_app_core::{Intent, Tone};

use crate::common::{ActionButton, Banner, Checkbox, Icon, send};

const ICON_UP: &str = "M6 15l6-6 6 6";
const ICON_DOWN: &str = "M6 9l6 6 6-6";
const ICON_DELETE: &str = "M6 6l12 12M18 6L6 18";

fn actions(repository_id: &str, input: ActionsInput) {
    send(Intent::Actions {
        repository_id: repository_id.to_owned(),
        input,
    });
}

/// The Actions card of a repository's page: the actions in order with their shortcuts, the form
/// to add or change one, "Add action", and "Suggest from package.json" with the panel it opens.
#[component]
pub fn ActionsBlock(view: ActionsSettingsView) -> Element {
    let repository_id = view.repository_id.clone();
    let suggest_repo = repository_id.clone();
    rsx! {
        section { class: "pg-card", aria_label: "{view.labels.title}",
            div { class: "pg-card-head",
                h2 { class: "pg-card-title", "{view.labels.title}" }
                span { class: "pg-card-sub", "{view.labels.note}" }
                span { class: "pg-card-count", "{view.count_label}" }
            }
            if view.loading {
                div { class: "pg-card-body pg-card-text", "{view.labels.loading}" }
            } else if view.rows.is_empty() && view.form.is_none() {
                div { class: "pg-card-body pg-card-text", "{view.labels.empty}" }
            } else if !view.rows.is_empty() {
                ul { class: "list",
                    for row in view.rows.iter() {
                        ActionRow {
                            key: "{row.action_id}",
                            repository_id: repository_id.clone(),
                            row: row.clone(),
                            labels: view.labels.clone(),
                        }
                    }
                }
            }
            if let Some(form) = &view.form {
                ActionForm {
                    key: "{form.action_id.clone().unwrap_or_default()}",
                    repository_id: repository_id.clone(),
                    form: form.clone(),
                    labels: view.labels.clone(),
                    working: view.working,
                }
            } else if view.suggestions.open {
                SuggestionsPanel {
                    repository_id: repository_id.clone(),
                    view: view.suggestions.clone(),
                }
            } else {
                div { class: "pg-card-body",
                    div { class: "pg-card-row",
                        ActionButton {
                            label: view.labels.add.clone(),
                            enabled: view.can_add,
                            reason: view.add_disabled_reason.clone(),
                            onclick: move |()| actions(&repository_id, ActionsInput::New),
                        }
                        button {
                            r#type: "button",
                            class: "pg-dashed",
                            disabled: !view.suggestions.can_suggest,
                            "data-tip": view.suggestions.suggest_disabled_reason.clone().unwrap_or_default(),
                            onclick: move |_| actions(&suggest_repo, ActionsInput::Suggest),
                            "{view.suggestions.trigger_label}"
                        }
                    }
                }
            }
        }
    }
}

/// The open "Suggest from package.json" panel: the scripts not yet saved, each with "Add", and
/// "Done". It takes the place of the button row, as the form does.
#[component]
fn SuggestionsPanel(repository_id: String, view: ActionSuggestionsView) -> Element {
    let close_repo = repository_id.clone();
    let add_tip = if view.can_add {
        String::new()
    } else {
        view.add_disabled_reason.clone().unwrap_or_default()
    };
    rsx! {
        if view.loading {
            div { class: "pg-card-body pg-card-text", "{view.loading_label}" }
        } else if let Some(empty) = &view.empty {
            div { class: "pg-card-body pg-card-text", "{empty}" }
        }
        if !view.loading && !view.rows.is_empty() {
            ul { class: "list", aria_label: "{view.trigger_label}",
                for row in view.rows.iter() {
                    {
                        let repo = repository_id.clone();
                        let name = row.name.clone();
                        rsx! {
                            li { key: "{row.name}", class: "row split",
                                div { class: "row-main",
                                    span { class: "row-title", "{row.name}" }
                                    span { class: "row-sub cmd", "{row.command}" }
                                }
                                div { class: "row-controls",
                                    button {
                                        r#type: "button",
                                        class: "btn",
                                        "data-slot": "button",
                                        aria_label: "{row.add_label}",
                                        disabled: !view.can_add,
                                        "data-tip": "{add_tip}",
                                        onclick: move |_| actions(&repo, ActionsInput::AddSuggestion { name: name.clone() }),
                                        "{view.add_label}"
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        div { class: "pg-card-body",
            if !view.can_add && !view.rows.is_empty() && let Some(reason) = &view.add_disabled_reason {
                div { class: "caption", "{reason}" }
            }
            div { class: "pg-card-row",
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    onclick: move |_| actions(&close_repo, ActionsInput::CloseSuggestions),
                    "{view.close_label}"
                }
            }
        }
    }
}

#[component]
fn ActionRow(
    repository_id: String,
    row: ActionSettingsRowView,
    labels: ActionsLabelsView,
) -> Element {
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
                "data-tip": "{row.edit_help}",
                onclick: move |_| actions(&edit_repo, ActionsInput::Edit { action_id: edit_id.clone() }),
                span { class: "row-title",
                    "{row.name}"
                    if let Some(hint) = &row.shortcut_hint {
                        kbd { class: "keys", title: "{row.shortcut.clone().unwrap_or_default()}", "{hint}" }
                    }
                }
                span { class: "row-sub cmd", "{row.command}" }
                for line in row.options.iter() {
                    span { key: "{line}", class: "row-sub", "{line}" }
                }
            }
            div { class: "row-controls",
                button {
                    class: "icon-btn",
                    aria_label: "{row.move_up_label}",
                    "data-tip": "{labels.move_up_help}",
                    disabled: !row.can_move_up,
                    onclick: move |_| actions(&up_repo, ActionsInput::MoveUp { action_id: up_id.clone() }),
                    Icon { d: ICON_UP }
                }
                button {
                    class: "icon-btn",
                    aria_label: "{row.move_down_label}",
                    "data-tip": "{labels.move_down_help}",
                    disabled: !row.can_move_down,
                    onclick: move |_| actions(&down_repo, ActionsInput::MoveDown { action_id: down_id.clone() }),
                    Icon { d: ICON_DOWN }
                }
                button {
                    class: "icon-btn",
                    aria_label: "{row.delete_label}",
                    "data-tip": "{labels.delete_help}",
                    disabled: !row.can_delete,
                    onclick: move |_| actions(&delete_repo, ActionsInput::Delete { action_id: delete_id.clone() }),
                    Icon { d: ICON_DELETE }
                }
            }
        }
    }
}

#[component]
fn ActionForm(
    repository_id: String,
    form: ActionFormView,
    labels: ActionsLabelsView,
    working: bool,
) -> Element {
    let (name_repo, command_repo, shortcut_repo, save_repo, cancel_repo) = (
        repository_id.clone(),
        repository_id.clone(),
        repository_id.clone(),
        repository_id.clone(),
        repository_id,
    );
    let (run_repo, stop_repo, url_repo, open_repo) = (
        save_repo.clone(),
        save_repo.clone(),
        save_repo.clone(),
        save_repo.clone(),
    );
    rsx! {
        section { class: "pg-card-body form",
            h4 { class: "h2", "{form.title}" }
            label { class: "form-field",
                span { class: "field-label", "{labels.name}" }
                input {
                    class: "field",
                    // Uncontrolled: the view lags typing by a frame, and re-setting the value would move the caret.
                    initial_value: "{form.name}",
                    placeholder: "{labels.name_placeholder}",
                    autofocus: true,
                    oninput: move |e| actions(&name_repo, ActionsInput::SetName { text: e.value() }),
                }
                if let Some(error) = &form.name_error {
                    span { class: "caption error", "{error}" }
                }
            }
            label { class: "form-field",
                span { class: "field-label", "{labels.command}" }
                textarea {
                    class: "field code area",
                    rows: "3",
                    spellcheck: false,
                    initial_value: "{form.command}",
                    placeholder: "{labels.command_placeholder}",
                    oninput: move |e| actions(&command_repo, ActionsInput::SetCommand { text: e.value() }),
                }
                if let Some(error) = &form.command_error {
                    span { class: "caption error", "{error}" }
                } else {
                    span { class: "caption", "{labels.command_hint}" }
                }
            }
            label { class: "form-field",
                span { class: "field-label", "{labels.shortcut}" }
                div { class: "colour-row",
                    input {
                        class: "field shortcut",
                        initial_value: "{form.shortcut}",
                        placeholder: "{labels.shortcut_placeholder}",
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
                    span { class: "caption", "{labels.shortcut_hint}" }
                }
            }
            div { class: "form-field",
                Checkbox {
                    label: labels.run_on_settle.clone(),
                    checked: form.run_on_settle,
                    enabled: true,
                    onchange: move |on| actions(&run_repo, ActionsInput::SetRunOnSettle { on }),
                }
                span { class: "caption", "{labels.run_on_settle_hint}" }
            }
            div { class: "form-field",
                Checkbox {
                    label: labels.stop_on_settle.clone(),
                    checked: form.stop_on_settle,
                    enabled: true,
                    onchange: move |on| actions(&stop_repo, ActionsInput::SetStopOnSettle { on }),
                }
                span { class: "caption", "{labels.stop_on_settle_hint}" }
            }
            label { class: "form-field",
                span { class: "field-label", "{labels.preview_url}" }
                input {
                    class: "field preview-url",
                    initial_value: "{form.preview_url}",
                    placeholder: "{labels.preview_url_placeholder}",
                    spellcheck: false,
                    oninput: move |e| actions(&url_repo, ActionsInput::SetPreviewUrl { text: e.value() }),
                }
                if let Some(error) = &form.preview_url_error {
                    span { class: "caption error", "{error}" }
                } else {
                    span { class: "caption", "{labels.preview_url_hint}" }
                }
            }
            Checkbox {
                label: labels.open_preview.clone(),
                checked: form.open_preview,
                enabled: form.can_open_preview,
                reason: form.open_preview_disabled_reason.clone(),
                onchange: move |on| actions(&open_repo, ActionsInput::SetOpenPreview { on }),
            }
            if let Some(error) = &form.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            div { class: "actions",
                button {
                    class: "btn primary",
                    "data-slot": "button",
                    disabled: !form.can_save || working,
                    "data-tip": form.save_disabled_reason.clone().unwrap_or_default(),
                    onclick: move |_| actions(&save_repo, ActionsInput::Save),
                    "{labels.save}"
                }
                button {
                    class: "btn",
                    "data-slot": "button",
                    onclick: move |_| actions(&cancel_repo, ActionsInput::Cancel),
                    "{labels.cancel}"
                }
            }
            if !form.can_save && let Some(reason) = &form.save_disabled_reason {
                div { class: "caption", "{reason}" }
            }
        }
    }
}
