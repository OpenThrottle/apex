//! The schedule editor, a modal over the list or detail (a full-screen form on a narrow window).
//! The model validates and decides what can be saved; this file sends what the user typed or
//! picked and draws the model's errors under their fields.

use dioxus::prelude::*;
use ot_app_core::{Intent, PreviewFireView, ScheduleEditorView, ScheduleKind};

use crate::common::{Banner, Modal, Segmented, Switch, date_time, send};

/// What a `<select>` offers: value, label, selected, can be picked.
type Option4 = (String, String, bool, bool);

/// The sentinel value of the "new worktree" workspace (its model id is `None`).
const NEW_WORKTREE: &str = "\u{0}new-worktree";

#[component]
pub fn ScheduleEditorModal(view: ScheduleEditorView, online: bool) -> Element {
    let title = if view.is_new {
        "New schedule"
    } else {
        "Edit schedule"
    };
    let action = if view.saving {
        "Saving…"
    } else if view.is_new {
        "Create"
    } else {
        "Save"
    };
    let can_save = view.can_save && online && !view.saving;
    let reason = if online {
        view.save_disabled_reason.clone().filter(|_| !view.can_save)
    } else {
        Some("Schedules can only be edited while the daemon is reachable.".to_owned())
    };
    rsx! {
        Modal {
            key: "{view.schedule_id.clone().unwrap_or_default()}",
            title: title.to_owned(),
            onclose: move |()| send(Intent::Back),
            footer: rsx! {
                if let Some(reason) = reason {
                    span { class: "caption modal-reason", "{reason}" }
                }
                span { class: "spacer" }
                button {
                    class: "btn",
                    disabled: view.saving,
                    onclick: move |_| send(Intent::Back),
                    "Cancel"
                }
                button {
                    class: "btn primary",
                    disabled: !can_save,
                    onclick: move |_| send(Intent::SaveSchedule),
                    "{action}"
                }
            },
            EditorForm { view: view.clone(), online }
        }
    }
}

#[component]
fn EditorForm(view: ScheduleEditorView, online: bool) -> Element {
    let locked = !online || view.saving;
    rsx! {
        fieldset { class: "form editor", disabled: locked,
            if let Some(banner) = &view.banner {
                Banner { text: banner.clone(), tone: view.banner_tone }
            }
            if !online {
                Banner {
                    text: "Schedules can only be edited while the daemon is reachable.".to_owned(),
                    tone: ot_app_core::Tone::Warning,
                }
            }
            Basics { view: view.clone() }
            Timing { view: view.clone() }
            Destination { view: view.clone() }
            Workspace { view: view.clone() }
            Agent { view: view.clone() }
            Options { view: view.clone() }
        }
    }
}

/// A field's error, under it.
#[component]
fn FieldError(text: Option<String>) -> Element {
    match text {
        Some(text) => rsx! { span { class: "caption error", "{text}" } },
        None => rsx! {},
    }
}

/// A drop-down over the model's choices.
#[component]
fn Pick(label: String, options: Vec<Option4>, onpick: EventHandler<String>) -> Element {
    rsx! {
        select {
            class: "input picker full",
            aria_label: "{label}",
            onchange: move |event| onpick.call(event.value()),
            for (value, text, selected, enabled) in options.iter() {
                option {
                    key: "{value}",
                    value: "{value}",
                    selected: *selected,
                    disabled: !*enabled,
                    "{text}"
                }
            }
        }
    }
}

fn choices(list: &[ot_app_core::ChoiceView]) -> Vec<Option4> {
    list.iter()
        .map(|c| (c.id.clone(), c.label.clone(), c.selected, true))
        .collect()
}

#[component]
fn Basics(view: ScheduleEditorView) -> Element {
    rsx! {
        label { class: "form-field",
            span { class: "field-label", "Name" }
            input {
                class: "input",
                initial_value: "{view.name}",
                autofocus: view.is_new,
                oninput: move |e| send(Intent::SetScheduleName { name: e.value() }),
            }
            FieldError { text: view.name_error.clone() }
        }
        label { class: "form-field",
            span { class: "field-label", "Prompt" }
            textarea {
                class: "input area",
                rows: "5",
                placeholder: "What should the agent do each time?",
                initial_value: "{view.prompt}",
                oninput: move |e| send(Intent::SetSchedulePrompt { prompt: e.value() }),
            }
            FieldError { text: view.prompt_error.clone() }
        }
    }
}

