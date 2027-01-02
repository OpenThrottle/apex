//! Automation runs: the automation list, or one automation's detail (`automation_detail.rs`) in its
//! place, and the editor as a modal over either. Every label, flag and reason comes from the model; nothing here decides
//! anything.

use dioxus::prelude::*;
use ot_app_core::{
    AutomationDetailView, AutomationEditorView, AutomationGroupView, AutomationRowView,
    AutomationsEmptyKind, AutomationsEmptyView, AutomationsFilterView, AutomationsGroup,
    AutomationsInput, AutomationsTab, AutomationsView, Intent, ToolbarActionView,
};

use crate::automation_detail::AutomationDetailScreen;
use crate::automation_editor::AutomationEditorModal;
use crate::automation_runs::ItemPickerDialog;
use crate::chat_list::ChoiceButton;
use crate::common::{Dot, Icon, Modal, Switch, send, tone};
use crate::issues::{FilterBox, ICON_SEARCH};
use crate::open_in_tab::tab_attr;
use crate::page::{ListGroup, ListKeys};
use crate::popover_list::{SearchPopover, UnderlineTabs};
use crate::shell::ScreenBanner;

pub(crate) const ICON_CLOCK: &str = "M12 7v5l3 2M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18z";
const ICON_MORE: &str = "M5 12h.01M12 12h.01M19 12h.01";
const ICON_LOCK: &str = "M8 11V8a4 4 0 0 1 8 0v3M6 11h12v9H6z";

fn list_input(input: AutomationsInput) {
    send(Intent::Automations { input });
}

/// The Automations tab: the list, or the open automation in its place, and the editor as a modal over
/// either.
#[component]
pub fn AutomationsLayout(
    list: AutomationsView,
    detail: Option<AutomationDetailView>,
    editor: Option<AutomationEditorView>,
    online: bool,
) -> Element {
    // Over the detail or the list, whichever Run now was chosen on.
    let item_picker = match &detail {
        Some(detail) => detail.item_picker.clone(),
        None => list.item_picker.clone(),
    };
    rsx! {
        if let Some(view) = item_picker {
            ItemPickerDialog { view }
        }
        match detail {
            Some(view) => rsx! { AutomationDetailScreen { view } },
            None => rsx! { AutomationListScreen { view: list } },
        }
        if let Some(view) = editor {
            AutomationEditorModal { view, online }
        }
    }
}

