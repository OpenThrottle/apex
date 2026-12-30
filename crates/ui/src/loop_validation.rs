//! A repository page's Loop validation section (decision 12 of the per-repository loop commands
//! plan): for each list a loop runs, the commands in effect and where they come from, Approve and
//! Withdraw for a list from `.openthrottle/ot-loop.json`, and the editor for the repository's setting.
//! Below them, the file's `verify` block (plan 01a26879): its commands, what the agent is told, and
//! Approve and Withdraw.
//! Every string and `can_*` flag arrives in the [`LoopValidationView`]; this file only draws and
//! sends [`Intent::LoopValidation`].

use dioxus::prelude::*;
use ot_app_core::{
    Intent, LoopFileView, LoopListView, LoopSettingView, LoopValidationInput, LoopValidationView,
    LoopVerifyView, Tone,
};

use crate::common::{Banner, Icon, Pill, send};

const ICON_UP: &str = "M6 15l6-6 6 6";
const ICON_DOWN: &str = "M6 9l6 6 6-6";
const ICON_DELETE: &str = "M6 6l12 12M18 6L6 18";

fn loop_input(repository_id: &str, input: LoopValidationInput) {
    send(Intent::LoopValidation {
        repository_id: repository_id.to_owned(),
        input,
    });
}

/// The Loop validation card: one block per list, Setup, Per task and Final.
#[component]
pub fn LoopValidationBlock(view: LoopValidationView) -> Element {
    rsx! {
        section { class: "pg-card", aria_label: "{view.labels.title}",
            div { class: "pg-card-head",
                h2 { class: "pg-card-title", "{view.labels.title}" }
                span { class: "pg-card-sub", "{view.labels.note}" }
            }
            if let Some(error) = &view.error {
                div { class: "pg-card-body",
                    Banner { text: error.clone(), tone: Tone::Danger }
                }
            }
            if view.loading {
                div { class: "pg-card-body pg-card-text", "{view.labels.loading}" }
            }
            if let Some(error) = &view.file_error {
                div { class: "pg-card-body",
                    Banner { text: error.clone(), tone: Tone::Danger }
                }
            }
            for list in view.lists.iter() {
                LoopList {
                    key: "{list.kind}",
                    repository_id: view.repository_id.clone(),
                    list: list.clone(),
                }
            }
            if let Some(verify) = &view.verify {
                VerifyBlock { repository_id: view.repository_id.clone(), verify: verify.clone() }
            }
        }
    }
}

/// The file's `verify` block: what the agent may run to see the UI, and its approval.
#[component]
fn VerifyBlock(repository_id: String, verify: LoopVerifyView) -> Element {
    let (approve_repo, withdraw_repo) = (repository_id.clone(), repository_id);
    let approval = verify.approval.clone();
    let hash = approval.hash.clone();
    rsx! {
        div { class: "pg-card-body loop-list", aria_label: "{verify.title}",
            div { class: "pg-card-row",
                h3 { class: "row-title loop-list-title", "{verify.title}" }
                Pill { label: approval.status_label.clone(), tone: approval.tone }
                span { class: "caption loop-source", "{verify.source_label}" }
            }
            div { class: "caption", "{verify.description}" }
            for (at , command) in verify.commands.iter().enumerate() {
                pre { key: "{at}", class: "code", aria_label: "{verify.title} command {at + 1}", "{command}" }
            }
            if let Some(about) = &verify.about {
                div { class: "form-field",
                    span { class: "field-label", "{verify.about_label}" }
                    div { class: "pg-card-text", "{about}" }
                }
            }
            if let Some(notice) = &approval.notice {
                Banner { text: notice.clone(), tone: Tone::Warning }
            }
            div { class: "pg-card-row",
                if approval.approved {
                    button {
                        r#type: "button",
                        class: "btn",
                        "data-slot": "button",
                        disabled: !approval.can_withdraw,
                        aria_label: "Withdraw approval of the {verify.title} commands",
                        onclick: move |_| loop_input(&withdraw_repo, LoopValidationInput::WithdrawVerify),
                        "{approval.withdraw_label}"
                    }
                } else {
                    button {
                        r#type: "button",
                        class: "btn primary",
                        "data-slot": "button",
                        disabled: !approval.can_approve,
                        aria_label: "Approve the {verify.title} commands",
                        onclick: move |_| loop_input(&approve_repo, LoopValidationInput::ApproveVerify { hash: hash.clone() }),
                        "{approval.approve_label}"
                    }
                }
            }
        }
    }
}

