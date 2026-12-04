//! The task detail: one task's fields and requirements, with steps to its neighbours in the plan.

use dioxus::prelude::*;
use ot_app_core::{Intent, StepDirection, TaskDetailView};

use crate::common::{Empty, Field, Pill, copy, date_time, send};
use crate::inspector::DetailLayout;
use crate::markdown::Markdown;
use crate::shell::ScreenBanner;

#[component]
pub fn TaskScreen(view: TaskDetailView, online: bool) -> Element {
    let plan_id = view.plan_id.clone();
    let open_task = use_callback(move |task_id: String| {
        send(Intent::OpenTask {
            plan_id: plan_id.clone(),
            task_id,
        });
    });
    let step = |direction| move |_| send(Intent::StepTask { direction });
    rsx! {
        DetailLayout {
            open: view.inspector_open,
            dock: view.dock.clone(),
            online,
            inspector: rsx! {
                Inspector { view: view.clone(), onopen: open_task }
            },
            div {
                class: "screen",
                "data-task-keys": "",
                "data-step-previous": "{view.previous_task_id.is_some()}",
                "data-step-next": "{view.next_task_id.is_some()}",
                ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
                section { class: "card pad",
                    div { class: "subtitle", "{view.plan_title}" }
                    div { class: "title-row",
                        h2 { class: "h2", "{view.title}" }
                        if !view.status_label.is_empty() {
                            Pill { label: view.status_label.clone(), tone: view.tone }
                        }
                    }
                    if !view.position.is_empty() {
                        div { class: "subtitle", "{view.position}" }
                    }
                    if let Some(doc) = &view.description_doc {
                        Markdown { doc: doc.clone(), references: view.references.clone() }
                    }
                }
                if let Some(summary) = &view.summary {
                    h3 { class: "section", "Summary" }
                    section { class: "card pad",
                        p { class: "para pre", "{summary}" }
                    }
                }
                if view.previous_task_id.is_some() || view.next_task_id.is_some() {
                    div { class: "actions step",
                        button { class: "btn", onclick: step(StepDirection::Previous), "‹ Previous task" }
                        button {
                            class: "btn step-next",
                            onclick: step(StepDirection::Next),
                            "Next task ›"
                        }
                    }
                }
            }
        }
    }
}

/// The task's fields, parent and requirements, beside its description.
#[component]
fn Inspector(view: TaskDetailView, onopen: Callback<String>) -> Element {
    rsx! {
        div { class: "fields",
            if let Some(category) = &view.category {
                Field { label: "Category", value: category.clone() }
            }
            if let Some(assignee) = &view.assignee {
                Field { label: "Assignee", value: assignee.clone() }
            }
            if let Some(wave) = view.wave {
                Field { label: "Wave", value: wave.to_string() }
            }
            if let Some(skill) = &view.skill {
                Field { label: "Skill", value: skill.clone() }
            }
            if view.created_at_ms > 0 {
                Field { label: "Created", value: date_time(view.created_at_ms) }
                Field { label: "Updated", value: date_time(view.updated_at_ms) }
            }
            if let Some(completed) = view.completed_at_ms {
                Field { label: "Completed", value: date_time(completed) }
            }
        }
        div { class: "actions",
            button {
                class: "btn",
                r#type: "button",
                onclick: {
                    let task_id = view.task_id.clone();
                    move |_| copy(&task_id, "task id")
                },
                "Copy task id"
            }
        }
        if let Some(parent_id) = view.parent_task_id.clone() {
            div { class: "actions",
                button { class: "btn", onclick: move |_| onopen.call(parent_id.clone()),
                    match &view.parent_task_title {
                        Some(title) => rsx! { "Split from: {title}" },
                        None => rsx! { "Split from another task" },
                    }
                }
            }
        }
        h3 { class: "section", "Requirements" }
        if view.requirements.is_empty() {
            Empty { text: "No requirements recorded" }
        } else {
            ul { class: "card list",
                for (n, requirement) in view.requirements.iter().enumerate() {
                    li { key: "{n}", class: "row static",
                        span { class: "req-mark", "•" }
                        div { class: "row-main",
                            div { class: "row-sub pre", "{requirement}" }
                        }
                    }
                }
            }
        }
    }
}
