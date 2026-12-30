//! The task details: three panes. Left, the plan's progress and the shared task rail with this task
//! selected; centre, the title, description, requirements, what it builds on and the Output /
//! Summary / Messages panel; right, the properties and their keys (the inspector). The title-bar
//! toolbar (breadcrumb, N of M stepper, Copy id, status menu) comes from app-core's
//! `AppView::toolbar`, so this screen draws only its body.

use dioxus::prelude::*;
use ot_app_core::{
    ChangesInput, Intent, PanelNoticeView, TaskChangesInput, TaskChangesView, TaskDetailView,
    TaskMessageView, TaskPanelView, TaskRefView, TaskReviewBarView, TaskScreenshotView, TaskTab,
    Tone,
};

use crate::attachment::image_url;
use crate::changes::{DiffOptionsMenu, DraftActions, TaskReview, palette_name};
use crate::common::{Banner, Dot, Progress, Wide, date_time, send, tone};
use crate::dock::Dock;
use crate::inspector::DetailLayout;
use crate::markdown::Markdown;
use crate::open_in_tab::tab_attr;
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
    let tab_plan = view.plan_id.clone();
    let task_tab = use_callback(move |task_id: String| {
        tab_attr(&Intent::OpenTask {
            plan_id: tab_plan.clone(),
            task_id,
        })
    });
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
                    tab_of: task_tab,
                    head: progress_head,
                }
            },
            inspector: rsx! {
                Inspector { view: view.clone() }
            },
            div {
                class: if view.panel.tab == TaskTab::Changes { "screen task-screen reviewing" } else { "screen task-screen" },
                "data-task-keys": "",
                "data-step-previous": "{view.stepper.as_ref().is_some_and(|s| s.prev_id.is_some())}",
                "data-step-next": "{view.stepper.as_ref().is_some_and(|s| s.next_id.is_some())}",
                ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
                header { class: "task-head",
                    if !inline {
                        button {
                            class: "btn run-bar-btn",
                            "data-slot": "button",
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

/// The tabbed Output / Changes / Summary / Messages panel.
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
                    "data-tab": tab_attr(&Intent::OpenRun { plan_id: plan_id.clone(), run_id: None }),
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
                TaskTab::Changes => rsx! {
                    ChangesTab { changes: panel.changes.clone() }
                },
                TaskTab::Summary => rsx! {
                    SummaryTab {
                        summary: panel.summary.clone(),
                        screenshots: panel.screenshots.clone(),
                    }
                },
                TaskTab::Messages => rsx! {
                    MessagesTab { messages: panel.messages.clone() }
                },
            }
        }
    }
}

fn changes(input: TaskChangesInput) {
    send(Intent::TaskChanges { input });
}

/// The task's commits: which one, how many comments wait on them, and its diff.
#[component]
fn ChangesTab(changes: TaskChangesView) -> Element {
    let drafts = DraftActions {
        edit: use_callback(|id| self::changes(TaskChangesInput::EditComment { id })),
        delete: use_callback(|id| self::changes(TaskChangesInput::DeleteComment { id })),
        cancel: use_callback(|()| self::changes(TaskChangesInput::CancelEdit)),
    };
    let on = use_callback(|input: ChangesInput| {
        self::changes(TaskChangesInput::Review { input });
    });
    let options = changes
        .review
        .as_ref()
        .map(|r| r.options)
        .unwrap_or_default();
    rsx! {
        div {
            class: "task-changes",
            "data-diff-palette": palette_name(options.palette),
            if let Some(review) = &changes.review {
                div { class: "task-changes-bar",
                    span { class: "spacer" }
                    DiffOptionsMenu { options: review.options }
                }
            }
            if !changes.commits.is_empty() {
                div { class: "task-changes-bar",
                    if changes.commits.len() > 1 {
                        select {
                            class: "select task-changes-commit",
                            aria_label: "Commit",
                            onchange: move |event| self::changes(TaskChangesInput::SelectCommit {
                                sha: event.value(),
                            }),
                            for commit in changes.commits.iter() {
                                option {
                                    key: "{commit.sha}",
                                    value: "{commit.sha}",
                                    selected: commit.selected,
                                    "{commit.label}"
                                }
                            }
                        }
                    } else if let Some(label) = &changes.commit_label {
                        span { class: "task-changes-commit", title: "{label}", "{label}" }
                    }
                    if changes.loading {
                        span { class: "spinner", aria_label: "Loading changes" }
                    }
                    span { class: "spacer" }
                    if let Some(bar) = &changes.bar {
                        ReviewActions { bar: bar.clone() }
                    }
                }
            }
            if let Some(bar) = &changes.bar {
                ReviewState { bar: bar.clone() }
            }
            if let Some(error) = &changes.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            if let Some(note) = &changes.note {
                div { class: "caption warn task-changes-note", "{note}" }
            }
            if let Some(message) = &changes.empty_message {
                div { class: "task-panel-empty", "{message}" }
            }
            if let Some(review) = changes.review.clone() {
                TaskReview { review, on, drafts }
            }
        }
    }
}

