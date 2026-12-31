//! The threads list page (ADR-24): a toolbar (the filter, then Group, Sort and New group as icons
//! with menus, then New thread), status tabs with counts and one row per thread under group
//! headers. A row has the title over its repository and plan, the status (a dot and its label, not
//! the command at work), the last activity and the inline Reply or Approve; the menu, inline rename, groups with drag between them, the undo toast
//! and "Load more" stay. Every decision (what can be renamed, when undo ends, what a tab holds)
//! comes from the `ChatListView`; this file draws it and sends intents.
//!
//! The page is `.chat-list` inside a row (`.chats`), so a right-hand panel can sit beside it
//! later. A thread opens on its own screen (`ScreenView::Chat`) and Back returns here.
//!
//! Groups are sections of kind `Group`: a collapsible header with rename and delete, drawn between
//! Pinned and the date buckets. Drag a row onto a group to move it there, onto the date area to
//! take it out, and drag a group header onto another to reorder. The drag itself is UI state (what
//! is held, what it hovers); the move is an intent and the model updates the list at once.

use dioxus::prelude::*;
use ot_app_core::{
    BulkAction, ChatBulkView, ChatDropTarget, ChatGrouping, ChatListView, ChatRowState,
    ChatRowView, ChatSectionKind, ChatSectionView, GroupBulkAction, GroupTargetKind,
    GroupTargetView, Intent, PINNED_GROUP, PickMode, ProjectChoice, SnoozeDialogView, SnoozeInput,
    SnoozePreset, SnoozePresetView, Tone, UndoView, project_items,
};
use ot_app_core::{CopyActionView, RowAction, RowActionView};

use crate::badge::{Badge, BadgeSize};
use crate::common::{Banner, Disclosure, Dot, Empty, Icon, Modal, Wide, control_tip, send, tone};
use crate::drop_zone::{attach_to_chat, use_drop_zone};
use crate::list_toolbar::{ListToolbar, ViewSetting, ViewSheet, changed_count};
use crate::needs_you::NeedsYouPanel;
use crate::open_in_tab::{ContextMenu, OpenItemsFor, tab_attr};
use crate::popover_list::{SearchPopover, UnderlineTabs};
use crate::tooltip::Tooltip;
use ot_app_core::{ChatInlineAction, ChatTab, Control, RowDetailOptionView, ScopedChatsView, Tip};
use ot_app_core::{ChatRangeInput, ChatRangeView};

pub(crate) const ICON_PIN: &str = "M12 17v5M9 3h6l-1 6 3 3v2H7v-2l3-3z";
const ICON_NEW: &str = "M12 20h9M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z";
/// Group: stacked layers.
const ICON_GROUP: &str = "M12 3 2 8l10 5 10-5zM2 13l10 5 10-5";
/// Sort: an arrow up beside an arrow down.
const ICON_ROW_DETAILS: &str = "M4 6h16M4 12h10M4 18h13";
const ICON_SORT: &str = "M7 20V4M3 8l4-4 4 4M17 4v16M13 16l4 4 4-4";
/// The project filter: a folder.
const ICON_PROJECT: &str =
    "M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z";
/// New group: a folder with a plus.
const ICON_NEW_GROUP: &str =
    "M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2zM12 10v6M9 13h6";
pub(crate) const ICON_MORE: &str = "M5 12h.01M12 12h.01M19 12h.01";
const ICON_CHEVRON: &str = "M9 18l6-6-6-6";
const ICON_TRASH: &str = "M3 6h18M8 6V4h8v2M6 6l1 14h10l1-14";
/// The bulk bar's icons: archive (a box with a lid), settle (a check in a circle), move (a folder
/// with an arrow), mark read (an open envelope), close (a cross) and a row box's tick.
const ICON_ARCHIVE: &str = "M3 4h18v4H3zM5 8v12h14V8M10 12h4";
const ICON_SETTLE: &str = "M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0zM8 12l3 3 5-6";
const ICON_MOVE: &str = "M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2zM10 13h6M13 10l3 3-3 3";
const ICON_READ: &str = "M3 9l9-6 9 6v11H3zM3 9l9 6 9-6";
const ICON_SNOOZE: &str = "M12 7v5l3 2M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18";
const ICON_WAKE: &str =
    "M12 4v2M4 12h2M18 12h2M6.3 6.3l1.4 1.4M17.7 6.3l-1.4 1.4M4 18h16M8 18a4 4 0 0 1 8 0";
const ICON_REACTIVATE: &str = "M4 4v6h6M4 10a8.5 8.5 0 1 1-.5 4";
const ICON_CLOSE: &str = "M6 6l12 12M18 6 6 18";
const ICON_TICK: &str = "M5 12l5 5 9-10";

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
/// The drop key prefix of a pinned row; the row's id follows.
const PIN_ROW: &str = "pinrow:";
/// The Settled section's drop key.
const SETTLED: &str = "settled";
/// The Snoozed section's drop key.
const SNOOZED: &str = "snoozed";

type DragState = Signal<Option<Drag>>;
/// The drop target the drag hovers: a group id or [`UNGROUPED`].
type OverState = Signal<Option<String>>;

/// Opens a conversation on its own screen; Back returns to the list.
pub(crate) fn open_chat(chat_id: Option<String>) {
    send(Intent::OpenChat { chat_id });
}

