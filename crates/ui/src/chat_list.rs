//! The chats sidebar (ADR-24): sections, rows with a running indicator and a pin, inline rename,
//! a row menu, an undo toast and "Load more". Every decision (what can be renamed, when undo
//! ends) comes from the `ChatListView`; this file draws it and sends intents.

use dioxus::prelude::*;
use ot_app_core::{ChatListView, ChatRowView, Intent, UndoView};

use crate::common::{Banner, Dot, Empty, Icon, now_ms, relative_time, send};
use ot_app_core::Tone;

pub(crate) const ICON_PIN: &str = "M12 17v5M9 3h6l-1 6 3 3v2H7v-2l3-3z";
const ICON_NEW: &str = "M12 20h9M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z";
const ICON_MORE: &str = "M5 12h.01M12 12h.01M19 12h.01";

/// Opens a conversation: beside the list on a wide window, over it on a narrow one.
pub(crate) fn open_chat(wide: bool, chat_id: Option<String>) {
    send(if wide {
        Intent::SelectChat { chat_id }
    } else {
        Intent::OpenChat { chat_id }
    });
}

#[component]
pub fn ChatListScreen(view: ChatListView, wide: bool) -> Element {
    let renaming = use_signal(|| None::<String>);
    let menu = use_signal(|| None::<String>);
    let can_write = view.can_write;
    rsx! {
        div { class: "chat-list",
            div { class: "chat-list-top",
                button {
                    class: "btn new-chat",
                    disabled: !can_write,
                    title: view.write_disabled_reason.clone().unwrap_or_else(|| "Start a new chat".to_owned()),
                    onclick: move |_| open_chat(wide, None),
                    Icon { d: ICON_NEW }
                    "New chat"
                }
                if !can_write && let Some(reason) = &view.write_disabled_reason {
                    div { class: "caption", "{reason}" }
                }
            }
            if let Some(banner) = &view.banner {
                div { class: "chat-list-banner", Banner { text: banner.clone(), tone: view.banner_tone } }
            }
            div { class: "chat-list-body",
                if view.sections.is_empty() {
                    if view.loading {
                        div { class: "empty", "Loading…" }
                    } else {
                        Empty { text: view.empty_message.clone().unwrap_or_else(|| "No chats yet.".to_owned()) }
                    }
                } else {
                    for section in view.sections.iter() {
                        section { key: "{section.title}",
                            h3 { class: "chat-section", "{section.title}" }
                            ul { class: "chat-rows",
                                for row in section.rows.iter() {
                                    ChatRow {
                                        key: "{row.id}",
                                        row: row.clone(),
                                        wide,
                                        renaming,
                                        menu,
                                    }
                                }
                            }
                        }
                    }
                    if view.loading_more {
                        div { class: "list-footer", span { class: "spinner", "Loading more chats…" } }
                    } else if view.has_more {
                        div { class: "list-footer",
                            button {
                                class: "btn",
                                disabled: !view.can_load_more,
                                onclick: move |_| send(Intent::LoadMoreChats),
                                "Load more"
                            }
                        }
                    }
                }
            }
            if let Some(undo) = &view.undo {
                UndoToast { undo: undo.clone() }
            }
        }
    }
}

