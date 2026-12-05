//! Rewinding a conversation to before one of its messages (OT plan a2a61f62): the confirmation
//! dialog with what each repository would lose and the two boxes a risky rewind needs ticked, its
//! result, and the quiet row a rewind leaves in the thread. The `RewindView` says what is shown and
//! whether Rewind is allowed; this file draws it.

use dioxus::prelude::*;
use ot_app_core::{
    Intent, RewindInput, RewindRepoView, RewindResultView, RewindStage, RewindView, Tone, TurnView,
};

use crate::common::{Banner, Modal, send};

fn rewind(input: RewindInput) {
    send(Intent::Rewind { input });
}

/// A turn's Rewind (or Undo this rewind) action, quiet, under the turn.
#[component]
pub fn RewindAction(turn: TurnView) -> Element {
    if turn.rewind_label.is_empty() || turn.is_running {
        return rsx! {};
    }
    let id = turn.id.clone();
    let tip = if turn.can_rewind {
        turn.rewind_label.clone()
    } else {
        turn.rewind_disabled_reason.clone().unwrap_or_default()
    };
    rsx! {
        div { class: "turn-actions",
            button {
                class: "link",
                disabled: !turn.can_rewind,
                title: "{tip}",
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
            ot_app_core::PromptSegment::FileMention { label, .. } => label.clone(),
        })
        .collect();
    rsx! {
        div { class: "rewind-marker", role: "separator", aria_label: "{text}",
            span { class: "rewind-marker-line" }
            span { class: "rewind-marker-label", "{text}" }
            span { class: "rewind-marker-line" }
            RewindAction { turn }
        }
    }
}

/// The confirmation, while a rewind is under way.
#[component]
pub fn RewindDialog(view: RewindView) -> Element {
    let busy = matches!(view.stage, RewindStage::Loading | RewindStage::Working);
    let done = view.stage == RewindStage::Done;
    let confirm_tip = view.confirm_disabled_reason.clone().unwrap_or_default();
    rsx! {
        Modal {
            title: view.title.clone(),
            onclose: move |()| rewind(RewindInput::Cancel),
            footer: rsx! {
                match view.stage {
                    RewindStage::Loading => rsx! { span { class: "spinner", "Reading what would change…" } },
                    RewindStage::Working => rsx! { span { class: "spinner", "Rewinding…" } },
                    _ => rsx! {},
                }
                span { class: "spacer" }
                button {
                    class: "btn",
                    disabled: view.stage == RewindStage::Working,
                    onclick: move |_| rewind(RewindInput::Cancel),
                    if done { "Close" } else { "Cancel" }
                }
                if !done {
                    button {
                        class: "btn primary",
                        disabled: !view.can_confirm || busy,
                        title: "{confirm_tip}",
                        onclick: move |_| rewind(RewindInput::Confirm),
                        "Rewind"
                    }
                }
            },
            if let Some(result) = &view.result {
                RewindResult { result: result.clone() }
            } else {
                div { class: "form",
                    if let Some(blocked) = &view.blocked {
                        Banner { text: blocked.clone(), tone: Tone::Warning }
                    }
                    if let Some(error) = &view.error {
                        Banner { text: error.clone(), tone: Tone::Danger }
                    }
                    ul { class: "card list rewind-repos",
                        for repo in view.repos.iter().cloned() {
                            RepoRow { key: "{repo.path}", repo }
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

#[component]
fn RepoRow(repo: RewindRepoView) -> Element {
    rsx! {
        li { class: "row compact",
            div { class: "row-main",
                div { class: "row-title", title: "{repo.path}", "{repo.name}" }
                div { class: "row-sub", "{repo.files_label} · {repo.commits_label}" }
                for warning in repo.warnings.iter() {
                    div { class: "caption warn", "{warning}" }
                }
                if !repo.outside_changes.is_empty() {
                    ul { class: "folder-refused",
                        for path in repo.outside_changes.iter() {
                            li { key: "{path}", class: "mono caption", "{path}" }
                        }
                    }
                }
                if let Some(problem) = &repo.problem {
                    div { class: "caption danger", "{problem}" }
                }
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