#[component]
pub fn ChatListScreen(view: ChatListView) -> Element {
    let menu = use_signal(|| None::<String>);
    let drag: DragState = use_signal(|| None);
    let over: OverState = use_signal(|| None);
    let can_write = view.can_write;
    let archived = view.archived;
    // Rows drag and groups edit only in the chat list, not the archived view.
    let can_edit = can_write && !archived;
    // Offline a row still drags, onto Settled, Snoozed or back to Active.
    let can_rest = view.can_rest;
    let renaming_id = view.renaming_id.clone();
    let renaming_group_id = view.renaming_group_id.clone();
    let your_groups = view.grouping == ChatGrouping::YourGroups;
    let tabs = view.tabs.clone();
    let tab_order = ChatTab::ALL;
    let write_reason = view.write_disabled_reason.clone();
    // The Needs-you panel is a column beside the list on a wide window (folded from its header)
    // and a sheet from the toolbar button on a narrow one.
    let wide: Wide = use_context();
    let wide = wide.0();
    let mut ny_collapsed = use_signal(|| false);
    let mut ny_sheet = use_signal(|| false);
    let sheet = use_signal(|| false);
    let settings = chat_settings(&view);
    let changed = changed_count(&settings);
    let show_project = shows_project_filter(&view);
    let sheet_projects = view.project_choices.clone();
    let (group_options, sort_options) = (view.grouping_options.clone(), view.sort_options.clone());
    let reset_sort = view.sort_options.clone();
    let needs_you = view.needs_you.clone();
    let sheet_label = needs_you
        .as_ref()
        .map(|panel| panel.title.clone())
        .unwrap_or_default();
    let picking = view.bulk.is_some();
    let has_projects = |pinned: bool| {
        view.sections
            .iter()
            .any(|s| s.kind == ChatSectionKind::Project && s.pinned == pinned)
    };
    let (pinned_projects, other_projects) = (has_projects(true), has_projects(false));
    rsx! {
        div { class: if picking { "chat-list picking" } else { "chat-list" },
            RangeDrag {}
            div {
                class: "chat-list-scroll",
                tabindex: "0",
                onkeydown: move |event| {
                    // Text fields inside the list stop their own key events, so only list focus gets here.
                    if event.key() == Key::Escape && picking {
                        event.prevent_default();
                        send(Intent::ClearChatPicks);
                        return;
                    }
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
                ListToolbar {
                    class: "plans-toolbar chat-toolbar",
                    changed,
                    open: sheet,
                    search: rsx! {
                        TitleFilter {
                            initial_title: view.title_filter.clone(),
                            initial_search: view.filter.clone(),
                        }
                    },
                    wide: rsx! {
                            if show_project {
                                ThreadProjectFilter {
                                    choices: view.project_choices.clone(),
                                    selected: view.project_filter.clone(),
                                    name: view.project_filter_name.clone(),
                                }
                            }
                            IconChoiceButton {
                                label: "Group",
                                icon: ICON_GROUP,
                                active: view.grouping_active,
                                options: view
                                    .grouping_options
                                    .iter()
                                    .map(|o| (o.label.clone(), o.selected))
                                    .collect::<Vec<_>>(),
                                onpick: {
                                    let options = view.grouping_options.clone();
                                    move |index: usize| {
                                        if let Some(option) = options.get(index) {
                                            send(Intent::SetChatGrouping {
                                                grouping: option.grouping,
                                            });
                                        }
                                    }
                                },
                            }
                            RowDetailsButton {
                                options: view.row_details.clone(),
                                active: view.row_details_active,
                            }
                            IconChoiceButton {
                                label: "Sort",
                                icon: ICON_SORT,
                                active: view.sort_active,
                                options: view
                                    .sort_options
                                    .iter()
                                    .map(|o| (o.label.clone(), o.selected))
                                    .collect::<Vec<_>>(),
                                onpick: {
                                    let options = view.sort_options.clone();
                                    move |index: usize| {
                                        if let Some(option) = options.get(index) {
                                            send(Intent::SetChatSort { sort: option.sort });
                                        }
                                    }
                                },
                            }
                    },
                    primary: rsx! {
                        // The open column hides itself from its header, so the button shows only
                        // while it is folded or on a narrow window, where it opens the sheet.
                        if let Some(panel) = view.needs_you.as_ref().filter(|_| !wide || ny_collapsed()) {
                            button {
                                class: "btn toolbar-btn",
                                "data-slot": "button",
                                aria_haspopup: if wide { "false" } else { "dialog" },
                                aria_expanded: if wide { !ny_collapsed() } else { ny_sheet() },
                                "data-tip": if wide && !ny_collapsed() { "Hide the Needs you panel" } else { "Show the Needs you panel" },
                                onclick: move |_| {
                                    if wide {
                                        ny_collapsed.toggle();
                                    } else {
                                        ny_sheet.toggle();
                                    }
                                },
                                "{panel.badge_label}"
                            }
                        }
                        if your_groups && !archived {
                            Tooltip { tip: write_reason.clone().map_or_else(|| control_tip(Control::NewGroup), Tip::new),
                                button {
                                    class: "btn toolbar-btn icon",
                                    "data-slot": "button",
                                    disabled: !can_write,
                                    aria_label: Control::NewGroup.label(),
                                    onclick: move |_| send(Intent::StartNewChatGroup { chat_id: None }),
                                    Icon { d: ICON_NEW_GROUP }
                                }
                            }
                        }
                        // In a narrow window the label goes and the pencil stays (board 1b).
                        Tooltip { tip: write_reason.clone().map_or_else(|| control_tip(Control::NewThread), Tip::new),
                            button {
                                class: "btn primary toolbar-btn chat-new",
                                "data-slot": "button",
                                disabled: !can_write,
                                aria_label: Control::NewThread.label(),
                                onclick: move |_| open_chat(None),
                                Icon { d: ICON_NEW }
                                span { class: "chat-new-label", "New thread" }
                            }
                        }
                    },
                    below: rsx! {
                    // The bulk bar lies over the tab strip, which keeps its height underneath, so
                    // picking a row never moves the list.
                    div { class: if picking { "plans-tabs chat-tabs picking" } else { "plans-tabs chat-tabs" },
                        div { class: "chat-tabs-strip", inert: picking,
                            UnderlineTabs {
                                label: "Thread status",
                                tabs,
                                onpick: move |index: usize| {
                                    if let Some(tab) = tab_order.get(index) {
                                        send(Intent::SetChatTab { tab: *tab });
                                    }
                                },
                            }
                        }
                        if let Some(bulk) = view.bulk.clone() {
                            BulkBar { bulk }
                        }
                    }
                    },
                }
                if !can_write && let Some(reason) = &view.write_disabled_reason {
                    div { class: "caption chat-list-note", "{reason}" }
                }
                if let Some(banner) = &view.banner {
                    div { class: "chat-list-banner", Banner { text: banner.clone(), tone: view.banner_tone } }
                }
                div { class: "chat-list-body",
                    if view.new_group.is_some() {
                        NewGroupField {}
                    }
                    if let Some(note) = &view.filter_note {
                        div { class: "caption chat-list-note", "{note}" }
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
                                renaming_id: renaming_id.clone(),
                                can_write: can_edit,
                                can_rest,
                                menu,
                                drag,
                                over,
                            }
                        }
                        for section in view.sections.iter().filter(|s| s.kind == ChatSectionKind::Group) {
                            GroupSection {
                                key: "{section.group_id.clone().unwrap_or_default()}",
                                section: section.clone(),
                                renaming_id: renaming_id.clone(),
                                renaming: section.group_id.is_some() && section.group_id == renaming_group_id,
                                can_write: can_edit,
                                can_rest,
                                menu,
                                drag,
                                over,
                            }
                        }
                        // The pinned projects come first, under a heading of their own.
                        if pinned_projects {
                            h3 { class: "chat-section chat-projects-label", "{PINNED_GROUP}" }
                        }
                        for section in view.sections.iter().filter(|s| s.kind == ChatSectionKind::Project && s.pinned) {
                            ProjectSection {
                                key: "{section.project_id.clone().unwrap_or_default()}",
                                section: section.clone(),
                                renaming_id: renaming_id.clone(),
                                can_write: can_edit,
                                can_rest,
                                menu,
                                drag,
                            }
                        }
                        if pinned_projects && other_projects {
                            h3 { class: "chat-section chat-projects-label", "Projects" }
                        }
                        for section in view.sections.iter().filter(|s| s.kind == ChatSectionKind::Project && !s.pinned) {
                            ProjectSection {
                                key: "{section.project_id.clone().unwrap_or_default()}",
                                section: section.clone(),
                                renaming_id: renaming_id.clone(),
                                can_write: can_edit,
                                can_rest,
                                menu,
                                drag,
                            }
                        }
                        for section in view.sections.iter().filter(|s| s.kind == ChatSectionKind::NoProject) {
                            SectionRows {
                                key: "{section.title}",
                                section: section.clone(),
                                renaming_id: renaming_id.clone(),
                                can_write: can_edit,
                                can_rest,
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
                            // The Active header (no rows) and the date buckets after it, or the status sections.
                            for section in view.sections.iter().filter(|s| !matches!(s.kind, ChatSectionKind::Group | ChatSectionKind::Project | ChatSectionKind::NoProject | ChatSectionKind::Pinned | ChatSectionKind::Settled | ChatSectionKind::Snoozed)) {
                                SectionRows {
                                    key: "{section.title}",
                                    section: section.clone(),
                                    renaming_id: renaming_id.clone(),
                                    can_write: can_edit,
                                    can_rest,
                                    menu,
                                    drag,
                                    over,
                                }
                            }
                        }
                        for section in view.sections.iter().filter(|s| matches!(s.kind, ChatSectionKind::Settled | ChatSectionKind::Snoozed)) {
                            ParkedSection {
                                key: "{section.title}",
                                section: section.clone(),
                                renaming_id: renaming_id.clone(),
                                can_rest,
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
                                    "data-slot": "button",
                                    disabled: !view.can_load_more,
                                    onclick: move |_| send(Intent::LoadMoreChats),
                                    "Load more"
                                }
                            }
                        }
                    }
                }
            }
            ViewSheet {
                open: sheet,
                settings,
                onpick: move |(setting, choice): (usize, usize)| {
                    match setting {
                        0 => {
                            if let Some(option) = group_options.get(choice) {
                                send(Intent::SetChatGrouping { grouping: option.grouping });
                            }
                        }
                        1 => {
                            if let Some(option) = sort_options.get(choice) {
                                send(Intent::SetChatSort { sort: option.sort });
                            }
                        }
                        // Project: All projects, then each project.
                        _ => {
                            let project = choice.checked_sub(1).and_then(|at| sheet_projects.get(at));
                            if choice == 0 || project.is_some() {
                                send(Intent::SetChatProjectFilter {
                                    project_id: project.map(|p| p.id.clone()),
                                });
                            }
                        }
                    }
                },
                onact: move |_| {},
                onreset: move |()| {
                    send(Intent::SetChatGrouping { grouping: ChatGrouping::default() });
                    if let Some(first) = reset_sort.first() {
                        send(Intent::SetChatSort { sort: first.sort });
                    }
                    send(Intent::SetChatProjectFilter { project_id: None });
                },
            }
            if let Some(dialog) = view.snooze.clone() {
                SnoozeDialog { dialog }
            }
            if let Some(range) = view.range.clone() {
                RangePill { range }
            } else if let Some(undo) = &view.undo {
                UndoToast { undo: undo.clone() }
            }
            if let Some(confirm) = view.group_confirm.clone() {
                Modal {
                    title: confirm.title.clone(),
                    small: true,
                    focus: ".btn.danger".to_owned(),
                    onclose: move |()| send(Intent::CancelGroupArchive),
                    footer: rsx! {
                        button { class: "btn", "data-slot": "button", onclick: move |_| send(Intent::CancelGroupArchive), "Cancel" }
                        button {
                            class: "btn danger",
                            "data-slot": "button",
                            onclick: move |_| send(Intent::ConfirmGroupArchive),
                            "{confirm.confirm_label}"
                        }
                    },
                    p { "{confirm.message}" }
                }
            }
            if let Some(confirm) = view.bulk.as_ref().and_then(|bulk| bulk.confirm_delete.clone()) {
                Modal {
                    title: confirm.title.clone(),
                    small: true,
                    focus: ".btn.danger".to_owned(),
                    onclose: move |()| send(Intent::CancelBulkDelete),
                    footer: rsx! {
                        button { class: "btn", "data-slot": "button", onclick: move |_| send(Intent::CancelBulkDelete), "Cancel" }
                        button {
                            class: "btn danger",
                            "data-slot": "button",
                            onclick: move |_| send(Intent::ConfirmBulkDelete),
                            "{confirm.confirm_label}"
                        }
                    },
                    p { "{confirm.message}" }
                }
            }
        }
        if let Some(panel) = needs_you {
            if wide && !ny_collapsed() {
                aside { class: "ny-pane",
                    NeedsYouPanel {
                        panel,
                        sheet: false,
                        onhide: move |()| ny_collapsed.set(true),
                    }
                }
            } else if !wide && ny_sheet() {
                div { class: "drawer-backdrop", onclick: move |_| ny_sheet.set(false) }
                aside {
                    class: "drawer sheet ny-sheet",
                    role: "dialog",
                    aria_label: "{sheet_label}",
                    div { class: "drawer-body",
                        NeedsYouPanel {
                            panel,
                            sheet: true,
                            onhide: move |()| ny_sheet.set(false),
                        }
                    }
                }
            }
        }
    }
}

