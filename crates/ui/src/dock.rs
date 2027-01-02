//! The plan chat dock (plan 43854e09): a strip at the foot of the plan and task screens, over a
//! compact composer. The strip says how many messages the plan's chat has and how its last reply
//! starts, and "Open chat" opens it: the plan screen's Chat tab, or on a task screen the dock
//! expanded into the thread, capped at about half the column. On a narrow window the dock spans
//! the screen above the tab bar, and expanded it is a sheet over the screen.
//!
//! The dock decides nothing: `DockView` says what is drawn and each control sends its intent
//! (`SetPlanTab`, `SetChatDockExpanded`, `ClearDockSubject`, `OpenDockChat`; Return in the
//! composer sends `SendDockChat`, which stays on the tab). Esc is handled by the shell's key
//! listener, which finds the dock by its `.dock` class.

use dioxus::prelude::*;
use ot_app_core::{ComposerStyle, DockView, Intent, PlanTab, TurnItemView};

use crate::chat::{LiveStatus, StatusStrip, Thread};
use crate::common::{Icon, Wide, send};
use crate::composer::Composer;
use crate::goal::GoalStrip;
use crate::request_card::DockedAsks;

const ICON_CLOSE: &str = "M6 6l12 12M18 6L6 18";
const ICON_COLLAPSE: &str = "M6 9l6 6 6-6";
const ICON_OPEN: &str = "M14 4h6v6M20 4l-9 9M18 14v5H5V6h5";

#[component]
pub fn Dock(dock: DockView, online: bool) -> Element {
    let wide: Wide = use_context();
    let sheet = dock.expanded && !wide.0();
    let class = match (dock.expanded, sheet) {
        (_, true) => "dock expanded sheet",
        (true, false) => "dock expanded",
        (false, false) => "dock",
    };
    rsx! {
        if sheet {
            div {
                class: "drawer-backdrop",
                onclick: move |_| send(Intent::SetChatDockExpanded { expanded: false }),
            }
        }
        section { class: "{class}", aria_label: "Plan chat",
            if dock.expanded {
                div { class: "dock-head",
                    Chip { dock: dock.clone() }
                    span { class: "spacer" }
                    if dock.chat_id.is_some() {
                        button {
                            class: "icon-btn",
                            aria_label: "Open in Chats",
                            "data-tip": "Open in Chats",
                            onclick: move |_| send(Intent::OpenDockChat),
                            Icon { d: ICON_OPEN }
                        }
                    }
                    button {
                        class: "icon-btn",
                        aria_label: "Collapse chat",
                        "data-tip": "Collapse chat (Esc)",
                        onclick: move |_| send(Intent::SetChatDockExpanded { expanded: false }),
                        Icon { d: ICON_COLLAPSE }
                    }
                }
            } else {
                Strip { dock: dock.clone() }
            }
            // Outside the expanded thread: the collapsed dock still says what needs the user.
            LiveStatus {
                text: dock.thread.as_ref().map(|t| t.status_strip.announcement.clone()).unwrap_or_default(),
            }
            match &dock.thread {
                Some(thread) => rsx! {
                    if dock.expanded {
                        div { class: "dock-thread", Thread { view: thread.clone() } }
                        StatusStrip { strip: thread.status_strip.clone() }
                    }
                    if let Some(turn) = thread.turns.last().filter(|t| t.is_running) {
                        if dock.expanded {
                            DockedAsks { turn_id: turn.id.clone(), items: turn.items.clone() }
                        } else if turn.items.iter().any(|i| matches!(i, TurnItemView::PermissionPrompt { .. } | TurnItemView::QuestionPrompt { .. } | TurnItemView::SecretPrompt { .. })) {
                            // Collapsed, the card is off screen: the strip says so and opens it.
                            button {
                                class: "asks-strip asks-strip-button",
                                onclick: move |_| send(Intent::SetChatDockExpanded { expanded: true }),
                                span { class: "asks-strip-label", "Needs you" }
                                span { class: "asks-strip-what", "Open the chat to answer" }
                            }
                        }
                    }
                    if let Some(goal) = &thread.goal {
                        GoalStrip { goal: goal.clone() }
                    }
                    div { class: if dock.finding { "dock-composer busy" } else { "dock-composer" },
                        // Keyed by chat, so a plan's chat found later starts the typing state afresh.
                        Composer {
                            key: "{dock.chat_id.clone().unwrap_or_default()}",
                            composer: thread.composer.clone(),
                            online: online && !dock.finding,
                            focus: thread.focus_composer,
                            style: if dock.expanded { ComposerStyle::Dock } else { ComposerStyle::DockRow },
                            queued: if dock.expanded { thread.queued.clone() } else { Vec::new() },
                            queue_note: if dock.expanded { thread.queue_note.clone() } else { None },
                        }
                    }
                },
                None => rsx! {
                    if dock.finding {
                        div { class: "dock-note muted", "Finding the plan's chat…" }
                    }
                },
            }
            if let Some(error) = &dock.error {
                div { class: "dock-note muted", "{error}" }
            }
        }
    }
}

/// The collapsed dock's strip: the chip, the message count, the start of the last reply and
/// "Open chat".
#[component]
fn Strip(dock: DockView) -> Element {
    let chat_is_tab = dock.chat_is_tab;
    rsx! {
        div { class: "dock-strip",
            Chip { dock: dock.clone() }
            span { class: "dock-count", "{dock.messages_label}" }
            if let Some(reply) = &dock.last_reply {
                span { class: "dock-reply", title: "{reply}", "{reply}" }
            } else {
                span { class: "spacer" }
            }
            button {
                class: "link dock-open",
                onclick: move |_| {
                    if chat_is_tab {
                        send(Intent::SetPlanTab { tab: PlanTab::Chat });
                    } else {
                        send(Intent::SetChatDockExpanded { expanded: true });
                    }
                },
                "Open chat"
            }
        }
    }
}

/// What the next turn is about: "Plan" or "Task 3" with a clear button, or muted when cleared.
#[component]
fn Chip(dock: DockView) -> Element {
    rsx! {
        if dock.has_subject {
            span { class: "dock-chip",
                span { "{dock.subject_label}" }
                button {
                    class: "dock-chip-clear",
                    aria_label: "Chat without {dock.subject_label} as context",
                    "data-tip": "Chat without this context",
                    onclick: move |_| send(Intent::ClearDockSubject),
                    Icon { d: ICON_CLOSE }
                }
            }
        } else {
            span { class: "dock-chip none", "No subject" }
        }
    }
}