#[component]
fn Timing(view: ScheduleEditorView) -> Element {
    let kinds: Vec<ScheduleKind> = view.kinds.iter().map(|k| k.kind).collect();
    let zones = use_resource(|| async {
        let mut eval = document::eval(
            "let z = []; try { z = Intl.supportedValuesOf('timeZone'); } catch (e) {} dioxus.send(z);",
        );
        eval.recv::<Vec<String>>().await.unwrap_or_default()
    });
    rsx! {
        div { class: "form-field",
            span { class: "field-label", "Schedule" }
            Segmented {
                label: "Schedule",
                items: view.kinds.iter().map(|k| (k.label.clone(), k.selected)).collect::<Vec<_>>(),
                onpick: move |index: usize| {
                    if let Some(kind) = kinds.get(index) {
                        send(Intent::SetScheduleKind { kind: *kind });
                    }
                },
            }
        }
        match view.kind {
            ScheduleKind::AtTime => rsx! {
                div { class: "form-field",
                    span { class: "field-label", "Time" }
                    input {
                        class: "input time",
                        r#type: "time",
                        aria_label: "Time",
                        value: "{view.time}",
                        oninput: move |e| send(Intent::SetScheduleTime { time: e.value() }),
                    }
                }
                div { class: "form-field",
                    span { class: "field-label", "Days" }
                    div { class: "chips", role: "group", aria_label: "Days",
                        for chip in view.weekdays.iter() {
                            {
                                let weekday = chip.weekday;
                                rsx! {
                                    button {
                                        key: "{chip.label}",
                                        class: if chip.selected { "chip selected" } else { "chip" },
                                        aria_pressed: "{chip.selected}",
                                        onclick: move |_| send(Intent::ToggleScheduleWeekday { weekday }),
                                        "{chip.label}"
                                    }
                                }
                            }
                        }
                    }
                }
            },
            ScheduleKind::Once => rsx! {
                div { class: "form-field",
                    span { class: "field-label", "Date and time" }
                    div { class: "colour-row",
                        input {
                            class: "input time",
                            r#type: "date",
                            aria_label: "Date",
                            value: "{view.once_date}",
                            oninput: move |e| send(Intent::SetScheduleOnceDate { date: e.value() }),
                        }
                        input {
                            class: "input time",
                            r#type: "time",
                            aria_label: "Time",
                            value: "{view.once_time}",
                            oninput: move |e| send(Intent::SetScheduleOnceTime { time: e.value() }),
                        }
                    }
                }
            },
            ScheduleKind::Interval => rsx! {
                div { class: "form-field",
                    span { class: "field-label", "Every" }
                    div { class: "colour-row",
                        input {
                            class: "input number",
                            aria_label: "Every",
                            inputmode: "numeric",
                            initial_value: "{view.every}",
                            oninput: move |e| send(Intent::SetScheduleInterval { every: e.value() }),
                        }
                        {
                            let units: Vec<_> = view.unit_choices.iter().map(|u| u.unit).collect();
                            let options: Vec<Option4> = view
                                .unit_choices
                                .iter()
                                .enumerate()
                                .map(|(i, u)| (i.to_string(), u.label.clone(), u.selected, true))
                                .collect();
                            rsx! {
                                Pick {
                                    label: "Unit",
                                    options,
                                    onpick: move |value: String| {
                                        if let Some(unit) = value.parse::<usize>().ok().and_then(|i| units.get(i)) {
                                            send(Intent::SetScheduleIntervalUnit { unit: *unit });
                                        }
                                    },
                                }
                            }
                        }
                    }
                }
            },
            // Cron has no simple fields: its expression is in Advanced, below the preview.
            ScheduleKind::Cron => rsx! {},
        }
        FieldError { text: view.spec_error.clone() }
        label { class: "form-field",
            span { class: "field-label", "Time zone" }
            input {
                class: "input",
                list: "schedule-zones",
                initial_value: "{view.timezone}",
                oninput: move |e| send(Intent::SetScheduleTimezone { timezone: e.value() }),
            }
            datalist { id: "schedule-zones",
                for zone in zones.read().clone().unwrap_or_default() {
                    option { key: "{zone}", value: "{zone}" }
                }
            }
            FieldError { text: view.timezone_error.clone() }
        }
        Preview {
            fires: view.preview.clone(),
            description: view.preview_description.clone(),
            loading: view.preview_loading,
            zone: view.timezone.clone(),
        }
        // After the preview, so the preview stays above the fold of the modal.
        details { class: "thinking", open: view.kind == ScheduleKind::Cron,
            summary { "Advanced" }
            div { class: "form-field",
                div { class: "switch-row",
                    Switch {
                        label: "Use a cron expression",
                        on: view.kind == ScheduleKind::Cron,
                        enabled: true,
                        reason: None,
                        onchange: move |on| {
                            send(Intent::SetScheduleKind {
                                kind: if on { ScheduleKind::Cron } else { ScheduleKind::AtTime },
                            });
                        },
                    }
                    span { "Use a cron expression" }
                }
                if view.kind == ScheduleKind::Cron {
                    input {
                        class: "input",
                        aria_label: "Cron expression",
                        placeholder: "0 9 * * 1-5",
                        spellcheck: "false",
                        initial_value: "{view.cron}",
                        oninput: move |e| send(Intent::SetScheduleCron { expression: e.value() }),
                    }
                    span { class: "caption", "{view.cron_hint}" }
                }
            }
            if view.keep_applies {
                label { class: "form-field",
                    span { class: "field-label", "Worktrees kept" }
                    input {
                        class: "input number",
                        inputmode: "numeric",
                        aria_label: "Worktrees kept",
                        initial_value: "{view.keep_worktrees}",
                        oninput: move |e| send(Intent::SetScheduleKeepWorktrees { text: e.value() }),
                    }
                    span { class: "caption", "{view.keep_description}" }
                    FieldError { text: view.keep_worktrees_error.clone() }
                }
                label { class: "form-field",
                    span { class: "field-label", "Remove after (days)" }
                    input {
                        class: "input number",
                        inputmode: "numeric",
                        aria_label: "Remove worktrees after days",
                        placeholder: "Never",
                        initial_value: "{view.keep_days}",
                        oninput: move |e| send(Intent::SetScheduleKeepDays { text: e.value() }),
                    }
                    span { class: "caption", "{view.keep_days_description}" }
                    FieldError { text: view.keep_days_error.clone() }
                }
            }
        }
    }
}

