//! The plans list: a toolbar (title filter, Group, Sort, Loops), status tabs with counts, and one
//! row per plan under group headers. A row's menu starts the plan's loop or adds it to a chain;
//! the loops themselves are the sidebar's Loops view (`crate::loops`).

use dioxus::prelude::*;
use ot_app_core::{
    Intent, LoopsInput, LoopsView, NO_PROJECT_FOOTER, NO_PROJECT_LABEL, PlanGroupView,
    PlanRowActionKind, PlanRowView, PlanSelectionView, PlansView, ProjectChoice, ProjectRefView,
    Tab, UnderlineTabView, project_items,
};

use crate::badge::{Badge, BadgeSize};
use crate::common::{Dot, Empty, Icon, Progress, send, tone};
use crate::list_toolbar::{ListToolbar, ViewSetting, ViewSheet, changed_count};
use crate::open_in_tab::tab_attr;
use crate::popover_list::{SearchPopover, UnderlineTabs};

const ICON_MORE: &str = "M5 12h.01M12 12h.01M19 12h.01";

#[component]
pub fn PlansScreen(view: PlansView, loops: LoopsView) -> Element {
    let tabs: Vec<UnderlineTabView> = view
        .filters
        .iter()
        .map(|chip| UnderlineTabView::new(chip.label.clone(), Some(chip.count), chip.selected))
        .collect();
    let filters: Vec<_> = view.filters.iter().map(|chip| chip.filter).collect();
    let mut text = use_signal(|| view.title.clone());
    let mut sort_open = use_signal(|| false);
    let sort_label = view
        .sort_options
        .iter()
        .find(|o| o.selected)
        .map_or_else(String::new, |o| o.label.clone());
    // A row's menu can add the plan to any chain that is not yet running it.
    let add_to: Vec<(String, String)> = loops
        .chains
        .iter()
        .filter(|c| c.can_add)
        .map(|c| (c.chain_id.clone(), c.name.clone()))
        .collect();
    let grouped = view.grouped;
    let selecting = view.selection.selecting;
    let filtered =
        !view.title.trim().is_empty() || view.project_filter.is_some() || view.no_project_filter;
    let sheet = use_signal(|| false);
    let show_project =
        !view.project_choices.is_empty() || view.project_filter.is_some() || view.no_project_filter;
    let settings = plan_settings(&view, &loops, show_project);
    let changed = changed_count(&settings);
    let project_count = view.project_choices.len();
    let sheet_choices = view.project_choices.clone();
    let sort_options = view.sort_options.clone();
    let (pick_choices, pick_sorts) = (sheet_choices.clone(), sort_options.clone());
    rsx! {
        ViewSheet {
            open: sheet,
            settings,
            onpick: move |(setting, choice): (usize, usize)| {
                match setting {
                    0 => send(Intent::SetPlansGrouped { grouped: choice == 0 }),
                    1 => {
                        if let Some(option) = pick_sorts.get(choice) {
                            send(Intent::SetPlanSort { sort: option.sort });
                        }
                    }
                    _ => {
                        // Project: All projects, each project, then No project.
                        if choice == 0 {
                            send(Intent::SetPlanProjectFilter { project_id: None });
                        } else if let Some(project) = pick_choices.get(choice - 1) {
                            send(Intent::SetPlanProjectFilter { project_id: Some(project.id.clone()) });
                        } else if choice == project_count + 1 {
                            send(Intent::SetPlanNoProjectFilter { no_project: true });
                        }
                    }
                }
            },
            onact: move |_| send(Intent::OpenTab { tab: Tab::Loops }),
            onreset: move |()| {
                send(Intent::SetPlansGrouped { grouped: true });
                if let Some(first) = sort_options.first() {
                    send(Intent::SetPlanSort { sort: first.sort });
                }
                send(Intent::SetPlanProjectFilter { project_id: None });
            },
        }
        div { class: "plans-layout",
            div { class: "plans-main", "data-pan": "",
                ListToolbar {
                    class: "plans-toolbar",
                    changed,
                    open: sheet,
                    search: rsx! {
                        label { class: "plans-filter",
                            input {
                                id: "plans-filter",
                                r#type: "search",
                                aria_label: "Filter plans",
                                aria_keyshortcuts: "/",
                                placeholder: "Filter plans by title",
                                value: "{text}",
                                oninput: move |e| {
                                    let value = e.value();
                                    text.set(value.clone());
                                    send(Intent::SetPlanTitleFilter { title: value });
                                },
                                onkeydown: move |e| {
                                    if e.key() == Key::Escape {
                                        document::eval("document.getElementById('plans-filter')?.blur();");
                                    }
                                },
                            }
                            kbd { class: "plans-key", aria_hidden: "true", "/" }
                        }
                    },
                    wide: rsx! {
                        if show_project {
                            ProjectFilter {
                                choices: view.project_choices.clone(),
                                selected: view.project_filter.clone(),
                                no_project: view.no_project_filter,
                            }
                        }
                        button {
                            class: "btn toolbar-btn",
                            "data-slot": "button",
                            aria_pressed: "{grouped}",
                            "data-tip": if grouped { "Show one flat list" } else { "Group rows by status" },
                            onclick: move |_| send(Intent::SetPlansGrouped { grouped: !grouped }),
                            span { class: "plans-key-label", "Group" }
                            if grouped {
                                " Status"
                            } else {
                                " None"
                            }
                        }
                        div { class: "plans-sort",
                            button {
                                class: "btn toolbar-btn",
                                "data-slot": "button",
                                aria_haspopup: "menu",
                                aria_expanded: "{sort_open()}",
                                onclick: move |_| sort_open.toggle(),
                                span { class: "plans-key-label", "Sort" }
                                " {sort_label}"
                            }
                            if sort_open() {
                                div {
                                    class: "menu-backdrop",
                                    onclick: move |_| sort_open.set(false),
                                }
                                div {
                                    class: "menu plans-sort-menu",
                                    role: "menu",
                                    onkeydown: move |e| {
                                        if e.key() == Key::Escape {
                                            sort_open.set(false);
                                        }
                                    },
                                    for option in view.sort_options.clone() {
                                        button {
                                            key: "{option.label}",
                                            role: "menuitemradio",
                                            aria_checked: "{option.selected}",
                                            onclick: move |_| {
                                                sort_open.set(false);
                                                send(Intent::SetPlanSort { sort: option.sort });
                                            },
                                            span { class: "menu-label", "{option.label}" }
                                            if option.selected {
                                                span { class: "menu-check", aria_hidden: "true", "\u{2713}" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        button {
                            class: "btn toolbar-btn",
                            "data-slot": "button",
                            aria_pressed: "{selecting}",
                            "data-tip": "Pick several plans to queue at once",
                            onclick: move |_| send(Intent::Loops {
                                input: LoopsInput::SelectPlans { on: !selecting },
                            }),
                            if selecting {
                                "Done"
                            } else {
                                "Select"
                            }
                        }
                        button {
                            class: "btn toolbar-btn",
                            "data-slot": "button",
                            "data-tip": "Show the loops and chains",
                            "data-tab": tab_attr(&Intent::OpenTab { tab: Tab::Loops }),
                            onclick: move |_| send(Intent::OpenTab { tab: Tab::Loops }),
                            span { class: "plans-key-label", "Loops" }
                            if loops.loaded {
                                " {loops.slots_used}/{loops.slots_total}"
                            }
                        }
                        // No plan-creation intent exists yet, so there is no "New plan" button.
                    },
                    below: rsx! {
                        div { class: "plans-tabs",
                            UnderlineTabs {
                                label: "Plan status",
                                tabs,
                                onpick: move |index: usize| {
                                    if let Some(filter) = filters.get(index) {
                                        send(Intent::SetPlanFilter { filter: *filter });
                                    }
                                },
                            }
                        }
                    },
                }
                if view.loading && !view.rows.is_empty() {
                    // A refresh over rows already on screen: a quiet line, not a banner.
                    div { class: "updating", role: "status", span { class: "spinner", "Updating…" } }
                }
                if let Some(message) = &view.empty_message {
                    div { class: "plans-empty",
                        Empty { text: message.clone() }
                        if filtered && !view.loading {
                            div { class: "plans-empty-actions",
                                if !view.title.trim().is_empty() {
                                    button {
                                        class: "btn",
                                        "data-slot": "button",
                                        onclick: move |_| {
                                            text.set(String::new());
                                            send(Intent::SetPlanTitleFilter { title: String::new() });
                                        },
                                        "Clear the filter"
                                    }
                                }
                                if view.project_filter.is_some() || view.no_project_filter {
                                    button {
                                        class: "btn",
                                        "data-slot": "button",
                                        onclick: move |_| send(Intent::SetPlanProjectFilter { project_id: None }),
                                        "Show all projects"
                                    }
                                }
                            }
                        }
                    }
                } else {
                    div { class: "plans-list",
                        if grouped {
                            for group in view.groups.iter() {
                                PlanGroupSection { key: "{group.label}", group: group.clone(), add_to: add_to.clone(), selecting }
                            }
                        } else {
                            ul { class: "plans-rows", aria_label: "Plans",
                                for row in view.rows.iter() {
                                    PlanListRow { key: "{row.id}", row: row.clone(), add_to: add_to.clone(), selecting }
                                }
                            }
                        }
                    }
                    if selecting {
                        QueueBar { selection: view.selection.clone() }
                    }
                    if view.loading_more {
                        div { class: "list-footer",
                            span { class: "spinner", "Loading more plans…" }
                        }
                    } else if view.can_load_more {
                        div { class: "list-footer",
                            button { class: "btn", "data-slot": "button", onclick: move |_| send(Intent::LoadMorePlans),
                                "Load more"
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The project filter: a button showing the chosen project (its badge, or "All projects") that
/// opens the searchable project popover. Choosing a project changes only the project filter, so
/// the status tab stays.
/// The View sheet's rows: Group, Sort, Project (when there is one to pick) and Loops. The
/// handlers in `PlansScreen` rely on this order.
fn plan_settings(view: &PlansView, loops: &LoopsView, show_project: bool) -> Vec<ViewSetting> {
    let mut settings = vec![
        ViewSetting::choices(
            "Group",
            vec![
                ("Status".to_owned(), view.grouped),
                ("None".to_owned(), !view.grouped),
            ],
            !view.grouped,
        ),
        ViewSetting::choices(
            "Sort",
            view.sort_options
                .iter()
                .map(|o| (o.label.clone(), o.selected))
                .collect(),
            // The first option is the list's default order.
            view.sort_options.first().is_some_and(|o| !o.selected),
        ),
    ];
    if show_project {
        let all = view.project_filter.is_none() && !view.no_project_filter;
        let mut options = vec![("All projects".to_owned(), all)];
        options.extend(view.project_choices.iter().map(|c| {
            let selected = view.project_filter.as_ref().is_some_and(|p| p.id == c.id);
            (c.name.clone(), selected)
        }));
        options.push((NO_PROJECT_LABEL.to_owned(), view.no_project_filter));
        settings.push(ViewSetting::choices("Project", options, !all));
    }
    let value = if loops.loaded {
        format!("{} of {}", loops.slots_used, loops.slots_total)
    } else {
        String::new()
    };
    settings.push(ViewSetting::action("Loops", value, false, true));
    settings
}

#[component]
fn ProjectFilter(
    choices: Vec<ProjectChoice>,
    selected: Option<ProjectRefView>,
    no_project: bool,
) -> Element {
    let mut open = use_signal(|| false);
    let items = project_items(&choices);
    let selected_id = if no_project {
        None
    } else {
        Some(selected.as_ref().map_or_else(String::new, |p| p.id.clone()))
    };
    rsx! {
        div { class: "plans-project",
            button {
                class: "btn toolbar-btn",
                "data-slot": "button",
                aria_haspopup: "dialog",
                aria_expanded: "{open()}",
                aria_label: "Filter by project",
                onclick: move |_| open.toggle(),
                if let Some(project) = &selected {
                    Badge { badge: project.badge.clone(), size: BadgeSize::Small }
                    " {project.name}"
                } else if no_project {
                    "{NO_PROJECT_LABEL}"
                } else {
                    "All projects"
                }
            }
            if open() {
                SearchPopover {
                    label: "Filter by project",
                    heading: "Project",
                    placeholder: "Search projects or repositories",
                    items,
                    selected: selected_id,
                    pin_prefix: "",
                    on_select: move |id: String| {
                        open.set(false);
                        send(Intent::SetPlanProjectFilter {
                            project_id: if id.is_empty() { None } else { Some(id) },
                        });
                    },
                    on_close: move |()| open.set(false),
                    footer: rsx! {
                        button {
                            class: "btn",
                            "data-slot": "button",
                            onclick: move |_| {
                                open.set(false);
                                send(Intent::SetPlanNoProjectFilter { no_project: true });
                            },
                            "{NO_PROJECT_FOOTER}"
                        }
                        button {
                            class: "btn",
                            "data-slot": "button",
                            onclick: move |_| {
                                open.set(false);
                                send(Intent::OpenTab { tab: Tab::Projects });
                            },
                            "Projects"
                        }
                    },
                }
            }
        }
    }
}

/// One group's header (its label and count) and its rows.
#[component]
fn PlanGroupSection(
    group: PlanGroupView,
    add_to: Vec<(String, String)>,
    selecting: bool,
) -> Element {
    let class = match group.group {
        ot_app_core::PlanGroup::NeedsYou => "t-warning",
        ot_app_core::PlanGroup::Running | ot_app_core::PlanGroup::Queued => "t-active",
        ot_app_core::PlanGroup::UpNext => "t-neutral",
        ot_app_core::PlanGroup::Completed => "t-success",
    };
    rsx! {
        section { class: "plans-group", aria_label: "{group.label}",
            div { class: "plans-group-head {class}",
                span { class: "plans-group-label", "{group.label}" }
                span { "{group.rows.len()}" }
            }
            ul { class: "plans-rows",
                for row in group.rows.iter() {
                    PlanListRow { key: "{row.id}", row: row.clone(), add_to: add_to.clone(), selecting }
                }
            }
        }
    }
}

/// The bar under a plans list in its select mode: how many are ticked and Queue N plans.
#[component]
pub fn QueueBar(selection: PlanSelectionView) -> Element {
    rsx! {
        div { class: "list-footer queue-bar", role: "toolbar", aria_label: "Queue plans",
            button {
                class: "btn primary",
                "data-slot": "button",
                disabled: !selection.can_queue,
                "data-tip": selection.queue_blocked.clone().unwrap_or_default(),
                onclick: move |_| send(Intent::Loops { input: LoopsInput::QueueSelected }),
                "{selection.queue_label}"
            }
            button {
                class: "btn",
                "data-slot": "button",
                onclick: move |_| send(Intent::Loops { input: LoopsInput::SelectPlans { on: false } }),
                "Cancel"
            }
        }
    }
}

/// One plan in the list: a status dot, the title over its meta line, progress over the state note
/// in its tone, and its actions menu (Resume first, when the plan can be resumed). The whole row opens the plan.
#[component]
fn PlanListRow(row: PlanRowView, add_to: Vec<(String, String)>, selecting: bool) -> Element {
    let id = row.id.clone();
    let meta = row.meta.clone();
    let note_class = tone(row.state.tone);
    let mut menu_open = use_signal(|| false);
    let can_start = row.can_start_loop;
    rsx! {
            li {
                class: "plan-row",
                "data-tab": tab_attr(&Intent::OpenPlan { plan_id: id.clone() }),
                onclick: {
                    let id = id.clone();
                    let title = row.title.clone();
                    move |_| {
                        if selecting {
                            send(Intent::Loops {
                                input: LoopsInput::TogglePlanSelected {
                                    plan_id: id.clone(),
                                    title: title.clone(),
                                },
                            });
                        } else {
                            send(Intent::OpenPlan { plan_id: id.clone() });
                        }
                    }
                },
                if selecting {
                    input {
                        r#type: "checkbox",
                        class: "plan-row-check",
                        aria_label: "Queue {row.title}",
                        checked: row.selected,
                        disabled: !row.can_start_loop && !row.selected,
                        "data-tip": if row.can_start_loop || row.selected { "" } else { "Already has a loop, or has nothing left to run" },
                    }
                } else {
    Dot {
                        tone: row.state.tone,
                        active: row.is_active,
                        queued: row.state.kind == ot_app_core::PlanStateKind::Queued,
                    }
                }
                div { class: "plan-row-main",
                    // The click bubbles to the row; this is the keyboard's way in.
                    button { class: "plan-row-title", "{row.title}" }
                    span { class: "plan-row-meta", "{meta}" }
                }
                // One column: the bar and its count, the state note under it.
                div { class: "plan-row-state",
                    div { class: "plan-row-progress",
                        if row.total == 0 {
                            span { class: "plan-row-none", "No tasks yet" }
                        } else {
                            Progress {
                                value: row.progress,
                                tone: Some(row.state.tone),
                                queued: row.state.kind == ot_app_core::PlanStateKind::Queued,
                            }
                            span { class: "plan-row-count", "{row.done}/{row.total}" }
                        }
                    }
                    span { class: "plan-row-note {note_class}", "{row.state.note}" }
                }
                div { class: "plan-row-action",
                    div { class: "plan-row-menu",
                        button {
                            class: "icon-btn",
                            aria_haspopup: "menu",
                            aria_expanded: "{menu_open()}",
                            aria_label: "Actions for {row.title}",
                            "data-tip": "Actions",
                            onclick: move |event: MouseEvent| {
                                event.stop_propagation();
                                menu_open.toggle();
                            },
                            Icon { d: ICON_MORE }
                        }
                        if menu_open() {
                            div {
                                class: "menu-backdrop",
                                onclick: move |event: MouseEvent| {
                                    event.stop_propagation();
                                    menu_open.set(false);
                                },
                            }
                            div {
                                class: "menu plan-row-menu-list",
                                role: "menu",
                                onkeydown: move |event| {
                                    if event.key() == Key::Escape {
                                        menu_open.set(false);
                                    }
                                },
                                // Resume lives here rather than as a button on the row; Open and
                                // Review are the row's own click.
                                if let Some(action) = row.action.clone().filter(|a| matches!(a.kind, PlanRowActionKind::Resume | PlanRowActionKind::OpenLoop)) {
                                    button {
                                        role: "menuitem",
                                        disabled: action.disabled_reason.is_some(),
                                        "data-tip": action.disabled_reason.clone().unwrap_or_default(),
                                        onclick: {
                                            let intent = action.intent(&id);
                                            move |event: MouseEvent| {
                                                event.stop_propagation();
                                                menu_open.set(false);
                                                send(intent.clone());
                                            }
                                        },
                                        "{action.label}"
                                    }
                                }
                                if let Some(label) = row.loop_label.clone() {
                                    button { role: "menuitem", disabled: true, "{label}" }
                                } else {
                                    button {
                                        role: "menuitem",
                                        disabled: !can_start,
                                        "data-tip": if can_start { "" } else { "This plan has nothing left to run" },
                                        onclick: {
                                            let id = id.clone();
                                            move |event: MouseEvent| {
                                                event.stop_propagation();
                                                menu_open.set(false);
                                                send(Intent::Loops {
                                                    input: LoopsInput::StartLoop { plan_id: id.clone() },
                                                });
                                            }
                                        },
                                        "Start loop"
                                    }
                                    for (chain_id, name) in add_to.clone() {
                                        button {
                                            key: "{chain_id}",
                                            role: "menuitem",
                                            disabled: !can_start,
                                            onclick: {
                                                let id = id.clone();
                                                move |event: MouseEvent| {
                                                    event.stop_propagation();
                                                    menu_open.set(false);
                                                    send(Intent::Loops {
                                                        input: LoopsInput::Chain {
                                                            chain_id: chain_id.clone(),
                                                            input: ot_app_core::ChainInput::Add { plan_id: id.clone() },
                                                        },
                                                    });
                                                }
                                            },
                                            "Add to {name}"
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

/// One plan's row, in the plans list and a project's detail.
#[component]
pub fn PlanRow(row: PlanRowView) -> Element {
    let id = row.id.clone();
    rsx! {
        button {
            class: "row",
            "data-tab": tab_attr(&Intent::OpenPlan { plan_id: id.clone() }),
            onclick: move |_| send(Intent::OpenPlan { plan_id: id.clone() }),
            Dot { tone: row.tone, active: row.is_active }
            div { class: "row-main",
                div { class: "row-title", "{row.title}" }
                div { class: "row-sub", "{row.status_label} · {row.category}" }
                Progress { value: row.progress, tone: row.tone }
            }
            if let Some(project) = &row.project {
                span { title: "{project.name}",
                    Badge { badge: project.badge.clone(), size: BadgeSize::Small }
                }
            }
            div { class: "row-trailing", "{row.progress_label}" }
        }
    }
}
