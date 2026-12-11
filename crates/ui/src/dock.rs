//! The plan chat dock (plan 43854e09): a composer at the foot of the plan and task screens that
//! grows upward into the plan's chat. Collapsed it is one row, the context chip and the composer;
//! expanded the thread sits above it, capped at about half the column. On a narrow window the dock
//! spans the screen above the tab bar, and expanded it is a sheet over the screen.
//!
//! The dock decides nothing: `DockView` says what is drawn and each control sends its intent
//! (`ToggleChatDock`, `SetChatDockExpanded`, `ClearDockSubject`, `OpenDockChat`; Return in the
//! composer sends `SendDockChat`). Esc is handled by the shell's key listener, which finds the
//! dock by its `.dock` class.

use dioxus::prelude::*;
use ot_app_core::{ComposerStyle, DockView, Intent};

use crate::chat::{PhaseStrip, Thread};
use crate::common::{Icon, Wide, send};
use crate::composer::Composer;

const ICON_CLOSE: &str = "M6 6l12 12M18 6L6 18";
const ICON_EXPAND: &str = "M6 15l6-6 6 6";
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
            div { class: "dock-head",
                Chip { dock: dock.clone() }
                span { class: "spacer" }
                if dock.expanded {
                    if dock.chat_id.is_some() {
                        button {
                            class: "icon-btn",
                            aria_label: "Open in Chats",
                            title: "Open in Chats",
                            onclick: move |_| send(Intent::OpenDockChat),
                            Icon { d: ICON_OPEN }
                        }
                    }
                    button {
                        class: "icon-btn",
                        aria_label: "Collapse chat",
                        title: "Collapse chat (Esc)",
                        onclick: move |_| send(Intent::SetChatDockExpanded { expanded: false }),
                        Icon { d: ICON_COLLAPSE }
                    }
                } else {
                    button {
                        class: "icon-btn",
                        aria_label: "Expand chat",
                        title: "Expand chat",
                        onclick: move |_| send(Intent::ToggleChatDock),
                        Icon { d: ICON_EXPAND }
                    }
                }
            }
            match &dock.thread {
                Some(thread) => rsx! {
                    if dock.expanded {
                        div { class: "dock-thread", Thread { view: thread.clone() } }
                        if thread.phase != ot_app_core::ChatPhase::Idle || thread.can_stop {
                            PhaseStrip { view: thread.clone() }
                        }
                    }
                    div { class: if dock.finding { "dock-composer busy" } else { "dock-composer" },
                        // Keyed by chat, so a plan's chat found later starts the typing state afresh.
                        Composer {
                            key: "{dock.chat_id.clone().unwrap_or_default()}",
                            composer: thread.composer.clone(),
                            online: online && !dock.finding,
                            focus: thread.focus_composer,
                            style: if dock.expanded { ComposerStyle::Dock } else { ComposerStyle::DockRow },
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
                    title: "Chat without this context",
                    onclick: move |_| send(Intent::ClearDockSubject),
                    Icon { d: ICON_CLOSE }
                }
            }
        } else {
            span { class: "dock-chip none", "No subject" }
        }
    }
}
