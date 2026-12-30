//! The new thread page: a heading, the composer with its setup strip (Works in, Worktree) under
//! the bar, then "Start from an issue" and "Pick a thread back up". app-core decides
//! the labels, the values, which cards show and the rows (`ot_app_core::NewThreadView`); this
//! only draws them. Each strip cell is the composer's own picker, so a send uses what the cells
//! show. The agent, access and browser cells app-core also lists are left out: the composer's
//! control row holds those everywhere.

use dioxus::prelude::*;
use ot_app_core::{
    ChatView, ComposerView, HostPickerView, Intent, NewThreadView, RepositoryHostsView, SetupCell,
    SetupCellView, StagedIssueView,
};

use crate::common::{Icon, send};
use crate::composer::Composer;
use crate::target_picker::Targets;
use crate::worktree_picker::{WorktreePicker, WorktreePrompts};

const ICON_REMOVE: &str = "M6 6l12 12M18 6L6 18";

/// A thread not started: what takes the place of an empty conversation.
#[component]
pub(crate) fn NewThreadPage(view: ChatView, page: NewThreadView, online: bool) -> Element {
    let key = view.chat_id.clone().unwrap_or_else(|| "new".to_owned());
    rsx! {
        div { class: "new-thread",
            div { class: "new-thread-page",
                div { class: "new-thread-head",
                    h2 { class: "new-thread-title", "{page.heading}" }
                    span { class: "new-thread-sub", "{page.subheading}" }
                }
                if !online {
                    div { class: "chat-offline", "You are offline. Threads are read-only until the daemon is back." }
                }
                WorktreePrompts { prompts: view.worktree_prompts.clone() }
                if let Some(staged) = &page.staged_issue {
                    StagedIssue { staged: staged.clone() }
                }
                if let Some(host) = &page.host {
                    HostPicker { host: host.clone() }
                }
                Composer {
                    key: "{key}",
                    composer: view.composer.clone(),
                    online,
                    focus: view.focus_composer,
                    setup: page.setup.clone(),
                }
                if page.issues.is_some() || page.recent.is_some() {
                    div { class: "new-thread-cards",
                        if let Some(issues) = &page.issues {
                            section { class: "new-thread-card", aria_label: "{issues.heading}",
                                h3 { class: "new-thread-card-title", "{issues.heading}" }
                                for row in issues.rows.iter().cloned() {
                                    {
                                        let key = row.key.clone();
                                        rsx! {
                                            button {
                                                key: "{row.key}",
                                                r#type: "button",
                                                class: "new-thread-row issue",
                                                "data-tip": "{row.title}",
                                                onclick: move |_| send(Intent::StartThreadFromIssue { key: key.clone() }),
                                                span { class: "new-thread-mark issue", aria_hidden: "true" }
                                                span { class: "mono new-thread-key", "{row.display_key}" }
                                                span { class: "new-thread-text", "{row.title}" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(recent) = &page.recent {
                            section { class: "new-thread-card", aria_label: "{recent.heading}",
                                h3 { class: "new-thread-card-title", "{recent.heading}" }
                                for row in recent.rows.iter().cloned() {
                                    {
                                        let id = row.chat_id.clone();
                                        rsx! {
                                            button {
                                                key: "{row.chat_id}",
                                                r#type: "button",
                                                class: "new-thread-row",
                                                "data-tip": "{row.title}",
                                                onclick: move |_| crate::chat_list::open_chat(Some(id.clone())),
                                                span { class: "new-thread-mark", aria_hidden: "true" }
                                                span { class: "new-thread-text", "{row.title}" }
                                                span { class: "new-thread-when", "{row.when}" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Where the thread runs, when its repository is on several environments (plan 01a2a1cb, R12):
/// Auto, or one of them, favorites first. An environment that does not answer is dimmed.
#[component]
fn HostPicker(host: HostPickerView) -> Element {
    rsx! {
        div { class: "host-picker", role: "group", aria_label: "{host.label}",
            span { class: "host-picker-label", "{host.label}" }
            for (at , choice) in host.choices.iter().cloned().enumerate() {
                {
                    let id = choice.id.clone();
                    rsx! {
                        button {
                            key: "{at}",
                            r#type: "button",
                            class: if choice.selected { "host-choice selected" } else { "host-choice" },
                            "data-row": "host-choice",
                            "data-tip": "{choice.detail}",
                            aria_pressed: "{choice.selected}",
                            disabled: choice.disabled,
                            onclick: move |_| send(Intent::PickHost { id: id.clone() }),
                            if choice.favorite {
                                span { class: "host-star", aria_hidden: "true", "★" }
                            }
                            span { class: "host-name", "{choice.name}" }
                        }
                    }
                }
            }
            span { class: "host-picker-value", "{host.value}" }
        }
    }
}

/// A repository's Hosts card: each environment's weight for Auto, stepped by ten.
#[component]
pub(crate) fn HostsBlock(view: RepositoryHostsView) -> Element {
    let max = view.max;
    rsx! {
        section { class: "pg-card", aria_label: "{view.title}",
            div { class: "pg-card-head",
                h2 { class: "pg-card-title", "{view.title}" }
                span { class: "pg-card-sub", "{view.note}" }
            }
            div { class: "pg-card-body",
                for row in view.rows.iter().cloned() {
                    {
                        let (less, more) = (row.environment.clone(), row.environment.clone());
                        let (less_repo, more_repo) = (view.repository_id.clone(), view.repository_id.clone());
                        let (down, up) = (row.weight.saturating_sub(10), row.weight.saturating_add(10).min(max));
                        rsx! {
                            div { key: "{row.environment}", class: "host-weight-row", "data-row": "host-weight",
                                span { class: "host-weight-name",
                                    span { "{row.name}" }
                                    span { class: "host-weight-status", "{row.status}" }
                                }
                                span { class: "host-weight-control",
                                    button {
                                        r#type: "button",
                                        class: "btn",
                                        "data-slot": "button",
                                        aria_label: "Lower the weight of {row.name}",
                                        "data-row": "host-weight-down",
                                        disabled: row.weight == 0,
                                        onclick: move |_| send(Intent::SetHostWeight {
                                            repository_id: less_repo.clone(),
                                            environment: less.clone(),
                                            weight: down,
                                        }),
                                        "−"
                                    }
                                    span { class: "host-weight-value", "{row.label}" }
                                    button {
                                        r#type: "button",
                                        class: "btn",
                                        "data-slot": "button",
                                        aria_label: "Raise the weight of {row.name}",
                                        "data-row": "host-weight-up",
                                        disabled: row.weight >= max,
                                        onclick: move |_| send(Intent::SetHostWeight {
                                            repository_id: more_repo.clone(),
                                            environment: more.clone(),
                                            weight: up,
                                        }),
                                        "+"
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The issue staged for the thread: a chip above the field, with a way to drop it.
#[component]
fn StagedIssue(staged: StagedIssueView) -> Element {
    rsx! {
        div { class: "issue-chips new-thread-staged",
            span { class: "issue-chip", title: "{staged.title}",
                span { class: "issue-chip-open",
                    span { class: "mono", "{staged.display_key}" }
                    span { class: "issue-chip-title", "{staged.title}" }
                }
                button {
                    r#type: "button",
                    class: "issue-chip-remove",
                    "data-tip": "{staged.remove_label}",
                    aria_label: "{staged.remove_label}",
                    onclick: move |_| send(Intent::ClearThreadIssue),
                    Icon { d: ICON_REMOVE }
                }
            }
            span { class: "issue-chips-hint", "{staged.note}" }
        }
    }
}

/// The where-it-runs cells under the composer's bar. Each shows its label over the composer's
/// own picker, whose button reads the cell's value; the order is the focus order.
#[component]
pub(crate) fn SetupStrip(
    composer: ComposerView,
    cells: Vec<SetupCellView>,
    disabled: bool,
) -> Element {
    rsx! {
        div { class: "setup-strip", role: "group", aria_label: "Where and how the agent works",
            for cell in cells.iter().filter(|cell| matches!(cell.cell, SetupCell::WorksIn | SetupCell::Worktree)).cloned() {
                div {
                    key: "{cell.label}",
                    class: if cell.warn { "setup-cell warn" } else { "setup-cell" },
                    role: "group",
                    aria_label: "{cell.label}",
                    "data-tip": cell.disabled_reason.clone().unwrap_or_default(),
                    span { class: "setup-label", "{cell.label}" }
                    {
                        let off = disabled || cell.disabled_reason.is_some();
                        match cell.cell {
                            SetupCell::WorksIn => rsx! {
                                Targets { composer: composer.clone(), disabled: off, summary: Some(cell.value.clone()) }
                            },
                            SetupCell::Worktree if composer.worktree.visible => rsx! {
                                WorktreePicker { picker: composer.worktree.clone(), summary: Some(cell.value.clone()) }
                            },
                            SetupCell::Worktree => rsx! {
                                span { class: "setup-static", "{cell.value}" }
                            },
                            // The composer's control row holds these: the model chip, the
                            // access shield and the browser switch.
                            SetupCell::Agent | SetupCell::Access | SetupCell::Browser => rsx! {},
                        }
                    }
                }
            }
        }
    }
}
