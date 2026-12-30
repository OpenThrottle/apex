//! Rewinding a conversation to before one of its messages (OT plan a2a61f62): the quiet footer
//! under each message (time, "Rewind to here", "Copy"), the confirmation dialog with the one
//! scope the daemon runs and what it undoes in each repository, its result, and the quiet row a
//! rewind leaves in the thread. The `RewindView` says what is shown and whether Rewind is allowed;
//! this file draws it.

use dioxus::prelude::*;
use ot_app_core::{
    EditUndoView, Intent, RewindInput, RewindResultView, RewindScopeView, RewindStage,
    RewindUndoRowView, RewindView, Tone, TurnView,
};

use crate::common::{Banner, Modal, copy, send};

fn rewind(input: RewindInput) {
    send(Intent::Rewind { input });
}

/// The footer under a message: when it was sent, "Rewind to here" and "Copy". Quiet until the
/// message is hovered or something in it has the keyboard (`.msg-footer` in `app.css`).
#[component]
pub fn MessageFooter(turn: TurnView) -> Element {
    let id = turn.id.clone();
    let edit_id = turn.id.clone();
    let edit_tip = if turn.can_rewind {
        "Put this message back in the composer and continue from before it".to_owned()
    } else {
        turn.rewind_disabled_reason.clone().unwrap_or_default()
    };
    let prompt = turn.prompt.clone();
    let can_rewind_here = !turn.rewind_label.is_empty() && !turn.is_running;
    let tip = if turn.can_rewind {
        turn.rewind_hint.clone()
    } else {
        turn.rewind_disabled_reason.clone().unwrap_or_default()
    };
    rsx! {
        div { class: "msg-footer",
            span { class: "msg-time", "{turn.time_label}" }
            if can_rewind_here {
                button {
                    class: "msg-action",
                    "data-rewind-turn": "{turn.id}",
                    disabled: !turn.can_rewind,
                    "data-tip": "{tip}",
                    onclick: move |_| rewind(RewindInput::Start { turn_id: id.clone() }),
                    "{turn.rewind_label}"
                }
            }
            if !turn.edit_label.is_empty() && !turn.is_running {
                button {
                    class: "msg-action",
                    "data-edit-turn": "{turn.id}",
                    disabled: !turn.can_rewind,
                    "data-tip": "{edit_tip}",
                    onclick: move |_| rewind(RewindInput::StartEdit { turn_id: edit_id.clone() }),
                    "{turn.edit_label}"
                }
            }
            button {
                class: "msg-action",
                onclick: move |_| copy(&prompt, "message"),
                "{turn.copy_label}"
            }
        }
    }
}

/// The line after the thread while what Edit from here hid can be brought back.
#[component]
pub fn EditUndo(undo: EditUndoView) -> Element {
    rsx! {
        div { class: "rewind-marker", role: "status",
            span { class: "rewind-marker-line" }
            span { class: "rewind-marker-label", "{undo.label}" }
            span { class: "rewind-marker-line" }
            div { class: "turn-actions",
                button {
                    class: "link edit-undo",
                    disabled: !undo.enabled,
                    onclick: move |_| send(Intent::UndoEdit),
                    "{undo.action_label}"
                }
            }
        }
    }
}

/// A marker's Undo this rewind action, beside its rule.
#[component]
fn MarkerUndo(turn: TurnView) -> Element {
    if turn.rewind_label.is_empty() || turn.is_running {
        return rsx! {};
    }
    let id = turn.id.clone();
    let tip = if turn.can_rewind {
        turn.rewind_hint.clone()
    } else {
        turn.rewind_disabled_reason.clone().unwrap_or_default()
    };
    rsx! {
        div { class: "turn-actions",
            button {
                class: "link",
                "data-rewind-turn": "{turn.id}",
                disabled: !turn.can_rewind,
                "data-tip": "{tip}",
                onclick: move |_| rewind(RewindInput::Start { turn_id: id.clone() }),
                "{turn.rewind_label}"
            }
        }
    }
}