/// The list (artboard 1): the filter box, Group, Sort and New automation in the header, the tabs and
/// filters, the grouped rows, and the footer with the keys and where runs happen.
#[component]
pub fn AutomationListScreen(view: AutomationsView) -> Element {
    let groups = view.group_choices.clone();
    let sorts = view.sort_choices.clone();
    let can_create = view.can_create;
    let create_tip = if can_create {
        String::new()
    } else {
        view.create_disabled_reason.clone().unwrap_or_default()
    };
    let tab_inputs: Vec<AutomationsTab> = AutomationsTab::ALL.to_vec();
    let footer_link = view.footer_link.clone();
    let runs_link = view.runs_link.clone();
    // Nothing to tab between or filter yet: the first-run screen stands alone under the header.
    let rows = view.rows.clone();
    let first_run = view
        .empty
        .as_ref()
        .is_some_and(|e| e.kind == AutomationsEmptyKind::FirstRun);
    rsx! {
        div { class: "issues sched-list", "data-list-keys": "",
            ListKeys {
                onnew: move |()| {
                    if can_create {
                        send(Intent::OpenAutomationEditor { automation_id: None });
                    }
                },
                onrow: move |(key, id): (char, String)| {
                    let Some(row) = rows.iter().find(|r| r.id == id) else {
                        return;
                    };
                    let intent = match key {
                        'e' => row.toggle_key.clone(),
                        'r' => row.run_now_key.clone(),
                        'd' => row.duplicate_key.clone(),
                        _ => None,
                    };
                    if let Some(intent) = intent {
                        send(intent);
                    }
                },
            }
            div { class: "issues-head",
                FilterBox {
                    id: "automations-filter",
                    label: "Filter automations",
                    value: view.filter.clone(),
                    placeholder: view.filter_placeholder.clone(),
                    focus: 0_u64,
                    oncommit: |text: String| list_input(AutomationsInput::SetFilter { text }),
                }
                div { class: "plans-toolbar-actions",
                    button {
                        r#type: "button",
                        class: "btn toolbar-btn",
                        "data-slot": "button",
                        "data-tip": "The runs of every automation, by subject and tag",
                        "data-tab": tab_attr(&runs_link.intent),
                        onclick: {
                            let intent = runs_link.intent.clone();
                            move |_| send(intent.clone())
                        },
                        "{runs_link.label}"
                    }
                    ChoiceButton {
                        label: "Group",
                        options: groups.iter().map(|c| (c.label.clone(), c.selected)).collect::<Vec<_>>(),
                        onpick: move |index: usize| {
                            if let Some(choice) = groups.get(index) {
                                list_input(AutomationsInput::SetGroupBy {
                                    group_by: choice.group_by,
                                });
                            }
                        },
                    }
                    ChoiceButton {
                        label: "Sort",
                        options: sorts.iter().map(|c| (c.label.clone(), c.selected)).collect::<Vec<_>>(),
                        onpick: move |index: usize| {
                            if let Some(choice) = sorts.get(index) {
                                list_input(AutomationsInput::SetSort {
                                    sort: choice.sort,
                                });
                            }
                        },
                    }
                    button {
                        r#type: "button",
                        class: "btn primary toolbar-btn",
                        "data-slot": "button",
                        aria_keyshortcuts: "N",
                        disabled: !can_create,
                        "data-tip": "{create_tip}",
                        onclick: |_| send(Intent::OpenAutomationEditor { automation_id: None }),
                        "New automation"
                        kbd { class: "issues-kbd", aria_hidden: "true", "N" }
                    }
                }
            }
            ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
            if !first_run {
                div { class: "plans-tabs issues-tabs",
                    UnderlineTabs {
                        label: "Automations",
                        tabs: view.tabs.clone(),
                        onpick: move |index: usize| {
                            if let Some(tab) = tab_inputs.get(index) {
                                list_input(AutomationsInput::SetTab { tab: *tab });
                            }
                        },
                    }
                    div { class: "issues-filters",
                        for filter in view.filters.iter() {
                            FilterButton { key: "{filter.label}", filter: filter.clone() }
                        }
                        if view.can_clear_filters {
                            button {
                                r#type: "button",
                                class: "issues-filter-btn clear",
                                onclick: |_| list_input(AutomationsInput::ClearFilters),
                                "Clear filters"
                            }
                        }
                    }
                }
            }
            div { class: "issues-list",
                if let Some(state) = view.empty.clone() {
                    ListEmpty { state }
                } else if view.loading && view.rows.is_empty() {
                    div { class: "empty", span { class: "spinner", "Loading…" } }
                } else {
                    for group in view.groups.iter() {
                        AutomationGroup { key: "{group.label}", group: group.clone() }
                    }
                }
            }
            div { class: "issues-keys sched-foot",
                for hint in view.key_hints.iter() {
                    span { key: "{hint.keys}",
                        kbd { class: "issues-kbd", "{hint.keys}" }
                        " {hint.label}"
                    }
                }
                span { class: "issues-keys-end sched-foot-note",
                    span { "{view.footer_note}" }
                    button {
                        r#type: "button",
                        class: "link",
                        disabled: !footer_link.enabled(),
                        "data-tip": footer_link.disabled_reason.clone().unwrap_or_default(),
                        onclick: {
                            let intent = footer_link.intent.clone();
                            move |_| send(intent.clone())
                        },
                        "{footer_link.label}"
                    }
                }
            }
            if let Some(confirm) = &view.delete_confirm {
                Modal {
                    title: confirm.title.clone(),
                    small: true,
                    onclose: move |()| list_input(AutomationsInput::CancelDelete),
                    footer: rsx! {
                        span { class: "spacer" }
                        button {
                            class: "btn",
                            "data-slot": "button",
                            onclick: move |_| list_input(AutomationsInput::CancelDelete),
                            "Cancel"
                        }
                        button {
                            class: "btn danger",
                            "data-slot": "button",
                            onclick: move |_| list_input(AutomationsInput::ConfirmDelete),
                            "{confirm.confirm_label}"
                        }
                    },
                    p { class: "para", "{confirm.message}" }
                }
            }
        }
    }
}

