//! The chats sidebar (ADR-24): sections, rows with a running indicator and a pin, inline rename,
//! a row menu, an undo toast and "Load more". Every decision (what can be renamed, when undo
//! ends) comes from the `ChatListView`; this file draws it and sends intents.

use dioxus::prelude::*;
use ot_app_core::{ChatListView, ChatRowView, Intent, UndoView};
use ot_app_core::{CopyActionView, RowActionView};

use crate::common::{Banner, Dot, Empty, Icon, copy_text, now_ms, relative_time, send};
use ot_app_core::Tone;

pub(crate) const ICON_PIN: &str = "M12 17v5M9 3h6l-1 6 3 3v2H7v-2l3-3z";
const ICON_NEW: &str = "M12 20h9M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z";
const ICON_BACK: &str = "M15 18l-6-6 6-6";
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
    let menu = use_signal(|| None::<String>);
    let can_write = view.can_write;
    let archived = view.archived;
    let renaming_id = view.renaming_id.clone();
    rsx! {
        div {
            class: "chat-list",
            tabindex: "0",
            onkeydown: move |event| {
                // Text fields inside the list stop their own key events, so only list focus gets here.
                let mods = event.modifiers();
                if mods.ctrl() || mods.alt() || mods.meta() {
                    return;
                }
                if let Key::Character(key) = event.key()
                    && key.chars().count() == 1
                    && key.chars().all(char::is_alphabetic)
                {
                    send(Intent::ChatShortcut { key });
                }
            },
            if archived {
                div { class: "chat-list-top archived-head",
                    button {
                        class: "icon-btn",
                        aria_label: "Back to threads",
                        title: "Back to threads",
                        onclick: move |_| send(Intent::ToggleArchivedChats),
                        Icon { d: ICON_BACK }
                    }
                    h2 { class: "archived-title", "Archived" }
                }
            } else {
                div { class: "chat-list-top",
                button {
                    class: "btn new-chat",
                    disabled: !can_write,
                    title: view.write_disabled_reason.clone().unwrap_or_else(|| "Start a new thread".to_owned()),
                    onclick: move |_| open_chat(wide, None),
                    Icon { d: ICON_NEW }
                    "New thread"
                }
                if !can_write && let Some(reason) = &view.write_disabled_reason {
                    div { class: "caption", "{reason}" }
                }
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
                        Empty { text: view.empty_message.clone().unwrap_or_else(|| "No threads yet.".to_owned()) }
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
                                        renaming: renaming_id.as_deref() == Some(row.id.as_str()),
                                        menu,
                                    }
                                }
                            }
                        }
                    }
                }
                if !view.sections.is_empty() {
                    if view.loading_more {
                        div { class: "list-footer", span { class: "spinner", "Loading more threads…" } }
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
                if !archived {
                    div { class: "list-footer",
                        button {
                            class: "btn archived-entry",
                            onclick: move |_| send(Intent::ToggleArchivedChats),
                            "Archived"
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
fn ChatRow(row: ChatRowView, wide: bool, renaming: bool, menu: Signal<Option<String>>) -> Element {
    let id = row.id.clone();
    let menu_open = menu.read().as_deref() == Some(row.id.as_str());
    let mut class = String::from("chat-row");
    if row.selected {
        class.push_str(" selected");
    }
    if menu_open {
        class.push_str(" menu-open");
    }
    let now = now_ms();
    rsx! {
        li { class: "{class}",
            if renaming {
                RenameField { row: row.clone() }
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
                        if row.unread {
                            span { class: "unread-dot", role: "img", aria_label: "Unread" }
                        }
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
                        if row.scheduled {
                            span {
                                class: "sched-mark",
                                title: row.schedule_name.clone().unwrap_or_else(|| "Made by a schedule".to_owned()),
                                Icon { d: crate::scheduled::ICON_CLOCK }
                                match &row.schedule_name {
                                    Some(name) => format!("Scheduled · {name}"),
                                    None => "Scheduled".to_owned(),
                                }
                            }
                            span { "·" }
                        }
                        "{relative_time(row.updated_at_ms, now)}"
                    }
                }
                button {
                    class: "icon-btn chat-row-more",
                    aria_label: "Thread actions",
                    title: "Thread actions",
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
                    for action in row.actions.iter().cloned() {
                        MenuItem { key: "{action.label}", chat_id: id.clone(), action, menu }
                    }
                    if !row.copy_actions.is_empty() {
                        hr {}
                        for copy in row.copy_actions.iter().cloned() {
                            CopyItem { key: "{copy.label}", copy, menu }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn MenuItem(chat_id: String, action: RowActionView, menu: Signal<Option<String>>) -> Element {
    let class = if action.destructive { "danger" } else { "" };
    let id = action.id;
    rsx! {
        button {
            class,
            role: "menuitem",
            disabled: !action.enabled,
            onclick: move |_| {
                menu.set(None);
                send(Intent::ChatRowAction { chat_id: chat_id.clone(), action: id });
            },
            span { class: "menu-label", "{action.label}" }
            span { class: "menu-shortcut", "{action.shortcut}" }
        }
    }
}

/// A "Copy …" entry of the row menu: writes its text to the clipboard and closes the menu.
#[component]
fn CopyItem(copy: CopyActionView, menu: Signal<Option<String>>) -> Element {
    rsx! {
        button {
            role: "menuitem",
            onclick: move |_| {
                menu.set(None);
                copy_text(&copy.text);
            },
            span { class: "menu-label", "{copy.label}" }
        }
    }
}

/// The inline rename input: Enter or leaving it saves, Esc cancels. Its keys never reach the
/// list's one-letter shortcuts.
#[component]
fn RenameField(row: ChatRowView) -> Element {
    let mut draft = use_signal(|| row.title.clone());
    let mut done = use_signal(|| false);
    let id = row.id.clone();
    let title = row.title.clone();
    let mut commit = move || {
        // Enter removes the input, which blurs it: only the first call counts.
        if done.replace(true) {
            return;
        }
        let new = draft.peek().trim().to_owned();
        if !new.is_empty() && new != title {
            send(Intent::RenameChat {
                chat_id: id.clone(),
                title: new,
            });
        } else {
            send(Intent::CancelRenameChat);
        }
    };
    let mut on_blur = commit.clone();
    rsx! {
        input {
            class: "input rename-input",
            aria_label: "Thread title",
            value: "{draft}",
            onmounted: move |event| async move {
                let _ = event.set_focus(true).await;
            },
            oninput: move |event| draft.set(event.value()),
            onkeydown: move |event| {
                event.stop_propagation();
                match event.key() {
                    Key::Enter => commit(),
                    Key::Escape if !done.replace(true) => send(Intent::CancelRenameChat),
                    _ => {}
                }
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