#[component]
fn LoopList(repository_id: String, list: LoopListView) -> Element {
    let from_setting = list.source == "setting";
    rsx! {
        div { class: "pg-card-body loop-list", aria_label: "{list.label}",
            div { class: "pg-card-row",
                h3 { class: "row-title loop-list-title", "{list.label}" }
                if let Some(file) = &list.file {
                    Pill { label: file.status_label.clone(), tone: file.tone }
                }
                span { class: "caption loop-source", "{list.source_label}" }
            }
            div { class: "caption", "{list.description} {list.timeout_label}." }
            if from_setting {
                SettingRows {
                    repository_id: repository_id.clone(),
                    kind: list.kind.clone(),
                    setting: list.setting.clone(),
                }
            } else {
                for (at , command) in list.commands.iter().enumerate() {
                    pre { key: "{at}", class: "code", aria_label: "{list.label} command {at + 1}", "{command}" }
                }
            }
            if let Some(empty) = &list.empty {
                div { class: "pg-card-text", "{empty}" }
            }
            if let Some(file) = &list.file {
                FileControls {
                    repository_id: repository_id.clone(),
                    kind: list.kind.clone(),
                    label: list.label.clone(),
                    file: file.clone(),
                }
            }
            if let Some(note) = &list.shadowed_note {
                div { class: "caption", "{note}" }
            }
            details { class: "loop-edit", open: from_setting,
                summary { class: "loop-edit-summary", "{list.setting.title}" }
                SettingEditor {
                    repository_id,
                    kind: list.kind.clone(),
                    label: list.label.clone(),
                    setting: list.setting.clone(),
                }
            }
        }
    }
}

/// Approve and Withdraw for a list that comes from the file, with what not being approved means.
#[component]
fn FileControls(repository_id: String, kind: String, label: String, file: LoopFileView) -> Element {
    let (approve_repo, withdraw_repo) = (repository_id.clone(), repository_id);
    let (approve_kind, withdraw_kind) = (kind.clone(), kind);
    let hash = file.hash.clone();
    rsx! {
        if let Some(notice) = &file.notice {
            Banner { text: notice.clone(), tone: Tone::Warning }
        }
        div { class: "pg-card-row",
            if file.approved {
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    disabled: !file.can_withdraw,
                    aria_label: "Withdraw approval of the {label} commands",
                    onclick: move |_| loop_input(&withdraw_repo, LoopValidationInput::Withdraw { list: withdraw_kind.clone() }),
                    "{file.withdraw_label}"
                }
            } else {
                button {
                    r#type: "button",
                    class: "btn primary",
                    "data-slot": "button",
                    disabled: !file.can_approve,
                    aria_label: "Approve the {label} commands",
                    onclick: move |_| loop_input(&approve_repo, LoopValidationInput::Approve { list: approve_kind.clone(), hash: hash.clone() }),
                    "{file.approve_label}"
                }
            }
        }
    }
}

