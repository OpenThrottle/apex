//! Scheduled runs: the schedule list and one schedule's detail. A wide window shows both side by
//! side (and the editor over them as a modal); a narrow one shows the list, then the detail.
//! Every label, flag and reason comes from the model; nothing here decides anything.

use dioxus::prelude::*;
use ot_app_core::{
    Intent, ScheduleDetailView, ScheduleEditorView, ScheduleRowView, ScheduleRunRowView,
    ScheduledView, Tone,
};

use crate::chat_list::open_chat;
use crate::common::{ActionButton, Dot, Empty, Icon, Modal, Pill, Switch, Wide, send, tone};
use crate::schedule_editor::ScheduleEditorModal;
use crate::shell::ScreenBanner;

pub(crate) const ICON_CLOCK: &str = "M12 7v5l3 2M12 3a9 9 0 1 0 0 18a9 9 0 0 0 0-18z";
const ICON_CHEVRON: &str = "M9 6l6 6l-6 6";

/// The Scheduled tab: the list and the open schedule, and the editor as a modal over them. The
/// list is carried with the detail and the editor, so it stays live beside them.
#[component]
pub fn ScheduledLayout(
    list: ScheduledView,
    detail: Option<ScheduleDetailView>,
    editor: Option<ScheduleEditorView>,
    online: bool,
) -> Element {
    let wide: Wide = use_context();
    let selected = detail.as_ref().map(|d| d.schedule_id.clone());
    rsx! {
        if wide.0() {
            div { class: "sched wide",
                div { class: "sched-list",
                    ScheduleListScreen { view: list.clone(), selected: selected.clone(), wide: true }
                }
                div { class: "sched-pane",
                    match detail {
                        Some(view) => rsx! { ScheduleDetailScreen { view, wide: true } },
                        None => rsx! { Empty { text: "Select a schedule, or create one." } },
                    }
                }
            }
        } else {
            div { class: "sched",
                match (detail, list) {
                    (Some(view), _) => rsx! {
                        div { class: "sched-pane", ScheduleDetailScreen { view, wide: false } }
                    },
                    (None, view) => rsx! {
                        div { class: "sched-pane",
                            ScheduleListScreen { view, selected: None, wide: false }
                        }
                    },
                }
            }
        }
        if let Some(view) = editor {
            ScheduleEditorModal { view, online }
        }
    }
}