/// The next fire times: the model's relative label beside the instant formatted in the schedule's
/// zone by the webview's `Intl` (there is no tz database here), in UTC if that is unavailable.
#[component]
fn Preview(
    fires: Vec<PreviewFireView>,
    description: Option<String>,
    loading: bool,
    zone: String,
) -> Element {
    let times: Vec<i64> = fires.iter().map(|f| f.at_ms).collect();
    let formatted = use_resource(use_reactive!(|(times, zone)| async move {
        let script = format!(
            "const zone = {zone}; const out = {times}.map(ms => {{ try {{ return new Intl.DateTimeFormat(undefined, {{ timeZone: zone, dateStyle: 'medium', timeStyle: 'short' }}).format(new Date(ms)); }} catch (e) {{ return null; }} }}); dioxus.send(out);",
            zone = serde_json::to_string(&zone).unwrap_or_default(),
            times = serde_json::to_string(&times).unwrap_or_default(),
        );
        document::eval(&script)
            .recv::<Vec<Option<String>>>()
            .await
            .unwrap_or_default()
    }));
    let labels = formatted.read().clone().unwrap_or_default();
    rsx! {
        div { class: "preview-box", aria_label: "Next runs",
            div { class: "title-row",
                span { class: "field-label strong", "Next runs" }
                if loading {
                    span { class: "spinner", "Loading…" }
                }
            }
            if let Some(description) = &description {
                div { "{description}" }
            }
            for (index, fire) in fires.iter().enumerate() {
                {
                    let when = labels
                        .get(index)
                        .cloned()
                        .flatten()
                        .unwrap_or_else(|| format!("{} UTC", date_time(fire.at_ms)));
                    rsx! {
                        div { key: "{fire.at_ms}", class: "preview-fire",
                            span { "{when}" }
                            span { class: "caption", "{fire.relative_label}" }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Destination(view: ScheduleEditorView) -> Element {
    let destinations: Vec<_> = view
        .destination_choices
        .iter()
        .map(|c| c.destination)
        .collect();
    let selected = view.destination_choices.iter().find(|c| c.selected);
    rsx! {
        div { class: "form-field",
            span { class: "field-label", "Each run" }
            Segmented {
                label: "Each run",
                items: view.destination_choices.iter().map(|c| (c.label.clone(), c.selected)).collect::<Vec<_>>(),
                onpick: move |index: usize| {
                    if let Some(destination) = destinations.get(index) {
                        send(Intent::SetScheduleDestination { destination: *destination });
                    }
                },
            }
            if let Some(selected) = selected {
                span { class: "caption", "{selected.description}" }
            }
            FieldError { text: view.destination_error.clone() }
        }
    }
}

#[component]
fn Workspace(view: ScheduleEditorView) -> Element {
    let projects: Vec<Option4> = std::iter::once((
        String::new(),
        "All projects".to_owned(),
        view.no_project_selected,
        true,
    ))
    .chain(view.projects.iter().map(|p| {
        (
            p.project.id.clone(),
            p.project.name.clone(),
            p.selected,
            true,
        )
    }))
    .collect();
    let mut repositories: Vec<Option4> = view
        .repositories
        .iter()
        .map(|r| {
            (
                r.id.clone(),
                r.name.clone(),
                view.selected_repository_id.as_deref() == Some(r.id.as_str()),
                true,
            )
        })
        .collect();
    if view.selected_repository_id.is_none() {
        repositories.insert(
            0,
            (String::new(), "Choose a repository".to_owned(), true, false),
        );
    }
    let workspaces: Vec<Option4> = view
        .workspaces
        .iter()
        .map(|w| {
            (
                w.checkout_id
                    .clone()
                    .unwrap_or_else(|| NEW_WORKTREE.to_owned()),
                w.label.clone(),
                w.selected,
                w.can_select,
            )
        })
        .collect();
    let selected_workspace = view.workspaces.iter().find(|w| w.selected);
    rsx! {
        div { class: "form-field",
            span { class: "field-label", "Project" }
            Pick {
                label: "Project",
                options: projects,
                onpick: move |value: String| {
                    send(Intent::SetScheduleProject { project_id: (!value.is_empty()).then_some(value) });
                },
            }
        }
        div { class: "form-field",
            span { class: "field-label", "Repository" }
            Pick {
                label: "Repository",
                options: repositories,
                onpick: move |value: String| {
                    if !value.is_empty() {
                        send(Intent::SetScheduleRepository { repository_id: value });
                    }
                },
            }
        }
        if !view.workspaces.is_empty() {
            div { class: "form-field",
                span { class: "field-label", "Workspace" }
                Pick {
                    label: "Workspace",
                    options: workspaces,
                    onpick: move |value: String| {
                        send(Intent::SetScheduleWorkspace {
                            checkout_id: (value != NEW_WORKTREE).then_some(value),
                        });
                    },
                }
                if let Some(selected) = selected_workspace {
                    span { class: "caption", "{selected.detail}" }
                }
                for choice in view.workspaces.iter().filter(|w| !w.can_select) {
                    if let Some(reason) = &choice.disabled_reason {
                        span { key: "{choice.label}", class: "caption", "{choice.label}: {reason}" }
                    }
                }
                FieldError { text: view.workspace_error.clone() }
            }
        }
        if view.show_base_branch {
            label { class: "form-field",
                span { class: "field-label", "Base branch" }
                input {
                    class: "input",
                    placeholder: "{view.base_branch_placeholder}",
                    initial_value: "{view.base_branch}",
                    oninput: move |e| send(Intent::SetScheduleBaseBranch { branch: e.value() }),
                }
                FieldError { text: view.base_branch_error.clone() }
            }
        }
    }
}

#[component]
fn Agent(view: ScheduleEditorView) -> Element {
    let access: Vec<_> = view.access_modes.iter().map(|a| a.access).collect();
    let access_options: Vec<Option4> = view
        .access_modes
        .iter()
        .enumerate()
        .map(|(i, a)| (i.to_string(), a.label.clone(), a.selected, a.can_select))
        .collect();
    let selected_access = view.access_modes.iter().find(|a| a.selected);
    rsx! {
        div { class: "editor-trio",
            div { class: "form-field",
                span { class: "field-label", "Agent" }
                Pick {
                    label: "Agent",
                    options: choices(&view.drivers),
                    onpick: move |driver: String| send(Intent::SetScheduleDriver { driver }),
                }
                FieldError { text: view.driver_error.clone() }
            }
            div { class: "form-field",
                span { class: "field-label", "Model" }
                Pick {
                    label: "Model",
                    options: choices(&view.models),
                    onpick: move |model: String| send(Intent::SetScheduleModel { model }),
                }
                FieldError { text: view.model_error.clone() }
            }
            div { class: "form-field",
                span { class: "field-label", "Effort" }
                Pick {
                    label: "Effort",
                    options: choices(&view.efforts),
                    onpick: move |effort: String| send(Intent::SetScheduleEffort { effort }),
                }
                FieldError { text: view.effort_error.clone() }
            }
        }
        div { class: "form-field",
            span { class: "field-label", "Access" }
            Pick {
                label: "Access",
                options: access_options,
                onpick: move |value: String| {
                    if let Some(access) = value.parse::<usize>().ok().and_then(|i| access.get(i)) {
                        send(Intent::SetScheduleAccess { access: *access });
                    }
                },
            }
            if let Some(selected) = selected_access {
                span { class: "caption", "{selected.description}" }
            }
            for mode in view.access_modes.iter().filter(|a| !a.can_select) {
                if let Some(reason) = &mode.disabled_reason {
                    span { key: "{mode.label}", class: "caption", "{mode.label}: {reason}" }
                }
            }
            if let Some(warning) = &view.access_warning {
                span { class: "caption warn", "{warning}" }
            }
            FieldError { text: view.access_error.clone() }
        }
        if view.allowed_commands_supported {
            label { class: "form-field",
                span { class: "field-label", "Allowed commands" }
                textarea {
                    class: "input area code",
                    rows: "3",
                    placeholder: "pnpm run social:x-post *",
                    initial_value: "{view.allowed_commands}",
                    oninput: move |e| send(Intent::SetScheduleAllowedCommands { text: e.value() }),
                }
                span { class: "caption", "{view.allowed_commands_description}" }
                FieldError { text: view.allowed_commands_error.clone() }
            }
        }
    }
}

#[component]
fn Options(view: ScheduleEditorView) -> Element {
    let policies: Vec<_> = view.misfire_choices.iter().map(|c| c.policy).collect();
    let selected = view.misfire_choices.iter().find(|c| c.selected);
    rsx! {
        div { class: "form-field",
            span { class: "field-label", "If a run is missed" }
            Segmented {
                label: "If a run is missed",
                items: view.misfire_choices.iter().map(|c| (c.label.clone(), c.selected)).collect::<Vec<_>>(),
                onpick: move |index: usize| {
                    if let Some(policy) = policies.get(index) {
                        send(Intent::SetScheduleMisfire { policy: *policy });
                    }
                },
            }
            if let Some(selected) = selected {
                span { class: "caption", "{selected.description}" }
            }
        }
        label { class: "form-field",
            span { class: "field-label", "Timeout (minutes)" }
            input {
                class: "input number",
                inputmode: "numeric",
                initial_value: "{view.timeout}",
                oninput: move |e| send(Intent::SetScheduleTimeout { minutes: e.value() }),
            }
            FieldError { text: view.timeout_error.clone() }
        }
        div { class: "switch-row",
            Switch {
                label: "Notify when a run completes",
                on: view.notify_on_success,
                enabled: true,
                reason: None,
                onchange: move |enabled| send(Intent::SetScheduleNotifyOnSuccess { enabled }),
            }
            span { "Notify when a run completes" }
        }
        span { class: "caption", "{view.notify_on_success_description}" }
        div { class: "switch-row",
            Switch {
                label: "Enabled",
                on: view.enabled,
                enabled: view.enabled_locked_reason.is_none(),
                reason: view.enabled_locked_reason.clone(),
                onchange: move |enabled| send(Intent::SetScheduleDraftEnabled { enabled }),
            }
            span { "Enabled" }
            if let Some(reason) = &view.enabled_locked_reason {
                span { class: "caption", "{reason}" }
            }
        }
        span { class: "caption", "{view.runs_on}" }
    }
}
