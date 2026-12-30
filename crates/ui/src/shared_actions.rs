//! A repository's shared actions (plan 01a2bf50), from its `.openthrottle/project.json`: the block
//! of the repository's page, and the question before one that is not approved runs. Every string and
//! `can_*` flag arrives in the views; this file only draws and sends.

use dioxus::prelude::*;
use ot_app_core::{
    Intent, ProjectConfigInput, ProjectConfigView, SharedActionDialogView, SharedActionRowView,
    Tone,
};

use crate::common::{Banner, Modal, Pill, send};

fn config_input(repository_id: &str, input: ProjectConfigInput) {
    send(Intent::ProjectConfig {
        repository_id: repository_id.to_owned(),
        input,
    });
}

/// The question before a shared action runs: all of its command, and what else it asks for.
#[component]
pub fn SharedActionDialog(view: SharedActionDialogView) -> Element {
    let hash = view.hash.clone();
    rsx! {
        Modal {
            title: view.title.clone(),
            focus: ".shared-cancel",
            onclose: move |()| send(Intent::DismissSharedAction),
            footer: rsx! {
                button {
                    class: "btn shared-cancel",
                    "data-slot": "button",
                    r#type: "button",
                    onclick: move |_| send(Intent::DismissSharedAction),
                    "{view.cancel_label}"
                }
                button {
                    class: "btn primary shared-approve",
                    "data-slot": "button",
                    r#type: "button",
                    disabled: !view.can_approve,
                    "data-tip": view.disabled_reason.clone().unwrap_or_default(),
                    onclick: move |_| send(Intent::ApproveSharedAction { hash: hash.clone() }),
                    "{view.approve_label}"
                }
            },
            div { class: "form",
                p { "{view.body}" }
                if let Some(notice) = &view.notice {
                    Banner { text: notice.clone(), tone: Tone::Warning }
                }
                pre { class: "code shared-command", "{view.command}" }
                Options { lines: view.options.clone() }
                if let Some(error) = &view.error {
                    Banner { text: error.clone(), tone: Tone::Danger }
                }
                if let Some(reason) = &view.disabled_reason {
                    div { class: "caption", "{reason}" }
                }
            }
        }
    }
}

/// An action's settle and preview options, a line each.
#[component]
fn Options(lines: Vec<String>) -> Element {
    rsx! {
        if !lines.is_empty() {
            ul { class: "shared-options",
                for line in lines.iter() {
                    li { key: "{line}", "{line}" }
                }
            }
        }
    }
}

/// The card of a repository's page for what its `project.json` shares: settings and actions.
#[component]
pub fn SharedActionsBlock(view: ProjectConfigView) -> Element {
    rsx! {
        section { id: "repository-shared-actions", class: "pg-card", aria_label: "{view.title}",
            div { class: "pg-card-head",
                h2 { class: "pg-card-title", "{view.title}" }
                span { class: "pg-card-sub", "{view.note}" }
            }
            if let Some(error) = &view.error {
                div { class: "pg-card-body",
                    Banner { text: error.clone(), tone: Tone::Danger }
                }
            }
            if let Some(title) = &view.warnings_title {
                div { class: "pg-card-body shared-warnings",
                    Banner { text: title.clone(), tone: Tone::Warning }
                    ul { class: "shared-options",
                        for (n , warning) in view.warnings.iter().enumerate() {
                            li { key: "{n}", "{warning}" }
                        }
                    }
                }
            }
            if let Some(loading) = &view.loading {
                div { class: "pg-card-body pg-card-text", "{loading}" }
            }
            if let Some(empty) = &view.empty {
                div { class: "pg-card-body pg-card-text", "{empty}" }
            }
            if !view.settings.is_empty() {
                div { class: "pg-card-body shared-settings",
                    for setting in view.settings.iter() {
                        div { key: "{setting.label}", class: "pg-card-row",
                            strong { "{setting.label}" }
                            span { "{setting.value}" }
                            if let Some(status) = &setting.status_label {
                                Pill {
                                    label: status.clone(),
                                    tone: if setting.overridden { Tone::Neutral } else { Tone::Success },
                                }
                            }
                        }
                    }
                }
            }
            for row in view.rows.iter() {
                SharedRow {
                    // A saved shortcut draws its field anew, with the chord as it is stored.
                    key: "{row.action_id}-{row.shortcut}",
                    repository_id: view.repository_id.clone(),
                    row: row.clone(),
                    approve_label: view.approve_label.clone(),
                    revoke_label: view.revoke_label.clone(),
                    shortcut_label: view.shortcut_label.clone(),
                    shortcut_placeholder: view.shortcut_placeholder.clone(),
                    save_label: view.save_shortcut_label.clone(),
                }
            }
            if view.replaced_note.is_some() || view.disabled_reason.is_some() {
                div { class: "pg-card-body",
                    if let Some(note) = &view.replaced_note {
                        div { class: "caption", "{note}" }
                    }
                    if let Some(reason) = &view.disabled_reason {
                        div { class: "caption", "{reason}" }
                    }
                }
            }
        }
    }
}