#[component]
pub fn ScheduleListScreen(view: ScheduledView, selected: Option<String>, wide: bool) -> Element {
    rsx! {
        div { class: "screen",
            ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
            div { class: "actions",
                ActionButton {
                    label: "New schedule",
                    primary: true,
                    enabled: view.can_create,
                    reason: view.create_disabled_reason.clone(),
                    onclick: move |()| send(Intent::OpenScheduleEditor { schedule_id: None }),
                }
            }
            if let Some(message) = &view.empty_message {
                Empty { text: message.clone() }
            } else if view.loading && view.rows.is_empty() {
                Empty { text: "Loading…" }
            } else {
                ul { class: "card list",
                    for row in view.rows.iter() {
                        li { key: "{row.id}",
                            ScheduleRow {
                                row: row.clone(),
                                selected: selected.as_deref() == Some(row.id.as_str()),
                                wide,
                                open_id: selected.clone(),
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ScheduleRow(
    row: ScheduleRowView,
    selected: bool,
    wide: bool,
    open_id: Option<String>,
) -> Element {
    let id = row.id.clone();
    let class = if selected {
        "row sched-row selected"
    } else {
        "row sched-row"
    };
    rsx! {
        div { class: "{class}",
            button {
                class: "row-open",
                onclick: {
                    let id = id.clone();
                    move |_| {
                        // Beside the list, opening another schedule replaces the one open.
                        if wide && open_id.as_deref().is_some_and(|open| open != id) {
                            send(Intent::Back);
                        }
                        send(Intent::OpenSchedule { schedule_id: id.clone() });
                    }
                },
                div { class: "row-title", "{row.name}" }
                if row.approval_pending {
                    div { class: "sched-last",
                        Pill { label: "Needs approval", tone: Tone::Warning }
                    }
                }
                div { class: "row-sub clamp", "{row.schedule_label}" }
                div { class: "row-sub", "{row.next_run_label}" }
                if let Some(last) = &row.last_run {
                    div { class: "sched-last",
                        Pill { label: last.status_label.clone(), tone: last.tone }
                        span { class: "row-sub", "{last.when_label}" }
                    }
                    if let Some(reason) = &last.reason {
                        div { class: "row-sub clamp", "{reason}" }
                    }
                }
                if let Some(cron) = &row.imported_cron {
                    div { class: "row-sub warn mono", "Imported cron: {cron}" }
                }
            }
            div { class: "sched-toggle",
                Switch {
                    label: "Enabled",
                    on: row.enabled,
                    enabled: row.can_toggle && !row.toggling,
                    reason: row.toggle_disabled_reason.clone(),
                    onchange: {
                        let id = id.clone();
                        move |enabled| send(Intent::SetScheduleEnabled { schedule_id: id.clone(), enabled })
                    },
                }
                if !row.can_toggle && let Some(reason) = &row.toggle_disabled_reason {
                    div { class: "caption", "{reason}" }
                }
            }
        }
    }
}

#[component]
pub fn ScheduleDetailScreen(view: ScheduleDetailView, wide: bool) -> Element {
    if view.not_found {
        return rsx! { Empty { text: "This schedule no longer exists." } };
    }
    let schedule_id = view.schedule_id.clone();
    let next_tone = if view.enabled {
        Tone::Active
    } else {
        Tone::Neutral
    };
    rsx! {
        div { class: "screen",
            ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
            section { class: "sched-head",
                div { class: "sched-title",
                    h2 { class: "h2", "{view.name}" }
                    if view.working || view.loading {
                        span { class: "spinner", "Working…" }
                    }
                    span { class: "spacer" }
                    div { class: "sched-toggle",
                        Switch {
                            label: "Enabled",
                            on: view.enabled,
                            enabled: view.can_toggle,
                            reason: view.toggle_disabled_reason.clone(),
                            onchange: {
                                let id = schedule_id.clone();
                                move |enabled| send(Intent::SetScheduleEnabled { schedule_id: id.clone(), enabled })
                            },
                        }
                        if !view.can_toggle && let Some(reason) = &view.toggle_disabled_reason {
                            div { class: "caption", "{reason}" }
                        }
                    }
                }
                div { class: "pre", "{view.description}" }
                div { class: "title-row",
                    Pill { label: view.next_run_label.clone(), tone: next_tone }
                    if let Some(last) = &view.last_run_label {
                        span { class: "muted caption", "{last}" }
                    }
                }
                if let Some(created_by) = &view.created_by_label {
                    div { class: "muted caption", "{created_by}" }
                }
                if let Some(note) = &view.approval_note {
                    ScreenBanner { banner: Some(note.clone()), tone: Tone::Warning }
                }
                if let Some(note) = &view.imported_note {
                    ScreenBanner { banner: Some(note.clone()), tone: Tone::Warning }
                }
                if let Some(cron) = &view.imported_cron {
                    div { class: "muted mono", "Original cron: {cron}" }
                }
                div { class: "actions",
                    if view.approval_pending {
                        ActionButton {
                            label: "Approve",
                            primary: true,
                            enabled: view.can_approve,
                            reason: view.approve_disabled_reason.clone(),
                            onclick: move |()| send(Intent::ApproveSchedule),
                        }
                    }
                    ActionButton {
                        label: "Run now",
                        primary: true,
                        enabled: view.can_run_now,
                        reason: view.run_now_disabled_reason.clone(),
                        onclick: move |()| send(Intent::RunScheduleNow),
                    }
                    ActionButton {
                        label: "Edit",
                        enabled: view.can_edit,
                        reason: view.edit_disabled_reason.clone(),
                        onclick: {
                            let id = schedule_id.clone();
                            move |()| send(Intent::OpenScheduleEditor { schedule_id: Some(id.clone()) })
                        },
                    }
                    ActionButton {
                        label: "Duplicate",
                        enabled: view.can_duplicate,
                        reason: view.duplicate_disabled_reason.clone(),
                        onclick: move |()| send(Intent::DuplicateSchedule),
                    }
                    div { class: "action",
                        button {
                            class: "btn danger",
                            disabled: !view.can_delete,
                            title: if view.can_delete { String::new() } else { view.delete_disabled_reason.clone().unwrap_or_default() },
                            onclick: move |_| send(Intent::DeleteSchedule),
                            "Delete"
                        }
                        if !view.can_delete && let Some(reason) = &view.delete_disabled_reason {
                            div { class: "caption", "{reason}" }
                        }
                    }
                }
            }
            h3 { class: "section", "Configuration" }
            section { class: "card pad kv",
                Setting { label: "Where it runs", value: view.repository_name.clone() }
                Setting {
                    label: "Workspace",
                    value: view.workspace_label.clone(),
                    detail: view.workspace_detail.clone(),
                }
                Setting { label: "Destination", value: view.destination_label.clone() }
                Setting {
                    label: "Agent",
                    value: view.driver_name.clone(),
                    detail: Some(format!("{} · {}", view.model_label, view.effort_label)),
                }
                Setting { label: "Access", value: view.access_label.clone() }
                if !view.allowed_commands.is_empty() {
                    div { class: "kv-row",
                        div { class: "field-label", "Allowed commands" }
                        div {
                            for command in view.allowed_commands.iter() {
                                div { key: "{command}", class: "field-value code", "{command}" }
                            }
                        }
                    }
                }
                Setting { label: "If a run is missed", value: view.misfire_label.clone() }
                Setting { label: "Timeout", value: view.timeout_label.clone() }
                Setting { label: "Time zone", value: view.timezone.clone() }
                Setting { label: "Runs on", value: view.runs_on.clone() }
            }
            h3 { class: "section", "Prompt" }
            section { class: "card pad",
                div { class: "pre selectable", "{view.prompt}" }
            }
            h3 { class: "section",
                "Runs"
                if !view.runs.is_empty() {
                    span { class: "chip-count", "{view.runs.len()}" }
                }
            }
            if view.runs.is_empty() {
                if let Some(message) = &view.runs_empty_message {
                    div { class: "muted", "{message}" }
                }
            } else {
                ul { class: "card list",
                    for run in view.runs.iter() {
                        li { key: "{run.id}", RunRow { run: run.clone(), wide } }
                    }
                }
            }
            if view.runs_loading {
                div { class: "spinner", "Loading runs…" }
            }
            if view.has_more_runs {
                div { class: "list-footer",
                    button {
                        class: "btn",
                        disabled: !view.can_load_more_runs,
                        onclick: move |_| send(Intent::LoadMoreScheduleRuns),
                        "Load more"
                    }
                }
            }
        }
        if view.confirming_delete {
            Modal {
                title: "Delete schedule",
                small: true,
                onclose: move |()| send(Intent::CancelDeleteSchedule),
                footer: rsx! {
                    button { class: "btn", onclick: move |_| send(Intent::CancelDeleteSchedule), "Cancel" }
                    button { class: "btn danger", onclick: move |_| send(Intent::ConfirmDeleteSchedule), "Delete" }
                },
                p { class: "para", "{view.delete_confirm_message}" }
            }
        }
    }
}

/// One line of the configuration card: a label, its value and an optional second line.
#[component]
fn Setting(label: String, value: String, detail: Option<String>) -> Element {
    rsx! {
        div { class: "kv-row",
            div { class: "field-label", "{label}" }
            div {
                div { class: "field-value", "{value}" }
                if let Some(detail) = detail {
                    div { class: "caption", "{detail}" }
                }
            }
        }
    }
}

#[component]
fn RunRow(run: ScheduleRunRowView, wide: bool) -> Element {
    let meta = [
        Some(run.when_label.clone()),
        run.duration_label.clone(),
        run.cost_label.clone(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let body = rsx! {
        Dot { tone: run.tone, active: run.open }
        div { class: "row-main",
            div { class: "run-head",
                span { class: "row-status {tone(run.tone)}", "{run.status_label}" }
                span { class: "row-sub", "{run.trigger_label}" }
            }
            div { class: "row-sub", "{meta}" }
            if let Some(reason) = &run.reason {
                div { class: "row-sub", "{reason}" }
            }
            if let Some(path) = &run.checkout_path {
                div { class: "row-sub mono path", "{path}" }
            }
        }
        if run.can_open_chat {
            Icon { d: ICON_CHEVRON, class: "muted" }
        }
    };
    match (run.can_open_chat, run.chat_id.clone()) {
        (true, Some(chat_id)) => rsx! {
            button {
                class: "row",
                onclick: move |_| open_chat(wide, Some(chat_id.clone())),
                {body}
            }
        },
        _ => rsx! { div { class: "row static", {body} } },
    }
}
