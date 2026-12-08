//! The new thread page: a heading, the composer with its setup strip (Works in, Worktree, Agent,
//! Access) under the bar, then "Start from an issue" and "Pick a thread back up". app-core decides
//! the labels, the values, which cards show and the rows (`ot_app_core::NewThreadView`); this
//! only draws them. Each strip cell is the composer's own picker, so a send uses what the cells
//! show; the bar leaves those pickers out on this page.

use dioxus::prelude::*;
use ot_app_core::{
    ChatView, ComposerView, Intent, NewThreadView, SetupCell, SetupCellView, StagedIssueView,
};

use crate::common::{Icon, send};
use crate::composer::{AccessSelect, AgentPicker, BrowserToggle, Composer};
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
                                                title: "{row.title}",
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
                                                title: "{row.title}",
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
                    title: "{staged.remove_label}",
                    aria_label: "{staged.remove_label}",
                    onclick: move |_| send(Intent::ClearThreadIssue),
                    Icon { d: ICON_REMOVE }
                }
            }
            span { class: "issue-chips-hint", "{staged.note}" }
        }
    }
}

/// The five cells under the composer's bar. Each shows its label over the composer's own picker,
/// whose button reads the cell's value; the order is the focus order.
#[component]
pub(crate) fn SetupStrip(
    composer: ComposerView,
    cells: Vec<SetupCellView>,
    disabled: bool,
) -> Element {
    rsx! {
        div { class: "setup-strip", role: "group", aria_label: "Where and how the agent works",
            for cell in cells.iter().cloned() {
                div {
                    key: "{cell.label}",
                    class: if cell.warn { "setup-cell warn" } else { "setup-cell" },
                    role: "group",
                    aria_label: "{cell.label}",
                    title: cell.disabled_reason.clone().unwrap_or_default(),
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
                            SetupCell::Agent => rsx! {
                                AgentPicker { composer: composer.clone(), disabled: off, summary: Some(cell.value.clone()) }
                            },
                            SetupCell::Access => rsx! {
                                AccessSelect { composer: composer.clone(), disabled: off }
                            },
                            SetupCell::Browser => rsx! {
                                BrowserToggle { composer: composer.clone(), disabled: disabled }
                            },
                        }
                    }
                }
            }
        }
    }
}
