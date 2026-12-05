//! The plans list: a toolbar (title filter, Group, Sort, New plan), status tabs with counts, and
//! one row per plan under group headers. The layout is a row of the list and, later, a right-hand
//! panel (`.plans-layout`), so the Loop queue can sit beside it without reshaping the list.

use dioxus::prelude::*;
use ot_app_core::domain::PlanSort;
use ot_app_core::{
    Intent, NO_PROJECT_FOOTER, NO_PROJECT_LABEL, PlanGroupView, PlanRowView, PlansView,
    ProjectChoice, ProjectRefView, Tab, UnderlineTabView, project_items,
};

use crate::badge::{Badge, BadgeSize};
use crate::common::{Dot, Empty, Icon, Progress, Wide, send, tone};
use crate::loop_queue::{Drag, DragState, LoopQueuePanel};
use crate::popover_list::{SearchPopover, UnderlineTabs};

const ICON_MORE: &str = "M5 12h.01M12 12h.01M19 12h.01";

/// The sort choices, in the menu's order.
const SORTS: [(PlanSort, &str); 3] = [
    (PlanSort::Updated, "Last updated"),
    (PlanSort::Created, "Created"),
    (PlanSort::Title, "Title"),
];

fn sort_label(sort: PlanSort) -> &'static str {
    SORTS
        .iter()
        .find(|(s, _)| *s == sort)
        .map_or("Last updated", |(_, label)| label)
}