/// The bar that takes the tab strip's place while threads are picked (board 1): the count, then
/// Archive, Settle, Snooze, Move to group, Mark read and Delete, then "Select all N" and a close. A narrow
/// list keeps the icons and drops the labels. Everything it can do comes from `ChatBulkView`.
#[component]
fn BulkBar(bulk: ChatBulkView) -> Element {
    let mut moving = use_signal(|| false);
    let mut snoozing = use_signal(|| false);
    let enabled = bulk.can_act;
    // These wait in the offline queue without the daemon.
    let can_rest = bulk.can_rest;
    let tip = |label: &str| {
        bulk.disabled_reason
            .clone()
            .unwrap_or_else(|| label.to_owned())
    };
    let rest_tip = |label: &str| {
        if can_rest {
            label.to_owned()
        } else {
            tip(label)
        }
    };
    rsx! {
        div { class: "chat-bulk", role: "toolbar", aria_label: "Selected threads",
            span { class: "chat-bulk-count", aria_live: "polite", "{bulk.label}" }
            div { class: "chat-bulk-actions",
                if bulk.can_archive {
                    BulkButton { label: "Archive", icon: ICON_ARCHIVE, enabled, tip: tip("Archive"), action: BulkAction::Archive }
                }
                if bulk.can_settle {
                    BulkButton { label: "Settle", icon: ICON_SETTLE, enabled: can_rest, tip: rest_tip("Settle"), action: BulkAction::Settle }
                }
                if bulk.can_wake {
                    BulkButton { label: "Wake", icon: ICON_WAKE, enabled: can_rest, tip: rest_tip("Wake"), action: BulkAction::Wake }
                }
                if bulk.can_snooze {
                    div { class: "plans-sort",
                        button {
                            class: "btn toolbar-btn chat-bulk-btn",
                            "data-slot": "button",
                            disabled: !can_rest,
                            aria_haspopup: "menu",
                            aria_expanded: "{snoozing()}",
                            aria_label: "Snooze",
                            "data-tip": rest_tip("Snooze"),
                            onclick: move |_| snoozing.toggle(),
                            Icon { d: ICON_SNOOZE }
                            span { class: "chat-bulk-label", "Snooze…" }
                        }
                        if snoozing() {
                            div { class: "menu-backdrop", onclick: move |_| snoozing.set(false) }
                            div {
                                class: "menu chat-tool-menu",
                                role: "menu",
                                aria_label: "Snooze",
                                onkeydown: move |event| {
                                    if event.key() == Key::Escape {
                                        event.stop_propagation();
                                        snoozing.set(false);
                                    }
                                },
                                for entry in bulk.snooze_presets.iter().cloned() {
                                    SnoozeItem {
                                        key: "{entry.label}",
                                        entry,
                                        ondone: move |()| snoozing.set(false),
                                    }
                                }
                            }
                        }
                    }
                }
                if bulk.can_move {
                    div { class: "plans-sort",
                        button {
                            class: "btn toolbar-btn chat-bulk-btn",
                            "data-slot": "button",
                            disabled: !enabled,
                            aria_haspopup: "menu",
                            aria_expanded: "{moving()}",
                            aria_label: "Move to group",
                            "data-tip": tip("Move to group"),
                            onclick: move |_| moving.toggle(),
                            Icon { d: ICON_MOVE }
                            span { class: "chat-bulk-label", "Move to group…" }
                        }
                        if moving() {
                            div { class: "menu-backdrop", onclick: move |_| moving.set(false) }
                            div {
                                class: "menu chat-tool-menu",
                                role: "menu",
                                aria_label: "Move to group",
                                onkeydown: move |event| {
                                    if event.key() == Key::Escape {
                                        event.stop_propagation();
                                        moving.set(false);
                                    }
                                },
                                for target in bulk.group_targets.iter().cloned() {
                                    button {
                                        key: "{target.label}",
                                        class: if target.kind == GroupTargetKind::RemoveFromGroup { "menu-sep-above" } else { "" },
                                        role: "menuitem",
                                        onclick: move |_| {
                                            moving.set(false);
                                            send(Intent::BulkMoveChats { group_id: target.group_id.clone() });
                                        },
                                        span { class: "menu-label", "{target.label}" }
                                    }
                                }
                            }
                        }
                    }
                }
                BulkButton { label: "Mark read", icon: ICON_READ, enabled, tip: tip("Mark read"), action: BulkAction::MarkRead }
                BulkButton { label: "Delete", icon: ICON_TRASH, enabled, tip: tip("Delete…"), action: BulkAction::Delete, danger: true }
            }
            if let Some(all) = &bulk.select_all_label {
                button { class: "link chat-bulk-all", onclick: move |_| send(Intent::PickAllChats), "{all}" }
            }
            button {
                class: "icon-btn chat-bulk-close",
                aria_label: "Clear the selection",
                "data-tip": "Clear the selection (Esc)",
                onclick: move |_| send(Intent::ClearChatPicks),
                Icon { d: ICON_CLOSE }
            }
        }
    }
}

#[component]
fn BulkButton(
    label: &'static str,
    icon: &'static str,
    enabled: bool,
    tip: String,
    action: BulkAction,
    #[props(default)] danger: bool,
) -> Element {
    rsx! {
        button {
            class: if danger { "btn toolbar-btn chat-bulk-btn danger" } else { "btn toolbar-btn chat-bulk-btn" },
            "data-slot": "button",
            disabled: !enabled,
            aria_label: label,
            "data-tip": "{tip}",
            onclick: move |_| send(Intent::BulkChats { action }),
            Icon { d: icon }
            span { class: "chat-bulk-label", "{label}" }
        }
    }
}

/// Whether the list offers its project filter: there is a project to pick, or one is picked.
fn shows_project_filter(view: &ChatListView) -> bool {
    !view.project_choices.is_empty() || view.project_filter.is_some()
}

/// The toolbar's project filter: an icon, in the active tone while the list shows one project,
/// that opens the project picker.
#[component]
fn ThreadProjectFilter(
    choices: Vec<ProjectChoice>,
    selected: Option<String>,
    name: Option<String>,
) -> Element {
    let mut open = use_signal(|| false);
    let class = if selected.is_some() {
        "btn toolbar-btn icon chat-tool active"
    } else {
        "btn toolbar-btn icon chat-tool"
    };
    let current = name.unwrap_or_else(|| "All projects".to_owned());
    rsx! {
        div { class: "plans-project chat-project-filter",
            button {
                class,
                "data-slot": "button",
                aria_haspopup: "dialog",
                aria_expanded: "{open()}",
                aria_label: "Project: {current}",
                "data-tip": "Project",
                "data-tip-detail": "{current}",
                onclick: move |_| open.toggle(),
                Icon { d: ICON_PROJECT }
            }
            if open() {
                SearchPopover {
                    label: "Filter by project",
                    heading: "Project",
                    placeholder: "Search projects or repositories",
                    items: project_items(&choices),
                    selected: selected.unwrap_or_default(),
                    pin_prefix: "",
                    on_select: move |id: String| {
                        open.set(false);
                        send(Intent::SetChatProjectFilter {
                            project_id: (!id.is_empty()).then_some(id),
                        });
                    },
                    on_close: move |()| open.set(false),
                }
            }
        }
    }
}