#[component]
fn SharedRow(
    repository_id: String,
    row: SharedActionRowView,
    approve_label: String,
    revoke_label: String,
    shortcut_label: String,
    shortcut_placeholder: String,
    save_label: String,
) -> Element {
    let repository = use_signal(|| repository_id);
    let name = use_signal(|| row.name.clone());
    let hash = row.hash.clone();
    let hidden = row.hidden;
    rsx! {
        div { class: "pg-card-body loop-list shared-action",
            div { class: "pg-card-row",
                strong { "{row.name}" }
                Pill { label: row.status_label.clone(), tone: row.tone }
                if let Some(label) = &row.hidden_label {
                    span { class: "drawer-tag", "{label}" }
                }
            }
            pre { class: "code shared-command", "{row.command}" }
            Options { lines: row.options.clone() }
            if let Some(notice) = &row.notice {
                Banner { text: notice.clone(), tone: Tone::Warning }
            }
            div { class: "pg-card-row",
                if row.approved {
                    button {
                        r#type: "button",
                        class: "btn shared-revoke",
                        "data-slot": "button",
                        disabled: !row.can_change,
                        aria_label: "{row.revoke_name}",
                        onclick: move |_| config_input(&repository(), ProjectConfigInput::Revoke { name: name() }),
                        "{revoke_label}"
                    }
                } else {
                    button {
                        r#type: "button",
                        class: "btn primary shared-approve-row",
                        "data-slot": "button",
                        disabled: !row.can_change,
                        aria_label: "{row.approve_name}",
                        onclick: move |_| {
                            config_input(
                                &repository(),
                                ProjectConfigInput::Approve {
                                    name: name(),
                                    hash: hash.clone(),
                                },
                            );
                        },
                        "{approve_label}"
                    }
                }
                button {
                    r#type: "button",
                    class: "btn shared-hide",
                    "data-slot": "button",
                    disabled: !row.can_change,
                    aria_label: "{row.hide_name}",
                    onclick: move |_| {
                        config_input(
                            &repository(),
                            ProjectConfigInput::SetHidden {
                                name: name(),
                                hidden: !hidden,
                            },
                        );
                    },
                    "{row.hide_label}"
                }
            }
            div { class: "form-field",
                span { class: "field-label", "{shortcut_label}" }
                div { class: "colour-row",
                    input {
                        class: "field shortcut",
                        aria_label: "{row.shortcut_name}",
                        // Uncontrolled: the view lags typing by a frame, and re-setting the value would move the caret.
                        initial_value: "{row.shortcut}",
                        placeholder: "{shortcut_placeholder}",
                        spellcheck: false,
                        disabled: !row.can_change && !row.can_save_shortcut,
                        oninput: move |e| {
                            config_input(
                                &repository(),
                                ProjectConfigInput::SetShortcut {
                                    name: name(),
                                    text: e.value(),
                                },
                            );
                        },
                    }
                    if let Some(preview) = &row.shortcut_preview {
                        kbd { class: "keys", "{preview}" }
                    }
                    button {
                        r#type: "button",
                        class: "btn shared-save-shortcut",
                        "data-slot": "button",
                        disabled: !row.can_save_shortcut,
                        aria_label: "{row.save_shortcut_name}",
                        onclick: move |_| {
                            config_input(&repository(), ProjectConfigInput::SaveShortcut { name: name() });
                        },
                        "{save_label}"
                    }
                }
                if let Some(error) = &row.shortcut_error {
                    span { class: "caption error", "{error}" }
                }
            }
        }
    }
}
