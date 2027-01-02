//! The Issues browser (OT plan 01a2344c), drawn from `IssuesView`: a top bar of filters, the list of
//! issues and, beside it (wide) or instead of it (narrow), the open issue with its body, comments,
//! transitions and a comment composer, plus the "New issue" sheet. It decides nothing: every label,
//! enabled state and message comes from the view, and each control sends an `IssuesInput`. The
//! "…" menus, the in-place editor, the delete confirmation and the pickers are drawn here; the
//! picker's popover and rows are the shared ones in `picker.rs`.

use dioxus::prelude::*;
use ot_app_core::IssueAction;
use ot_app_core::{
    AssignYourselfView, DuplicatePromptView, Intent, IssueActionView, IssueActivityRowView,
    IssueActivityTab, IssueChoicePickerView, IssueCommentView, IssueControlView, IssueDeleteView,
    IssueDetailView, IssueDockMode, IssueDockView, IssueEditView, IssueFilterButtonView,
    IssueFilterKind, IssueLabelView, IssueMenuView, IssuePickerKind, IssuePullRequestView,
    IssueRowView, IssueStateIcon, IssueStatusMenuView, IssueStatusRowView, IssueTab,
    IssueThreadView, IssueUserView, IssuesInput, IssuesView, NewIssueSheetView, StepDirection,
    Tone,
};

use crate::chat_list::{ChoiceButton, ICON_MORE};
use crate::common::{
    Banner, Disclosure, Dot, ICON_REFRESH, Icon, KeyHints, Modal, Wide, copy, send, tone,
};
use crate::inspector::DetailLayout;
use crate::list_toolbar::{ListToolbar, ViewSetting, ViewSheet, changed_count};
use crate::markdown::Markdown;
use crate::open_in_tab::tab_attr;
use crate::picker::{PickerShell, ViewRow};
use crate::popover_list::UnderlineTabs;
use crate::properties::Properties;
use crate::remote_picture::RemotePicture;
use crate::settings_rows::ScopePicker;
use crate::task_rail::TaskRail;

/// The message box's id, so Quote reply and "Start a thread" can focus it.
const DOCK_BOX_ID: &str = "issue-dock-box";

const ICON_SEND: &str = "M12 19V5M5 12l7-7 7 7";

fn input(input: IssuesInput) {
    send(Intent::Issues { input });
}

/// The Issues tab: the list, or the open issue in its place.
#[component]
pub fn IssuesScreen(view: IssuesView) -> Element {
    let wide: Wide = use_context();
    let keys = view.new_issue.is_none();
    let sheet = use_signal(|| false);
    // A filter picker opened from the View sheet is drawn under the head, not by the (hidden)
    // filter button, so exactly one copy of it exists.
    let mut from_sheet = use_signal(|| false);
    let has_picker = view.picker.is_some();
    use_effect(use_reactive!(|has_picker| {
        if !has_picker {
            from_sheet.set(false);
        }
    }));
    let settings = issue_settings(&view);
    let (group_choices, sort_choices) = (view.group_choices.clone(), view.sort_choices.clone());
    let (reset_group, reset_sort) = (view.group_choices.clone(), view.sort_choices.clone());
    let filters = view.filters.clone();
    let filter_count = view.filters.len();
    let can_clear = view.can_clear_filters;
    let can_refresh = view.can_refresh;
    let sheet_picker = view
        .picker
        .clone()
        .filter(|p| from_sheet() && filter_kinds().contains(&p.kind));
    rsx! {
        div { class: "issues", "data-issues-keys": if keys { "" } else { None },
            ListKeys {}
            if let Some(detail) = &view.detail {
                DetailScreen { detail: detail.clone(), picker: view.picker.clone() }
            } else {
                TopBar { view: view.clone(), sheet }
                if let Some(picker) = sheet_picker.clone() {
                    div { class: "ltb-picker-anchor", IssuePicker { picker, inline: false, end: true } }
                }
                ViewSheet {
                    open: sheet,
                    settings,
                    onpick: move |(setting, choice): (usize, usize)| {
                        if setting == 0 {
                            if let Some(c) = group_choices.get(choice) {
                                input(IssuesInput::SetGroupBy { group: c.group });
                            }
                        } else if let Some(c) = sort_choices.get(choice) {
                            input(IssuesInput::SetSort { sort: c.sort });
                        }
                    },
                    onact: move |index: usize| {
                        if let Some(filter) = index.checked_sub(2).and_then(|i| filters.get(i)) {
                            if filter_picker(filter.kind).is_some() {
                                from_sheet.set(true);
                            }
                            input(filter.input.clone());
                        } else if can_clear && index == 2 + filter_count {
                            input(IssuesInput::ClearFilters);
                        } else if can_refresh {
                            input(IssuesInput::Refresh);
                        }
                    },
                    onreset: move |()| {
                        if can_clear {
                            input(IssuesInput::ClearFilters);
                        }
                        if let Some(c) = reset_group.first() {
                            input(IssuesInput::SetGroupBy { group: c.group });
                        }
                        if let Some(c) = reset_sort.first() {
                            input(IssuesInput::SetSort { sort: c.sort });
                        }
                    },
                }
                Notices { view: view.clone() }
                div { class: if wide.0() { "issues-body wide" } else { "issues-body" },
                    div { class: "issues-main",
                        TabRow { view: view.clone(), suppress_picker: from_sheet() }
                        ListPane { view: view.clone() }
                        KeyStrip { view: view.clone() }
                    }
                }
            }
            if let Some(sheet) = &view.new_issue {
                NewIssueSheet { sheet: sheet.clone(), picker: view.picker.clone() }
            }
        }
    }
}

/// The page's keys, one message per press: the list's J, K, Enter, S, A, L, P, T and C, and the
/// open issue's J and K (step), Esc (back), R (comment), T (thread), S (status menu), A, L and P.
/// The page owns them so a press is seen wherever the focus is, but never while a text field, a
/// menu, a dialog or a picker has the keyboard (Esc in the filter box is the box's own; Esc in
/// the message box leaves it). Enter on a focused button is the button's click.
const LIST_KEYS: &str = r"
if (window.otIssueKeys) document.removeEventListener('keydown', window.otIssueKeys, true);
const handler = (event) => {
  if (!document.querySelector('[data-issues-keys]')) return;
  if (event.metaKey || event.ctrlKey || event.altKey || event.isComposing) return;
  const target = event.target;
  const closest = (selector) => !!(target && target.closest && target.closest(selector));
  if (event.key === 'Escape' && closest('.issue-dock-box')) {
    event.preventDefault();
    target.blur();
    return;
  }
  if (closest('input, textarea, select, [contenteditable]:not([contenteditable=false]), .xterm')) return;
  if (event.key === 'Enter' && closest('button, a, [role=tab]')) return;
  if (document.querySelector('.modal-overlay, .cmd-panel, .issue-picker, .menu, .drawer.sheet, .view-sheet')) return;
  const detail = !!document.querySelector('[data-issue-detail]');
  const list = { j: 'next', k: 'previous', Enter: 'open', s: 'status', a: 'assignees', l: 'labels', p: 'priority', t: 'thread', c: 'new' };
  const open = { j: 'step-next', k: 'step-previous', Escape: 'close', r: 'comment', t: 'issue-thread', a: 'issue-assignees', l: 'issue-labels', p: 'issue-priority' };
  const key = event.key.length === 1 ? event.key.toLowerCase() : event.key;
  if (detail && key === 's' && !event.shiftKey) {
    const button = document.querySelector('[data-status-menu]');
    if (button && !button.disabled) {
      event.preventDefault();
      button.click();
    }
    return;
  }
  const message = (detail ? open : list)[key];
  if (!message || event.shiftKey || (event.repeat && !/next|previous|step/.test(message))) return;
  event.preventDefault();
  dioxus.send(message);
};
document.addEventListener('keydown', handler, true);
window.otIssueKeys = handler;
await new Promise(() => {});
";

/// Scrolls the keyboard's row into view once painted.
const SCROLL_FOCUSED: &str = r"
requestAnimationFrame(() => {
  const row = document.querySelector('.issue-row.focused');
  if (row) row.scrollIntoView({ block: 'nearest' });
});
";

/// The filter box, focused by `/` (see `shortcuts.rs`) or the view's `filter_focus`.
const FILTER_ID: &str = "issues-filter";

/// Listens for the list's keys while the list is on screen.
#[component]
fn ListKeys() -> Element {
    use_future(|| async move {
        let mut listener = document::eval(LIST_KEYS);
        while let Ok(key) = listener.recv::<String>().await {
            let picker = |kind| IssuesInput::OpenPicker { kind };
            match key.as_str() {
                "step-next" => input(IssuesInput::StepIssue {
                    direction: StepDirection::Next,
                }),
                "step-previous" => input(IssuesInput::StepIssue {
                    direction: StepDirection::Previous,
                }),
                "close" => input(IssuesInput::CloseDetail),
                "comment" => input(IssuesInput::SetDockMode {
                    mode: IssueDockMode::Comment,
                }),
                "next" => input(IssuesInput::FocusNext),
                "previous" => input(IssuesInput::FocusPrevious),
                "open" => input(IssuesInput::OpenFocused),
                "status" => input(picker(IssuePickerKind::RowStatus)),
                "assignees" => input(picker(IssuePickerKind::RowAssignees)),
                "labels" => input(picker(IssuePickerKind::RowLabels)),
                "priority" => input(picker(IssuePickerKind::RowPriority)),
                "issue-assignees" => input(picker(IssuePickerKind::Assignees)),
                "issue-labels" => input(picker(IssuePickerKind::Labels)),
                "issue-priority" => input(picker(IssuePickerKind::Priority)),
                "issue-thread" => input(IssuesInput::StartThread),
                "thread" => input(IssuesInput::StartThreadForFocused),
                "new" => input(IssuesInput::StartNewIssue),
                _ => {}
            }
        }
    });
    rsx! {}
}

