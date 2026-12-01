//! The plan detail: fields, ordered tasks, runs, start and cancel.

use dioxus::prelude::*;
use ot_app_core::{Intent, PlanDetailView};

use crate::common::{ActionButton, Dot, Empty, Field, Pill, Progress, date_time, send};
use crate::markdown::Markdown;
use crate::shell::ScreenBanner;

#[component]
pub fn DetailScreen(view: PlanDetailView) -> Element {
    let plan_id = view.plan_id.clone();
    rsx! {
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
                    Markdown { doc: doc.clone() }
                }
                Progress { value: view.progress, tone: view.tone }
                div { class: "fields",
                    Field { label: "Author", value: view.author.clone() }
                    Field { label: "Category", value: view.category.clone() }
                    if let Some(assignee) = &view.assignee {
                        Field { label: "Assignee", value: assignee.clone() }
                    }
                    if let Some(repo) = &view.repository {
                        Field { label: "Repository", value: repo.clone() }
                    }
                    Field { label: "Created", value: date_time(view.created_at_ms) }
                    Field { label: "Updated", value: date_time(view.updated_at_ms) }
                }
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