/// The View sheet's rows: Group, Sort, then Project when there is one to pick (the handlers in `ChatListScreen` rely on the order).
/// The first sort option is the default one.
fn chat_settings(view: &ChatListView) -> Vec<ViewSetting> {
    let mut settings = vec![
        ViewSetting::choices(
            "Group",
            view.grouping_options
                .iter()
                .map(|o| (o.label.clone(), o.selected))
                .collect(),
            view.grouping_active,
        ),
        ViewSetting::choices(
            "Sort",
            view.sort_options
                .iter()
                .map(|o| (o.label.clone(), o.selected))
                .collect(),
            view.sort_active,
        ),
    ];
    if shows_project_filter(view) {
        let all = view.project_filter.is_none();
        let mut options = vec![("All projects".to_owned(), all)];
        options.extend(view.project_choices.iter().map(|c| {
            let selected = view.project_filter.as_deref() == Some(c.id.as_str());
            (c.name.clone(), selected)
        }));
        settings.push(ViewSetting::choices("Project", options, !all));
    }
    settings
}

/// A toolbar button that opens a menu of single choices (Group, Sort): its label, the chosen
/// option, and a radio menu. Closes on a pick, a click outside and Escape.
#[component]
pub(crate) fn ChoiceButton(
    label: String,
    /// Each choice's text and whether it is the chosen one.
    options: Vec<(String, bool)>,
    onpick: EventHandler<usize>,
) -> Element {
    let mut open = use_signal(|| false);
    let current = options
        .iter()
        .find(|(_, selected)| *selected)
        .map_or_else(String::new, |(text, _)| text.clone());
    rsx! {
        div { class: "plans-sort",
            button {
                class: "btn toolbar-btn",
                "data-slot": "button",
                aria_haspopup: "menu",
                aria_expanded: "{open()}",
                onclick: move |_| open.toggle(),
                span { class: "plans-key-label", "{label}" }
                " {current}"
            }
            if open() {
                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                div {
                    class: "menu plans-sort-menu",
                    role: "menu",
                    onkeydown: move |event| {
                        if event.key() == Key::Escape {
                            open.set(false);
                        }
                    },
                    for (index , (text , selected)) in options.iter().enumerate() {
                        button {
                            key: "{text}",
                            role: "menuitemradio",
                            aria_checked: "{selected}",
                            onclick: move |_| {
                                open.set(false);
                                onpick.call(index);
                            },
                            span { class: "menu-label", "{text}" }
                            if *selected {
                                span { class: "menu-check", aria_hidden: "true", "\u{2713}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A toolbar icon that opens a menu of single choices (the threads list's Group and Sort): the
/// icon alone, its name and current choice as the tooltip and accessible name, and the icon in the active
/// tone when the choice is not the default (`active`), with no dot or border. Closes on a pick, a click outside and Escape.
#[component]
fn IconChoiceButton(
    label: &'static str,
    icon: &'static str,
    active: bool,
    /// Each choice's text and whether it is the chosen one.
    options: Vec<(String, bool)>,
    onpick: EventHandler<usize>,
) -> Element {
    let mut open = use_signal(|| false);
    let current = options
        .iter()
        .find(|(_, selected)| *selected)
        .map_or_else(String::new, |(text, _)| text.clone());
    let name = if current.is_empty() {
        label.to_owned()
    } else {
        format!("{label}: {current}")
    };
    let class = if active {
        "btn toolbar-btn icon chat-tool active"
    } else {
        "btn toolbar-btn icon chat-tool"
    };
    rsx! {
        div { class: "plans-sort",
            button {
                class,
                "data-slot": "button",
                aria_haspopup: "menu",
                aria_expanded: "{open()}",
                aria_label: "{name}",
                "data-tip": "{label}",
                "data-tip-detail": "{current}",
                onclick: move |_| open.toggle(),
                Icon { d: icon }
            }
            if open() {
                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                div {
                    class: "menu chat-tool-menu",
                    role: "menu",
                    aria_label: "{label}",
                    onkeydown: move |event| {
                        if event.key() == Key::Escape {
                            open.set(false);
                        }
                    },
                    div { class: "menu-heading", "{label}" }
                    for (index , (text , selected)) in options.iter().enumerate() {
                        button {
                            key: "{text}",
                            role: "menuitemradio",
                            aria_checked: "{selected}",
                            onclick: move |_| {
                                open.set(false);
                                onpick.call(index);
                            },
                            span { class: "menu-label", "{text}" }
                            if *selected {
                                span { class: "menu-check", aria_hidden: "true", "\u{2713}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The Row details toolbar button: a checklist of what each thread row shows, with Reset to
/// default. A tick applies at once and keeps the menu open, so several can be changed in a row.
#[component]
fn RowDetailsButton(options: Vec<RowDetailOptionView>, active: bool) -> Element {
    let mut open = use_signal(|| false);
    let class = if active {
        "btn toolbar-btn icon chat-tool chat-row-details-btn active"
    } else {
        "btn toolbar-btn icon chat-tool chat-row-details-btn"
    };
    rsx! {
        div { class: "plans-sort",
            button {
                class,
                "data-slot": "button",
                aria_haspopup: "menu",
                aria_expanded: "{open()}",
                aria_label: "Row details",
                "data-tip": "Row details",
                onclick: move |_| open.toggle(),
                Icon { d: ICON_ROW_DETAILS }
            }
            if open() {
                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                div {
                    class: "menu chat-tool-menu chat-row-details-menu",
                    role: "menu",
                    aria_label: "Row details",
                    onkeydown: move |event| {
                        if event.key() == Key::Escape {
                            open.set(false);
                        }
                    },
                    div { class: "menu-heading", "Row details" }
                    for option in options.iter() {
                        button {
                            key: "{option.label}",
                            role: "menuitemcheckbox",
                            aria_checked: "{option.on}",
                            onclick: {
                                let (detail, on) = (option.detail, !option.on);
                                move |_| send(Intent::SetRowDetail { detail, on })
                            },
                            span { class: "menu-label", "{option.label}" }
                            if option.on {
                                span { class: "menu-check", aria_hidden: "true", "\u{2713}" }
                            }
                        }
                    }
                    button {
                        class: "chat-row-details-reset",
                        role: "menuitem",
                        disabled: !active,
                        onclick: move |_| send(Intent::ResetRowDetails),
                        span { class: "menu-label", "Reset to default" }
                    }
                }
            }
        }
    }
}

/// The filter field. By default every keystroke is `SetChatTitleFilter` (the daemon filters, so
/// every page matches). The Titles / Messages chip inside it switches the same field to a full-text
/// search of the threads' messages (`SetChatFilter`), which shows the matches with their snippets;
/// switching moves the text to the other filter and clears the one it leaves. `/` and Cmd+F /
/// Ctrl+F focus the field (`shortcuts.rs`, by its id); Escape clears it, then leaves it. Its keys
/// never reach the list's one-letter shortcuts.
#[component]
fn TitleFilter(initial_title: String, initial_search: String) -> Element {
    let mut messages = use_signal(|| !initial_search.is_empty());
    // Local text, so the caret stays where it is while the view catches up a frame later.
    let mut draft = use_signal(|| {
        if initial_search.is_empty() {
            initial_title.clone()
        } else {
            initial_search.clone()
        }
    });
    // A message search set from elsewhere (a script, or the field drawn again in Titles mode)
    // switches the field to it. Only from Titles: in Messages mode the field leads the view.
    use_effect(use_reactive!(|initial_search| {
        if !initial_search.is_empty() && !*messages.peek() {
            messages.set(true);
            draft.set(initial_search);
        }
    }));
    let set = move |text: String, messages: bool| {
        if messages {
            send(Intent::SetChatFilter { query: text });
        } else {
            send(Intent::SetChatTitleFilter { title: text });
        }
    };
    rsx! {
        div { class: "plans-filter chat-filter",
            input {
                id: CHAT_FILTER_ID,
                r#type: "search",
                aria_label: if messages() { "Search thread messages" } else { "Filter threads" },
                aria_keyshortcuts: "/",
                placeholder: if messages() { "Search messages in threads" } else { "Filter by title, branch, PR or project" },
                value: "{draft}",
                oninput: move |event| {
                    draft.set(event.value());
                    set(event.value(), messages());
                },
                onkeydown: move |event| {
                    event.stop_propagation();
                    if event.key() == Key::Escape {
                        if draft.peek().is_empty() {
                            document::eval("document.getElementById('chat-filter')?.blur();");
                        } else {
                            draft.set(String::new());
                            set(String::new(), messages());
                        }
                    }
                },
            }
            kbd { class: "plans-key", aria_hidden: "true", "/" }
            // What the field searches, as a chip inside it: Titles, or Messages. A click switches.
            button {
            r#type: "button",
            class: "chat-filter-mode",
            aria_label: if messages() { "Search in: Messages" } else { "Search in: Titles" },
            "data-tip": if messages() { "Searching message text; switch back to titles" } else { "Search the text of every message instead of titles, branches, PRs and projects" },
            onclick: move |_| {
                let text = draft.peek().clone();
                let was = messages();
                if !text.is_empty() {
                    set(String::new(), was);
                    set(text, !was);
                }
                messages.set(!was);
            },
            if messages() { "Messages" } else { "Titles" }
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
    renaming_id: Option<String>,
    can_write: bool,
    can_rest: bool,
    menu: Signal<Option<String>>,
    drag: DragState,
    over: OverState,
) -> Element {
    let pinned = section.kind == ChatSectionKind::Pinned;
    let hovered = pinned && over.read().as_deref() == Some(PINNED);
    let head_tone = match section.kind {
        ChatSectionKind::NeedsYou => "t-warning",
        ChatSectionKind::Working => "t-active",
        ChatSectionKind::ToReview => "t-success",
        _ => "t-neutral",
    };
    rsx! {
        section {
            class: if hovered { "chat-pinned drop-over" } else { "chat-pinned" },
            ondragover: move |event| {
                if pinned && can_write && matches!(*drag.read(), Some(Drag::Chat(_))) {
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
            h3 { class: "chat-section {head_tone}",
                span { class: "chat-section-label", "{section.title}" }
                if !section.rows.is_empty() {
                    span { class: "chat-group-count", "{section.rows.len()}" }
                }
            }
            if !section.rows.is_empty() {
                ul { class: "chat-rows",
                    for (at, row) in section.rows.iter().enumerate() {
                        ChatRow {
                            key: "{row.id}",
                            row: row.clone(),
                            renaming: renaming_id.as_deref() == Some(row.id.as_str()),
                            draggable: can_rest,
                            menu,
                            drag,
                            over: pinned.then_some(over),
                            pin_line: pin_line(&section, at, drag, over),
                        }
                    }
                }
            }
        }
    }
}

/// The insertion line a pinned row shows while a row is dragged over it: below it when the held
/// row sits above it in the section (it will take its place), above it otherwise (a row from
/// outside is pinned just before it).
fn pin_line(
    section: &ChatSectionView,
    at: usize,
    drag: DragState,
    over: OverState,
) -> Option<&'static str> {
    if section.kind != ChatSectionKind::Pinned {
        return None;
    }
    let over = over.read();
    let target = over.as_deref()?.strip_prefix(PIN_ROW)?;
    if section.rows.get(at)?.id != target {
        return None;
    }
    let held_at = match &*drag.read() {
        Some(Drag::Chat(held)) => section.rows.iter().position(|row| row.id == *held),
        _ => None,
    };
    Some(if held_at.is_some_and(|held| held < at) {
        "pin-below"
    } else {
        "pin-above"
    })
}

/// A drop of a held row on `target`.
fn drop_chat(mut drag: DragState, mut over: OverState, target: ChatDropTarget) {
    let held = drag.write().take();
    over.set(None);
    if let Some(Drag::Chat(chat_id)) = held {
        send(Intent::DropChat { chat_id, target });
    }
}

/// The Settled or the Snoozed section: a collapsed header with the count, its rows (each with why
/// it settled, or when it wakes) and a "Show more" button while the daemon has more. A row dropped
/// on Settled is settled, one dropped on Snoozed gets the snooze dialog; dragging a row out onto
/// Active brings it back.
#[component]
fn ParkedSection(
    section: ChatSectionView,
    renaming_id: Option<String>,
    can_rest: bool,
    menu: Signal<Option<String>>,
    drag: DragState,
    over: OverState,
) -> Element {
    let snoozed = section.kind == ChatSectionKind::Snoozed;
    let drop_key = if snoozed { SNOOZED } else { SETTLED };
    let hovered = over.read().as_deref() == Some(drop_key);
    let (show, hide, empty) = if snoozed {
        (
            "Show snoozed threads",
            "Hide snoozed threads",
            "Nothing snoozed",
        )
    } else {
        (
            "Show settled threads",
            "Hide settled threads",
            "Nothing settled yet",
        )
    };
    let mut class = String::from("chat-group chat-settled");
    if snoozed {
        class.push_str(" chat-snoozed");
    }
    if !section.collapsed {
        class.push_str(" open");
    }
    if hovered {
        class.push_str(" drop-over");
    }
    let loaded = section.rows.len();
    let plus = if section.has_more { "+" } else { "" };
    let count = match section.total {
        Some(total) => total.to_string(),
        None => format!("{loaded}{plus}"),
    };
    let show_count = section.total.is_some_and(|total| total > 0)
        || loaded > 0
        || (!section.collapsed && !section.loading);
    rsx! {
        section {
            class: "{class}",
            ondragover: move |event| {
                if matches!(*drag.read(), Some(Drag::Chat(_))) {
                    event.prevent_default();
                    set_over(over, drop_key);
                }
            },
            ondragleave: move |_| clear_over(over, drop_key),
            ondrop: move |event| {
                event.prevent_default();
                let target = if snoozed { ChatDropTarget::Snoozed } else { ChatDropTarget::Settled };
                drop_chat(drag, over, target);
            },
            div { class: "chat-group-head chat-settled-head",
                button {
                    class: "chat-group-toggle",
                    aria_expanded: "{!section.collapsed}",
                    "data-tip": if section.collapsed { show } else { hide },
                    onclick: move |_| send(if snoozed {
                        Intent::Snooze { input: SnoozeInput::ToggleSection }
                    } else {
                        Intent::ToggleSettledChats
                    }),
                    Icon { d: ICON_CHEVRON, class: "chevron" }
                    h3 { class: "chat-section", "{section.title}" }
                    if show_count {
                        span { class: "chat-group-count", "{count}" }
                    }
                }
            }
            if !section.collapsed {
                if section.loading {
                    div { class: "caption chat-group-empty", "Loading…" }
                } else if section.rows.is_empty() {
                    div { class: "caption chat-group-empty", "{empty}" }
                } else {
                    ul { class: "chat-rows",
                        for row in section.rows.iter() {
                            ChatRow {
                                key: "{row.id}",
                                row: row.clone(),
                                    renaming: renaming_id.as_deref() == Some(row.id.as_str()),
                                draggable: can_rest,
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
                            "data-slot": "button",
                            disabled: !section.can_load_more,
                            onclick: move |_| send(if snoozed {
                                Intent::Snooze { input: SnoozeInput::LoadMore }
                            } else {
                                Intent::LoadMoreSettledChats
                            }),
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
    renaming_id: Option<String>,
    renaming: bool,
    can_write: bool,
    can_rest: bool,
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
    let mut open = use_signal(|| false);
    let actions = section.actions.clone();
    rsx! {
        section {
            class: "{class}",
            ondragover: {
                let group_id = group_id.clone();
                move |event| {
                    if can_write && drag.read().is_some() {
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
                        "data-tip": if section.collapsed { "Show threads" } else { "Hide threads" },
                        onclick: {
                            let group_id = group_id.clone();
                            move |_| send(Intent::ToggleChatGroup { group_id: group_id.clone() })
                        },
                        Icon { d: ICON_CHEVRON, class: "chevron" }
                        h3 { class: "chat-section", "{section.title}" }
                        span { class: "chat-group-count", "{count}" }
                    }
                    button {
                        class: if section.pinned { "icon-btn chat-group-action chat-group-pinned" } else { "icon-btn chat-group-action" },
                        aria_label: if section.pinned { "Unpin group" } else { "Pin group" },
                        aria_pressed: "{section.pinned}",
                        "data-tip": if section.pinned { "Unpin group" } else { "Pin group" },
                        disabled: !can_write,
                        onclick: {
                            let group_id = group_id.clone();
                            move |_| send(Intent::PinChatGroup { group_id: group_id.clone() })
                        },
                        Icon { d: ICON_PIN }
                    }
                    if let Some(actions) = actions {
                        div { class: "plans-sort",
                            button {
                                class: "icon-btn chat-group-action chat-group-menu-btn",
                                aria_haspopup: "menu",
                                aria_expanded: "{open()}",
                                aria_label: "Group actions",
                                "data-tip": "Group actions",
                                disabled: !can_write,
                                onclick: move |_| open.toggle(),
                                Icon { d: ICON_MORE }
                            }
                            if open() {
                                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                                div {
                                    class: "menu chat-tool-menu chat-group-menu",
                                    role: "menu",
                                    aria_label: "Group actions",
                                    onkeydown: move |event| {
                                        if event.key() == Key::Escape {
                                            event.stop_propagation();
                                            open.set(false);
                                        }
                                    },
                                    div { class: "menu-heading", "{actions.note}" }
                                    for (label, icon, action) in [
                                        ("Mark all read", ICON_READ, GroupBulkAction::MarkRead),
                                        ("Settle all", ICON_SETTLE, GroupBulkAction::Settle),
                                        ("Archive all…", ICON_ARCHIVE, GroupBulkAction::Archive),
                                    ] {
                                        button {
                                            key: "{label}",
                                            role: "menuitem",
                                            disabled: !actions.enabled,
                                            "data-tip": actions.disabled_reason.clone(),
                                            onclick: {
                                                let group_id = group_id.clone();
                                                move |_| {
                                                    open.set(false);
                                                    send(Intent::ChatGroupAction { group_id: group_id.clone(), action });
                                                }
                                            },
                                            Icon { d: icon }
                                            span { class: "menu-label", "{label}" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    button {
                        class: "icon-btn chat-group-action",
                        aria_label: "Rename group",
                        "data-tip": "Rename group",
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
                        "data-tip": "Delete group (its threads stay, ungrouped)",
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
                                    renaming: renaming_id.as_deref() == Some(row.id.as_str()),
                                draggable: can_rest,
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

/// A project's section under the Project grouping: a header with its badge, the loaded count and
/// a New thread button, then its rows. The header collapses it. It takes no drops: a thread's
/// project comes from its checkout.
#[component]
fn ProjectSection(
    section: ChatSectionView,
    renaming_id: Option<String>,
    can_write: bool,
    can_rest: bool,
    menu: Signal<Option<String>>,
    drag: DragState,
) -> Element {
    let project_id = section.project_id.clone().unwrap_or_default();
    let mut class = String::from("chat-group chat-project");
    if !section.collapsed {
        class.push_str(" open");
    }
    let count = section.rows.len();
    rsx! {
        section { class: "{class}",
            div { class: "chat-group-head",
                button {
                    class: "chat-group-toggle",
                    aria_expanded: "{!section.collapsed}",
                    "data-tip": if section.collapsed { "Show threads" } else { "Hide threads" },
                    onclick: {
                        let project_id = project_id.clone();
                        move |_| send(Intent::ToggleChatProject { project_id: project_id.clone() })
                    },
                    Icon { d: ICON_CHEVRON, class: "chevron" }
                    if let Some(badge) = section.badge.clone() {
                        Badge { badge, size: BadgeSize::Small }
                    }
                    h3 { class: "chat-section", "{section.title}" }
                    span { class: "chat-group-count", "{count}" }
                }
                button {
                    class: "icon-btn chat-group-action chat-project-new",
                    aria_label: "New thread in {section.title}",
                    "data-tip": "New thread in this project",
                    disabled: !can_write,
                    onclick: {
                        let project_id = project_id.clone();
                        move |_| send(Intent::NewThreadIn {
                            repository_id: None,
                            project_id: Some(project_id.clone()),
                        })
                    },
                    Icon { d: ICON_NEW }
                }
            }
            if !section.collapsed && !section.rows.is_empty() {
                ul { class: "chat-rows",
                    for row in section.rows.iter() {
                        ChatRow {
                            key: "{row.id}",
                            row: row.clone(),
                            renaming: renaming_id.as_deref() == Some(row.id.as_str()),
                            draggable: can_rest,
                            menu,
                            drag,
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
    renaming: bool,
    draggable: bool,
    #[props(default)] hide_badge: bool,
    menu: Signal<Option<String>>,
    drag: DragState,
    /// Set on a pinned row: a dragged row can be dropped on it, to take its place.
    #[props(default)]
    over: Option<OverState>,
    /// The insertion line to draw, while a row is dragged over this one.
    #[props(default)]
    pin_line: Option<&'static str>,
) -> Element {
    let id = row.id.clone();
    let zone = use_drop_zone();
    let menu_open = menu.read().as_deref() == Some(row.id.as_str());
    // Where a right-click opened the menu; `None` when the ⋯ button did, which anchors it to the row.
    let mut menu_at = use_signal(|| None::<(f64, f64)>);
    let pointer_menu = if menu_open { menu_at() } else { None };
    let open_intent = Intent::OpenChat {
        chat_id: Some(id.clone()),
    };
    // Files, not a dragged row, open the thread with them attached; an archived thread or an
    // offline app takes none.
    let accepts_files =
        draggable && !renaming && row.state != ChatRowState::Archived && drag.read().is_none();
    let mut class = zone.class("chat-row pickable");
    if row.selected {
        class.push_str(" selected");
    }
    if row.picked {
        class.push_str(" picked");
    }
    if row.in_range {
        class.push_str(" in-range");
    }
    if menu_open {
        class.push_str(" menu-open");
    }
    if let Some(line) = pin_line {
        class.push(' ');
        class.push_str(line);
    }
    let pin_key = format!("{PIN_ROW}{id}");
    use_effect(use_reactive!(|menu_open, pointer_menu| {
        if menu_open && pointer_menu.is_none() {
            document::eval(FIT_MENU);
        }
    }));
    rsx! {
        li {
            class: "{class}",
            draggable: draggable && !renaming,
            "data-tab": if renaming { String::new() } else { tab_attr(&open_intent) },
            "data-tab-menu": "own",
            "data-chat": "{id}",
            ondragstart: {
                let id = id.clone();
                move |_| drag.set(Some(Drag::Chat(id.clone())))
            },
            ondragend: move |_| drag.set(None),
            ondragover: {
                let (id, pin_key) = (id.clone(), pin_key.clone());
                move |event| {
                    if accepts_files {
                        // Files stay on this row: no section reads them as a dragged row.
                        zone.over(&event, true);
                        event.stop_propagation();
                        return;
                    }
                    let Some(over) = over else { return };
                    if matches!(&*drag.read(), Some(Drag::Chat(held)) if *held != id) {
                        event.prevent_default();
                        event.stop_propagation();
                        set_over(over, &pin_key);
                    }
                }
            },
            ondragleave: {
                let pin_key = pin_key.clone();
                move |_| {
                    zone.leave();
                    if let Some(over) = over {
                        clear_over(over, &pin_key);
                    }
                }
            },
            ondrop: {
                let id = id.clone();
                move |event| {
                    if accepts_files {
                        event.stop_propagation();
                        if let Some(files) = zone.dropped(&event, true) {
                            attach_to_chat(id.clone(), files);
                        }
                        return;
                    }
                    let Some(mut over) = over else { return };
                    let held = drag.write().take();
                    if let Some(Drag::Chat(chat_id)) = held {
                        event.prevent_default();
                        event.stop_propagation();
                        over.set(None);
                        send(Intent::PlaceChat { chat_id, target_id: id.clone() });
                    }
                }
            },
            onclick: {
                let id = id.clone();
                move |event: MouseEvent| {
                    if renaming {
                        return;
                    }
                    // Shift-click picks a range and alt-click one more row; a plain click opens.
                    let mods = event.modifiers();
                    if mods.shift() || mods.alt() {
                        event.prevent_default();
                        let mode = if mods.shift() { PickMode::Range } else { PickMode::Toggle };
                        send(Intent::PickChat { chat_id: id.clone(), mode });
                    } else {
                        open_chat(Some(id.clone()));
                    }
                }
            },
            oncontextmenu: {
                let id = id.clone();
                move |event: MouseEvent| {
                    event.prevent_default();
                    let at = event.client_coordinates();
                    menu_at.set(Some((at.x, at.y)));
                    menu.set(Some(id.clone()));
                }
            },
            if renaming {
                div { class: "chat-row-edit",
                    NameField {
                        initial: row.title.clone(),
                        label: "Thread title",
                        on_save: {
                            let id = id.clone();
                            move |title| send(Intent::RenameChat { chat_id: id.clone(), title })
                        },
                        on_cancel: move |()| send(Intent::CancelRenameChat),
                    }
                }
            } else {
                button {
                    class: "chat-row-pick",
                    role: "checkbox",
                    aria_checked: "{row.picked}",
                    aria_label: "Select “{row.title}”",
                    "data-tip": "Select (shift-click for a range)",
                    onclick: {
                        let id = id.clone();
                        move |event: MouseEvent| {
                            event.stop_propagation();
                            let mode = if event.modifiers().shift() { PickMode::Range } else { PickMode::Toggle };
                            send(Intent::PickChat { chat_id: id.clone(), mode });
                        }
                    },
                    if row.picked {
                        Icon { d: ICON_TICK }
                    }
                }
                ChatRowCells { row: row.clone(), hide_badge }
                div { class: "chat-row-action",
                    InlineAction { row: row.clone() }
                    QuickButton { row: row.clone() }
                    button {
                        class: "icon-btn chat-row-more",
                        aria_label: "Thread actions",
                        "data-tip": "Thread actions",
                        onclick: {
                            let id = id.clone();
                            move |event: MouseEvent| {
                                event.stop_propagation();
                                menu_at.set(None);
                                menu.set(Some(id.clone()));
                            }
                        },
                        Icon { d: ICON_MORE }
                    }
                }
            }
            if let Some((x, y)) = pointer_menu {
                ContextMenu {
                    x,
                    y,
                    on_close: move |()| menu.set(None),
                    OpenItemsFor { intent: open_intent.clone(), on_done: move |()| menu.set(None) }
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
            } else if menu_open {
                div {
                    class: "menu-backdrop",
                    onclick: move |event: MouseEvent| {
                        event.stop_propagation();
                        menu.set(None);
                    },
                }
                div {
                    class: "menu",
                    role: "menu",
                    onclick: move |event: MouseEvent| event.stop_propagation(),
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

/// One thread on one row, as both lists draw it: the title (unread, pinned), the repository and
/// plan as plain text under it with any marks, the status (a dot and its label) and the time. The
/// row says what state the thread is in, never the command at work. The rows around it decide what
/// else the row does: the Threads list adds rename, drag and the menu; the Project page's list
/// only opens the thread.
#[component]
pub(crate) fn ChatRowCells(row: ChatRowView, #[props(default)] hide_badge: bool) -> Element {
    let status_class = tone(row.tone);
    rsx! {
        div { class: "chat-row-main",
            // The click bubbles to the row; this is the keyboard's way in.
            button { class: "chat-row-title",
                if row.unread {
                    span { class: "unread-dot", role: "img", aria_label: "Unread" }
                }
                if row.pinned {
                    Icon { d: ICON_PIN, class: "pin", filled: true }
                }
                span { class: "chat-row-text", "{row.title}" }
            }
            span { class: "chat-row-sub",
                if let Some(project) = &row.project {
                    span { class: "chat-row-meta", "{project}" }
                }
                if let Some(plan) = &row.plan_title {
                    span { class: "chat-row-plan", title: "Plan: {plan}", "{plan}" }
                }
                if row.from_automation {
                    span {
                        class: "sched-mark",
                        "data-tip": row.automation_name.clone().unwrap_or_else(|| "Made by an automation".to_owned()),
                        Icon { d: crate::automations::ICON_CLOCK }
                        match &row.automation_name {
                            Some(name) => format!("Automation · {name}"),
                            None => "Automation".to_owned(),
                        }
                    }
                }
                if let Some(label) = &row.imported_label {
                    span { class: "settled-badge chat-imported-badge", title: "{label}", "{label}" }
                }
                if let Some(branch) = &row.details.branch {
                    span { class: "chat-row-detail chat-row-branch", title: "Branch: {branch}", "{branch}" }
                }
                if let Some(agent) = &row.details.agent {
                    span { class: "chat-row-detail chat-row-agent", title: "{agent}", "{agent}" }
                }
                if let Some(pr) = &row.details.pull_request {
                    span {
                        class: if pr.merged { "chat-row-detail chat-row-pr merged" } else { "chat-row-detail chat-row-pr" },
                        title: "{pr.url}",
                        "{pr.label}"
                    }
                }
                if let Some(activity) = &row.details.activity {
                    span { class: "chat-row-detail chat-row-activity", title: "{activity}", "{activity}" }
                }
                if row.settled && row.caption.is_none() && !hide_badge {
                    span { class: "settled-badge", "Settled" }
                }
                if let Some(caption) = &row.caption {
                    span {
                        class: if row.snoozed && !hide_badge { "settled-badge" } else { "settled-caption" },
                        "{caption}"
                    }
                }
                if let Some(label) = &row.sync_label {
                    span {
                        class: "chat-row-sync",
                        "data-tip": "Waits for the daemon: sent when it is back",
                        "{label}"
                    }
                }
                if let Some(snippet) = &row.snippet {
                    span { class: "chat-row-snippet", "{snippet}" }
                }
            }
        }
        // The cell stays when the status is turned off, so the columns line up; a failed, lost or
        // needs-you status is never off (`details.show_status`).
        span { class: "chat-row-status {status_class}",
            if row.details.show_status {
                Dot { tone: row.tone, active: row.running }
                span { class: "chat-row-status-label", "{row.status}" }
            }
        }
        // Empty when the time is not known (a search hit for a thread the list has not loaded), or
        // turned off.
        span { class: "chat-row-time",
            if row.details.show_time {
                "{row.last_activity}"
            }
        }
    }
}

/// A row's inline button (Reply, Approve or Review), when its state has one. Review opens the
/// thread with its changes open; the others open the thread.
#[component]
pub(crate) fn InlineAction(row: ChatRowView) -> Element {
    let Some(action) = row.inline_action.clone() else {
        return rsx! {};
    };
    rsx! {
        button {
            class: "btn toolbar-btn",
            "data-slot": "button",
            aria_label: "{action.label} {row.title}",
            onclick: {
                let chat_id = action.chat_id.clone();
                let review = action.action == ChatInlineAction::Review;
                move |event: MouseEvent| {
                    event.stop_propagation();
                    if review {
                        send(Intent::ReviewChat { chat_id: chat_id.clone() });
                    } else {
                        open_chat(Some(chat_id.clone()));
                    }
                }
            },
            "{action.label}"
        }
    }
}

/// A thread list embedded in another page (a project's or a repository's Threads tab): the
/// scope's active threads, drawn like the Threads list's rows but read-only (a click opens the
/// thread; managing them stays on the Threads route). `show_more` is the page's "Show more".
#[component]
pub(crate) fn ScopedChatList(view: ScopedChatsView, show_more: Intent) -> Element {
    rsx! {
        section { class: "scoped-chats", aria_label: "Threads",
            if let Some(label) = view.offline_label.as_ref().filter(|_| !view.rows.is_empty()) {
                Banner { text: label.clone(), tone: Tone::Warning }
            }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            if view.loading {
                span { class: "spinner", "Loading threads…" }
            } else if let Some(label) = &view.empty_label {
                Empty { text: label.clone() }
            } else if view.rows.is_empty() {
                if let Some(label) = &view.offline_label {
                    Empty { text: label.clone() }
                }
            } else {
                ul { class: "chat-rows",
                    for row in view.rows.iter() {
                        ReadOnlyChatRow { key: "{row.id}", row: row.clone() }
                    }
                }
            }
            if let Some(label) = &view.show_more_label {
                button {
                    r#type: "button",
                    class: "scoped-chats-more",
                    disabled: view.loading_more,
                    aria_busy: "{view.loading_more}",
                    onclick: move |_| send(show_more.clone()),
                    "{label}"
                }
            }
        }
    }
}

/// A thread in a read-only list (the Project page's Threads tab): the same cells as the Threads
/// list, opened on click, with no menu, rename or drag.
#[component]
pub(crate) fn ReadOnlyChatRow(row: ChatRowView) -> Element {
    let id = row.id.clone();
    rsx! {
        li {
            class: "chat-row",
            onclick: move |_| open_chat(Some(id.clone())),
            ChatRowCells { row: row.clone() }
            div { class: "chat-row-action",
                InlineAction { row: row.clone() }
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
                span { class: "menu-shortcut chevron", aria_hidden: "true", Disclosure { open: *expanded.read() } }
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
    if id == RowAction::Snooze {
        return rsx! {
            button {
                class: "menu-snooze",
                role: "menuitem",
                aria_haspopup: "menu",
                aria_expanded: "{expanded}",
                disabled: !action.enabled,
                onclick: move |_| expanded.toggle(),
                span { class: "menu-label", "{action.label}" }
                span { class: "menu-shortcut chevron", aria_hidden: "true", Disclosure { open: *expanded.read() } }
            }
            if *expanded.read() {
                div { class: "submenu", role: "menu",
                    for entry in action.snooze_presets.iter().cloned() {
                        SnoozeItem {
                            key: "{entry.label}",
                            chat_id: chat_id.clone(),
                            entry,
                            ondone: move |()| menu.set(None),
                        }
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

/// An entry of a snooze menu: the preset and the day and time it comes to. It snoozes one thread,
/// or with no `chat_id` the picked ones.
#[component]
fn SnoozeItem(
    chat_id: Option<String>,
    entry: SnoozePresetView,
    ondone: EventHandler<()>,
) -> Element {
    let preset = entry.preset;
    rsx! {
        button {
            class: if preset == SnoozePreset::PickTime { "snooze-item menu-sep-above" } else { "snooze-item" },
            role: "menuitem",
            onclick: move |_| {
                ondone.call(());
                send(Intent::Snooze {
                    input: SnoozeInput::Choose { chat_id: chat_id.clone(), preset },
                });
            },
            span { class: "menu-label", "{entry.label}" }
            if !entry.time_label.is_empty() {
                span { class: "snooze-time", "{entry.time_label}" }
            }
        }
    }
}

/// The snooze dialog: the presets for one thread, or the date and time fields after "Pick a
/// time…". The model keeps the fields and says whether the time can be used.
#[component]
fn SnoozeDialog(dialog: SnoozeDialogView) -> Element {
    let input = |input: SnoozeInput| send(Intent::Snooze { input });
    let picker = dialog.picker.clone();
    let focus = if picker.is_some() {
        ".snooze-fields input"
    } else {
        ".snooze-item"
    };
    rsx! {
        Modal {
            title: dialog.title.clone(),
            small: true,
            focus: focus.to_owned(),
            onclose: move |()| input(SnoozeInput::CloseDialog),
            footer: rsx! {
                button { class: "btn", "data-slot": "button", onclick: move |_| input(SnoozeInput::CloseDialog), "Cancel" }
                if let Some(picker) = &picker {
                    button {
                        class: "btn primary",
                        "data-slot": "button",
                        disabled: !picker.can_save,
                        onclick: move |_| input(SnoozeInput::Save),
                        "{picker.save_label}"
                    }
                }
            },
            if let Some(picker) = &picker {
                div { class: "se-inline snooze-fields",
                    input {
                        class: "field time",
                        r#type: "date",
                        aria_label: "Date",
                        min: "{picker.min_date}",
                        value: "{picker.date}",
                        oninput: move |e| input(SnoozeInput::SetDate { date: e.value() }),
                    }
                    input {
                        class: "field time",
                        r#type: "time",
                        aria_label: "Time",
                        value: "{picker.time}",
                        oninput: move |e| input(SnoozeInput::SetTime { time: e.value() }),
                    }
                }
                if let Some(error) = &picker.error {
                    p { class: "caption error", role: "alert", "{error}" }
                } else if let Some(result) = &picker.result_label {
                    p { class: "caption", "{result}" }
                }
            } else {
                div { class: "snooze-menu", role: "menu", aria_label: "{dialog.title}",
                    for entry in dialog.presets.iter().cloned() {
                        SnoozeItem {
                            key: "{entry.label}",
                            chat_id: dialog.chat_id.clone(),
                            entry,
                            ondone: move |()| {},
                        }
                    }
                }
            }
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

/// A row's quick button: Settle, Reactivate or Wake. [`RANGE_DRAG`] handles the pointer (a press,
/// or a drag over more rows) and swallows its click, so `onclick` is the keyboard's.
#[component]
fn QuickButton(row: ChatRowView) -> Element {
    let Some(quick) = row.quick_action else {
        return rsx! {};
    };
    let icon = match quick.action {
        RowAction::Reactivate => ICON_REACTIVATE,
        RowAction::Wake => ICON_WAKE,
        _ => ICON_SETTLE,
    };
    let (chat_id, action) = (row.id, quick.action);
    rsx! {
        button {
            class: "icon-btn chat-row-quick",
            disabled: !quick.enabled,
            aria_label: "{quick.label} “{row.title}”",
            "data-tip": "{quick.label} (drag over rows for more)",
            onclick: move |event: MouseEvent| {
                event.stop_propagation();
                send(Intent::ChatRowAction { chat_id: chat_id.clone(), action });
            },
            Icon { d: icon }
        }
    }
}

/// Follows a press on a row's quick button (`.chat-row-quick`): says which row it started on and
/// which it is over, when it leaves the list, and how it ends, and scrolls the list near its edge.
/// It listens in the capture phase, so the row's own drag (pinning, grouping) and its click never
/// see the press. Which rows that marks is the model's business.
const RANGE_DRAG: &str = r"
window.otRangeDrag?.abort();
const control = new AbortController();
window.otRangeDrag = control;
const on = (type, run) => window.addEventListener(type, run, { capture: true, signal: control.signal });
const EDGE = 48, SPEED = 700, MOVED = 4;
let press = null;
let swallow = false;
const stop = (event) => { event.preventDefault(); event.stopImmediatePropagation(); };
const look = () => {
  const hit = document.elementFromPoint(press.x, press.y);
  if (!hit?.closest('.chat-list-body')) {
    if (press.over !== null) { press.over = null; dioxus.send('leave'); }
    return false;
  }
  const id = hit.closest('.chat-row')?.dataset.chat;
  if (id && id !== press.over) { press.over = id; dioxus.send('over:' + id); }
  return true;
};
const scroll = (now) => {
  if (!press || press.ended) return;
  const seconds = Math.min(now - press.at, 50) / 1000;
  press.at = now;
  if (press.moved && press.box && look()) {
    const box = press.box.getBoundingClientRect();
    const up = box.top + EDGE - press.y, down = press.y - (box.bottom - EDGE);
    const near = up > 0 ? -up : down > 0 ? down : 0;
    if (near) {
      press.carry += (Math.max(-EDGE, Math.min(EDGE, near)) / EDGE) * SPEED * seconds;
      const whole = Math.trunc(press.carry);
      press.carry -= whole;
      press.box.scrollTop += whole;
    }
  }
  requestAnimationFrame(scroll);
};
const end = (how) => { press.ended = true; dioxus.send(how); };
on('pointerdown', (event) => {
  if (event.button !== 0 || !(event.target instanceof Element)) return;
  const button = event.target.closest('.chat-row-quick');
  const id = button && !button.disabled && button.closest('.chat-row')?.dataset.chat;
  if (!id) return;
  if (press && !press.ended) dioxus.send('cancel');
  press = { pointer: event.pointerId, x: event.clientX, y: event.clientY, startX: event.clientX, startY: event.clientY, over: id, moved: false, ended: false, at: performance.now(), carry: 0, box: button.closest('.chat-list-scroll') };
  // Moves outside the window still come; a press made by a script has no pointer to capture.
  try { button.setPointerCapture(event.pointerId); } catch (_) {}
  dioxus.send('start:' + id);
  requestAnimationFrame(scroll);
});
on('mousedown', (event) => { if (press) event.preventDefault(); });
on('dragstart', (event) => { if (press) stop(event); });
on('pointermove', (event) => {
  if (!press || press.ended || event.pointerId !== press.pointer) return;
  press.x = event.clientX;
  press.y = event.clientY;
  press.moved ||= Math.hypot(press.x - press.startX, press.y - press.startY) >= MOVED;
  look();
});
on('pointerup', (event) => {
  if (!press || event.pointerId !== press.pointer) return;
  if (!press.ended) {
    press.x = event.clientX;
    press.y = event.clientY;
    look();
    end('release');
  }
  press = null;
  swallow = true;
  setTimeout(() => { swallow = false; }, 0);
});
on('pointercancel', (event) => {
  if (!press || event.pointerId !== press.pointer) return;
  if (!press.ended) end('cancel');
  press = null;
});
on('blur', (event) => { if (event.target === window && press && !press.ended) end('cancel'); });
on('keydown', (event) => {
  if (event.key !== 'Escape' || !press || press.ended) return;
  stop(event);
  end('cancel');
});
on('click', (event) => { if (swallow) { swallow = false; stop(event); } });
await new Promise(() => {});
";

/// Reports the drag of a row's quick button ([`RANGE_DRAG`]) to the model.
#[component]
fn RangeDrag() -> Element {
    use_future(move || async move {
        let mut listener = document::eval(RANGE_DRAG);
        while let Ok(message) = listener.recv::<String>().await {
            let input = match message.split_once(':') {
                Some(("start", id)) => ChatRangeInput::Start {
                    chat_id: id.to_owned(),
                },
                Some(("over", id)) => ChatRangeInput::Over {
                    chat_id: id.to_owned(),
                },
                _ => match message.as_str() {
                    "leave" => ChatRangeInput::Leave,
                    "release" => ChatRangeInput::Release,
                    _ => ChatRangeInput::Cancel,
                },
            };
            send(Intent::DragChats { input });
        }
    });
    rsx! {}
}

/// What releasing the dragged range does, in the undo's place.
#[component]
fn RangePill(range: ChatRangeView) -> Element {
    rsx! {
        div { class: "toast chat-range", role: "status",
            span { class: "toast-text", "{range.label}" }
            if range.count > 0 {
                span { class: "caption", "Esc cancels" }
            }
        }
    }
}

/// What an action did, to one thread or many, and a way back; the model owns the clock.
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