/// The filter box: edits a local draft and commits on Enter or blur; Esc leaves it. Shared with
/// the Projects list: `id` is the field's DOM id (`/` focuses it, see `shortcuts.rs`) and
/// `oncommit` gets the text.
#[component]
pub(crate) fn FilterBox(
    id: &'static str,
    label: String,
    value: String,
    placeholder: String,
    focus: u64,
    oncommit: EventHandler<String>,
) -> Element {
    let mut draft = use_signal(|| value.clone());
    let mut base = use_signal(|| value.clone());
    use_effect(use_reactive!(|value| {
        draft.set(value.clone());
        base.set(value);
    }));
    use_effect(use_reactive!(|focus| {
        if focus > 0 {
            document::eval(&format!(
                "const f = document.getElementById('{id}'); if (f) {{ f.focus(); f.select(); }}"
            ));
        }
    }));
    let mut commit = move || {
        let text = draft.peek().clone();
        if text != *base.peek() {
            base.set(text.clone());
            oncommit.call(text);
        }
    };
    rsx! {
        label { class: "plans-filter issues-filter",
            Icon { d: ICON_SEARCH }
            input {
                id,
                r#type: "text",
                value: "{draft}",
                placeholder: "{placeholder}",
                aria_label: "{label}",
                aria_keyshortcuts: "/",
                spellcheck: false,
                autocomplete: "off",
                oninput: move |event| draft.set(event.value()),
                onblur: move |_| commit(),
                onkeydown: move |event| match event.key() {
                    Key::Enter => commit(),
                    Key::Escape => {
                        document::eval(&format!("document.getElementById('{id}')?.blur();"));
                    }
                    _ => {}
                },
            }
            kbd { class: "plans-key", aria_hidden: "true", "/" }
        }
    }
}

pub(crate) const ICON_SEARCH: &str = "M11 4a7 7 0 100 14 7 7 0 000-14zM20 20l-4-4";

/// The View sheet's rows: Group, Sort, each enabled filter, then Clear filters (when any is set)
/// and Refresh. `IssuesScreen`'s handlers rely on this order. The first group and sort choices
/// are the defaults.
fn issue_settings(view: &IssuesView) -> Vec<ViewSetting> {
    let mut settings = vec![
        ViewSetting::choices(
            "Group",
            view.group_choices
                .iter()
                .map(|c| (c.label.clone(), c.selected))
                .collect(),
            view.group_choices.first().is_some_and(|c| !c.selected),
        ),
        ViewSetting::choices(
            "Sort",
            view.sort_choices
                .iter()
                .map(|c| (c.label.clone(), c.selected))
                .collect(),
            view.sort_choices.first().is_some_and(|c| !c.selected),
        ),
    ];
    for filter in &view.filters {
        let picks = filter_picker(filter.kind).is_some();
        let off = if picks { "Any" } else { "Off" };
        let value = filter.value.clone().unwrap_or_else(|| off.to_owned());
        settings.push(ViewSetting::action(
            &filter.label,
            value,
            filter.active,
            picks,
        ));
    }
    if view.can_clear_filters {
        settings.push(ViewSetting::command(&view.clear_filters_label));
    }
    if view.can_refresh {
        settings.push(ViewSetting::command(&view.refresh_label));
    }
    settings
}

/// The header row: the repository, the filter box, then how fresh the rows are, Refresh, Group,
/// Sort and New issue. Narrow, the Group, Sort, Refresh and the filters go behind the View button.
#[component]
fn TopBar(view: IssuesView, sheet: Signal<bool>) -> Element {
    let groups = view.group_choices.clone();
    let sorts = view.sort_choices.clone();
    let changed = changed_count(&issue_settings(&view));
    rsx! {
        ListToolbar {
            class: "issues-head",
            issues: true,
            changed,
            open: sheet,
            lead: rsx! {
                if view.can_pick_repository {
                    ScopePicker {
                        label: view.repository_label.clone(),
                        groups: view.repository_groups.clone(),
                        selected_label: view.repository_name.clone(),
                        enabled: view.can_pick_repository,
                        onchange: |repository_id: Option<String>| {
                            if let Some(repository_id) = repository_id {
                                input(IssuesInput::SelectRepository { repository_id });
                            }
                        },
                    }
                } else {
                    span { class: "h2", "{view.repository_name}" }
                }
            },
            search: rsx! {
                FilterBox {
                    id: FILTER_ID,
                    label: "Filter issues",
                    value: view.query.clone(),
                    placeholder: view.query_placeholder.clone(),
                    focus: view.filter_focus,
                    oncommit: |text: String| input(IssuesInput::QueryCommitted { text }),
                }
            },
            wide: rsx! {
                if let Some(synced) = &view.synced_label {
                    span { class: "issues-synced", role: "status", "{synced}" }
                }
                button {
                    r#type: "button",
                    class: "btn toolbar-btn icon",
                    "data-slot": "button",
                    aria_label: "{view.refresh_label}",
                    "data-tip": "{view.refresh_label}",
                    disabled: !view.can_refresh,
                    onclick: |_| input(IssuesInput::Refresh),
                    Icon { d: ICON_REFRESH }
                }
                ChoiceButton {
                    label: "Group",
                    options: groups.iter().map(|c| (c.label.clone(), c.selected)).collect::<Vec<_>>(),
                    onpick: move |index: usize| {
                        if let Some(choice) = groups.get(index) {
                            input(IssuesInput::SetGroupBy { group: choice.group });
                        }
                    },
                }
                ChoiceButton {
                    label: "Sort",
                    options: sorts.iter().map(|c| (c.label.clone(), c.selected)).collect::<Vec<_>>(),
                    onpick: move |index: usize| {
                        if let Some(choice) = sorts.get(index) {
                            input(IssuesInput::SetSort { sort: choice.sort });
                        }
                    },
                }
            },
            primary: rsx! {
                button {
                    r#type: "button",
                    class: "btn primary toolbar-btn",
                    "data-slot": "button",
                    aria_keyshortcuts: "C",
                    disabled: !view.can_create,
                    "data-tip": if view.can_create { String::new() } else { view.create_disabled_reason.clone().unwrap_or_default() },
                    onclick: |_| input(IssuesInput::StartNewIssue),
                    "{view.new_issue_label}"
                    kbd { class: "issues-kbd", aria_hidden: "true", "C" }
                }
            },
        }
    }
}

/// The tab row: Open, Assigned to me, Closed and All with their dots and counts, then the dashed
/// filter buttons.
#[component]
fn TabRow(view: IssuesView, suppress_picker: bool) -> Element {
    let tab_inputs: Vec<IssueTab> = IssueTab::ALL.to_vec();
    rsx! {
        div { class: "plans-tabs issues-tabs",
            UnderlineTabs {
                label: "Issues",
                tabs: view.tabs.clone(),
                onpick: move |index: usize| {
                    if let Some(tab) = tab_inputs.get(index) {
                        input(IssuesInput::SetTab { tab: *tab });
                    }
                },
            }
            div { class: "issues-filters",
                for filter in view.filters.iter() {
                    FilterButton {
                        key: "{filter.label}",
                        filter: filter.clone(),
                        picker: if suppress_picker { None } else { view.picker.clone() },
                    }
                }
                if view.can_clear_filters {
                    button {
                        r#type: "button",
                        class: "issues-filter-btn clear",
                        onclick: |_| input(IssuesInput::ClearFilters),
                        "{view.clear_filters_label}"
                    }
                }
            }
        }
    }
}

/// The pickers the filter buttons open.
const fn filter_kinds() -> [IssuePickerKind; 3] {
    [
        IssuePickerKind::FilterAssignee,
        IssuePickerKind::FilterLabels,
        IssuePickerKind::FilterPriority,
    ]
}

/// The picker a filter button opens.
const fn filter_picker(kind: IssueFilterKind) -> Option<IssuePickerKind> {
    match kind {
        IssueFilterKind::Assignee => Some(IssuePickerKind::FilterAssignee),
        IssueFilterKind::Label => Some(IssuePickerKind::FilterLabels),
        IssueFilterKind::Priority => Some(IssuePickerKind::FilterPriority),
        IssueFilterKind::HasThread => None,
    }
}

/// A dashed filter button (solid once it holds a value) and, while it is the open one, its
/// searchable picker.
#[component]
fn FilterButton(filter: IssueFilterButtonView, picker: Option<IssueChoicePickerView>) -> Element {
    let open = picker
        .as_ref()
        .filter(|p| Some(p.kind) == filter_picker(filter.kind));
    let sent = filter.input.clone();
    rsx! {
        div { class: "issue-menu",
            button {
                r#type: "button",
                class: if filter.active { "issues-filter-btn active" } else { "issues-filter-btn" },
                disabled: filter.disabled_reason.is_some(),
                "data-tip": filter.disabled_reason.clone().unwrap_or_default(),
                aria_haspopup: if filter_picker(filter.kind).is_some() { "dialog" } else { "false" },
                aria_expanded: "{open.is_some()}",
                aria_pressed: if filter_picker(filter.kind).is_none() { "{filter.active}" } else { "" },
                onclick: move |_| input(sent.clone()),
                "{filter.label}"
                if let Some(value) = &filter.value {
                    span { class: "issues-filter-value", "{value}" }
                }
            }
            if let Some(picker) = open {
                IssuePicker { picker: picker.clone(), inline: false, end: true }
            }
        }
    }
}