/// A rewind's marker: not a message to the agent, a rule across the thread saying where it was
/// rewound, with the undo beside it.
#[component]
pub fn RewindMarker(turn: TurnView) -> Element {
    let text: String = turn
        .prompt_segments
        .iter()
        .map(|segment| match segment {
            ot_app_core::PromptSegment::Text { text } => text.clone(),
            ot_app_core::PromptSegment::Link { url } => url.clone(),
            ot_app_core::PromptSegment::FileMention { label, .. } => label.clone(),
        })
        .collect();
    rsx! {
        div { class: "rewind-marker", role: "separator", aria_label: "{text}",
            span { class: "rewind-marker-line" }
            span { class: "rewind-marker-label", "{text}" }
            span { class: "rewind-marker-line" }
            MarkerUndo { turn }
        }
    }
}

/// The confirmation, while a rewind is under way. Escape and Cancel close it; the radio takes the
/// keyboard first, Enter anywhere in the body rewinds when Rewind is allowed, and closing it gives
/// the keyboard back to the message's Rewind link.
#[component]
pub fn RewindDialog(view: RewindView) -> Element {
    let busy = matches!(view.stage, RewindStage::Loading | RewindStage::Working);
    let done = view.stage == RewindStage::Done;
    let confirm_tip = view.confirm_disabled_reason.clone().unwrap_or_default();
    let can_enter = view.can_confirm && !busy;
    let opener = view.turn_id.clone();
    use_drop(move || {
        document::eval(&format!(
            "document.querySelector('[data-rewind-turn=\"{opener}\"]')?.focus();"
        ));
    });
    rsx! {
        Modal {
            title: view.title.clone(),
            focus: if done {
                None
            } else if view.edit.is_some() {
                Some(".rewind-restore input".to_owned())
            } else {
                Some(".rewind-scope input".to_owned())
            },
            onclose: move |()| rewind(RewindInput::Cancel),
            footer: rsx! {
                match view.stage {
                    RewindStage::Loading => rsx! { span { class: "spinner", "Reading what would change…" } },
                    RewindStage::Working => rsx! { span { class: "spinner", "Rewinding…" } },
                    _ => rsx! {},
                }
                span { class: "spacer" }
                // Keyed by `done`, so the Close button is a new element and takes the keyboard the
                // radio held while the result is drawn.
                for closing in [done] {
                    button {
                        key: "{closing}",
                        class: "btn",
                        "data-slot": "button",
                        disabled: view.stage == RewindStage::Working,
                        onmounted: move |event| async move {
                            if closing {
                                let _ = event.set_focus(true).await;
                            }
                        },
                        onclick: move |_| rewind(RewindInput::Cancel),
                        if closing { "Close" } else { "{view.cancel_label}" }
                    }
                }
                if !done {
                    button {
                        class: "btn primary",
                        "data-slot": "button",
                        disabled: !view.can_confirm || busy,
                        "data-tip": "{confirm_tip}",
                        onclick: move |_| rewind(RewindInput::Confirm),
                        "{view.confirm_label}"
                    }
                }
            },
            if let Some(result) = &view.result {
                RewindResult { result: result.clone() }
            } else {
                div {
                    class: "form rewind-body",
                    onkeydown: move |event| {
                        if event.key() == Key::Enter && can_enter {
                            event.prevent_default();
                            rewind(RewindInput::Confirm);
                        }
                    },
                    p { class: "rewind-intro", "{view.intro}" }
                    if let Some(blocked) = &view.blocked {
                        Banner { text: blocked.clone(), tone: Tone::Warning }
                    }
                    if let Some(error) = &view.error {
                        Banner { text: error.clone(), tone: Tone::Danger }
                    }
                    if let Some(edit) = &view.edit {
                        label { class: "remember rewind-restore",
                            input {
                                r#type: "checkbox",
                                checked: edit.restore_files,
                                onchange: move |e| rewind(RewindInput::SetRestoreFiles { value: e.checked() }),
                            }
                            "{edit.restore_label}"
                        }
                    } else {
                        div {
                            class: "rewind-scopes",
                            role: "radiogroup",
                            aria_label: "{view.scopes_label}",
                            for scope in view.scopes.iter().cloned() {
                                ScopeRow { key: "{scope.id}", scope }
                            }
                        }
                    }
                    section { class: "rewind-undo", aria_label: "{view.undo_heading}",
                        h3 { class: "rewind-undo-heading", "{view.undo_heading}" }
                        ul { class: "rewind-undo-list",
                            for row in view.undo.iter().cloned() {
                                UndoRow { key: "{row.tag}-{row.path}", row }
                            }
                        }
                    }
                    if let Some(note) = &view.note {
                        div { class: "caption", "{note}" }
                    }
                    if view.requires_drop_pushed {
                        label { class: "remember",
                            input {
                                r#type: "checkbox",
                                checked: view.drop_pushed,
                                onchange: move |e| rewind(RewindInput::SetDropPushed { value: e.checked() }),
                            }
                            "{view.drop_pushed_label}"
                        }
                    }
                    if view.requires_primary_checkouts {
                        label { class: "remember",
                            input {
                                r#type: "checkbox",
                                checked: view.primary_checkouts,
                                onchange: move |e| rewind(RewindInput::SetPrimaryCheckouts { value: e.checked() }),
                            }
                            "{view.primary_checkouts_label}"
                        }
                    }
                }
            }
        }
    }
}

