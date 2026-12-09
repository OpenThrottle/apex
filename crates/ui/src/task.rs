//! The task details: three panes. Left, the plan's progress and the shared task rail with this task
//! selected; centre, the title, description, requirements, what it builds on and the Output /
//! Summary / Messages panel; right, the properties and their keys (the inspector). The title-bar
//! toolbar (breadcrumb, N of M stepper, Copy id, status menu) comes from app-core's
//! `AppView::toolbar`, so this screen draws only its body.

use dioxus::prelude::*;
use ot_app_core::{
    Intent, PanelNoticeView, TaskDetailView, TaskMessageView, TaskPanelView, TaskRefView, TaskTab,
    Tone,
};

use crate::common::{Dot, Progress, Wide, date_time, send, tone};
use crate::dock::Dock;
use crate::inspector::DetailLayout;
use crate::markdown::Markdown;
use crate::popover_list::UnderlineTabs;
use crate::properties::Properties;
use crate::run::Line;
use crate::shell::ScreenBanner;
use crate::task_rail::TaskRail;

#[component]
pub fn TaskScreen(view: TaskDetailView, online: bool) -> Element {
    let plan_id = view.plan_id.clone();
    let rail_plan = view.plan_id.clone();
    let wide: Wide = use_context();
    // The rail is a column only with room left for the task beside it and the properties (an
    // upright iPad Pro or a window under 1100px keeps the sheet), as on the issue and skill screens.
    let roomy_context = try_use_context::<crate::common::Roomy>();
    let inline = wide.0() && roomy_context.is_none_or(|roomy| roomy.0());
    let open_task = use_callback(move |task_id: String| {
        send(Intent::OpenTask {
            plan_id: plan_id.clone(),
            task_id,
        });
    });
    let progress_head = rsx! {
        div { class: "task-rail-head",
            div { class: "task-rail-head-row",
                span { class: "task-rail-head-title", "Plan tasks" }
                span { class: "task-rail-head-note", "{view.progress_label}" }
            }
            Progress { value: view.progress, tone: Tone::Success }
        }
    };
    rsx! {
        DetailLayout {
            open: view.inspector_open,
            dock: rsx! {
                Dock { dock: view.dock.clone(), online }
            },
            rail: rsx! {
                // Keyed by plan: stepping within a plan keeps this element (and its scroll position).
                TaskRail {
                    inline: Some(inline),
                    key: "{rail_plan}",
                    view: view.rail.clone(),
                    title: "Tasks",
                    open: view.rail_open,
                    onclose: move |()| send(Intent::SetTaskRailOpen { open: false }),
                    onselect: move |id: String| open_task.call(id),
                    head: progress_head,
                }
            },
            inspector: rsx! {
                Inspector { view: view.clone() }
            },
            div {
                class: "screen task-screen",
                "data-task-keys": "",
                "data-step-previous": "{view.stepper.as_ref().is_some_and(|s| s.prev_id.is_some())}",
                "data-step-next": "{view.stepper.as_ref().is_some_and(|s| s.next_id.is_some())}",
                ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
                header { class: "task-head",
                    if !inline {
                        button {
                            class: "btn run-bar-btn",
                            onclick: move |_| send(Intent::SetTaskRailOpen { open: true }),
                            "Tasks"
                        }
                    }
                    h2 { class: "h2 task-title", "{view.title}" }
                    div { class: "task-meta",
                        for meta in view.meta.iter() {
                            span { key: "{meta}", "{meta}" }
                        }
                        if view.updated_at_ms > 0 {
                            span { "Updated {date_time(view.updated_at_ms)}" }
                        }
                    }
                }
                if let Some(doc) = &view.description_doc {
                    div { class: "task-description",
                        Markdown { doc: doc.clone(), references: view.references.clone() }
                    }
                }
                div { class: "task-cards",
                    section { class: "card pad task-card", aria_label: "Requirements",
                        h3 { class: "task-card-title", "Requirements" }
                        if view.requirements.is_empty() {
                            span { class: "task-card-note", "{view.requirements_empty}" }
                        } else {
                            ul { class: "task-reqs",
                                for (n , requirement) in view.requirements.iter().enumerate() {
                                    li { key: "{n}", class: "pre", "{requirement}" }
                                }
                            }
                        }
                    }
                    section { class: "card pad task-card", aria_label: "Builds on",
                        h3 { class: "task-card-title", "Builds on" }
                        if view.builds_on.is_empty() {
                            span { class: "task-card-note", "{view.builds_on_empty}" }
                        }
                        for earlier in view.builds_on.iter() {
                            RefRow {
                                key: "{earlier.id}",
                                earlier: earlier.clone(),
                                onopen: open_task,
                            }
                        }
                    }
                }
                Panel { plan_id: view.plan_id.clone(), panel: view.panel.clone() }
            }
        }
    }
}

