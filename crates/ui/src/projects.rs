//! Projects: the list, the page and the editor. Badges come from the model; nothing here decides
//! anything. The repository screens are in `repositories.rs`.

use dioxus::prelude::*;
use ot_app_core::{
    AddAction, AddRepositoryInput, AvatarState, Intent, LoopsInput, ProjectDetailInput,
    ProjectDetailView, ProjectEditorView, ProjectGroupView, ProjectOpenWorkView,
    ProjectPlanGroupView, ProjectPlanRowView, ProjectRowView, ProjectSettingsView,
    ProjectSetupStepKind, ProjectSetupStepView, ProjectSetupView, ProjectTab, ProjectsInput,
    ProjectsTab, ProjectsView, StepDirection, UnderlineTabView,
};

use crate::avatar;
use crate::badge::{Badge, BadgeSize};
use crate::chat_list::{ChoiceButton, ICON_PIN, ScopedChatList};
use crate::commander::platform_keys;
use crate::common::{
    ActionButton, Dot, Empty, Icon, KeyHints, Modal, Progress, now_ms, relative_time, seed, send,
    tone,
};
use crate::issues::FilterBox;
use crate::open_in_tab::tab_attr;
use crate::page::{ICON_BUILDING, ICON_CHEVRON, ListGroup, ListKeys, PageKey, PageKeys};
use crate::plans::QueueBar;
use crate::popover_list::UnderlineTabs;
use crate::project_context::{ContextDialogs, ProjectContext};
use crate::project_folders::ProjectFolders;
use crate::properties::Properties;
use crate::repository_sheets::AddSheet;
use crate::shell::ScreenBanner;

fn list_input(input: ProjectsInput) {
    send(Intent::Projects { input });
}

fn page_input(input: ProjectDetailInput) {
    send(Intent::ProjectDetail { input });
}