/// One way to rewind, as a radio row with its one-line consequence.
#[component]
fn ScopeRow(scope: RewindScopeView) -> Element {
    rsx! {
        label { class: if scope.selected { "rewind-scope selected" } else { "rewind-scope" },
            input {
                r#type: "radio",
                name: "rewind-scope",
                value: "{scope.id}",
                checked: scope.selected,
            }
            span { class: "rewind-scope-text",
                span { class: "rewind-scope-label", "{scope.label}" }
                span { class: "rewind-scope-hint", "{scope.consequence}" }
            }
        }
    }
}

/// One line of "What this undoes": the conversation, or a repository, with what is lost there.
#[component]
fn UndoRow(row: RewindUndoRowView) -> Element {
    rsx! {
        li { class: "rewind-undo-row",
            div { class: "rewind-undo-line",
                span { class: "rewind-undo-text",
                    span {
                        class: if row.mono { "rewind-undo-name mono" } else { "rewind-undo-name" },
                        "data-tip": "{row.path}",
                        "{row.name}"
                    }
                    span {
                        class: if row.nothing_to_undo { "rewind-undo-summary quiet" } else { "rewind-undo-summary" },
                        " · {row.summary}"
                    }
                }
                span { class: "rewind-undo-tag", "{row.tag}" }
            }
            for warning in row.warnings.iter() {
                div { class: "caption warn", "{warning}" }
            }
            if !row.outside_changes.is_empty() {
                ul { class: "folder-refused",
                    for path in row.outside_changes.iter() {
                        li { key: "{path}", class: "mono caption", "{path}" }
                    }
                }
            }
            if let Some(problem) = &row.problem {
                div { class: "caption danger", "{problem}" }
            }
        }
    }
}

#[component]
fn RewindResult(result: RewindResultView) -> Element {
    let tone = if result.undo_failed {
        Tone::Danger
    } else {
        Tone::Success
    };
    rsx! {
        div { class: "form",
            Banner { text: result.headline.clone(), tone }
            if let Some(message) = &result.message {
                p { class: "para", "{message}" }
            }
            ul { class: "card list rewind-repos",
                for repo in result.repos.iter() {
                    li { key: "{repo.path}", class: "row compact split",
                        div { class: "row-main",
                            div { class: "row-title", title: "{repo.path}", "{repo.name}" }
                            if let Some(error) = &repo.error {
                                div { class: "caption danger", "{error}" }
                            }
                        }
                        span { class: if repo.restored { "row-status t-success" } else { "row-status t-danger" },
                            "{repo.status_label}"
                        }
                    }
                }
            }
        }
    }
}
