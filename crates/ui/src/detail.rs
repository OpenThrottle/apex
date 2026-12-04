//! The plan detail: fields, ordered tasks, runs, start and cancel.

use dioxus::prelude::*;
use ot_app_core::{Intent, PlanDetailView, PlanProjectEditView, RunConfigView};

use crate::badge::{Badge, BadgeSize};
use crate::common::{ActionButton, Dot, Empty, Field, Pill, Progress, date_time, send};
use crate::composer::Picker;
use crate::inspector::DetailLayout;
use crate::markdown::Markdown;
use crate::shell::ScreenBanner;

#[component]
pub fn DetailScreen(view: PlanDetailView, online: bool) -> Element {
    let plan_id = view.plan_id.clone();
    rsx! {
        DetailLayout {
            open: view.inspector_open,
            dock: view.dock.clone(),
            online,
            inspector: rsx! {
                Inspector { view: view.clone() }
            },
            div { class: "screen",
                ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
                section { class: "card pad",
                    div { class: "title-row",
                        h2 { class: "h2", "{view.title}" }
                        Pill { label: view.status_label.clone(), tone: view.tone }
                    }
                    div { class: "subtitle", "{view.subtitle}" }
                    if let Some(summary) = &view.summary {
                        p { class: "para", "{summary}" }
                    }
                    if let Some(doc) = &view.description_doc {
                        Markdown { doc: doc.clone(), references: view.references.clone() }
                    }
                    Progress { value: view.progress, tone: view.tone }
                    div { class: "actions",
                        ActionButton {
                            label: "Start run",
                            primary: true,
                            enabled: view.can_start_run,
                            reason: view.start_disabled_reason.clone(),
                            onclick: move |()| send(Intent::StartRun),
                        }
                        ActionButton {
                            label: "Cancel run",
                            enabled: view.can_cancel_run,
                            reason: view.cancel_disabled_reason.clone(),
                            onclick: move |()| send(Intent::CancelRun),
                        }
                        if view.active_run_id.is_some() {
                            {
                                let plan_id = plan_id.clone();
                                rsx! {
                                    button { class: "btn", onclick: move |_| send(Intent::OpenRun { plan_id: plan_id.clone(), run_id: None }), "Open live run" }
                                }
                            }
                        }
                    }
                }
                h3 { class: "section", "Tasks" }
                if view.tasks.is_empty() {
                    Empty { text: "This plan has no tasks yet" }
                } else {
                    ol { class: "card list",
                        for task in view.tasks.iter() {
                            {
                                let (plan_id, task_id) = (plan_id.clone(), task.id.clone());
                                rsx! {
                                    li { key: "{task.id}",
                                        button {
                                            class: "row",
                                            onclick: move |_| send(Intent::OpenTask { plan_id: plan_id.clone(), task_id: task_id.clone() }),
                                            Dot { tone: task.tone, active: task.is_active }
                                            div { class: "row-main",
                                                div { class: "row-title", "{task.title}" }
                                                if let Some(excerpt) = &task.description_excerpt {
                                                    div { class: "row-sub clamp", "{excerpt}" }
                                                }
                                            }
                                            span { class: "row-status {crate::common::tone(task.tone)}", "{task.status_label}" }
                                            div { class: "row-trailing", "›" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                h3 { class: "section", "Runs" }
                if view.runs.is_empty() {
                    Empty { text: "No runs yet" }
                } else {
                    ul { class: "card list",
                        for run in view.runs.iter() {
                            {
                                let (plan_id, run_id) = (plan_id.clone(), run.id.clone());
                                rsx! {
                                    li { key: "{run.id}",
                                        button {
                                            class: "row",
                                            onclick: move |_| send(Intent::OpenRun { plan_id: plan_id.clone(), run_id: Some(run_id.clone()) }),
                                            Dot { tone: run.tone, active: run.is_active }
                                            div { class: "row-main",
                                                div { class: "row-title", "{run.status_label} · {run.driver}" }
                                                div { class: "row-sub",
                                                    "{date_time(run.created_at_ms)}"
                                                    if let Some(branch) = &run.branch {
                                                        " · {branch}"
                                                    }
                                                    if let Some(pr) = run.pr_number {
                                                        " · PR #{pr}"
                                                    }
                                                }
                                                if let Some(reason) = &run.settled_reason {
                                                    div { class: "row-sub clamp", "{reason}" }
                                                }
                                            }
                                            div { class: "row-trailing", "›" }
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
}

/// The details of the plan, beside the description: the fields, the project and its picker, and
/// which agent runs it. A column on a wide window, a sheet on a narrow one.
#[component]
fn Inspector(view: PlanDetailView) -> Element {
    rsx! {
        div { class: "fields",
            Field { label: "Author", value: view.author.clone() }
            Field { label: "Category", value: view.category.clone() }
            if let Some(assignee) = &view.assignee {
                Field { label: "Assignee", value: assignee.clone() }
            }
            div { class: "field",
                div { class: "field-label", "Project" }
                div { class: "field-value project-value",
                    if let Some(project) = &view.project {
                        Badge { badge: project.badge.clone(), size: BadgeSize::Small }
                        "{project.name}"
                    } else {
                        span { class: "muted", "No project" }
                    }
                }
            }
            if let Some(repo) = &view.repository {
                Field { label: "Repository", value: repo.clone() }
            }
            Field { label: "Created", value: date_time(view.created_at_ms) }
            Field { label: "Updated", value: date_time(view.updated_at_ms) }
        }
        div { class: "actions",
            button {
                class: "btn",
                r#type: "button",
                onclick: {
                    let plan_id = view.plan_id.clone();
                    move |_| crate::common::copy(&plan_id, "plan id")
                },
                "Copy plan id"
            }
            ActionButton {
                label: "Change project",
                enabled: view.can_change_project && view.project_edit.is_none(),
                reason: view.change_project_disabled_reason.clone(),
                onclick: move |()| send(Intent::ChangePlanProject),
            }
        }
        if let Some(edit) = &view.project_edit {
            ProjectPicker { edit: edit.clone() }
        }
        RunConfig { config: view.run_config.clone() }
    }
}

/// The project and repository pickers, open on the plan detail: choices as rows with a check on
/// the selected one, then save and cancel.
#[component]
fn ProjectPicker(edit: PlanProjectEditView) -> Element {
    rsx! {
        h3 { class: "section", "Project" }
        section { class: "card pad",
            ul { class: "card list choices", role: "radiogroup", aria_label: "Project",
                li {
                    button {
                        class: "row compact",
                        role: "radio",
                        aria_checked: "{edit.no_project_selected}",
                        disabled: edit.saving,
                        onclick: move |_| send(Intent::PickPlanProject { project_id: None }),
                        div { class: "row-main", div { class: "row-title", "No project" } }
                        Check { shown: edit.no_project_selected }
                    }
                }
                for choice in edit.projects.iter() {
                    {
                        let id = choice.project.id.clone();
                        rsx! {
                            li { key: "{choice.project.id}",
                                button {
                                    class: "row compact",
                                    role: "radio",
                                    aria_checked: "{choice.selected}",
                                    disabled: edit.saving,
                                    onclick: move |_| send(Intent::PickPlanProject { project_id: Some(id.clone()) }),
                                    Badge { badge: choice.project.badge.clone(), size: BadgeSize::Small }
                                    div { class: "row-main", div { class: "row-title", "{choice.project.name}" } }
                                    Check { shown: choice.selected }
                                }
                            }
                        }
                    }
                }
            }
            div { class: "field-label", "Repository" }
            ul { class: "card list choices", role: "radiogroup", aria_label: "Repository",
                li {
                    button {
                        class: "row compact",
                        role: "radio",
                        aria_checked: "{edit.selected_repository_id.is_none()}",
                        disabled: edit.saving,
                        onclick: move |_| send(Intent::PickPlanRepository { repository_id: None }),
                        div { class: "row-main", div { class: "row-title", "No repository" } }
                        Check { shown: edit.selected_repository_id.is_none() }
                    }
                }
                for repo in edit.repositories.iter() {
                    {
                        let id = repo.id.clone();
                        let selected = edit.selected_repository_id.as_deref() == Some(repo.id.as_str());
                        rsx! {
                            li { key: "{repo.id}",
                                button {
                                    class: "row compact",
                                    role: "radio",
                                    aria_checked: "{selected}",
                                    disabled: edit.saving,
                                    onclick: move |_| send(Intent::PickPlanRepository { repository_id: Some(id.clone()) }),
                                    div { class: "row-main",
                                        div { class: "row-title", "{repo.name}" }
                                        if let Some(url) = &repo.remote_url {
                                            div { class: "row-sub", "{url}" }
                                        }
                                    }
                                    Check { shown: selected }
                                }
                            }
                        }
                    }
                }
            }
            if let Some(hint) = &edit.repository_hint {
                div { class: "caption", "{hint}" }
            }
            div { class: "actions",
                ActionButton {
                    label: if edit.saving { "Saving…" } else { "Save" },
                    primary: true,
                    enabled: edit.can_save,
                    reason: edit.save_disabled_reason.clone(),
                    onclick: move |()| send(Intent::SavePlanProject),
                }
                button { class: "btn", disabled: edit.saving, onclick: move |_| send(Intent::CancelPlanProject), "Cancel" }
            }
        }
    }
}

/// The mark on the selected choice; blank space keeps the rows aligned.
#[component]
fn Check(shown: bool) -> Element {
    rsx! {
        span { class: "check", aria_hidden: "true",
            if shown {
                "✓"
            }
        }
    }
}

/// Which agent runs the plan, on which model and effort. The models and efforts are the chosen
/// driver's; a driver that cannot run is disabled and its option says why, with the fix.
#[component]
fn RunConfig(config: RunConfigView) -> Element {
    let disabled = !config.can_edit;
    rsx! {
        h3 { class: "section", "Run configuration" }
        section { class: "card pad",
            div { class: "fields",
                label { class: "field",
                    div { class: "field-label", "Agent" }
                    select {
                        class: "select",
                        aria_label: "Agent",
                        disabled,
                        onchange: move |event| send(Intent::SetPlanRunDriver { driver: event.value() }),
                        for driver in config.drivers.iter() {
                            option {
                                key: "{driver.id}",
                                value: "{driver.id}",
                                selected: driver.selected,
                                disabled: !driver.can_select,
                                title: driver.disabled_reason.clone().unwrap_or_default(),
                                if let Some(reason) = &driver.disabled_reason {
                                    "{reason}"
                                } else {
                                    "{driver.name}"
                                }
                            }
                        }
                    }
                }
                label { class: "field",
                    div { class: "field-label", "Model" }
                    Picker {
                        title: "Model",
                        choices: config.models.clone(),
                        disabled,
                        onselect: move |model: String| {
                            send(Intent::SetPlanRunModel { model: (!model.is_empty()).then_some(model) });
                        },
                    }
                }
                label { class: "field",
                    div { class: "field-label", "Effort" }
                    Picker {
                        title: "Effort",
                        choices: config.efforts.clone(),
                        disabled,
                        onselect: move |effort: String| {
                            send(Intent::SetPlanRunEffort { effort: (!effort.is_empty()).then_some(effort) });
                        },
                    }
                }
            }
            if let Some(warning) = &config.driver_warning {
                div { class: "composer-error", "{warning}" }
            } else if disabled && let Some(reason) = &config.disabled_reason {
                div { class: "caption", "{reason}" }
            }
        }
    }
}