/// The Projects list (board 1): filter, Group, Sort, Add folder and New project in the header,
/// the tabs, grouped 44px rows and the key strip.
#[component]
pub fn ProjectsScreen(view: ProjectsView) -> Element {
    let groups = view.group_choices.clone();
    let sorts = view.sort_choices.clone();
    let tabs: Vec<UnderlineTabView> = view
        .tabs
        .iter()
        .map(|t| UnderlineTabView::new(t.label.clone(), Some(t.count), t.selected).with_dot(t.tone))
        .collect();
    let tab_inputs: Vec<ProjectsTab> = view.tabs.iter().map(|t| t.tab).collect();
    rsx! {
        div { class: "issues proj-list", "data-list-keys": "",
            ListKeys {
                onnew: |()| {
                    send(Intent::OpenProjectEditor {
                        project_id: None,
                        seed: seed(),
                    });
                },
            }
            div { class: "issues-head",
                FilterBox {
                    id: "projects-filter",
                    label: "Filter projects",
                    value: view.filter.clone(),
                    placeholder: "Filter by name, repository or folder",
                    focus: 0_u64,
                    oncommit: |text: String| list_input(ProjectsInput::SetFilter { text }),
                }
                div { class: "plans-toolbar-actions",
                    ChoiceButton {
                        label: "Group",
                        options: groups.iter().map(|c| (c.label.clone(), c.selected)).collect::<Vec<_>>(),
                        onpick: move |index: usize| {
                            if let Some(choice) = groups.get(index) {
                                list_input(ProjectsInput::SetGroupBy {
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
                                list_input(ProjectsInput::SetSort {
                                    sort: choice.sort,
                                });
                            }
                        },
                    }
                    button {
                        r#type: "button",
                        class: "btn toolbar-btn",
                        "data-slot": "button",
                        disabled: !view.can_create,
                        "data-tip": if view.can_create { String::new() } else { view.create_disabled_reason.clone().unwrap_or_default() },
                        onclick: |_| {
                            send(Intent::AddRepository {
                                input: AddRepositoryInput::Open {
                                    action: AddAction::AddFolder,
                                },
                            });
                        },
                        "Add folder"
                    }
                    button {
                        r#type: "button",
                        class: "btn primary toolbar-btn",
                        "data-slot": "button",
                        aria_keyshortcuts: "N",
                        disabled: !view.can_create,
                        "data-tip": if view.can_create { String::new() } else { view.create_disabled_reason.clone().unwrap_or_default() },
                        onclick: |_| {
                            send(Intent::OpenProjectEditor {
                                project_id: None,
                                seed: seed(),
                            });
                        },
                        "New project"
                        kbd { class: "issues-kbd", aria_hidden: "true", "N" }
                    }
                }
            }
            ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
            div { class: "plans-tabs issues-tabs",
                UnderlineTabs {
                    label: "Projects",
                    tabs,
                    onpick: move |index: usize| {
                        if let Some(tab) = tab_inputs.get(index) {
                            list_input(ProjectsInput::SetTab { tab: *tab });
                        }
                    },
                }
            }
            div { class: "issues-list",
                if let Some(message) = &view.empty_message {
                    div { class: "empty", "{message}" }
                } else {
                    for group in view.groups.iter() {
                        ProjectGroup {
                            key: "{group.label}",
                            group: group.clone(),
                            open_work: view.columns.open_work,
                            updated: view.columns.updated,
                        }
                    }
                }
            }
            KeyHints {
                hints: view.key_hints.iter().map(|h| (platform_keys(&h.keys), h.label.clone())).collect::<Vec<_>>(),
                end: None,
            }
            if let Some(add) = &view.add {
                AddSheet { view: add.clone() }
            }
        }
    }
}

/// A group's header (label, count and its note) over its rows.
#[component]
fn ProjectGroup(group: ProjectGroupView, open_work: bool, updated: bool) -> Element {
    rsx! {
        ListGroup {
            label: group.label.clone(),
            count: group.count,
            note: group.note.clone(),
            group_tone: group.tone,
            show_header: group.show_header,
            for row in group.rows.iter() {
                li { key: "{row.id}",
                    ProjectRow { row: row.clone(), open_work, updated }
                }
            }
        }
    }
}

/// One project on one 44px line: badge, name with its description, the sparse open-work column,
/// then the columns every row has (repository, plans, updated).
#[component]
fn ProjectRow(row: ProjectRowView, open_work: bool, updated: bool) -> Element {
    let id = row.id.clone();
    let class = match (open_work, updated) {
        (true, true) => "pg-row proj-row",
        (true, false) => "pg-row proj-row no-upd",
        (false, true) => "pg-row proj-row no-work",
        (false, false) => "pg-row proj-row no-work no-upd",
    };
    let work: Option<ProjectOpenWorkView> = row.open_work.clone();
    let work_tone = work.as_ref().map_or("t-neutral", |w| tone(w.tone));
    let repository = row
        .repository_label
        .clone()
        .unwrap_or_else(|| row.repositories_label.clone());
    rsx! {
        button {
            r#type: "button",
            class: "{class}",
            "data-tab": tab_attr(&Intent::OpenProject { project_id: id.clone() }),
            // ⇧⌘P pins the row with the keyboard or the pointer on it (`shortcuts.rs`).
            "data-project": row.archived_label.is_none().then(|| row.id.clone()),
            onclick: move |_| send(Intent::OpenProject { project_id: id.clone() }),
            Badge { badge: row.badge.clone(), size: BadgeSize::Medium }
            span { class: "pg-row-main",
                span { class: "pg-row-name", "{row.name}" }
                if row.pinned {
                    Icon { d: ICON_PIN, class: "project-pin", filled: true }
                    span { class: "visually-hidden", "Pinned" }
                }
                if let Some(archived) = &row.archived_label {
                    span { class: "tag", "{archived}" }
                }
                if let Some(description) = &row.description {
                    span { class: "proj-row-desc", "{description}" }
                }
            }
            span { class: "pg-row-work {work_tone}",
                if let Some(work) = &work {
                    "{work.label}"
                }
            }
            span { class: if row.needs_setup { "proj-row-repo t-warning" } else { "proj-row-repo" }, "{repository}" }
            span { class: "proj-row-plans", "{row.plans_label}" }
            span { class: "pg-row-upd", "{row.updated_label.clone().unwrap_or_default()}" }
        }
    }
}

/// The Project page (boards 2 and 2b): the header is the shell's title bar (breadcrumb, previous
/// and next, Copy id, Edit, the overflow menu and New plan); here are the hero, the plans or the
/// setup state, the rail and the key strip.
#[component]
pub fn ProjectDetailScreen(view: ProjectDetailView) -> Element {
    let new_plan = view
        .toolbar
        .primary
        .as_ref()
        .map_or(Intent::Back, |p| p.action.intent.clone());
    let can_new_plan = view.can_new_plan;
    let meta: Vec<String> = [
        (!view.repositories.is_empty()).then(|| {
            view.repositories
                .iter()
                .map(|r| r.name.clone())
                .collect::<Vec<_>>()
                .join(", ")
        }),
        (!view.folders.folders.is_empty() || !view.folders.loading)
            .then(|| view.folders.folders_label.clone()),
        Some(view.plans_label.clone()),
    ]
    .into_iter()
    .flatten()
    .collect();
    let tabs: Vec<UnderlineTabView> = view.tabs.clone();
    let tab_inputs: Vec<ProjectTab> = ProjectTab::ALL.to_vec();
    rsx! {
        div { class: "pg-page", "data-page-keys": "",
            PageKeys {
                onkey: move |key: PageKey| match key {
                    PageKey::Next => page_input(ProjectDetailInput::Step {
                        direction: StepDirection::Next,
                    }),
                    PageKey::Previous => page_input(ProjectDetailInput::Step {
                        direction: StepDirection::Previous,
                    }),
                    PageKey::New if can_new_plan => send(new_plan.clone()),
                    PageKey::New | PageKey::Leave => {}
                },
            }
            ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
            div { class: "pg-body",
                main { class: "pg-main",
                    div { class: "pg-hero",
                        Badge { badge: view.badge.clone(), size: BadgeSize::Large }
                        div { class: "pg-hero-text",
                            div { class: "pg-title-row",
                                h2 { class: "h2", "{view.name}" }
                                if view.pinned {
                                    Icon { d: ICON_PIN, class: "project-pin", filled: true }
                                    span { class: "visually-hidden", "Pinned" }
                                }
                                if let Some(archived) = &view.archived_label {
                                    span { class: "tag", "{archived}" }
                                }
                                if let Some(setup) = &view.setup {
                                    span { class: "pg-chip", "{setup.label}" }
                                }
                                if view.working || view.loading {
                                    span { class: "spinner", "Working…" }
                                }
                            }
                            if let Some(description) = &view.description {
                                p { class: "pg-desc", "{description}" }
                            }
                            div { class: "pg-meta",
                                for (at , item) in meta.iter().enumerate() {
                                    span { key: "{at}", "{item}" }
                                }
                            }
                        }
                    }
                    if !tabs.is_empty() {
                        div { class: "pg-tabs",
                            UnderlineTabs {
                                label: "Project",
                                tabs,
                                onpick: move |index: usize| {
                                    if let Some(tab) = tab_inputs.get(index) {
                                        page_input(ProjectDetailInput::SetTab { tab: *tab });
                                    }
                                },
                            }
                        }
                    }
                    if let Some(setup) = &view.setup {
                        SetupState { view: view.clone(), setup: setup.clone() }
                        if let Some(context) = &view.context {
                            ProjectContext { key: "{view.project_id}", view: context.clone() }
                        }
                    } else if view.tab == ProjectTab::Context {
                        if let Some(context) = &view.context {
                            ProjectContext { key: "{view.project_id}", view: context.clone() }
                        }
                    } else if view.tab == ProjectTab::Threads {
                        if let Some(threads) = &view.threads {
                            ScopedChatList {
                                view: threads.clone(),
                                show_more: Intent::ProjectDetail {
                                    input: ProjectDetailInput::ShowMoreThreads,
                                },
                            }
                        }
                    } else if view.plan_groups.is_empty() {
                        Empty { text: "No plans in this project yet" }
                    } else {
                        div { class: "proj-plans-tools",
                            button {
                                r#type: "button",
                                class: "btn toolbar-btn",
                                "data-slot": "button",
                                aria_pressed: "{view.selection.selecting}",
                                "data-tip": "Pick several plans to queue at once",
                                onclick: {
                                    let on = !view.selection.selecting;
                                    move |_| send(Intent::Loops { input: LoopsInput::SelectPlans { on } })
                                },
                                if view.selection.selecting {
                                    "Done"
                                } else {
                                    "Select"
                                }
                            }
                        }
                        for group in view.plan_groups.iter() {
                            PlanGroup { key: "{group.label}", group: group.clone(), selecting: view.selection.selecting }
                        }
                        if view.selection.selecting {
                            QueueBar { selection: view.selection.clone() }
                        }
                    }
                }
                ProjectRail { view: view.clone() }
            }
            KeyHints {
                hints: view.key_hints.iter().map(|h| (platform_keys(&h.keys), h.label.clone())).collect::<Vec<_>>(),
                end: None,
            }
            if let Some(context) = &view.context {
                ContextDialogs { view: context.clone() }
            }
            if let Some(confirm) = &view.archive_confirm {
                Modal {
                    title: confirm.title.clone(),
                    small: true,
                    onclose: move |()| page_input(ProjectDetailInput::CancelArchive),
                    footer: rsx! {
                        span { class: "spacer" }
                        button {
                            class: "btn",
                            "data-slot": "button",
                            onclick: move |_| page_input(ProjectDetailInput::CancelArchive),
                            "Cancel"
                        }
                        button {
                            class: "btn primary project-archive",
                            "data-slot": "button",
                            onclick: move |_| page_input(ProjectDetailInput::Archive),
                            "{confirm.confirm_label}"
                        }
                    },
                    p { class: "para", "{confirm.message}" }
                    p { class: "para", "{confirm.automations}" }
                }
            }
            if let Some(confirm) = &view.delete_confirm {
                Modal {
                    title: confirm.title.clone(),
                    small: true,
                    onclose: move |()| page_input(ProjectDetailInput::CancelDelete),
                    footer: rsx! {
                        span { class: "spacer" }
                        button {
                            class: "btn",
                            "data-slot": "button",
                            onclick: move |_| page_input(ProjectDetailInput::CancelDelete),
                            "Cancel"
                        }
                        button {
                            class: "btn danger",
                            "data-slot": "button",
                            onclick: move |_| send(Intent::DeleteProject),
                            "{confirm.confirm_label}"
                        }
                    },
                    p { class: "para", "{confirm.message}" }
                }
            }
        }
    }
}

/// One group of plans: its header, and the rows (the Completed tail collapsed to a link).
#[component]
fn PlanGroup(group: ProjectPlanGroupView, selecting: bool) -> Element {
    rsx! {
        section { class: "proj-plans", aria_label: "{group.label}",
            div { class: "plans-group-head proj-plans-head {tone(group.tone)}",
                span { class: "plans-group-label", "{group.label}" }
                span { "{group.count}" }
            }
            for row in group.rows.iter() {
                ProjectPlan { key: "{row.row.id}", row: row.clone(), selecting }
            }
            if group.can_toggle {
                button {
                    r#type: "button",
                    class: "proj-more",
                    aria_expanded: "{!group.collapsed}",
                    onclick: |_| page_input(ProjectDetailInput::ToggleCompleted),
                    if group.collapsed {
                        "Show all {group.count} completed plans"
                    } else {
                        "Hide completed plans"
                    }
                }
            }
        }
    }
}

/// One plan: its dot, title, progress, state note and when it last changed.
#[component]
fn ProjectPlan(row: ProjectPlanRowView, selecting: bool) -> Element {
    let id = row.row.id.clone();
    let plan = &row.row;
    let class = if plan.is_active {
        "proj-plan running"
    } else {
        "proj-plan"
    };
    rsx! {
            button {
                r#type: "button",
                class: "{class}",
                "data-tab": tab_attr(&Intent::OpenPlan { plan_id: id.clone() }),
                onclick: {
                    let title = plan.title.clone();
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
                        aria_label: "Queue {plan.title}",
                        checked: plan.selected,
                        disabled: !plan.can_start_loop && !plan.selected,
                    }
                } else {
    Dot {
                        tone: plan.state.tone,
                        active: plan.is_active,
                        queued: plan.state.kind == ot_app_core::PlanStateKind::Queued,
                    }
                }
                span { class: "proj-plan-title", "{plan.title}" }
                span { class: "proj-plan-bar",
                    if let Some(progress) = &row.progress {
                        Progress {
                            value: progress.fraction,
                            tone: Some(progress.tone),
                            queued: plan.state.kind == ot_app_core::PlanStateKind::Queued,
                        }
                    }
                }
                span { class: "proj-plan-count",
                    if let Some(progress) = &row.progress {
                        "{progress.done}/{progress.total}"
                    }
                }
                span { class: "proj-plan-note {tone(plan.state.tone)}", "{plan.state.note}" }
                span { class: "proj-plan-upd", "{relative_time(plan.updated_at_ms, now_ms())}" }
                Icon { d: ICON_CHEVRON }
            }
        }
}

/// A project with no repository (board 2b): the missing-folder notice and the three-step card.
#[component]
fn SetupState(view: ProjectDetailView, setup: ProjectSetupView) -> Element {
    rsx! {
        if let Some(missing) = &setup.missing_folder {
            div { class: "pg-notice", role: "status",
                span { class: "dot t-warning" }
                div { class: "pg-notice-text",
                    span { "{missing.message}" }
                    if !missing.can_delete && let Some(reason) = &missing.delete_disabled_reason {
                        span { class: "caption", "{reason}" }
                    }
                }
                button {
                    r#type: "button",
                    class: "btn toolbar-btn",
                    "data-slot": "button",
                    disabled: !missing.can_delete,
                    "data-tip": missing.delete_disabled_reason.clone().unwrap_or_default(),
                    onclick: |_| page_input(ProjectDetailInput::AskDelete),
                    "Delete project"
                }
            }
        }
        section { class: "pg-card", aria_label: "{setup.title}",
            div { class: "pg-card-head",
                span { class: "pg-card-title", "{setup.title}" }
                span { class: "pg-muted", "{setup.progress_label}" }
            }
            for (at , step) in setup.steps.iter().enumerate() {
                SetupStep { key: "{at}", at: at + 1, step: step.clone(), view: view.clone() }
            }
        }
    }
}

/// One step: its number (a check once done), title, detail and what to press.
#[component]
fn SetupStep(at: usize, step: ProjectSetupStepView, view: ProjectDetailView) -> Element {
    let mut choice = use_signal(String::new);
    let step_tone = if step.done {
        "t-success"
    } else if step.available {
        "t-active"
    } else {
        "t-neutral"
    };
    let num_class = if step.available || step.done {
        format!("proj-step-num {step_tone}")
    } else {
        format!("proj-step-num todo {step_tone}")
    };
    let picked = {
        let picked = choice();
        view.linkable_repositories
            .iter()
            .find(|r| r.id == picked)
            .or_else(|| view.linkable_repositories.first())
            .map(|r| r.id.clone())
    };
    let new_plan = view
        .toolbar
        .primary
        .as_ref()
        .map_or(Intent::Back, |p| p.action.intent.clone());
    rsx! {
        div { class: "proj-step",
            span { class: "{num_class}", aria_hidden: "true",
                if step.done {
                    "\u{2713}"
                } else {
                    "{at}"
                }
            }
            div { class: "proj-step-body",
                span { class: "proj-step-title", "{step.title}" }
                span { class: "pg-muted", "{step.detail}" }
                if !step.done {
                    div { class: "proj-step-actions",
                        match step.kind {
                            ProjectSetupStepKind::LinkRepository => rsx! {
                                if !view.linkable_repositories.is_empty() {
                                    select {
                                        class: "field picker",
                                        aria_label: "Repository to link",
                                        disabled: !step.available,
                                        value: picked.clone().unwrap_or_default(),
                                        onchange: move |e| choice.set(e.value()),
                                        for repo in view.linkable_repositories.iter() {
                                            option {
                                                key: "{repo.id}",
                                                value: "{repo.id}",
                                                selected: picked.as_deref() == Some(repo.id.as_str()),
                                                "{repo.name}"
                                            }
                                        }
                                    }
                                }
                                button {
                                    r#type: "button",
                                    class: "btn primary toolbar-btn",
                                    "data-slot": "button",
                                    disabled: !step.available || picked.is_none(),
                                    onclick: move |_| {
                                        if let Some(id) = picked.clone() {
                                            send(Intent::LinkRepository { repository_id: id });
                                        }
                                    },
                                    "{step.action_label}"
                                }
                            },
                            ProjectSetupStepKind::AddFolder => rsx! {
                                button {
                                    r#type: "button",
                                    class: "btn toolbar-btn",
                                    "data-slot": "button",
                                    disabled: !step.available,
                                    onclick: {
                                        let uses_panel = view.folders.uses_panel;
                                        move |_| crate::project_folders::add_folder(uses_panel)
                                    },
                                    "{step.action_label}"
                                }
                                button {
                                    r#type: "button",
                                    class: "btn toolbar-btn",
                                    "data-slot": "button",
                                    disabled: !view.folders.can_import,
                                    onclick: {
                                        let uses_panel = view.folders.uses_panel;
                                        move |_| crate::project_folders::import_workspace(uses_panel)
                                    },
                                    "Import workspace"
                                }
                            },
                            ProjectSetupStepKind::WriteFirstPlan => rsx! {
                                button {
                                    r#type: "button",
                                    class: "btn primary toolbar-btn",
                                    "data-slot": "button",
                                    disabled: !step.available,
                                    onclick: move |_| send(new_plan.clone()),
                                    "{step.action_label}"
                                }
                            },
                        }
                    }
                    if let Some(reason) = &step.disabled_reason {
                        span { class: "caption", "{reason}" }
                    }
                }
            }
        }
    }
}

/// The rail's Settings block: the settings held on the project (Edit changes them), and the link
/// to the Settings pages on this project.
#[component]
fn ProjectSettings(project_id: String, view: ProjectSettingsView) -> Element {
    rsx! {
        section { class: "pg-rail-sec", aria_label: "{view.heading}",
            div { class: "pg-rail-head",
                h2 { "{view.heading}" }
                button {
                    r#type: "button",
                    class: "link pg-rail-settings",
                    "data-tip": "{view.note}",
                    onclick: move |_| send(Intent::OpenProjectSettings { project_id: project_id.clone() }),
                    "{view.link_label}"
                }
            }
            for setting in [&view.title_style, &view.commit_instructions] {
                div { key: "{setting.label}",
                    div { "{setting.label}" }
                    div { class: if setting.is_set { "pg-rail-sub" } else { "pg-muted pg-rail-sub" }, "{setting.value}" }
                }
            }
        }
    }
}

/// The right rail: Repositories, Folders, Settings and Properties.
#[component]
fn ProjectRail(view: ProjectDetailView) -> Element {
    let mut link_choice = use_signal(String::new);
    // The first choice stands until another is picked; the list can change under the signal.
    let chosen = {
        let picked = link_choice();
        view.linkable_repositories
            .iter()
            .find(|repo| repo.id == picked)
            .or_else(|| view.linkable_repositories.first())
            .map(|repo| repo.id.clone())
    };
    rsx! {
        aside { class: "pg-rail", aria_label: "Project properties",
            section { class: "pg-rail-sec",
                div { class: "pg-rail-head",
                    h2 { "Repositories" }
                    span { "{view.repositories.len()}" }
                }
                if let Some(empty) = &view.repositories_empty_label {
                    span { class: "pg-muted", "{empty}" }
                }
                for repo in view.repositories.iter() {
                    {
                        let open_id = repo.id.clone();
                        let unlink_id = repo.id.clone();
                        rsx! {
                            div { key: "{repo.id}", class: "pg-rail-card",
                                button {
                                    r#type: "button",
                                    class: "pg-rail-open",
                                    "data-tab": tab_attr(&Intent::OpenRepository { repository_id: open_id.clone() }),
                                    onclick: move |_| send(Intent::OpenRepository { repository_id: open_id.clone() }),
                                    Icon { d: ICON_BUILDING }
                                    span { class: "pg-rail-name", "{repo.name}" }
                                    if repo.archived {
                                        span { class: "tag", "Archived" }
                                    }
                                    if let Some(missing) = &repo.missing_label {
                                        span { class: "tag missing", "{missing}" }
                                    }
                                    Icon { d: ICON_CHEVRON }
                                }
                                if let Some(url) = &repo.remote_url {
                                    span { class: "pg-muted pg-rail-sub", "{url}" }
                                }
                                button {
                                    r#type: "button",
                                    class: "link pg-rail-unlink",
                                    disabled: !repo.can_unlink,
                                    "data-tip": repo.unlink_disabled_reason.clone().unwrap_or_default(),
                                    onclick: move |_| send(Intent::UnlinkRepository { repository_id: unlink_id.clone() }),
                                    "Unlink"
                                }
                                if !repo.can_unlink && let Some(reason) = &repo.unlink_disabled_reason {
                                    span { class: "caption", "{reason}" }
                                }
                            }
                        }
                    }
                }
                if !view.linkable_repositories.is_empty() {
                    select {
                        class: "field picker full",
                        aria_label: "Repository to link",
                        disabled: !view.can_link,
                        "data-tip": view.link_disabled_reason.clone().unwrap_or_default(),
                        value: chosen.clone().unwrap_or_default(),
                        onchange: move |e| link_choice.set(e.value()),
                        for repo in view.linkable_repositories.iter() {
                            option { key: "{repo.id}", value: "{repo.id}", selected: chosen.as_deref() == Some(repo.id.as_str()), "{repo.name}" }
                        }
                    }
                }
                button {
                    r#type: "button",
                    class: "pg-dashed",
                    disabled: !view.can_link || chosen.is_none(),
                    "data-tip": view.link_disabled_reason.clone().unwrap_or_default(),
                    onclick: move |_| {
                        if let Some(id) = chosen.clone() {
                            send(Intent::LinkRepository { repository_id: id });
                        }
                    },
                    "Link a repository"
                }
                if !view.can_link && let Some(reason) = &view.link_disabled_reason {
                    span { class: "caption", "{reason}" }
                }
            }
            ProjectFolders { view: view.folders.clone() }
            if let Some(settings) = &view.settings {
                ProjectSettings { project_id: view.project_id.clone(), view: settings.clone() }
            }
            Properties { title: "Properties", rows: view.properties.clone() }
        }
    }
}

#[component]
pub fn ProjectEditorScreen(view: ProjectEditorView) -> Element {
    // A picture picked here and not saved yet: the model does not hold pixels, this view does.
    let mut preview = use_signal(|| None::<String>);
    let mut note = use_signal(|| None::<String>);
    // Bumped when a swatch or shuffle changes the colour, so the hex field shows it again.
    let mut colour_epoch = use_signal(|| 0_u32);
    let shown_preview = if view.avatar == AvatarState::Pending {
        preview()
    } else {
        None
    };
    let avatar_error = note().or_else(|| view.avatar_error.clone());
    rsx! {
        div { class: "screen",
            section { class: "card pad form",
                div { class: "preview",
                    Badge { badge: view.badge.clone(), size: BadgeSize::Large, preview: shown_preview }
                    div { class: "preview-name",
                        if view.name.trim().is_empty() {
                            span { class: "muted", "Untitled project" }
                        } else {
                            "{view.name}"
                        }
                    }
                }
                label { class: "form-field",
                    span { class: "field-label", "Name" }
                    input {
                        class: "field",
                        // Uncontrolled: the view lags typing by a frame, and re-setting the value would move the caret.
                        initial_value: "{view.name}",
                        autofocus: view.is_new,
                        oninput: move |e| send(Intent::SetProjectName { name: e.value() }),
                    }
                    if let Some(error) = &view.name_error {
                        span { class: "caption error", "{error}" }
                    }
                }
                label { class: "form-field",
                    span { class: "field-label", "Description" }
                    textarea {
                        class: "field area",
                        rows: "3",
                        initial_value: "{view.description}",
                        oninput: move |e| send(Intent::SetProjectDescription { description: e.value() }),
                    }
                }
                if view.show_title_style {
                    label { class: "form-field",
                        span { class: "field-label", "Title style" }
                        input {
                            class: "field",
                            placeholder: "Use the global style",
                            maxlength: "{view.title_style_max}",
                            initial_value: "{view.title_style}",
                            oninput: move |e| send(Intent::SetProjectTitleStyle { style: e.value() }),
                        }
                        span { class: "caption", "How generated titles of this project's threads read. Replaces the global style; clear it to go back." }
                    }
                }
                if view.show_title_style {
                    label { class: "form-field",
                        span { class: "field-label", "Commit and pull request instructions" }
                        textarea {
                            class: "field area",
                            rows: "3",
                            placeholder: "Use the global instructions",
                            maxlength: "{view.commit_instructions_max}",
                            initial_value: "{view.commit_instructions}",
                            oninput: move |e| send(Intent::SetProjectCommitInstructions { text: e.value() }),
                        }
                        span { class: "caption", "What generated commit messages and pull request text in this project follow, in threads and loop runs. Replaces the global instructions; clear it to go back. The repository's commit style and commit-msg hook still apply." }
                    }
                }
                label { class: "form-field",
                    span { class: "field-label", "Abbreviation" }
                    input {
                        class: "field abbreviation",
                        placeholder: "{view.abbreviation_placeholder}",
                        initial_value: "{view.abbreviation}",
                        autocapitalize: "characters",
                        oninput: move |e| send(Intent::SetProjectAbbreviation { abbreviation: e.value() }),
                    }
                    if let Some(error) = &view.abbreviation_error {
                        span { class: "caption error", "{error}" }
                    } else {
                        span { class: "caption", "Leave empty to use the first letters of the name." }
                    }
                }
                div { class: "form-field",
                    span { class: "field-label", "Colour" }
                    div { class: "swatches", role: "radiogroup", aria_label: "Colour",
                        for swatch in view.swatches.iter() {
                            {
                                let hex = swatch.color_hex.clone();
                                let style = format!("background: {}; color: {};", swatch.color_hex, swatch.text_color_hex);
                                let class = if swatch.selected { "swatch selected" } else { "swatch" };
                                rsx! {
                                    button {
                                        key: "{swatch.color_hex}",
                                        class: "{class}",
                                        style: "{style}",
                                        role: "radio",
                                        aria_checked: "{swatch.selected}",
                                        aria_label: "{swatch.color_hex}",
                                        "data-tip": "{swatch.color_hex}",
                                        onclick: move |_| {
                                            colour_epoch += 1;
                                            send(Intent::SetProjectColor { hex: hex.clone() });
                                        },
                                        if swatch.selected {
                                            "✓"
                                        }
                                    }
                                }
                            }
                        }
                    }
                    div { class: "colour-row",
                        input {
                            key: "{colour_epoch}",
                            class: "field hex",
                            aria_label: "Colour as a hex code",
                            placeholder: "#RRGGBB",
                            initial_value: "{view.color_hex}",
                            oninput: move |e| send(Intent::SetProjectColor { hex: e.value() }),
                        }
                        button {
                            class: "btn",
                            "data-slot": "button",
                            onclick: move |_| {
                                colour_epoch += 1;
                                send(Intent::ShuffleProjectColor { seed: seed() });
                            },
                            "Shuffle"
                        }
                    }
                    if let Some(error) = &view.color_error {
                        span { class: "caption error", "{error}" }
                    } else if view.custom_color {
                        span { class: "caption", "A custom colour." }
                    }
                }
                div { class: "form-field",
                    span { class: "field-label", "Picture" }
                    div { class: "colour-row",
                        label { class: if view.can_set_avatar { "btn file" } else { "btn file disabled" }, "data-slot": "button",
                            "Choose image…"
                            input {
                                r#type: "file",
                                accept: "image/png,image/jpeg,image/webp",
                                disabled: !view.can_set_avatar,
                                onchange: move |e| {
                                    let Some(file) = e.files().into_iter().next() else {
                                        return;
                                    };
                                    spawn(async move {
                                        match avatar::pick(file, avatar::prepare).await {
                                            Ok(picture) => {
                                                preview.set(Some(picture.data_url()));
                                                note.set(None);
                                                send(Intent::SetProjectAvatar {
                                                    mime: picture.mime.to_owned(),
                                                    bytes: picture.bytes,
                                                });
                                            }
                                            Err(message) => note.set(Some(message)),
                                        }
                                    });
                                },
                            }
                        }
                        button {
                            class: "btn",
                            "data-slot": "button",
                            disabled: !view.can_remove_avatar,
                            onclick: move |_| {
                                preview.set(None);
                                note.set(None);
                                send(Intent::RemoveProjectAvatar);
                            },
                            "Remove picture"
                        }
                    }
                    match view.avatar {
                        AvatarState::Pending => rsx! { span { class: "caption", "A new picture, saved with the project." } },
                        AvatarState::Removed => rsx! { span { class: "caption", "The picture is removed when you save." } },
                        _ if view.avatar_note.is_some() => rsx! {
                            span { class: "caption", {view.avatar_note.clone()} }
                        },
                        _ => rsx! { span { class: "caption", "Scaled to at most {avatar::MAX_SIDE} px." } },
                    }
                    if let Some(error) = avatar_error {
                        span { class: "caption error", "{error}" }
                    }
                }
                div { class: "actions",
                    ActionButton {
                        label: if view.saving { "Saving…" } else { "Save" },
                        primary: true,
                        enabled: view.can_save,
                        reason: view.save_disabled_reason.clone(),
                        onclick: move |()| send(Intent::SaveProject),
                    }
                    button { class: "btn", "data-slot": "button", disabled: view.saving, onclick: move |_| send(Intent::Back), "Cancel" }
                }
            }
        }
    }
}