/// The unavailable banner and the error.
#[component]
fn Notices(view: IssuesView) -> Element {
    rsx! {
        if let Some(unavailable) = view.unavailable.clone() {
            div { class: "issues-notice",
                Banner { text: unavailable.message.clone(), tone: Tone::Warning }
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    onclick: move |_| input(unavailable.action.clone()),
                    "{unavailable.action_label}"
                }
            }
        }
        if let Some(error) = &view.error {
            div { class: "issues-notice", Banner { text: error.clone(), tone: Tone::Danger } }
        }
    }
}

/// The rows under their group headers. Rows already in the view (the cached listing, or the
/// previous filter's) stay on screen while a listing is on its way.
#[component]
fn ListPane(view: IssuesView) -> Element {
    let empty = view.groups.iter().all(|g| g.rows.is_empty());
    let focused_key = view
        .rows()
        .iter()
        .find(|r| r.focused)
        .map(|r| r.key.clone());
    use_effect(use_reactive!(|focused_key| {
        if focused_key.is_some() {
            document::eval(SCROLL_FOCUSED);
        }
    }));
    rsx! {
        div { class: "issues-list",
            if empty {
                if let Some(message) = &view.empty_message {
                    div { class: "empty", "{message}" }
                } else if view.loading {
                    div { class: "empty", span { class: "spinner", "Loading…" } }
                }
            } else {
                if view.loading {
                    div { class: "updating", role: "status", span { class: "spinner", "Updating…" } }
                }
                for group in view.groups.iter() {
                    section { key: "{group.label}", class: "plans-group", aria_label: "{group.label}",
                        if group.show_header {
                            div { class: "plans-group-head issues-group-head {tone(group.tone)}",
                                span { class: "plans-group-label", "{group.label}" }
                                span { "{group.count}" }
                            }
                        }
                        ul { class: "plans-rows", aria_label: "{group.label}",
                            for row in group.rows.iter() {
                                li { key: "{row.key}", class: "issue-li",
                                    IssueRow { row: row.clone() }
                                    if row.focused {
                                        RowPicker { picker: view.picker.clone() }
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

/// The picker S, A, L and P open on the keyboard's row, drawn under it.
#[component]
fn RowPicker(picker: Option<IssueChoicePickerView>) -> Element {
    let Some(picker) = picker.filter(|p| {
        matches!(
            p.kind,
            IssuePickerKind::RowStatus
                | IssuePickerKind::RowAssignees
                | IssuePickerKind::RowLabels
                | IssuePickerKind::RowPriority
        )
    }) else {
        return rsx! {};
    };
    rsx! {
        div { class: "issue-menu issue-row-anchor",
            IssuePicker { picker, inline: false, end: false }
        }
    }
}

/// The state icon of a row, in its state's tone: dashed for backlog, a ring for not started, a
/// half-filled ring for started, a ring with a dot for review, a check for done, a cross for
/// cancelled.
#[component]
pub(crate) fn StateIcon(icon: IssueStateIcon, tone: Tone) -> Element {
    let class = format!("state-icon {}", self::tone(tone));
    rsx! {
        svg {
            class: "{class}",
            view_box: "0 0 12 12",
            "aria-hidden": "true",
            match icon {
                IssueStateIcon::Backlog => rsx! {
                    circle {
                        cx: "6",
                        cy: "6",
                        r: "4.5",
                        fill: "none",
                        stroke: "currentColor",
                        stroke_width: "1.5",
                        stroke_dasharray: "2 2",
                    }
                },
                IssueStateIcon::Unstarted => rsx! {
                    circle {
                        cx: "6",
                        cy: "6",
                        r: "4.5",
                        fill: "none",
                        stroke: "currentColor",
                        stroke_width: "1.5",
                    }
                },
                IssueStateIcon::Started => rsx! {
                    circle {
                        cx: "6",
                        cy: "6",
                        r: "4.5",
                        fill: "none",
                        stroke: "currentColor",
                        stroke_width: "1.5",
                    }
                    path { d: "M6 3a3 3 0 010 6z", fill: "currentColor" }
                },
                IssueStateIcon::Review => rsx! {
                    circle {
                        cx: "6",
                        cy: "6",
                        r: "4.5",
                        fill: "none",
                        stroke: "currentColor",
                        stroke_width: "1.5",
                    }
                    circle { cx: "6", cy: "6", r: "2", fill: "currentColor" }
                },
                IssueStateIcon::Done => rsx! {
                    circle { cx: "6", cy: "6", r: "5.25", fill: "currentColor" }
                    path {
                        d: "M3.7 6.1l1.7 1.7 3-3.2",
                        fill: "none",
                        stroke: "var(--ot-color-on-accent)",
                        stroke_width: "1.5",
                        stroke_linecap: "round",
                        stroke_linejoin: "round",
                    }
                },
                IssueStateIcon::Cancelled => rsx! {
                    circle { cx: "6", cy: "6", r: "5.25", fill: "currentColor" }
                    path {
                        d: "M4 4l4 4M8 4l-4 4",
                        stroke: "var(--ot-color-on-accent)",
                        stroke_width: "1.5",
                        stroke_linecap: "round",
                    }
                },
            }
        }
    }
}

/// One issue on one line: state icon, key, title with its first label, linked work, assignee and
/// when it last changed.
#[component]
fn IssueRow(row: IssueRowView) -> Element {
    let key = row.key.clone();
    let class = match (row.selected, row.focused) {
        (true, true) => "issue-row selected focused",
        (true, false) => "issue-row selected",
        (false, true) => "issue-row focused",
        (false, false) => "issue-row",
    };
    let work_tone = row
        .linked_work
        .as_ref()
        .map_or("t-neutral", |work| tone(work.tone));
    let who = row.assignees.first().cloned();
    let who_label = row.assignees_label.as_ref().map_or_else(
        || "Unassigned".to_owned(),
        |names| format!("Assigned to {names}"),
    );
    rsx! {
        button {
            r#type: "button",
            class: "{class}",
            aria_current: if row.selected { "true" } else { "false" },
            "data-tip": "{row.state_label}",
            "data-tab": tab_attr(&Intent::Issues { input: IssuesInput::OpenIssue { key: key.clone() } }),
            onclick: move |_| {
                input(IssuesInput::FocusRow { key: key.clone() });
                input(IssuesInput::OpenIssue { key: key.clone() });
            },
            StateIcon { icon: row.state_icon, tone: row.state_tone }
            span { class: "issue-row-key", "{row.display_key}" }
            span { class: "issue-row-main",
                span { class: "issue-row-title", "{row.title}" }
                if let Some(label) = row.labels.first() {
                    LabelChip { label: label.clone() }
                }
            }
            span { class: "issue-row-work {work_tone}",
                if let Some(work) = &row.linked_work {
                    "{work.text}"
                    if let Some(more) = &work.more {
                        " {more}"
                    }
                }
            }
            span { class: "issue-row-who", role: "img", aria_label: "{who_label}", title: "{who_label}",
                if let Some(user) = who {
                    Who { user }
                }
            }
            span { class: "issue-row-upd", title: row.updated_label.clone().unwrap_or_default(),
                "{row.updated_short.clone().unwrap_or_default()}"
            }
        }
    }
}

/// The assignee's picture, or their initial.
#[component]
fn Who(user: IssueUserView) -> Element {
    let initial = rsx! {
        span { class: "issue-who-initial",
            "{user.login.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default()}"
        }
    };
    rsx! {
        if let Some(url) = &user.avatar_url {
            RemotePicture { url: url.clone(), class: "issue-who-img", {initial} }
        } else {
            {initial}
        }
    }
}

/// The key strip under the list, and how far the listing went.
#[component]
fn KeyStrip(view: IssuesView) -> Element {
    rsx! {
        KeyHints {
            hints: view.key_strip.iter().map(|h| (h.keys.clone(), h.label.clone())).collect::<Vec<_>>(),
            end: view.footer_label.clone(),
        }
    }
}

/// The open issue (mockup 2): the listing's rail, the issue with its Activity panel, and the
/// property column, with the message box under the issue. On a narrow window the rail and the
/// properties are sheets, opened from the bar over the issue.
#[component]
fn DetailScreen(detail: IssueDetailView, picker: Option<IssueChoicePickerView>) -> Element {
    let issue_tab = use_callback(|key: String| {
        tab_attr(&Intent::Issues {
            input: IssuesInput::OpenIssue { key },
        })
    });
    let wide: Wide = use_context();
    let wide = wide.0();
    // The rail is a column only with room left for the issue beside it and the properties.
    // The hook runs on every render: behind `wide &&` it would be skipped once the window is narrow.
    let roomy_context = try_use_context::<crate::common::Roomy>();
    let roomy = wide && roomy_context.is_none_or(|roomy| roomy.0());
    let mut rail_open = use_signal(|| false);
    let mut props_open = use_signal(|| false);
    // Another issue (stepped to, or picked in the rail) closes the sheets.
    use_effect(use_reactive!(|detail| {
        let _ = detail.key;
        rail_open.set(false);
    }));
    rsx! {
        DetailLayout {
            open: wide || props_open(),
            onclose: move |()| props_open.set(false),
            dock: rsx! {
                IssueDock { dock: detail.dock.clone(), key_label: detail.display_key.clone() }
            },
            rail: rsx! {
                TaskRail {
                    key: "{detail.rail_title}",
                    view: detail.rail.clone(),
                    title: detail.rail_title.clone(),
                    open: rail_open(),
                    inline: roomy,
                    onclose: move |()| rail_open.set(false),
                    onselect: move |key: String| input(IssuesInput::OpenIssue { key }),
                    tab_of: issue_tab,
                    head: rsx! {
                        div { class: "task-rail-head",
                            div { class: "task-rail-head-row",
                                span { class: "task-rail-head-title", "{detail.rail_title}" }
                                span { class: "task-rail-head-note", "{detail.rail_note}" }
                            }
                        }
                    },
                }
            },
            inspector: rsx! {
                Inspector { detail: detail.clone(), picker: picker.clone() }
            },
            IssueBody {
                detail: detail.clone(),
                roomy,
                onrail: move |()| rail_open.set(true),
                onprops: move |()| props_open.set(true),
            }
        }
    }
}

/// The issue itself: title, byline, body and the Activity panel.
#[component]
fn IssueBody(
    detail: IssueDetailView,
    roomy: bool,
    onrail: EventHandler<()>,
    onprops: EventHandler<()>,
) -> Element {
    let wide: Wide = use_context();
    let mut body_menu = use_signal(|| false);
    rsx! {
        div { class: "screen issue-screen", "data-issue-detail": "",
            if !roomy {
                div { class: "issue-sheets",
                    button {
                        r#type: "button",
                        class: "btn",
                        "data-slot": "button",
                        onclick: move |_| onrail.call(()),
                        "{detail.rail_title}"
                    }
                    if !wide.0() {
                        button {
                            r#type: "button",
                            class: "btn",
                            "data-slot": "button",
                            onclick: move |_| onprops.call(()),
                            "{detail.properties_heading}"
                        }
                    }
                }
            }
            header { class: "issue-head",
                div { class: "issue-title-row",
                    h2 { class: "h2 issue-title", "{detail.title}" }
                    if detail.loading {
                        span { class: "spinner", "…" }
                    }
                    if has_menu(&detail.menu) {
                        ItemMenu {
                            menu: detail.menu.clone(),
                            comment_id: None,
                            scope: "issue",
                            open: body_menu,
                        }
                    }
                }
                if let Some(byline) = &detail.byline {
                    div { class: "issue-meta", "{byline}" }
                }
            }
            if let Some(error) = &detail.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            if let Some(edit) = &detail.editing {
                Editor { edit: edit.clone() }
            } else if detail.body.is_some() || detail.body_empty_message.is_some() {
                div {
                    class: "issue-body",
                    "data-quote-scope": "issue",
                    // Over the body's own menu: a selection or a link there gets the text menu.
                    "data-text-menu": "over",
                    oncontextmenu: {
                        let has_menu = has_menu(&detail.menu);
                        move |event: Event<MouseData>| {
                            if has_menu {
                                event.prevent_default();
                                body_menu.set(true);
                            }
                        }
                    },
                    if let Some(body) = &detail.body {
                        Markdown { doc: body.clone() }
                    } else if let Some(message) = &detail.body_empty_message {
                        div { class: "subtitle", "{message}" }
                    }
                }
            }
            if let Some(delete) = &detail.pending_delete {
                DeleteDialog { delete: delete.clone() }
            }
            if let Some(prompt) = &detail.duplicate_prompt {
                DuplicateDialog { prompt: prompt.clone() }
            }
            if let Some(runs) = detail.automation_runs.clone() {
                crate::automation_runs::RunsAbout { view: runs }
            }
            ActivityPanel { detail: detail.clone() }
        }
    }
}

/// Activity / Comments / Threads: the shared underline tabs over the selected tab's rows.
#[component]
fn ActivityPanel(detail: IssueDetailView) -> Element {
    let activity = detail.activity.clone();
    let kinds = activity.kinds.clone();
    let (empty, message) = match activity.selected {
        IssueActivityTab::Activity => (activity.rows.is_empty(), activity.empty_message.clone()),
        IssueActivityTab::Comments => (
            detail.comments.is_empty(),
            activity
                .empty_message
                .clone()
                .or_else(|| detail.comments_empty_message.clone()),
        ),
        IssueActivityTab::Threads => (
            detail.work.threads.is_empty(),
            activity.empty_message.clone(),
        ),
    };
    rsx! {
        section { class: "task-panel issue-panel", aria_label: "{detail.comments_heading}",
            div { class: "task-panel-bar",
                UnderlineTabs {
                    label: "Issue activity",
                    tabs: activity.tabs.clone(),
                    onpick: move |index: usize| {
                        if let Some(tab) = kinds.get(index) {
                            input(IssuesInput::SetActivityTab { tab: *tab });
                        }
                    },
                }
            }
            div { class: "issue-panel-body",
                if empty {
                    if let Some(message) = message {
                        div { class: "task-panel-empty", "{message}" }
                    }
                } else {
                    match activity.selected {
                        IssueActivityTab::Activity => rsx! {
                            for (at , row) in activity.rows.iter().enumerate() {
                                ActivityRow { key: "{at}", row: row.clone() }
                            }
                        },
                        IssueActivityTab::Comments => rsx! {
                            for comment in detail.comments.iter() {
                                Comment { key: "{comment.id}", comment: comment.clone() }
                            }
                        },
                        IssueActivityTab::Threads => rsx! {
                            for thread in detail.work.threads.iter() {
                                ThreadRow { key: "{thread.chat_id}", thread: thread.clone() }
                            }
                        },
                    }
                }
            }
        }
    }
}

/// One line of the Activity tab: a dot (accent when it happened in OpenThrottle), the sentence
/// and when. A row that leads somewhere (a thread, a pull request) is a button.
#[component]
fn ActivityRow(row: IssueActivityRowView) -> Element {
    let class = if row.from_openthrottle {
        "issue-act-dot t-active"
    } else {
        "issue-act-dot"
    };
    let body = rsx! {
        span { class: "{class}", aria_hidden: "true" }
        span { class: "issue-act-text", "{row.text}" }
        if let Some(when) = &row.when {
            span { class: "issue-act-when", "{when}" }
        }
    };
    match row.open.clone() {
        Some(intent) => rsx! {
            button {
                r#type: "button",
                class: "issue-act link-row",
                onclick: move |_| send(intent.clone()),
                {body}
            }
        },
        None => rsx! {
            div { class: "issue-act", {body} }
        },
    }
}

/// One linked thread on the Threads tab.
#[component]
fn ThreadRow(thread: IssueThreadView) -> Element {
    let open = thread.open.clone();
    rsx! {
        div { class: "issue-thread",
            button {
                r#type: "button",
                class: "issue-act link-row",
                onclick: move |_| send(open.clone()),
                Dot { tone: thread.tone, active: false }
                span { class: "issue-act-text", "{thread.title}" }
                span { class: "issue-act-when {tone(thread.tone)}", "{thread.state_label}" }
                if let Some(linked) = &thread.linked_label {
                    span { class: "issue-act-when", "{linked}" }
                }
            }
            if let Some(pr) = &thread.pull_request {
                PullRequestLink { pr: pr.clone() }
            }
        }
    }
}

#[component]
fn PullRequestLink(pr: IssuePullRequestView) -> Element {
    let open = pr.open.clone();
    rsx! {
        button {
            r#type: "button",
            class: "issue-pr link-row",
            "data-tip": "{pr.url}",
            onclick: move |_| send(open.clone()),
            span { class: "issue-act-text", "{pr.label}" }
            span { class: "issue-act-when {tone(pr.tone)}", "{pr.state_label}" }
        }
    }
}

/// The right-hand column: the properties, the work linked in OpenThrottle and the keys. What the
/// property rows are, and what each tracker calls them, comes from the view.
#[component]
fn Inspector(detail: IssueDetailView, picker: Option<IssueChoicePickerView>) -> Element {
    let open = picker.filter(|p| {
        matches!(
            p.kind,
            IssuePickerKind::Assignees
                | IssuePickerKind::Labels
                | IssuePickerKind::IssueType
                | IssuePickerKind::Milestone
                | IssuePickerKind::Priority
        )
    });
    rsx! {
        div { class: "issue-inspector",
            if let Some(picker) = open {
                IssuePicker { picker, inline: true, end: false }
            }
            Properties { title: detail.properties_heading.clone(), rows: detail.properties.clone() }
            if let Some(yourself) = detail.assign_yourself.clone() {
                AssignYourself { yourself }
            }
            Work { detail: detail.clone() }
            Properties { title: detail.keys_heading.clone(), rows: detail.keys.clone() }
        }
    }
}

/// "Work in OpenThrottle": plans first, then threads, pull requests and the branch, with the
/// link-to-chat menu and "Create plan from issue".
#[component]
fn Work(detail: IssueDetailView) -> Element {
    let work = detail.work.clone();
    let mut link_open = use_signal(|| false);
    let link_enabled = detail.can_link_chat;
    let link_tip = if link_enabled {
        String::new()
    } else {
        detail.link_chat_disabled_reason.clone().unwrap_or_default()
    };
    let new_chat_tip = detail
        .link_new_chat_disabled_reason
        .clone()
        .unwrap_or_default();
    let create_plan_tip = detail
        .create_plan_disabled_reason
        .clone()
        .unwrap_or_default();
    rsx! {
        section { class: "props", aria_label: "{work.heading}",
            h2 { class: "props-title", "{work.heading}" }
            for plan in work.plans.iter() {
                {
                    let open = plan.open.clone();
                    let tip = match &plan.linked_label {
                        Some(linked) => format!("{} \u{b7} {}\n{linked}", plan.title, plan.status_label),
                        None => format!("{} \u{b7} {}", plan.title, plan.status_label),
                    };
                    rsx! {
                        button {
                            key: "{plan.plan_id}",
                            r#type: "button",
                            class: "props-row props-pick",
                            "data-tip": "{tip}",
                            onclick: move |_| send(open.clone()),
                            Dot { tone: plan.tone, active: false }
                            span { class: "props-label", "Plan" }
                            span { class: "props-label issue-work-title", "{plan.title}" }
                            span { class: "props-value toned {tone(plan.tone)}", "{plan.progress_label}" }
                        }
                    }
                }
            }
            if work.threads.is_empty() {
                EmptyRow { label: "Thread", empty: work.threads_empty.clone() }
            } else {
                for thread in work.threads.iter() {
                    {
                        let open = thread.open.clone();
                        rsx! {
                            button {
                                key: "{thread.chat_id}",
                                r#type: "button",
                                class: "props-row props-pick",
                                "data-tip": "{thread.title}",
                                onclick: move |_| send(open.clone()),
                                Dot { tone: thread.tone, active: false }
                                span { class: "props-label issue-work-title", "{thread.title}" }
                                span { class: "props-value toned {tone(thread.tone)}", "{thread.state_label}" }
                            }
                        }
                    }
                }
            }
            if work.pull_requests.is_empty() {
                EmptyRow { label: "Pull request", empty: work.pull_requests_empty.clone() }
            } else {
                for pr in work.pull_requests.iter() {
                    {
                        let open = pr.open.clone();
                        rsx! {
                            button {
                                key: "{pr.url}",
                                r#type: "button",
                                class: "props-row props-pick",
                                "data-tip": "{pr.url}",
                                onclick: move |_| send(open.clone()),
                                span { class: "props-label issue-work-title", "{pr.label}" }
                                span { class: "props-value toned {tone(pr.tone)}", "{pr.state_label}" }
                            }
                        }
                    }
                }
            }
            if let Some(branch) = work.branch.clone() {
                button {
                    r#type: "button",
                    class: "issue-branch",
                    "data-tip": if branch.suggested { "A name made from the key and title" } else { "" },
                    onclick: {
                        let copy_action = branch.copy.clone();
                        move |_| copy(&copy_action.text, &copy_action.toast_label)
                    },
                    span { class: "issue-branch-name", "{branch.name}" }
                    span { class: "issue-branch-copy", "{branch.copy.label}" }
                }
            }
            div { class: "issue-work-actions",
            div { class: "issue-menu",
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    disabled: !link_enabled,
                    "data-tip": "{link_tip}",
                    aria_haspopup: "menu",
                    aria_expanded: link_open(),
                    onclick: move |_| link_open.set(!link_open()),
                    "{detail.link_chat_label}"
                    if detail.linking_chat {
                        span { class: "spinner", "…" }
                    }
                }
                if link_open() && link_enabled {
                    div { class: "menu-backdrop", onclick: move |_| link_open.set(false) }
                    div { class: "menu", role: "menu",
                        for choice in detail.link_chat_choices.iter() {
                            {
                                let chat_id = choice.chat_id.clone();
                                rsx! {
                                    button {
                                        key: "{choice.chat_id}",
                                        r#type: "button",
                                        role: "menuitem",
                                        onclick: move |_| {
                                            link_open.set(false);
                                            input(IssuesInput::LinkToChat { chat_id: chat_id.clone() });
                                        },
                                        span { class: "menu-label", "{choice.title}" }
                                    }
                                }
                            }
                        }
                        if !detail.link_chat_choices.is_empty() {
                            div { class: "menu-sep", role: "separator" }
                        }
                        button {
                            r#type: "button",
                            role: "menuitem",
                            disabled: !detail.can_link_new_chat,
                            "data-tip": "{new_chat_tip}",
                            onclick: move |_| {
                                link_open.set(false);
                                input(IssuesInput::LinkToNewChat);
                            },
                            span { class: "menu-label", "{detail.link_new_chat_label}" }
                        }
                    }
                }
            }
            button {
                r#type: "button",
                class: "btn",
                "data-slot": "button",
                disabled: !detail.can_create_plan,
                "data-tip": "{create_plan_tip}",
                aria_busy: "{detail.creating_plan}",
                onclick: |_| input(IssuesInput::CreatePlan),
                "{detail.create_plan_label}"
                if detail.creating_plan {
                    span { class: "spinner", "…" }
                }
            }
            }
            if let Some(status) = &detail.link_chat_status {
                div { class: "ws-status", role: "status", "{status}" }
            }
        }
    }
}

/// A work row with nothing in it: the label and "None yet".
#[component]
fn EmptyRow(label: String, empty: String) -> Element {
    rsx! {
        div { class: "props-row",
            span { class: "props-label", "{label}" }
            span { class: "props-value muted", "{empty}" }
        }
    }
}

/// The Status button in the title bar and its menu: the tracker's own states or moves, with the
/// current one marked. S opens it (the page's key listener clicks the button).
#[component]
pub(crate) fn StatusMenu(menu: IssueStatusMenuView) -> Element {
    let mut open = use_signal(|| false);
    rsx! {
        div {
            class: "split-btn issue-status",
            onkeydown: move |event| {
                if *open.peek() && event.key() == Key::Escape {
                    event.prevent_default();
                    event.stop_propagation();
                    open.set(false);
                }
            },
            button {
                r#type: "button",
                class: "btn toolbar-btn choice-btn",
                "data-slot": "button",
                "data-status-menu": "",
                aria_haspopup: "menu",
                aria_expanded: "{open()}",
                aria_keyshortcuts: "{menu.key}",
                disabled: !menu.can_open,
                "data-tip": menu.disabled_reason.clone().unwrap_or_default(),
                onclick: move |_| open.toggle(),
                StateIcon { icon: menu.icon, tone: menu.tone }
                "{menu.label}"
                span { aria_hidden: "true", "\u{25be}" }
            }
            if open() {
                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                div { class: "menu split-menu status-menu", role: "menu",
                    div { class: "status-menu-head",
                        span { "{menu.title}" }
                        kbd { class: "issues-kbd", aria_hidden: "true", "{menu.key}" }
                    }
                    if menu.loading && menu.rows.is_empty() {
                        div { class: "status-menu-note", "Loading…" }
                    }
                    for (at , row) in menu.rows.iter().enumerate() {
                        StatusRow {
                            key: "{at}",
                            row: row.clone(),
                            onchosen: move |()| open.set(false),
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn StatusRow(row: IssueStatusRowView, onchosen: EventHandler<()>) -> Element {
    let choice = row.input.clone();
    rsx! {
        button {
            r#type: "button",
            role: "menuitem",
            class: if row.current { "status-row current" } else { "status-row" },
            aria_current: if row.current { "true" },
            disabled: !row.current && !row.can_choose,
            "data-tip": row.disabled_reason.clone().unwrap_or_default(),
            onclick: move |_| {
                onchosen.call(());
                if let Some(choice) = choice.clone() {
                    input(choice);
                }
            },
            StateIcon { icon: row.icon, tone: row.tone }
            span { class: "menu-label", "{row.label}" }
            if !row.hint.is_empty() {
                span { class: "status-row-hint", "{row.hint}" }
            }
        }
    }
}

/// The message box under the issue: the key chip, the box, the Comment / Ask the agent switch and
/// Send. Return sends; what sending does (a comment, a new thread, a message to the latest) is
/// the view's, and so is the hint that says so.
#[component]
fn IssueDock(dock: IssueDockView, key_label: String) -> Element {
    use_effect(use_reactive!(|dock| {
        if dock.focus != 0 {
            document::eval(&format!(
                "requestAnimationFrame(() => document.getElementById('{DOCK_BOX_ID}')?.focus());"
            ));
        }
    }));
    let tip = if dock.can_send {
        String::new()
    } else {
        dock.send_disabled_reason.clone().unwrap_or_default()
    };
    let can_send = dock.can_send;
    rsx! {
        section { class: "issue-dock", aria_label: "Message",
            if let Some(hint) = &dock.hint {
                div { class: "issue-dock-hint", "{hint}" }
            }
            div { class: "issue-dock-row",
                span { class: "dock-chip", "{key_label}" }
                textarea {
                    id: DOCK_BOX_ID,
                    class: "field issue-dock-box",
                    rows: "1",
                    aria_label: "{dock.placeholder}",
                    placeholder: "{dock.placeholder}",
                    value: "{dock.draft}",
                    oninput: move |event| input(IssuesInput::SetDockDraft { text: event.value() }),
                    onkeydown: move |event| {
                        if event.key() == Key::Enter && !event.modifiers().shift() && can_send {
                            event.prevent_default();
                            input(IssuesInput::SubmitDock);
                        }
                    },
                }
                div { class: "issue-modes", role: "group", aria_label: "Message mode",
                    for mode in dock.modes.iter().cloned() {
                        button {
                            key: "{mode.label}",
                            r#type: "button",
                            class: if mode.selected { "issue-mode selected" } else { "issue-mode" },
                            aria_pressed: "{mode.selected}",
                            onclick: move |_| input(IssuesInput::SetDockMode { mode: mode.mode }),
                            "{mode.label}"
                        }
                    }
                }
                button {
                    r#type: "button",
                    class: "btn primary issue-send",
                    "data-slot": "button",
                    aria_label: "{dock.send_label}",
                    disabled: !dock.can_send,
                    "data-tip": "{tip}",
                    onclick: |_| input(IssuesInput::SubmitDock),
                    if dock.sending {
                        span { class: "spinner", "…" }
                    } else {
                        Icon { d: ICON_SEND }
                    }
                }
            }
        }
    }
}

#[component]
fn Comment(comment: IssueCommentView) -> Element {
    let menu_open = use_signal(|| false);
    if let Some(edit) = &comment.editing {
        return rsx! { Editor { edit: edit.clone() } };
    }
    let collapsed = comment.hidden_reason.is_some() && !comment.expanded;
    let id = comment.id.clone();
    let toggle_id = comment.id.clone();
    let with_menu = has_menu(&comment.menu);
    rsx! {
        section {
            class: if collapsed { "card pad issue-comment hidden" } else { "card pad issue-comment" },
            "data-quote-scope": "{comment.id}",
            "data-text-menu": "over",
            oncontextmenu: move |event: Event<MouseData>| {
                if with_menu {
                    event.prevent_default();
                    let mut open = menu_open;
                    open.set(true);
                }
            },
            div { class: "issue-comment-head",
                span { class: "issue-comment-author", "{comment.author}" }
                if let Some(created) = &comment.created_label {
                    span { class: "muted", "{created}" }
                }
                span { class: "spacer" }
                if with_menu {
                    ItemMenu { menu: comment.menu.clone(), comment_id: Some(id), scope: comment.id.clone(), open: menu_open }
                }
            }
            if let Some(reason) = &comment.hidden_reason {
                div { class: "issue-hidden",
                    span { class: "muted", "{reason}" }
                    if let Some(label) = &comment.expand_label {
                        button {
                            r#type: "button",
                            class: "link",
                            aria_expanded: "{comment.expanded}",
                            onclick: move |_| input(IssuesInput::ToggleHiddenComment { comment_id: toggle_id.clone() }),
                            "{label}"
                        }
                    }
                }
            }
            if !collapsed {
                Markdown { doc: comment.body.clone() }
            }
            if let Some(delete) = &comment.pending_delete {
                DeleteDialog { delete: delete.clone() }
            }
        }
    }
}

fn has_menu(menu: &IssueMenuView) -> bool {
    !menu.copy_actions.is_empty() || !menu.actions.is_empty()
}

/// The text selected inside the element tagged `data-quote-scope=<scope>`, if any.
async fn selected_text(scope: &str) -> Option<String> {
    let json = serde_json::to_string(scope).ok()?;
    let mut eval = document::eval(&format!(
        r"const scope = {json};
        const selection = window.getSelection();
        let out = '';
        if (selection && !selection.isCollapsed && selection.anchorNode) {{
            const node = selection.anchorNode.nodeType === 1 ? selection.anchorNode : selection.anchorNode.parentElement;
            const host = node && node.closest('[data-quote-scope]');
            if (host && host.dataset.quoteScope === scope) out = selection.toString();
        }}
        dioxus.send(out);"
    ));
    let text = eval.recv::<String>().await.ok()?;
    (!text.trim().is_empty()).then_some(text)
}

/// The "…" button and its menu: the copy entries, then what can be done to the issue or comment.
/// `open` is shared with the card, whose context menu opens it too.
#[component]
fn ItemMenu(
    menu: IssueMenuView,
    comment_id: Option<String>,
    scope: String,
    open: Signal<bool>,
) -> Element {
    let mut open = open;
    rsx! {
        div { class: "issue-menu end",
            button {
                r#type: "button",
                class: "icon-btn",
                aria_label: "More actions",
                "data-tip": "More actions",
                aria_haspopup: "menu",
                aria_expanded: "{open()}",
                onclick: move |_| open.toggle(),
                Icon { d: ICON_MORE }
            }
            if open() {
                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                div { class: "menu", role: "menu",
                    for item in menu.copy_actions.iter().cloned() {
                        button {
                            key: "{item.label}",
                            r#type: "button",
                            role: "menuitem",
                            onclick: move |_| {
                                open.set(false);
                                copy(&item.text, &item.toast_label);
                            },
                            span { class: "menu-label", "{item.label}" }
                        }
                    }
                    if !menu.copy_actions.is_empty() && !menu.actions.is_empty() {
                        hr {}
                    }
                    for action in menu.actions.iter().cloned() {
                        ActionItem {
                            key: "{action.label}",
                            action,
                            comment_id: comment_id.clone(),
                            scope: scope.clone(),
                            open,
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ActionItem(
    action: IssueActionView,
    comment_id: Option<String>,
    scope: String,
    open: Signal<bool>,
) -> Element {
    let mut open = open;
    let mut expanded = use_signal(|| false);
    let tip = if action.enabled {
        String::new()
    } else {
        action.disabled_reason.clone().unwrap_or_default()
    };
    if action.id == IssueAction::Hide {
        let target = comment_id.clone().unwrap_or_default();
        return rsx! {
            button {
                r#type: "button",
                role: "menuitem",
                aria_haspopup: "menu",
                aria_expanded: "{expanded}",
                disabled: !action.enabled,
                "data-tip": "{tip}",
                onclick: move |_| expanded.toggle(),
                span { class: "menu-label", "{action.label}" }
                span { class: "menu-shortcut chevron", aria_hidden: "true", Disclosure { open: expanded() } }
            }
            if expanded() {
                div { class: "submenu", role: "menu",
                    for choice in action.hide_reasons.iter().cloned() {
                        button {
                            key: "{choice.label}",
                            r#type: "button",
                            role: "menuitem",
                            onclick: {
                                let target = target.clone();
                                move |_| {
                                    open.set(false);
                                    input(IssuesInput::HideComment {
                                        comment_id: target.clone(),
                                        reason: choice.reason,
                                    });
                                }
                            },
                            span { class: "menu-label", "{choice.label}" }
                        }
                    }
                }
            }
        };
    }
    let id = action.id;
    rsx! {
        button {
            r#type: "button",
            class: if action.destructive { "danger" } else { "" },
            role: "menuitem",
            disabled: !action.enabled,
            "data-tip": "{tip}",
            onclick: move |_| {
                open.set(false);
                let comment_id = comment_id.clone();
                match id {
                    IssueAction::QuoteReply => {
                        let scope = scope.clone();
                        spawn(async move {
                            let selection = selected_text(&scope).await;
                            input(IssuesInput::QuoteReply { comment_id, selection });
                        });
                    }
                    IssueAction::ReferenceInNewIssue => {
                        input(IssuesInput::ReferenceInNewIssue { comment_id });
                    }
                    IssueAction::Edit => input(IssuesInput::StartEdit { comment_id }),
                    IssueAction::Pin => input(IssuesInput::PinIssue),
                    IssueAction::Unpin => input(IssuesInput::UnpinIssue),
                    IssueAction::Unhide => {
                        if let Some(comment_id) = comment_id {
                            input(IssuesInput::UnhideComment { comment_id });
                        }
                    }
                    IssueAction::Delete => input(IssuesInput::RequestDelete { comment_id }),
                    // The submenu is drawn above.
                    IssueAction::Hide => {}
                }
            },
            span { class: "menu-label", "{action.label}" }
        }
    }
}

/// The editor that replaces the Markdown card: the title (for the issue) and a text area, with
/// Save and Cancel. Escape cancels; a failed save leaves it open with its text.
#[component]
fn Editor(edit: IssueEditView) -> Element {
    let tip = if edit.can_save {
        String::new()
    } else {
        edit.save_disabled_reason.clone().unwrap_or_default()
    };
    rsx! {
        section {
            class: "card pad issue-editor",
            aria_label: "{edit.heading}",
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    event.stop_propagation();
                    input(IssuesInput::CancelEdit);
                }
            },
            if let Some(title) = &edit.title {
                input {
                    r#type: "text",
                    class: "field",
                    aria_label: "Title",
                    initial_value: "{title}",
                    disabled: edit.saving,
                    spellcheck: false,
                    oninput: move |event| input(IssuesInput::SetEditDraft {
                        title: Some(event.value()),
                        body: None,
                    }),
                }
            }
            textarea {
                class: "field area",
                rows: "8",
                aria_label: "{edit.heading}",
                initial_value: "{edit.body}",
                disabled: edit.saving,
                onmounted: move |event| async move {
                    let _ = event.set_focus(true).await;
                },
                oninput: move |event| input(IssuesInput::SetEditDraft {
                    title: None,
                    body: Some(event.value()),
                }),
            }
            div { class: "actions",
                if edit.saving {
                    span { class: "spinner", "…" }
                }
                span { class: "spacer" }
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    disabled: edit.saving,
                    onclick: |_| input(IssuesInput::CancelEdit),
                    "{edit.cancel_label}"
                }
                button {
                    r#type: "button",
                    class: "btn primary",
                    "data-slot": "button",
                    disabled: !edit.can_save,
                    "data-tip": "{tip}",
                    onclick: |_| input(IssuesInput::SaveEdit),
                    "{edit.save_label}"
                }
            }
        }
    }
}

/// "Delete this issue?": names what goes and that it cannot be undone.
#[component]
fn DeleteDialog(delete: IssueDeleteView) -> Element {
    let tip = if delete.can_confirm {
        String::new()
    } else {
        delete.confirm_disabled_reason.clone().unwrap_or_default()
    };
    rsx! {
        Modal {
            title: delete.heading.clone(),
            small: true,
            onclose: move |()| input(IssuesInput::CancelDelete),
            footer: rsx! {
                if delete.deleting {
                    span { class: "spinner", "…" }
                }
                span { class: "spacer" }
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    onclick: |_| input(IssuesInput::CancelDelete),
                    "{delete.cancel_label}"
                }
                button {
                    r#type: "button",
                    class: "btn danger",
                    "data-slot": "button",
                    disabled: !delete.can_confirm,
                    "data-tip": "{tip}",
                    onclick: |_| input(IssuesInput::ConfirmDelete),
                    "{delete.confirm_label}"
                }
            },
            p { "{delete.message}" }
        }
    }
}

/// "Close as duplicate": asks for the original, then closes.
#[component]
fn DuplicateDialog(prompt: DuplicatePromptView) -> Element {
    let tip = if prompt.can_submit {
        String::new()
    } else {
        prompt.submit_disabled_reason.clone().unwrap_or_default()
    };
    rsx! {
        Modal {
            title: prompt.heading.clone(),
            small: true,
            onclose: move |()| input(IssuesInput::CancelDuplicate),
            footer: rsx! {
                if prompt.submitting {
                    span { class: "spinner", "…" }
                }
                span { class: "spacer" }
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    onclick: |_| input(IssuesInput::CancelDuplicate),
                    "{prompt.cancel_label}"
                }
                button {
                    r#type: "button",
                    class: "btn primary",
                    "data-slot": "button",
                    disabled: !prompt.can_submit,
                    "data-tip": "{tip}",
                    onclick: |_| input(IssuesInput::SubmitDuplicate),
                    "{prompt.submit_label}"
                }
            },
            div { class: "form",
                if let Some(error) = &prompt.error {
                    Banner { text: error.clone(), tone: Tone::Danger }
                }
                label { class: "form-field",
                    span { class: "field-label", "{prompt.label}" }
                    input {
                        r#type: "text",
                        class: "field",
                        placeholder: "{prompt.placeholder}",
                        initial_value: "{prompt.draft}",
                        disabled: prompt.submitting,
                        spellcheck: false,
                        onmounted: move |event| async move {
                            let _ = event.set_focus(true).await;
                        },
                        oninput: move |event| input(IssuesInput::SetDuplicateDraft { text: event.value() }),
                        onkeydown: move |event| {
                            if event.key() == Key::Enter {
                                input(IssuesInput::SubmitDuplicate);
                            }
                        },
                    }
                }
                if let Some(original) = &prompt.original {
                    div { class: "caption", "{original}" }
                }
            }
        }
    }
}

/// A person's picture, or their initial where the tracker has none.
#[component]
fn Avatar(user: IssueUserView) -> Element {
    let initial = rsx! {
        span { class: "picker-avatar initial", title: "{user.login}",
            "{user.login.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default()}"
        }
    };
    rsx! {
        if let Some(url) = &user.avatar_url {
            RemotePicture { url: url.clone(), class: "picker-avatar", title: user.login.clone(), {initial} }
        } else {
            {initial}
        }
    }
}

/// A label in the tracker's colour (text colour from the view), or plain where it has none.
#[component]
fn LabelChip(label: IssueLabelView) -> Element {
    let style = label
        .color
        .as_ref()
        .map(|c| {
            format!(
                "background: {}; color: {}; border-color: {};",
                c.background, c.foreground, c.background
            )
        })
        .unwrap_or_default();
    rsx! {
        span { class: "issue-label", style: "{style}", title: label.description.clone().unwrap_or_default(), "{label.name}" }
    }
}

#[component]
fn AssignYourself(yourself: AssignYourselfView) -> Element {
    let tip = if yourself.enabled {
        String::new()
    } else {
        yourself.disabled_reason.clone().unwrap_or_default()
    };
    rsx! {
        button {
            r#type: "button",
            class: "link",
            disabled: !yourself.enabled,
            "data-tip": "{tip}",
            onclick: |_| input(IssuesInput::AssignYourself),
            "{yourself.label}"
        }
    }
}

/// A button that opens one of the screen's pickers and, while it is the open one, draws it below.
/// `text` and the children are what the button shows; `inline` puts the popover in the flow (in a
/// dialog, where an absolute one would be clipped).
#[component]
fn PickerButton(
    control: IssueControlView,
    picker: Option<IssueChoicePickerView>,
    inline: bool,
    text: Option<String>,
    children: Element,
) -> Element {
    let kind = control.kind;
    let tip = if control.enabled {
        String::new()
    } else {
        control.disabled_reason.clone().unwrap_or_default()
    };
    let open = picker.as_ref().filter(|p| p.kind == kind);
    rsx! {
        div { class: "issue-menu",
            button {
                r#type: "button",
                class: "issue-control",
                disabled: !control.enabled,
                "data-tip": "{tip}",
                aria_haspopup: "dialog",
                aria_expanded: "{open.is_some()}",
                aria_label: "{control.label}",
                onclick: move |_| input(IssuesInput::OpenPicker { kind }),
                if let Some(text) = &text {
                    span { "{text}" }
                }
                {children}
            }
            if let Some(picker) = open {
                IssuePicker { picker: picker.clone(), inline, end: false }
            }
        }
    }
}

/// An open assignee, label, type or milestone picker: the shared popover over the view's rows.
/// Closing it (Escape, a click outside, Done) applies what changed.
#[component]
fn IssuePicker(picker: IssueChoicePickerView, inline: bool, end: bool) -> Element {
    let view = &picker.picker;
    rsx! {
        PickerShell {
            label: picker.title.clone(),
            class: if inline { "issue-picker inline" } else if end { "issue-picker down end" } else { "issue-picker down" },
            heading: picker.title.clone(),
            query: view.query.clone(),
            placeholder: picker.search_placeholder.clone(),
            enter_toggles: true,
            on_close: |()| input(IssuesInput::ClosePicker),
            on_query: |text: String| input(IssuesInput::SetPickerQuery { text }),
            on_type: |()| {},
            on_toggle: |()| input(IssuesInput::TogglePickerHighlighted),
            on_move: |step: isize| input(IssuesInput::MovePickerHighlight {
                delta: i32::try_from(step).unwrap_or(0),
            }),
            if picker.loading {
                span { class: "spinner", "Loading…" }
            }
            if let Some(yourself) = picker.assign_yourself.clone() {
                AssignYourself { yourself }
            }
            div { class: "target-groups",
                for row in view.rows.iter().cloned() {
                    ViewRow {
                        key: "{row.id}",
                        row,
                        single: view.single,
                        ontoggle: |id: String| input(IssuesInput::TogglePickerRow { id }),
                    }
                }
                if let Some(message) = &view.empty_message {
                    div { class: "caption", "{message}" }
                }
            }
            if let Some(error) = &picker.error {
                div { class: "picker-error", role: "alert",
                    div { class: "caption warn", "{error}" }
                    button {
                        r#type: "button",
                        class: "btn",
                        "data-slot": "button",
                        "data-action": "issue-picker-retry",
                        disabled: !picker.can_refresh,
                        onclick: |_| input(IssuesInput::RefreshPicker),
                        "{picker.retry_label}"
                    }
                }
            }
            if let Some(reason) = &picker.apply_disabled_reason {
                div { class: "caption warn", "{reason}" }
            }
            div { class: "actions",
                if picker.can_clear && view.checked_count > 0 {
                    button {
                        r#type: "button",
                        class: "link",
                        onclick: |_| input(IssuesInput::ClearPicker),
                        "{picker.clear_label}"
                    }
                }
                if let Some(label) = picker.refresh_label.as_ref().filter(|_| picker.error.is_none()) {
                    button {
                        r#type: "button",
                        class: "link",
                        "data-action": "issue-picker-refresh",
                        disabled: !picker.can_refresh,
                        onclick: |_| input(IssuesInput::RefreshPicker),
                        "{label}"
                    }
                }
                span { class: "spacer" }
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    onclick: |_| input(IssuesInput::ClosePicker),
                    "Done"
                }
            }
        }
    }
}

#[component]
fn NewIssueSheet(sheet: NewIssueSheetView, picker: Option<IssueChoicePickerView>) -> Element {
    rsx! {
        Modal {
            title: sheet.heading.clone(),
            onclose: move |()| input(IssuesInput::CancelNewIssue),
            footer: rsx! {
                if sheet.submitting {
                    span { class: "spinner", "…" }
                }
                span { class: "spacer" }
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    onclick: |_| input(IssuesInput::CancelNewIssue),
                    "{sheet.cancel_label}"
                }
                button {
                    r#type: "button",
                    class: "btn primary",
                    "data-slot": "button",
                    disabled: !sheet.can_submit,
                    onclick: |_| input(IssuesInput::SubmitNewIssue),
                    "{sheet.submit_label}"
                }
            },
            div { class: "form",
                if let Some(error) = &sheet.error {
                    Banner { text: error.clone(), tone: Tone::Danger }
                }
                label { class: "form-field",
                    span { class: "field-label", "{sheet.title_label}" }
                    input {
                        class: "field",
                        value: "{sheet.title}",
                        placeholder: "{sheet.title_placeholder}",
                        disabled: sheet.submitting,
                        oninput: move |event| input(IssuesInput::SetNewIssueTitle { text: event.value() }),
                    }
                }
                label { class: "form-field",
                    span { class: "field-label", "{sheet.body_label}" }
                    textarea {
                        class: "field area",
                        rows: "8",
                        value: "{sheet.body}",
                        placeholder: "{sheet.body_placeholder}",
                        disabled: sheet.submitting,
                        oninput: move |event| input(IssuesInput::SetNewIssueBody { text: event.value() }),
                    }
                }
                if let Some(control) = sheet.label_control.clone() {
                    div { class: "form-field",
                        span { class: "field-label", "{sheet.labels_label}" }
                        PickerButton { control, picker: picker.clone(), inline: true,
                            if sheet.labels.is_empty() {
                                span { class: "muted", "None" }
                            }
                            for label in sheet.labels.iter() {
                                LabelChip { key: "{label.name}", label: label.clone() }
                            }
                        }
                    }
                }
                if let Some(control) = sheet.assignee_control.clone() {
                    div { class: "form-field",
                        span { class: "field-label", "{sheet.assignees_label}" }
                        PickerButton { control, picker: picker.clone(), inline: true,
                            if sheet.assignees.is_empty() {
                                span { class: "muted", "Nobody" }
                            }
                            for user in sheet.assignees.iter() {
                                span { key: "{user.id}", class: "issue-assignee",
                                    Avatar { user: user.clone() }
                                    "{user.login}"
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ot_app_core::issues::IssuesScreen;
    use ot_app_core::markdown::parse;
    use ot_app_core::{IssueRowView, IssueTransitionView};

    fn user(login: &str) -> ot_app_core::IssueUserView {
        ot_app_core::IssueUserView {
            id: login.to_owned(),
            login: login.to_owned(),
            name: None,
            avatar_url: None,
        }
    }

    fn label(name: &str) -> ot_app_core::IssueLabelView {
        ot_app_core::IssueLabelView {
            name: name.to_owned(),
            description: None,
            color: None,
        }
    }

    fn detail() -> IssueDetailView {
        IssueDetailView {
            automation_runs: None,
            key: "42".to_owned(),
            display_key: "#42".to_owned(),
            title: "Crash".to_owned(),
            state_label: "Open".to_owned(),
            state_tone: Tone::Success,
            assignees: vec![user("octo")],
            assignees_label: "Assigned to octo".to_owned(),
            labels: vec![label("bug")],
            assignee_control: None,
            assign_yourself: None,
            label_control: None,
            issue_type: None,
            type_control: None,
            milestone: None,
            milestone_control: None,
            duplicate_prompt: None,
            url: "https://example.com/42".to_owned(),
            open_label: "Open in GitHub".to_owned(),
            byline: Some("Opened by mona".to_owned()),
            body: Some(parse("Hello **world**")),
            body_text: "Hello **world**".to_owned(),
            body_empty_message: None,
            loading: false,
            error: None,
            comments_heading: "Comments".to_owned(),
            comments: vec![IssueCommentView {
                id: "c1".to_owned(),
                url: None,
                menu: ot_app_core::IssueMenuView::default(),
                hidden_reason: None,
                expanded: true,
                expand_label: None,
                editing: None,
                pending_delete: None,
                author: "mona".to_owned(),
                body: parse("A comment"),
                body_text: "A comment".to_owned(),
                created_label: Some("2 h ago".to_owned()),
            }],
            comments_empty_message: None,
            transitions_label: "Close or reopen".to_owned(),
            transitions: vec![IssueTransitionView {
                id: "close".to_owned(),
                label: "Close".to_owned(),
                to_label: "Closed".to_owned(),
                to_tone: Tone::Neutral,
                to_icon: ot_app_core::IssueStateIcon::Done,
                asks_for_original: false,
            }],
            transitions_loading: false,
            can_transition: true,
            transition_disabled_reason: None,
            transitioning: None,
            comment_draft: "draft".to_owned(),
            comment_placeholder: "Leave a comment".to_owned(),
            comment_label: "Comment".to_owned(),
            can_comment: true,
            comment_disabled_reason: None,
            comment_sending: false,
            comment_focus: 0,
            menu: ot_app_core::IssueMenuView::default(),
            pinned: false,
            editing: None,
            pending_delete: None,
            link_chat_label: "Link to chat".to_owned(),
            link_chat_choices: vec![ot_app_core::LinkChatChoiceView {
                chat_id: "c1".to_owned(),
                title: "Fix the flaky test".to_owned(),
            }],
            link_new_chat_label: "New chat".to_owned(),
            can_link_chat: true,
            link_chat_disabled_reason: None,
            can_link_new_chat: true,
            link_new_chat_disabled_reason: None,
            linking_chat: false,
            link_chat_status: Some("Linked to Fix the flaky test".to_owned()),
            create_plan_label: "Create plan from issue".to_owned(),
            can_create_plan: true,
            create_plan_disabled_reason: None,
            creating_plan: false,
            position: None,
            rail_title: String::new(),
            rail_note: String::new(),
            rail: ot_app_core::RailView::default(),
            properties_heading: "Properties".to_owned(),
            properties: Vec::new(),
            keys_heading: "Keys".to_owned(),
            keys: Vec::new(),
            status_menu: ot_app_core::IssueStatusMenuView {
                label: "Open".to_owned(),
                icon: ot_app_core::IssueStateIcon::Unstarted,
                tone: Tone::Success,
                title: "Close issue".to_owned(),
                key: "S".to_owned(),
                rows: Vec::new(),
                loading: false,
                can_open: true,
                disabled_reason: None,
            },
            work: ot_app_core::IssueWorkView {
                heading: "Work in OpenThrottle".to_owned(),
                plans: vec![ot_app_core::IssuePlanView {
                    plan_id: "p1".to_owned(),
                    title: "Command Center messages".to_owned(),
                    label: "Plan \u{b7} Command Center messages \u{b7} 0/3".to_owned(),
                    progress_label: "0/3".to_owned(),
                    status_label: "Pending".to_owned(),
                    tone: Tone::Neutral,
                    linked_label: Some("Linked 2 h ago".to_owned()),
                    open: ot_app_core::Intent::OpenPlan {
                        plan_id: "p1".to_owned(),
                    },
                }],
                threads: Vec::new(),
                threads_empty: "None yet".to_owned(),
                pull_requests: Vec::new(),
                pull_requests_empty: "None yet".to_owned(),
                branch: None,
            },
            activity: ot_app_core::IssueActivityView {
                tabs: Vec::new(),
                kinds: Vec::new(),
                selected: ot_app_core::IssueActivityTab::Activity,
                rows: Vec::new(),
                empty_message: None,
            },
            dock: ot_app_core::IssueDockView {
                modes: Vec::new(),
                mode: ot_app_core::IssueDockMode::Comment,
                draft: String::new(),
                placeholder: String::new(),
                send_label: "Comment".to_owned(),
                can_send: false,
                send_disabled_reason: None,
                sending: false,
                focus: 0,
                hint: None,
                starts_thread: false,
            },
        }
    }

    fn sheet() -> NewIssueSheetView {
        NewIssueSheetView {
            heading: "New issue in apex".to_owned(),
            title_label: "Title".to_owned(),
            title: String::new(),
            title_placeholder: "Title".to_owned(),
            body_label: "Description".to_owned(),
            body: String::new(),
            body_placeholder: "Describe".to_owned(),
            labels_label: "Labels".to_owned(),
            labels: Vec::new(),
            label_control: None,
            assignees_label: "Assignees".to_owned(),
            assignees: Vec::new(),
            assignee_control: None,
            submit_label: "Create issue".to_owned(),
            cancel_label: "Cancel".to_owned(),
            can_submit: false,
            submitting: false,
            error: Some("Refused".to_owned()),
        }
    }

    fn render(view: IssuesView, wide: bool) {
        #[derive(Clone, PartialEq, Props)]
        struct Root {
            view: IssuesView,
            wide: bool,
        }
        fn root(props: Root) -> Element {
            let wide = props.wide;
            let signal = use_signal(|| wide);
            use_context_provider(|| crate::common::Wide(signal));
            rsx! { IssuesScreen { view: props.view.clone() } }
        }
        let mut dom = VirtualDom::new_with_props(root, Root { view, wide });
        dom.rebuild_in_place();
    }

    #[test]
    fn the_empty_browser_builds() {
        render(IssuesScreen::default().view(), true);
    }

    #[test]
    fn rows_detail_and_sheet_build_wide_and_narrow() {
        let mut view = IssuesScreen::default().view();
        let row = IssueRowView {
            key: "42".to_owned(),
            display_key: "#42".to_owned(),
            title: "Crash".to_owned(),
            state_label: "Open".to_owned(),
            state_tone: Tone::Success,
            assignees: vec![user("octo")],
            assignees_label: Some("octo".to_owned()),
            labels: vec![label("bug")],
            updated_label: Some("Updated 2 h ago".to_owned()),
            updated_short: Some("2 h".to_owned()),
            url: "https://example.com/42".to_owned(),
            selected: true,
            focused: true,
            state_icon: ot_app_core::IssueStateIcon::Started,
            priority: None,
            linked_work: None,
        };
        view.groups = vec![ot_app_core::IssueGroupView {
            label: "Open".to_owned(),
            show_header: true,
            tone: Tone::Success,
            count: 1,
            rows: vec![row],
        }];
        view.detail = Some(detail());
        view.new_issue = Some(sheet());
        render(view.clone(), true);
        render(view, false);
    }

    #[test]
    fn menus_editor_delete_and_hidden_comments_build() {
        let mut detail = detail();
        let menu = ot_app_core::IssueMenuView {
            copy_actions: Vec::new(),
            actions: vec![ot_app_core::IssueActionView {
                id: IssueAction::Delete,
                label: "Delete".to_owned(),
                destructive: true,
                enabled: true,
                disabled_reason: None,
                hide_reasons: Vec::new(),
            }],
        };
        detail.menu = menu.clone();
        detail.comments[0].menu = menu;
        detail.comments[0].hidden_reason = Some("Hidden as spam".to_owned());
        detail.comments[0].expanded = false;
        detail.comments[0].expand_label = Some("Show hidden comment".to_owned());
        detail.pending_delete = Some(IssueDeleteView {
            heading: "Delete this issue?".to_owned(),
            message: "This cannot be undone.".to_owned(),
            confirm_label: "Delete issue".to_owned(),
            cancel_label: "Cancel".to_owned(),
            deleting: false,
            can_confirm: true,
            confirm_disabled_reason: None,
        });
        let mut view = IssuesScreen::default().view();
        view.detail = Some(detail.clone());
        render(view.clone(), true);
        detail.pending_delete = None;
        detail.editing = Some(IssueEditView {
            heading: "Edit issue".to_owned(),
            title: Some("Crash".to_owned()),
            body: "Hello".to_owned(),
            save_label: "Save".to_owned(),
            cancel_label: "Cancel".to_owned(),
            saving: false,
            can_save: false,
            save_disabled_reason: Some("Nothing changed".to_owned()),
        });
        view.detail = Some(detail);
        render(view, false);
    }
}