/// A filter under the tabs: a dashed button (solid once set). Repository and Agent open a
/// searchable list of their choices; Made by an agent toggles.
/// What shows in place of rows. The first-run screen (artboard 4) has the clock on the heading's
/// line, New automation and the examples; no match names the filters in the way and offers Clear
/// filters (artboard 5). Loading is a spinner; an empty tab or offline is a plain line.
#[component]
fn ListEmpty(state: AutomationsEmptyView) -> Element {
    let icon = match state.kind {
        AutomationsEmptyKind::FirstRun => Some(ICON_CLOCK),
        AutomationsEmptyKind::NoMatch => Some(ICON_SEARCH),
        _ => None,
    };
    if state.kind == AutomationsEmptyKind::Loading {
        return rsx! {
            div { class: "empty", span { class: "spinner", "{state.title}" } }
        };
    }
    rsx! {
        EmptyState {
            icon,
            title: state.title.clone(),
            message: state.message.clone(),
            actions: state.actions.clone(),
            heading_level: 2_u8,
        }
        if !state.examples.is_empty() {
            section { class: "sched-examples", aria_label: "{state.examples_title}",
                div { class: "sched-examples-title", "{state.examples_title}" }
                ul { class: "sched-example-list",
                    for example in state.examples.iter() {
                        li { key: "{example.title}",
                            button {
                                r#type: "button",
                                class: "sched-example",
                                aria_label: "{example.action.label}",
                                disabled: !example.action.enabled(),
                                "data-tip": example.action.disabled_reason.clone().unwrap_or_default(),
                                onclick: {
                                    let intent = example.action.intent.clone();
                                    move |_| send(intent.clone())
                                },
                                span { class: "sched-example-head",
                                    span { class: "sched-example-title", "{example.title}" }
                                    span { class: "sched-example-timing", "{example.timing_label}" }
                                }
                                span { class: "sched-example-summary", "{example.summary}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// An empty state's block: the icon on the heading's line (decided on the canvas: inline, not
/// above), the message, and its buttons with the first one primary. The list and the detail's
/// Runs tab both draw it.
#[component]
pub(crate) fn EmptyState(
    icon: Option<&'static str>,
    title: String,
    message: String,
    actions: Vec<ToolbarActionView>,
    heading_level: u8,
) -> Element {
    let heading = rsx! {
        if let Some(d) = icon {
            Icon { d, class: "sched-empty-icon" }
        }
        span { "{title}" }
    };
    rsx! {
        section { class: "sched-empty", aria_label: "{title}",
            if heading_level <= 2 {
                h2 { class: "sched-empty-title", {heading} }
            } else {
                h3 { class: "sched-empty-title small", {heading} }
            }
            if !message.is_empty() {
                p { class: "sched-empty-text", "{message}" }
            }
            if !actions.is_empty() {
                div { class: "sched-empty-actions",
                    for (at , action) in actions.iter().enumerate() {
                        button {
                            key: "{at}",
                            r#type: "button",
                            class: if at == 0 { "btn primary" } else { "btn" },
                            "data-slot": "button",
                            disabled: !action.enabled(),
                            "data-tip": action.disabled_reason.clone().unwrap_or_default(),
                            onclick: {
                                let intent = action.intent.clone();
                                move |_| send(intent.clone())
                            },
                            "{action.label}"
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn FilterButton(filter: AutomationsFilterView) -> Element {
    let mut open = use_signal(|| false);
    let menu = filter.toggle.is_none();
    let toggle = filter.toggle.clone();
    let choices = filter.choices.clone();
    let items: Vec<ot_app_core::PopoverItem> = choices
        .iter()
        .enumerate()
        .map(|(at, c)| ot_app_core::PopoverItem::new(at.to_string(), c.label.clone()))
        .collect();
    let selected = choices
        .iter()
        .position(|c| c.selected)
        .map(|at| at.to_string());
    rsx! {
        div { class: "issue-menu end",
            button {
                r#type: "button",
                class: if filter.active { "issues-filter-btn active" } else { "issues-filter-btn" },
                aria_haspopup: if menu { "dialog" } else { "false" },
                aria_expanded: if menu { "{open()}" } else { "" },
                aria_pressed: if menu { "" } else { "{filter.active}" },
                onclick: move |_| match &toggle {
                    Some(input) => list_input(input.clone()),
                    None => open.toggle(),
                },
                "{filter.label}"
                if let Some(value) = &filter.value {
                    span { class: "issues-filter-value", "{value}" }
                }
            }
            if open() {
                SearchPopover {
                    label: "Filter by {filter.label.to_lowercase()}",
                    heading: filter.label.clone(),
                    placeholder: "Search",
                    items,
                    selected,
                    on_select: move |id: String| {
                        open.set(false);
                        if let Some(choice) = id.parse::<usize>().ok().and_then(|at| choices.get(at)) {
                            list_input(choice.input.clone());
                        }
                    },
                    on_close: move |()| open.set(false),
                    footer: None,
                }
            }
        }
    }
}

/// A group's header (label and count) over its rows.
#[component]
fn AutomationGroup(group: AutomationGroupView) -> Element {
    rsx! {
        ListGroup {
            label: group.label.clone(),
            count: group.count,
            note: None,
            group_tone: group.tone,
            show_header: group.show_header,
            for row in group.rows.iter() {
                AutomationRow { key: "{row.id}", row: row.clone() }
            }
        }
    }
}

/// One automation: status dot, name over timing · repository · agent, the last-run note, the
/// history strip, the next run, the Enabled switch and the ⋯ menu. The row opens the automation.
#[component]
fn AutomationRow(row: AutomationRowView) -> Element {
    let id = row.id.clone();
    let open = move |id: &str| {
        send(Intent::OpenAutomation {
            automation_id: id.to_owned(),
        })
    };
    let meta_tip = row
        .imported_cron
        .as_ref()
        .map(|cron| format!("Imported cron, not translated: {cron}"))
        .unwrap_or_default();
    let next_class = if row.enabled && !row.approval_pending {
        "sched-row-next"
    } else {
        "sched-row-next muted"
    };
    rsx! {
        li {
            class: if row.check_note.is_some() || row.wait_note.is_some() { "pg-row sched-row tall" } else { "pg-row sched-row" },
            tabindex: "0",
            "data-tab": tab_attr(&Intent::OpenAutomation { automation_id: id.clone() }),
            "data-id": "{row.id}",
            "data-row-keys": "erd",
            aria_keyshortcuts: "Enter E R D",
            aria_label: "{row.name}",
            onclick: {
                let id = id.clone();
                move |_| open(&id)
            },
            onkeydown: {
                let id = id.clone();
                move |event: KeyboardEvent| {
                    if event.key() == Key::Enter {
                        event.prevent_default();
                        open(&id);
                    }
                }
            },
            Dot { tone: row.dot_tone, active: row.group == AutomationsGroup::Running && row.wait_note.is_none() }
            span { class: "sched-row-main",
                span { class: "pg-row-name", "{row.name}" }
                span { class: if row.imported_cron.is_some() { "sched-row-meta t-warning" } else { "sched-row-meta" }, title: "{meta_tip}",
                    "{row.meta_label}"
                }
                if let Some(note) = &row.wait_note {
                    span { class: "sched-row-check t-neutral", title: "{note}", "{note}" }
                }
                if let Some(note) = &row.check_note {
                    span { class: "sched-row-check {tone(note.tone)}", title: "{note.text}", "{note.text}" }
                }
            }
            span { class: "sched-row-note {tone(row.last_run_note.tone)}", "{row.last_run_note.text}" }
            span { class: "sched-strip", aria_label: "Last {row.history.len()} runs",
                for (at , cell) in row.history.iter().enumerate() {
                    span {
                        key: "{at}",
                        class: match cell.tone {
                            Some(t) => format!("sched-cell {}", tone(t)),
                            None => "sched-cell none".to_owned(),
                        },
                        "data-tip": "{cell.label}",
                    }
                }
            }
            span { class: "{next_class}", "{row.next_run_label}" }
            span {
                class: "sched-row-toggle",
                onclick: |event: MouseEvent| event.stop_propagation(),
                onkeydown: |event: KeyboardEvent| event.stop_propagation(),
                if row.toggle_locked {
                    span {
                        class: "sched-lock",
                        "data-tip": row.toggle_disabled_reason.clone().unwrap_or_default(),
                        Icon { d: ICON_LOCK }
                    }
                }
                Switch {
                    label: "Enabled",
                    on: row.enabled,
                    enabled: row.can_toggle && !row.toggling,
                    reason: row.toggle_disabled_reason.clone(),
                    onchange: {
                        let id = id.clone();
                        move |enabled| send(Intent::SetAutomationEnabled { automation_id: id.clone(), enabled })
                    },
                }
            }
            RowMenu { name: row.name.clone(), entries: row.menu.clone() }
        }
    }
}

/// The ⋯ button in its fixed column and its menu. It closes on Escape, on a click outside and
/// after a pick; none of its clicks reach the row.
#[component]
pub(crate) fn RowMenu(name: String, entries: Vec<ToolbarActionView>) -> Element {
    let mut open = use_signal(|| false);
    rsx! {
        div {
            class: "plan-row-menu sched-row-menu",
            onclick: |event: MouseEvent| event.stop_propagation(),
            onkeydown: move |event: KeyboardEvent| {
                event.stop_propagation();
                if *open.peek() && event.key() == Key::Escape {
                    event.prevent_default();
                    open.set(false);
                }
            },
            button {
                r#type: "button",
                class: "icon-btn",
                aria_haspopup: "menu",
                aria_expanded: "{open()}",
                aria_label: "Actions for {name}",
                "data-tip": "Actions",
                onclick: move |_| open.toggle(),
                Icon { d: ICON_MORE }
            }
            if open() {
                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                div { class: "menu plan-row-menu-list", role: "menu",
                    for (at , entry) in entries.iter().enumerate() {
                        button {
                            key: "{at}",
                            r#type: "button",
                            role: "menuitem",
                            disabled: !entry.enabled(),
                            "data-tip": entry.disabled_reason.clone().unwrap_or_default(),
                            onclick: {
                                let intent = entry.intent.clone();
                                move |_| {
                                    open.set(false);
                                    send(intent.clone());
                                }
                            },
                            "{entry.label}"
                        }
                    }
                }
            }
        }
    }
}
