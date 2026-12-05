//! The chats sidebar (ADR-24): sections, rows with a running indicator and a pin, inline rename,
//! a row menu, an undo toast and "Load more". Every decision (what can be renamed, when undo
//! ends) comes from the `ChatListView`; this file draws it and sends intents.
//!
//! Groups are sections of kind `Group`: a collapsible header with rename and delete, drawn between
//! Pinned and the date buckets. Drag a row onto a group to move it there, onto the date area to
//! take it out, and drag a group header onto another to reorder. The drag itself is UI state (what
//! is held, what it hovers); the move is an intent and the model updates the list at once.

use dioxus::prelude::*;
use ot_app_core::{
    ChatDropTarget, ChatListView, ChatRowView, ChatSectionKind, ChatSectionView, GroupTargetKind,
    GroupTargetView, Intent, UndoView,
};
use ot_app_core::{CopyActionView, RowAction, RowActionView};

use crate::common::{Banner, Dot, Empty, Icon, control_tooltip, now_ms, relative_time, send};
use ot_app_core::{Control, Tone};

pub(crate) const ICON_PIN: &str = "M12 17v5M9 3h6l-1 6 3 3v2H7v-2l3-3z";
const ICON_NEW: &str = "M12 20h9M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z";
const ICON_PLAN: &str = "M4 6h16M4 12h16M4 18h10";
const ICON_BACK: &str = "M15 18l-6-6 6-6";
pub(crate) const ICON_MORE: &str = "M5 12h.01M12 12h.01M19 12h.01";
const ICON_CHEVRON: &str = "M9 18l6-6-6-6";
const ICON_NEW_GROUP: &str =
    "M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2zM12 11v6M9 14h6";
const ICON_TRASH: &str = "M3 6h18M8 6V4h8v2M6 6l1 14h10l1-14";

/// What the pointer holds while a drag is under way. Ids are the view's string ids.
#[derive(Clone, Debug, PartialEq)]
enum Drag {
    Chat(String),
    Group(String),
}

/// The date area's drop key: where a dragged row is taken out of its group (and out of Settled).
const UNGROUPED: &str = "ungrouped";
/// The Pinned section's drop key.
const PINNED: &str = "pinned";
/// The Settled section's drop key.
const SETTLED: &str = "settled";