#[component]
fn ChatRow(
    row: ChatRowView,
    wide: bool,
    renaming: Signal<Option<String>>,
    menu: Signal<Option<String>>,
) -> Element {
    let id = row.id.clone();
    let is_renaming = renaming.read().as_deref() == Some(row.id.as_str());
    let menu_open = menu.read().as_deref() == Some(row.id.as_str());
    let class = if row.selected {
        "chat-row selected"
    } else {
        "chat-row"
    };
    let now = now_ms();
    rsx! {
        li { class: "{class}",
            if is_renaming {
                RenameField { row: row.clone(), renaming }
            } else {
                button {
                    class: "chat-row-main",
                    onclick: {
                        let id = id.clone();
                        move |_| open_chat(wide, Some(id.clone()))
                    },
                    oncontextmenu: {
                        let id = id.clone();
                        move |event| {
                            event.prevent_default();
                            menu.set(Some(id.clone()));
                        }
                    },
                    span { class: "chat-row-title",
                        if row.pinned {
                            Icon { d: ICON_PIN, class: "pin", filled: true }
                        }
                        span { class: "chat-row-text", "{row.title}" }
                    }
                    span { class: "chat-row-sub",
                        if row.running {
                            Dot { tone: Tone::Active, active: true }
                            span { class: "running", "Running" }
                            span { "·" }
                        }
                        "{relative_time(row.updated_at_ms, now)}"
                    }
                }
                button {
                    class: "icon-btn chat-row-more",
                    aria_label: "Chat actions",
                    title: "Rename, pin or delete",
                    onclick: {
                        let id = id.clone();
                        move |_| menu.set(Some(id.clone()))
                    },
                    Icon { d: ICON_MORE }
                }
            }
            if menu_open {
                div { class: "menu-backdrop", onclick: move |_| menu.set(None) }
                div { class: "menu", role: "menu",
                    button {
                        role: "menuitem",
                        disabled: !row.can_rename,
                        onclick: {
                            let id = id.clone();
                            move |_| {
                                menu.set(None);
                                renaming.set(Some(id.clone()));
                            }
                        },
                        "Rename"
                    }
                    button {
                        role: "menuitem",
                        disabled: !row.can_pin,
                        onclick: {
                            let (id, pinned) = (id.clone(), !row.pinned);
                            move |_| {
                                menu.set(None);
                                send(Intent::PinChat { chat_id: id.clone(), pinned });
                            }
                        },
                        if row.pinned { "Unpin" } else { "Pin" }
                    }
                    hr {}
                    button {
                        class: "danger",
                        role: "menuitem",
                        disabled: !row.can_delete,
                        title: row.delete_disabled_reason.clone().unwrap_or_default(),
                        onclick: {
                            let id = id.clone();
                            move |_| {
                                menu.set(None);
                                send(Intent::DeleteChat { chat_id: id.clone() });
                            }
                        },
                        "Delete"
                    }
                }
            }
        }
    }
}

/// The inline rename input: Enter or leaving it saves, Esc cancels.
#[component]
fn RenameField(row: ChatRowView, renaming: Signal<Option<String>>) -> Element {
    let mut draft = use_signal(|| row.title.clone());
    let id = row.id.clone();
    let title = row.title.clone();
    let mut commit = move || {
        // Enter removes the input, which blurs it: only the first call counts.
        if renaming.peek().as_deref() != Some(id.as_str()) {
            return;
        }
        renaming.set(None);
        let new = draft.peek().trim().to_owned();
        if !new.is_empty() && new != title {
            send(Intent::RenameChat {
                chat_id: id.clone(),
                title: new,
            });
        }
    };
    let mut on_blur = commit.clone();
    rsx! {
        input {
            class: "input rename-input",
            aria_label: "Chat title",
            value: "{draft}",
            onmounted: move |event| async move {
                let _ = event.set_focus(true).await;
            },
            oninput: move |event| draft.set(event.value()),
            onkeydown: move |event| match event.key() {
                Key::Enter => commit(),
                Key::Escape => renaming.set(None),
                _ => {}
            },
            onblur: move |_| on_blur(),
        }
    }
}

/// What a delete did, and a way back; the model owns the clock.
#[component]
fn UndoToast(undo: UndoView) -> Element {
    rsx! {
        div { class: "toast", role: "status",
            span { class: "toast-text", "{undo.message}" }
            if undo.restoring {
                span { class: "spinner", "Restoring…" }
            } else {
                button { class: "toast-action", onclick: move |_| send(Intent::UndoDeleteChat), "Undo" }
            }
        }
    }
}