/// The review's buttons: send the drafts to the agent, or let the work through the gate.
#[component]
fn ReviewActions(bar: TaskReviewBarView) -> Element {
    rsx! {
        if bar.show_send {
            button {
                class: if bar.show_approve { "btn" } else { "btn primary" },
                "data-slot": "button",
                disabled: !bar.can_send,
                "data-tip": bar.send_disabled_reason.clone().unwrap_or_default(),
                onclick: move |_| changes(TaskChangesInput::Send),
                "{bar.send_label}"
            }
        }
        if bar.show_approve {
            button {
                class: "btn primary",
                "data-slot": "button",
                disabled: !bar.can_approve,
                "data-tip": bar.approve_disabled_reason.clone().unwrap_or_default(),
                onclick: move |_| changes(TaskChangesInput::Approve),
                "Approve"
            }
        }
    }
}

/// Where the review stands, why the comments cannot be sent, and the agent's last answer.
#[component]
fn ReviewState(bar: TaskReviewBarView) -> Element {
    let blocked = bar.send_disabled_reason.clone();
    if bar.state_label.is_none() && bar.reply.is_none() && blocked.is_none() {
        return rsx! {};
    }
    rsx! {
        div { class: "task-review", role: "status",
            if let Some(label) = &bar.state_label {
                div { class: "task-review-line",
                    Dot { tone: bar.tone, active: false }
                    span { class: "task-review-label {tone(bar.tone)}", "{label}" }
                    if let Some(note) = &bar.note {
                        span { class: "caption", "{note}" }
                    }
                }
            }
            if let Some(reply) = &bar.reply {
                div { class: "task-review-reply",
                    span { class: "caption", "The agent's answer to your last comments" }
                    p { class: "para pre", "{reply}" }
                }
            }
            if let Some(why) = &blocked {
                div { class: "caption warn", "{why}" }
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
                            "data-slot": "button",
                            disabled: !action.enabled(),
                            "data-tip": action.disabled_reason.clone().unwrap_or_default(),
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
fn SummaryTab(summary: Option<String>, screenshots: Vec<TaskScreenshotView>) -> Element {
    rsx! {
        match summary {
            Some(text) => rsx! {
                p { class: "para pre task-summary", "{text}" }
            },
            None => rsx! {
                div { class: "task-panel-empty", "No summary yet. The agent writes one when it finishes the task." }
            },
        }
        if !screenshots.is_empty() {
            section { class: "task-screenshots", aria_label: "Screenshots",
                h3 { class: "task-screenshots-title", "Screenshots" }
                ul { class: "task-screenshot-list",
                    for shot in screenshots {
                        li { key: "{shot.image_key}", class: "task-screenshot", title: "{shot.path}",
                            ScreenshotImage { shot: shot.clone() }
                            div { class: "task-screenshot-caption",
                                span { class: "task-screenshot-name", "{shot.name}" }
                                span { class: "task-screenshot-time", "{date_time(shot.recorded_at_ms)}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A screenshot from app-core's image cache; a blank frame until it arrives, and a note when its
/// file could not be read.
#[component]
fn ScreenshotImage(shot: TaskScreenshotView) -> Element {
    if shot.failed {
        return rsx! {
            div { class: "task-screenshot-missing", "The file is no longer there." }
        };
    }
    match image_url(&shot.image_key).filter(|_| shot.loaded) {
        Some(src) => rsx! {
            img { class: "task-screenshot-image", src, alt: "Screenshot {shot.name}" }
        },
        None => rsx! {
            div { class: "task-screenshot-image placeholder", aria_hidden: "true" }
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