/// The setting's commands in order, each with move and remove.
#[component]
fn SettingRows(repository_id: String, kind: String, setting: LoopSettingView) -> Element {
    rsx! {
        ul { class: "list loop-rows",
            for row in setting.rows.iter().cloned() {
                {
                    let (up_repo, down_repo, remove_repo) = (repository_id.clone(), repository_id.clone(), repository_id.clone());
                    let (up_kind, down_kind, remove_kind) = (kind.clone(), kind.clone(), kind.clone());
                    let index = row.index;
                    rsx! {
                        li { key: "{index}", class: "row split compact",
                            div { class: "row-main",
                                span { class: "row-sub cmd", "{row.command}" }
                            }
                            div { class: "row-controls",
                                button {
                                    class: "icon-btn",
                                    aria_label: "Move command {index + 1} up",
                                    disabled: !row.can_move_up,
                                    onclick: move |_| loop_input(&up_repo, LoopValidationInput::MoveUp { list: up_kind.clone(), index }),
                                    Icon { d: ICON_UP }
                                }
                                button {
                                    class: "icon-btn",
                                    aria_label: "Move command {index + 1} down",
                                    disabled: !row.can_move_down,
                                    onclick: move |_| loop_input(&down_repo, LoopValidationInput::MoveDown { list: down_kind.clone(), index }),
                                    Icon { d: ICON_DOWN }
                                }
                                button {
                                    class: "icon-btn",
                                    aria_label: "Remove command {index + 1}",
                                    disabled: !row.can_remove,
                                    onclick: move |_| loop_input(&remove_repo, LoopValidationInput::Remove { list: remove_kind.clone(), index }),
                                    Icon { d: ICON_DELETE }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Add a command (typed, or from the repository's saved actions) and the time limit.
#[component]
fn SettingEditor(
    repository_id: String,
    kind: String,
    label: String,
    setting: LoopSettingView,
) -> Element {
    let (draft_repo, add_repo, action_repo, timeout_repo) = (
        repository_id.clone(),
        repository_id.clone(),
        repository_id.clone(),
        repository_id,
    );
    let (draft_kind, add_kind, action_kind, timeout_kind) =
        (kind.clone(), kind.clone(), kind.clone(), kind);
    rsx! {
        div { class: "form loop-form",
            if let Some(empty) = &setting.empty {
                div { class: "caption", "{empty}" }
            }
            div { class: "form-field",
                div { class: "pg-card-row",
                    input {
                        key: "{setting.add_key}",
                        class: "input code loop-add",
                        aria_label: "{setting.add_placeholder} to {label}",
                        // Uncontrolled: the view lags typing by a frame, and re-setting the value would move the caret.
                        initial_value: "",
                        placeholder: "{setting.add_placeholder}",
                        spellcheck: false,
                        disabled: setting.disabled_reason.is_some(),
                        oninput: move |e| loop_input(&draft_repo, LoopValidationInput::SetDraft { list: draft_kind.clone(), text: e.value() }),
                    }
                    button {
                        r#type: "button",
                        class: "btn",
                        "data-slot": "button",
                        disabled: !setting.can_add,
                        onclick: move |_| loop_input(&add_repo, LoopValidationInput::AddCommand { list: add_kind.clone() }),
                        "{setting.add_label}"
                    }
                    if !setting.actions.is_empty() {
                        select {
                            class: "input loop-actions",
                            aria_label: "{setting.actions_label} to {label}",
                            disabled: !setting.can_add_action,
                            onchange: move |e| {
                                let action_id = e.value();
                                if !action_id.is_empty() {
                                    loop_input(&action_repo, LoopValidationInput::AddAction { list: action_kind.clone(), action_id });
                                }
                            },
                            option { value: "", selected: true, "{setting.actions_label}" }
                            for action in setting.actions.iter() {
                                option { key: "{action.action_id}", value: "{action.action_id}", title: "{action.command}", "{action.name}" }
                            }
                        }
                    }
                }
            }
            label { class: "form-field",
                span { class: "field-label", "{setting.timeout_label}" }
                input {
                    key: "{setting.timeout_key}",
                    class: "input loop-timeout",
                    r#type: "text",
                    inputmode: "numeric",
                    initial_value: "{setting.timeout}",
                    placeholder: "{setting.timeout_placeholder}",
                    disabled: !setting.can_set_timeout,
                    onchange: move |e| loop_input(&timeout_repo, LoopValidationInput::SetTimeout { list: timeout_kind.clone(), text: e.value() }),
                }
                if let Some(error) = &setting.timeout_error {
                    span { class: "caption error", "{error}" }
                }
            }
            if let Some(reason) = &setting.disabled_reason {
                div { class: "caption", "{reason}" }
            }
        }
    }
}