/// One earlier task: its place and title, and its status.
#[component]
fn RefRow(earlier: TaskRefView, onopen: Callback<String>) -> Element {
    let id = earlier.id.clone();
    rsx! {
        button { class: "task-ref", onclick: move |_| onopen.call(id.clone()),
            Dot { tone: earlier.tone, active: false }
            span { class: "task-ref-title", "{earlier.number} · {earlier.title}" }
            span { class: "task-ref-status {tone(earlier.tone)}", "{earlier.status_label}" }
        }
    }
}

/// The tabbed Output / Summary / Messages panel.
#[component]
fn Panel(plan_id: String, panel: TaskPanelView) -> Element {
    rsx! {
        section { class: "task-panel", aria_label: "Task output",
            div { class: "task-panel-bar",
                UnderlineTabs {
                    label: "Task panel",
                    tabs: panel.tabs.clone(),
                    onpick: move |index: usize| {
                        if let Some(tab) = TaskTab::ALL.get(index) {
                            send(Intent::SetTaskTab { tab: *tab });
                        }
                    },
                }
                button {
                    class: "link",
                    onclick: move |_| send(Intent::OpenRun {
                        plan_id: plan_id.clone(),
                        run_id: None,
                    }),
                    "Open the full run"
                }
            }
            if let Some(error) = &panel.error {
                div { class: "task-panel-error", "{error}" }
            }
            match panel.tab {
                TaskTab::Output => rsx! {
                    OutputTab { panel: panel.clone() }
                },
                TaskTab::Summary => rsx! {
                    SummaryTab { summary: panel.summary.clone() }
                },
                TaskTab::Messages => rsx! {
                    MessagesTab { messages: panel.messages.clone() }
                },
            }
        }
    }
}

#[component]
fn OutputTab(panel: TaskPanelView) -> Element {
    if let Some(notice) = &panel.output_notice {
        return rsx! {
            Notice { notice: notice.clone() }
        };
    }
    if panel.output.is_empty() {
        return rsx! {
            div { class: "task-panel-empty",
                if panel.loading {
                    "Loading output…"
                } else {
                    "No output."
                }
            }
        };
    }
    rsx! {
        div { class: "run-block-lines task-output",
            if panel.output_hidden > 0 {
                div { class: "run-hidden", "… {panel.output_hidden} earlier lines" }
            }
            for (at , line) in panel.output.iter().enumerate() {
                Line { key: "{at}", line: line.clone() }
            }
        }
    }
}

/// Why the output is empty, and the way out when there is one.
#[component]
fn Notice(notice: PanelNoticeView) -> Element {
    rsx! {
        div { class: "task-notice {tone(notice.tone)}",
            Dot { tone: notice.tone, active: false }
            div { class: "task-notice-text",
                span { class: "task-notice-title", "{notice.title}" }
                span { class: "task-notice-message", "{notice.message}" }
            }
            if let Some(action) = &notice.action {
                {
                    let intent = action.intent.clone();
                    rsx! {
                        button {
                            class: "btn",
                            disabled: !action.enabled(),
                            title: action.disabled_reason.clone().unwrap_or_default(),
                            onclick: move |_| send(intent.clone()),
                            "{action.label}"
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn SummaryTab(summary: Option<String>) -> Element {
    match summary {
        Some(text) => rsx! {
            p { class: "para pre task-summary", "{text}" }
        },
        None => rsx! {
            div { class: "task-panel-empty", "No summary yet. The agent writes one when it finishes the task." }
        },
    }
}

#[component]
fn MessagesTab(messages: Vec<TaskMessageView>) -> Element {
    if messages.is_empty() {
        return rsx! {
            div { class: "task-panel-empty", "No plan messages were delivered to this task." }
        };
    }
    rsx! {
        ul { class: "task-messages",
            for (at , message) in messages.iter().enumerate() {
                li { key: "{at}", class: "task-message",
                    div { class: "task-message-head",
                        span { class: "task-message-kind", "{message.kind_label}" }
                        span { class: "task-message-time",
                            "{date_time(message.delivered_at_ms.unwrap_or(message.created_at_ms))}"
                        }
                    }
                    p { class: "pre task-message-body", "{message.body}" }
                }
            }
        }
    }
}

/// The properties and the keys, in the inspector column.
#[component]
fn Inspector(view: TaskDetailView) -> Element {
    rsx! {
        Properties { title: "Properties", rows: view.properties.clone() }
        Properties { title: "Keys", rows: view.keys.clone() }
    }
}