type DragState = Signal<Option<Drag>>;
/// The drop target the drag hovers: a group id or [`UNGROUPED`].
type OverState = Signal<Option<String>>;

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
    let drag: DragState = use_signal(|| None);
    let over: OverState = use_signal(|| None);
    let can_write = view.can_write;
    let archived = view.archived;
    // Rows drag and groups edit only in the chat list, not the archived view.
    let can_edit = can_write && !archived;
    let renaming_id = view.renaming_id.clone();
    let renaming_group_id = view.renaming_group_id.clone();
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
                div { class: "chat-list-controls",
                    if view.can_filter {
                        FilterField { initial: view.filter.clone(), searching: view.filter_searching }
                    } else {
                        div { class: "chat-list-controls-gap" }
                    }
                    button {
                        class: "icon-btn new-chat",
                        disabled: !can_write,
                        aria_label: Control::NewThread.label(),
                        title: view.write_disabled_reason.clone().unwrap_or_else(|| control_tooltip(Control::NewThread)),
                        onclick: move |_| open_chat(wide, None),
                        Icon { d: ICON_NEW }
                    }
                    if !archived {
                        button {
                            class: "icon-btn new-group",
                            disabled: !can_write,
                            aria_label: Control::NewGroup.label(),
                            title: view.write_disabled_reason.clone().unwrap_or_else(|| control_tooltip(Control::NewGroup)),
                            onclick: move |_| send(Intent::StartNewChatGroup { chat_id: None }),
                            Icon { d: ICON_NEW_GROUP }
                        }
                    }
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
                if view.new_group.is_some() {
                    NewGroupField {}
                }
                if let Some(note) = &view.filter_note {
                    div { class: "caption", "{note}" }
                }
                if view.sections.is_empty() {
                    if view.loading {
                        div { class: "empty", "Loading…" }
                    } else {
                        Empty { text: view.empty_message.clone().unwrap_or_else(|| "No threads yet.".to_owned()) }
                    }
                } else {
                    for section in view.sections.iter().filter(|s| s.kind == ChatSectionKind::Pinned) {
                        SectionRows {
                            key: "{section.title}",
                            section: section.clone(),
                            wide,
                            renaming_id: renaming_id.clone(),
                            can_write: can_edit,
                            menu,
                            drag,
                            over,
                        }
                    }
                    for section in view.sections.iter().filter(|s| s.kind == ChatSectionKind::Group) {
                        GroupSection {
                            key: "{section.group_id.clone().unwrap_or_default()}",
                            section: section.clone(),
                            wide,
                            renaming_id: renaming_id.clone(),
                            renaming: section.group_id.is_some() && section.group_id == renaming_group_id,
                            can_write: can_edit,
                            menu,
                            drag,
                            over,
                        }
                    }
                    div {
                        class: if over.read().as_deref() == Some(UNGROUPED) { "chat-ungrouped drop-over" } else { "chat-ungrouped" },
                        ondragover: move |event| {
                            if matches!(*drag.read(), Some(Drag::Chat(_))) {
                                event.prevent_default();
                                set_over(over, UNGROUPED);
                            }
                        },
                        ondragleave: move |_| clear_over(over, UNGROUPED),
                        ondrop: move |event| {
                            event.prevent_default();
                            drop_on(drag, over, None);
                        },
                        // The Active header (no rows) and the date buckets after it.
                        for section in view.sections.iter().filter(|s| !matches!(s.kind, ChatSectionKind::Group | ChatSectionKind::Pinned | ChatSectionKind::Settled)) {
                            SectionRows {
                                key: "{section.title}",
                                section: section.clone(),
                                wide,
                                renaming_id: renaming_id.clone(),
                                can_write: can_edit,
                                menu,
                                drag,
                                over,
                            }
                        }
                    }
                    for section in view.sections.iter().filter(|s| s.kind == ChatSectionKind::Settled) {
                        SettledSection {
                            key: "{section.title}",
                            section: section.clone(),
                            wide,
                            renaming_id: renaming_id.clone(),
                            can_write: can_edit,
                            menu,
                            drag,
                            over,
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

fn set_over(mut over: OverState, key: &str) {
    if over.peek().as_deref() != Some(key) {
        over.set(Some(key.to_owned()));
    }
}

fn clear_over(mut over: OverState, key: &str) {
    if over.peek().as_deref() == Some(key) {
        over.set(None);
    }
}

/// A drop: a row lands in `group` (`None`: out of its group and Settled, into Active), a group header takes the place of
/// the header it lands on.
fn drop_on(mut drag: DragState, mut over: OverState, group: Option<&str>) {
    let held = drag.write().take();
    over.set(None);
    match (held, group) {
        (Some(Drag::Chat(chat_id)), Some(group_id)) => send(Intent::DropChat {
            chat_id,
            target: ChatDropTarget::Group {
                group_id: group_id.to_owned(),
            },
        }),
        (Some(Drag::Chat(chat_id)), None) => send(Intent::DropChat {
            chat_id,
            target: ChatDropTarget::Active,
        }),
        (Some(Drag::Group(group_id)), Some(target)) if group_id != target => {
            send(Intent::MoveChatGroup {
                group_id,
                target_id: target.to_owned(),
            });
        }
        _ => {}
    }
}

/// A titled run of rows: Pinned, the Active header (no rows) or a date bucket. Pinned takes
/// dropped rows.
#[component]
fn SectionRows(
    section: ChatSectionView,
    wide: bool,
    renaming_id: Option<String>,
    can_write: bool,
    menu: Signal<Option<String>>,
    drag: DragState,
    over: OverState,
) -> Element {
    let pinned = section.kind == ChatSectionKind::Pinned;
    let hovered = pinned && over.read().as_deref() == Some(PINNED);
    rsx! {
        section {
            class: if hovered { "chat-pinned drop-over" } else { "chat-pinned" },
            ondragover: move |event| {
                if pinned && matches!(*drag.read(), Some(Drag::Chat(_))) {
                    event.prevent_default();
                    event.stop_propagation();
                    set_over(over, PINNED);
                }
            },
            ondragleave: move |_| clear_over(over, PINNED),
            ondrop: move |event| {
                if pinned {
                    event.prevent_default();
                    event.stop_propagation();
                    drop_chat(drag, over, ChatDropTarget::Pinned);
                }
            },
            h3 { class: "chat-section", "{section.title}" }
            if !section.rows.is_empty() {
                ul { class: "chat-rows",
                    for row in section.rows.iter() {
                        ChatRow {
                            key: "{row.id}",
                            row: row.clone(),
                            wide,
                            renaming: renaming_id.as_deref() == Some(row.id.as_str()),
                            draggable: can_write,
                            menu,
                            drag,
                        }
                    }
                }
            }
        }
    }
}

/// A drop of a held row on `target`.
fn drop_chat(mut drag: DragState, mut over: OverState, target: ChatDropTarget) {
    let held = drag.write().take();
    over.set(None);
    if let Some(Drag::Chat(chat_id)) = held {
        send(Intent::DropChat { chat_id, target });
    }
}

/// The Settled section: a collapsed header with the loaded count, its rows (each with the reason
/// it settled) and a "Show more" button while the daemon has more. It takes dropped rows, which
/// settles them; dragging a row out onto Active reactivates it.
#[component]
fn SettledSection(
    section: ChatSectionView,
    wide: bool,
    renaming_id: Option<String>,
    can_write: bool,
    menu: Signal<Option<String>>,
    drag: DragState,
    over: OverState,
) -> Element {
    let hovered = over.read().as_deref() == Some(SETTLED);
    let mut class = String::from("chat-group chat-settled");
    if !section.collapsed {
        class.push_str(" open");
    }
    if hovered {
        class.push_str(" drop-over");
    }
    let loaded = section.rows.len();
    let plus = if section.has_more { "+" } else { "" };
    let show_count = loaded > 0 || (!section.collapsed && !section.loading);
    rsx! {
        section {
            class: "{class}",
            ondragover: move |event| {
                if matches!(*drag.read(), Some(Drag::Chat(_))) {
                    event.prevent_default();
                    set_over(over, SETTLED);
                }
            },
            ondragleave: move |_| clear_over(over, SETTLED),
            ondrop: move |event| {
                event.prevent_default();
                drop_chat(drag, over, ChatDropTarget::Settled);
            },
            div { class: "chat-group-head chat-settled-head",
                button {
                    class: "chat-group-toggle",
                    aria_expanded: "{!section.collapsed}",
                    title: if section.collapsed { "Show settled threads" } else { "Hide settled threads" },
                    onclick: move |_| send(Intent::ToggleSettledChats),
                    Icon { d: ICON_CHEVRON, class: "chevron" }
                    h3 { class: "chat-section", "{section.title}" }
                    if show_count {
                        span { class: "chat-group-count", "{loaded}{plus}" }
                    }
                }
            }
            if !section.collapsed {
                if section.loading {
                    div { class: "caption chat-group-empty", "Loading…" }
                } else if section.rows.is_empty() {
                    div { class: "caption chat-group-empty", "Nothing settled yet" }
                } else {
                    ul { class: "chat-rows",
                        for row in section.rows.iter() {
                            ChatRow {
                                key: "{row.id}",
                                row: row.clone(),
                                wide,
                                renaming: renaming_id.as_deref() == Some(row.id.as_str()),
                                draggable: can_write,
                                hide_badge: true,
                                menu,
                                drag,
                            }
                        }
                    }
                }
                if section.loading_more {
                    div { class: "list-footer", span { class: "spinner", "Loading more threads…" } }
                } else if section.has_more && !section.loading {
                    div { class: "list-footer",
                        button {
                            class: "btn",
                            disabled: !section.can_load_more,
                            onclick: move |_| send(Intent::LoadMoreSettledChats),
                            "Show more"
                        }
                    }
                }
            }
        }
    }
}

/// A user group: a header that collapses it, renames it, deletes it and can be dragged, then its
/// rows. It takes dropped rows (anywhere on it) and dropped group headers.
#[component]
fn GroupSection(
    section: ChatSectionView,
    wide: bool,
    renaming_id: Option<String>,
    renaming: bool,
    can_write: bool,
    menu: Signal<Option<String>>,
    drag: DragState,
    over: OverState,
) -> Element {
    let group_id = section.group_id.clone().unwrap_or_default();
    let hovered = over.read().as_deref() == Some(group_id.as_str());
    let mut class = String::from("chat-group");
    if !section.collapsed {
        class.push_str(" open");
    }
    if hovered {
        class.push_str(" drop-over");
    }
    let count = section.rows.len();
    rsx! {
        section {
            class: "{class}",
            ondragover: {
                let group_id = group_id.clone();
                move |event| {
                    if drag.read().is_some() {
                        event.prevent_default();
                        set_over(over, &group_id);
                    }
                }
            },
            ondragleave: {
                let group_id = group_id.clone();
                move |_| clear_over(over, &group_id)
            },
            ondrop: {
                let group_id = group_id.clone();
                move |event| {
                    event.prevent_default();
                    drop_on(drag, over, Some(&group_id));
                }
            },
            if renaming {
                div { class: "chat-group-head",
                    NameField {
                        initial: section.title.clone(),
                        label: "Group name",
                        on_save: {
                            let group_id = group_id.clone();
                            move |name| send(Intent::RenameChatGroup { group_id: group_id.clone(), name })
                        },
                        on_cancel: move |()| send(Intent::CancelRenameChatGroup),
                    }
                }
            } else {
                div {
                    class: "chat-group-head",
                    draggable: can_write,
                    ondragstart: {
                        let group_id = group_id.clone();
                        move |_| drag.set(Some(Drag::Group(group_id.clone())))
                    },
                    ondragend: move |_| {
                        drag.set(None);
                        over.set(None);
                    },
                    button {
                        class: "chat-group-toggle",
                        aria_expanded: "{!section.collapsed}",
                        title: if section.collapsed { "Show threads" } else { "Hide threads" },
                        onclick: {
                            let group_id = group_id.clone();
                            move |_| send(Intent::ToggleChatGroup { group_id: group_id.clone() })
                        },
                        Icon { d: ICON_CHEVRON, class: "chevron" }
                        h3 { class: "chat-section", "{section.title}" }
                        span { class: "chat-group-count", "{count}" }
                    }
                    button {
                        class: "icon-btn chat-group-action",
                        aria_label: "Rename group",
                        title: "Rename group",
                        disabled: !can_write,
                        onclick: {
                            let group_id = group_id.clone();
                            move |_| send(Intent::StartRenameChatGroup { group_id: group_id.clone() })
                        },
                        Icon { d: ICON_NEW }
                    }
                    button {
                        class: "icon-btn chat-group-action",
                        aria_label: "Delete group",
                        title: "Delete group (its threads stay, ungrouped)",
                        disabled: !can_write,
                        onclick: {
                            let group_id = group_id.clone();
                            move |_| send(Intent::DeleteChatGroup { group_id: group_id.clone() })
                        },
                        Icon { d: ICON_TRASH }
                    }
                }
            }
            if !section.collapsed {
                if section.rows.is_empty() {
                    div { class: "caption chat-group-empty", "Drag a thread here" }
                } else {
                    ul { class: "chat-rows",
                        for row in section.rows.iter() {
                            ChatRow {
                                key: "{row.id}",
                                row: row.clone(),
                                wide,
                                renaming: renaming_id.as_deref() == Some(row.id.as_str()),
                                draggable: can_write,
                                menu,
                                drag,
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The name field of a group about to be made (from "New group" or a row's "New group…").
#[component]
fn NewGroupField() -> Element {
    rsx! {
        div { class: "chat-group-head",
            NameField {
                initial: String::new(),
                label: "New group name",
                on_save: move |name| send(Intent::CreateChatGroup { name }),
                on_cancel: move |()| send(Intent::CancelNewChatGroup),
            }
        }
    }
}

/// Opens the row menu upward when it would run past the window or its scroll container. A
/// `ResizeObserver` re-fits it when the "Move to group" submenu expands inside it.
const FIT_MENU: &str = r"
requestAnimationFrame(() => {
  const menu = document.querySelector('.chat-row.menu-open .menu');
  if (!menu || menu.dataset.fit) return;
  menu.dataset.fit = '1';
  const row = menu.parentElement;
  let bounds = { top: 0, bottom: window.innerHeight };
  for (let el = row.parentElement; el; el = el.parentElement) {
    const overflow = getComputedStyle(el).overflowY;
    if (overflow === 'auto' || overflow === 'scroll') {
      const r = el.getBoundingClientRect();
      bounds = { top: Math.max(bounds.top, r.top), bottom: Math.min(bounds.bottom, r.bottom) };
      break;
    }
  }
  const fit = () => {
    menu.classList.remove('up');
    const r = menu.getBoundingClientRect();
    if (r.bottom <= bounds.bottom) return;
    const rowTop = row.getBoundingClientRect().top;
    const below = bounds.bottom - r.top;
    const above = rowTop - bounds.top;
    if (above > below) menu.classList.add('up');
  };
  fit();
  new ResizeObserver(fit).observe(menu);
});
";

#[component]
fn ChatRow(
    row: ChatRowView,
    wide: bool,
    renaming: bool,
    draggable: bool,
    #[props(default)] hide_badge: bool,
    menu: Signal<Option<String>>,
    drag: DragState,
) -> Element {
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
    use_effect(use_reactive!(|menu_open| {
        if menu_open {
            document::eval(FIT_MENU);
        }
    }));
    rsx! {
        li {
            class: "{class}",
            draggable: draggable && !renaming,
            ondragstart: {
                let id = id.clone();
                move |_| drag.set(Some(Drag::Chat(id.clone())))
            },
            ondragend: move |_| drag.set(None),
            if renaming {
                NameField {
                    initial: row.title.clone(),
                    label: "Thread title",
                    on_save: {
                        let id = id.clone();
                        move |title| send(Intent::RenameChat { chat_id: id.clone(), title })
                    },
                    on_cancel: move |()| send(Intent::CancelRenameChat),
                }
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
                    if let Some(snippet) = &row.snippet {
                        span { class: "chat-row-snippet", "{snippet}" }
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
                        if let Some(plan) = &row.plan_title {
                            span { class: "sched-mark", title: "{plan}",
                                Icon { d: ICON_PLAN }
                                "{plan}"
                            }
                            span { "·" }
                        }
                        if row.settled && row.caption.is_none() && !hide_badge {
                            span { class: "settled-badge", "Settled" }
                            span { "·" }
                        }
                        // 0: a search hit for a chat the list has not loaded, so no time is known.
                        if row.updated_at_ms > 0 {
                            "{relative_time(row.updated_at_ms, now)}"
                        }
                    }
                    if let Some(caption) = &row.caption {
                        span { class: "chat-row-sub settled-caption", "{caption}" }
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
    let mut expanded = use_signal(|| false);
    if id == RowAction::MoveToGroup {
        return rsx! {
            button {
                role: "menuitem",
                aria_haspopup: "menu",
                aria_expanded: "{expanded}",
                disabled: !action.enabled,
                onclick: move |_| expanded.toggle(),
                span { class: "menu-label", "{action.label}" }
                span { class: "menu-shortcut chevron", aria_hidden: "true", if *expanded.read() { "▾" } else { "▸" } }
            }
            if *expanded.read() {
                div { class: "submenu", role: "menu",
                    for target in action.group_targets.iter().cloned() {
                        GroupTargetItem { key: "{target.label}", chat_id: chat_id.clone(), target, menu }
                    }
                }
            }
        };
    }
    let checked = action.checked;
    rsx! {
        button {
            class,
            role: if checked.is_some() { "menuitemcheckbox" } else { "menuitem" },
            aria_checked: checked.map(|c| c.to_string()),
            disabled: !action.enabled,
            onclick: move |_| {
                menu.set(None);
                send(Intent::ChatRowAction { chat_id: chat_id.clone(), action: id });
            },
            if let Some(on) = checked {
                span { class: "menu-check", aria_hidden: "true", if on { "✓" } else { "" } }
            }
            span { class: "menu-label", "{action.label}" }
            span { class: "menu-shortcut", "{action.shortcut}" }
        }
    }
}

/// An entry of the "Move to group" submenu.
#[component]
fn GroupTargetItem(
    chat_id: String,
    target: GroupTargetView,
    menu: Signal<Option<String>>,
) -> Element {
    rsx! {
        button {
            role: "menuitem",
            onclick: move |_| {
                menu.set(None);
                match target.kind {
                    GroupTargetKind::Group => send(Intent::MoveChatToGroup {
                        chat_id: chat_id.clone(),
                        group_id: target.group_id.clone(),
                    }),
                    GroupTargetKind::NewGroup => send(Intent::StartNewChatGroup {
                        chat_id: Some(chat_id.clone()),
                    }),
                    GroupTargetKind::RemoveFromGroup => send(Intent::MoveChatToGroup {
                        chat_id: chat_id.clone(),
                        group_id: None,
                    }),
                }
            },
            span { class: "menu-label", "{target.label}" }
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
                crate::common::copy(&copy.text, &copy.toast_label);
            },
            span { class: "menu-label", "{copy.label}" }
        }
    }
}

/// The filter above the list: every keystroke is an intent, Escape clears it. Its keys never reach
/// the list's one-letter shortcuts. Cmd+F / Ctrl+F focuses it (`shortcuts.rs`, by its id).
#[component]
fn FilterField(initial: String, searching: bool) -> Element {
    // Local text, so the caret stays where it is while the view catches up a frame later.
    let mut draft = use_signal(|| initial.clone());
    rsx! {
        input {
            id: CHAT_FILTER_ID,
            class: "field chat-filter",
            r#type: "search",
            aria_label: "Filter threads",
            aria_busy: "{searching}",
            placeholder: "Filter threads",
            value: "{draft}",
            oninput: move |event| {
                draft.set(event.value());
                send(Intent::SetChatFilter { query: event.value() });
            },
            onkeydown: move |event| {
                event.stop_propagation();
                if event.key() == Key::Escape && !draft.peek().is_empty() {
                    draft.set(String::new());
                    send(Intent::SetChatFilter { query: String::new() });
                }
            },
        }
    }
}

/// The filter field's element id.
pub(crate) const CHAT_FILTER_ID: &str = "chat-filter";

/// An inline name input (a thread's title, a group's name): Enter or leaving it saves a changed,
/// non-blank name, anything else or Esc cancels. Its keys never reach the list's one-letter
/// shortcuts.
#[component]
fn NameField(
    initial: String,
    label: &'static str,
    on_save: EventHandler<String>,
    on_cancel: EventHandler<()>,
) -> Element {
    let mut draft = use_signal(|| initial.clone());
    let mut done = use_signal(|| false);
    let mut commit = move || {
        // Enter removes the input, which blurs it: only the first call counts.
        if done.replace(true) {
            return;
        }
        let new = draft.peek().trim().to_owned();
        if !new.is_empty() && new != initial {
            on_save.call(new);
        } else {
            on_cancel.call(());
        }
    };
    let mut on_blur = commit.clone();
    rsx! {
        input {
            class: "field rename-input",
            aria_label: label,
            value: "{draft}",
            onmounted: move |event| async move {
                let _ = event.set_focus(true).await;
            },
            oninput: move |event| draft.set(event.value()),
            onkeydown: move |event| {
                event.stop_propagation();
                match event.key() {
                    Key::Enter => commit(),
                    Key::Escape if !done.replace(true) => on_cancel.call(()),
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