#[component]
pub fn PlansScreen(view: PlansView) -> Element {
    let tabs: Vec<UnderlineTabView> = view
        .filters
        .iter()
        .map(|chip| UnderlineTabView::new(chip.label.clone(), Some(chip.count), chip.selected))
        .collect();
    let filters: Vec<_> = view.filters.iter().map(|chip| chip.filter).collect();
    let mut text = use_signal(|| view.title.clone());
    let mut sort_open = use_signal(|| false);
    let wide: Wide = use_context();
    let wide = wide.0();
    let drag = use_signal(|| None::<Drag>);
    use_context_provider(|| DragState(drag));
    let mut collapsed = use_signal(|| false);
    let mut sheet = use_signal(|| false);
    let queue_open = if wide { !collapsed() } else { sheet() };
    let queue_count = view.loop_queue.plan_count;
    let grouped = view.grouped;
    let filtered =
        !view.title.trim().is_empty() || view.project_filter.is_some() || view.no_project_filter;
    rsx! {
        div { class: "plans-layout",
            div { class: "plans-main",
                div { class: "plans-toolbar",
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
                    div { class: "plans-toolbar-actions",
                        button {
                            class: "btn toolbar-btn",
                            aria_pressed: "{grouped}",
                            title: if grouped { "Show one flat list" } else { "Group rows by status" },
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
                                aria_haspopup: "menu",
                                aria_expanded: "{sort_open()}",
                                onclick: move |_| sort_open.toggle(),
                                span { class: "plans-key-label", "Sort" }
                                " {sort_label(view.sort)}"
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
                                    for (sort , label) in SORTS {
                                        button {
                                            key: "{label}",
                                            role: "menuitemradio",
                                            aria_checked: "{view.sort == sort}",
                                            onclick: move |_| {
                                                sort_open.set(false);
                                                send(Intent::SetPlanSort { sort });
                                            },
                                            span { class: "menu-label", "{label}" }
                                            if view.sort == sort {
                                                span { class: "menu-check", aria_hidden: "true", "\u{2713}" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        button {
                            class: "btn toolbar-btn",
                            aria_haspopup: if wide { "false" } else { "dialog" },
                            aria_expanded: "{queue_open}",
                            title: if queue_open { "Hide the loop queue" } else { "Show the loop queue" },
                            onclick: move |_| {
                                if wide {
                                    collapsed.toggle();
                                } else {
                                    sheet.toggle();
                                }
                            },
                            span { class: "plans-key-label", "Loop queue" }
                            if queue_count > 0 {
                                " {queue_count}"
                            }
                        }
                        // No plan-creation intent exists yet, so there is no "New plan" button.
                    }
                }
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
                    if !view.project_choices.is_empty() || view.project_filter.is_some() || view.no_project_filter {
                        ProjectFilter {
                            choices: view.project_choices.clone(),
                            selected: view.project_filter.clone(),
                            no_project: view.no_project_filter,
                        }
                    }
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
                                PlanGroupSection { key: "{group.label}", group: group.clone() }
                            }
                        } else {
                            ul { class: "plans-rows", aria_label: "Plans",
                                for row in view.rows.iter() {
                                    PlanListRow { key: "{row.id}", row: row.clone() }
                                }
                            }
                        }
                    }
                    if view.loading_more {
                        div { class: "list-footer",
                            span { class: "spinner", "Loading more plans…" }
                        }
                    } else if view.can_load_more {
                        div { class: "list-footer",
                            button { class: "btn", onclick: move |_| send(Intent::LoadMorePlans),
                                "Load more"
                            }
                        }
                    }
                }
            }
            if wide && !collapsed() {
                aside { class: "lq-pane",
                    LoopQueuePanel {
                        panel: view.loop_queue.clone(),
                        sheet: false,
                        onhide: move |()| collapsed.set(true),
                    }
                }
            } else if !wide && sheet() {
                div { class: "drawer-backdrop", onclick: move |_| sheet.set(false) }
                aside { class: "drawer sheet lq-sheet", role: "dialog", aria_label: "Loop queue",
                    div { class: "drawer-body",
                        LoopQueuePanel {
                            panel: view.loop_queue.clone(),
                            sheet: true,
                            onhide: move |()| sheet.set(false),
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
                            onclick: move |_| {
                                open.set(false);
                                send(Intent::SetPlanNoProjectFilter { no_project: true });
                            },
                            "{NO_PROJECT_FOOTER}"
                        }
                        button {
                            class: "btn",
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
fn PlanGroupSection(group: PlanGroupView) -> Element {
    let class = match group.group {
        ot_app_core::PlanGroup::NeedsYou => "t-warning",
        ot_app_core::PlanGroup::Running => "t-active",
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
                    PlanListRow { key: "{row.id}", row: row.clone() }
                }
            }
        }
    }
}

/// Category, project, repository and branch, whichever the plan has, as one line.
fn meta_line(row: &PlanRowView) -> String {
    let mut parts: Vec<&str> = vec![row.category.as_str()];
    if let Some(project) = &row.project {
        parts.push(&project.name);
    }
    parts.extend(row.repository.as_deref());
    parts.extend(row.branch.as_deref());
    parts.retain(|p| !p.is_empty());
    parts.join(" · ")
}

/// One plan in the list: a status dot, the title over its meta line, the state note in its tone,
/// progress, and the inline Resume or Open when the plan needs you. The whole row opens the plan.
#[component]
fn PlanListRow(row: PlanRowView) -> Element {
    let id = row.id.clone();
    let meta = meta_line(&row);
    let note_class = tone(row.state.tone);
    let mut drag = use_context::<DragState>().0;
    let mut menu_open = use_signal(|| false);
    let can_queue = row.can_queue;
    rsx! {
        li {
            class: "plan-row",
            draggable: can_queue,
            ondragstart: {
                let id = id.clone();
                move |event: DragEvent| {
                    let _ = event.data_transfer().set_data("text/plain", &id);
                    event.data_transfer().set_effect_allowed("move");
                    drag.set(Some(Drag::Plan(id.clone())));
                }
            },
            ondragend: move |_| drag.set(None),
            onclick: {
                let id = id.clone();
                move |_| send(Intent::OpenPlan { plan_id: id.clone() })
            },
            span {
                class: if can_queue { "plan-row-grip" } else { "plan-row-grip off" },
                aria_hidden: "true",
                title: if can_queue { "Drag into the loop queue" } else { "" },
                "\u{2807}"
            }
            Dot { tone: row.state.tone, active: row.is_active }
            div { class: "plan-row-main",
                // The click bubbles to the row; this is the keyboard's way in.
                button { class: "plan-row-title", "{row.title}" }
                span { class: "plan-row-meta", "{meta}" }
            }
            span { class: "plan-row-note {note_class}", "{row.state.note}" }
            div { class: "plan-row-progress",
                if row.total == 0 {
                    span { class: "plan-row-none", "No tasks yet" }
                } else {
                    Progress { value: row.progress, tone: Some(row.state.tone) }
                    span { class: "plan-row-count", "{row.done}/{row.total}" }
                }
            }
            div { class: "plan-row-action",
                div { class: "plan-row-menu",
                    button {
                        class: "icon-btn",
                        aria_haspopup: "menu",
                        aria_expanded: "{menu_open()}",
                        aria_label: "Actions for {row.title}",
                        title: "Actions",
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
                            if let Some(number) = row.loop_queue_number {
                                button { role: "menuitem", disabled: true, "In loop queue \u{b7} {number}" }
                            } else {
                                button {
                                    role: "menuitem",
                                    disabled: !can_queue,
                                    title: if can_queue { "" } else { "This plan has nothing left to run" },
                                    onclick: {
                                        let id = id.clone();
                                        move |event: MouseEvent| {
                                            event.stop_propagation();
                                            menu_open.set(false);
                                            send(Intent::LoopQueue {
                                                input: ot_app_core::LoopQueueInput::Add { plan_id: id.clone() },
                                            });
                                        }
                                    },
                                    "Add to loop queue"
                                }
                            }
                        }
                    }
                }
                if let Some(action) = &row.action {
                    button {
                        class: "btn toolbar-btn",
                        disabled: action.disabled_reason.is_some(),
                        title: action.disabled_reason.clone().unwrap_or_default(),
                        aria_label: "{action.label} {row.title}",
                        onclick: {
                            let intent = action.intent(&id);
                            move |event: MouseEvent| {
                                event.stop_propagation();
                                send(intent.clone());
                            }
                        },
                        "{action.label}"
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
        button { class: "row", onclick: move |_| send(Intent::OpenPlan { plan_id: id.clone() }),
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
