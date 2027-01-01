//! The automation editor, a wide modal over the list or detail (a full-screen form on a narrow
//! window). One form serves New, Edit and Duplicate. The left column says what runs and when (name,
//! prompt, timing and its preview); the right column says where and how, as labelled rows whose
//! labels share one fixed column and whose fields share one width. The model validates and decides
//! what can be saved; this file sends what the user typed or picked and draws the model's errors
//! next to their fields.

use dioxus::prelude::*;
use ot_app_core::{
    AutomationCommandInput, AutomationCommandView, AutomationEditorView, AutomationTriggerKind,
    Intent, PINNED_GROUP, PreviewFireView, PromptSegment, prompt_segments,
};

use crate::automation_items::{ItemsSection, NameList, Placeholders};
use crate::common::{Banner, Modal, Segmented, Switch, date_time, send};
use crate::file_icon::FileIcon;
use crate::request_card::Ticked;

/// What a `<select>` offers: value, label, selected, can be picked.
pub(crate) type Option4 = (String, String, bool, bool);

/// The sentinel value of the "new worktree" workspace (its model id is `None`).
const NEW_WORKTREE: &str = "\u{0}new-worktree";

const OFFLINE: &str = "Automations can only be edited while the daemon is reachable.";

fn command_input(input: AutomationCommandInput) {
    send(Intent::AutomationCommand { input });
}

#[component]
pub fn AutomationEditorModal(view: AutomationEditorView, online: bool) -> Element {
    let title = if view.is_new {
        "New automation"
    } else {
        "Edit automation"
    };
    let action = if view.saving {
        "Saving…"
    } else if view.is_new {
        "Create automation"
    } else {
        "Save"
    };
    let enable_label = if view.is_new {
        "Enable when saved"
    } else {
        "Enabled"
    };
    let can_save = view.can_save && online && !view.saving;
    let reason = if online {
        view.save_disabled_reason
            .clone()
            .filter(|_| !view.can_save && view.read_only_reason.is_none())
    } else {
        Some(OFFLINE.to_owned())
    };
    let locked = !online || view.saving || view.read_only_reason.is_some();
    rsx! {
        Modal {
            key: "{view.automation_id.clone().unwrap_or_default()}",
            title: title.to_owned(),
            wide: true,
            onclose: move |()| send(Intent::Back),
            footer: rsx! {
                div { class: "switch-row se-enable",
                    Switch {
                        label: enable_label.to_owned(),
                        on: view.enabled,
                        enabled: view.enabled_locked_reason.is_none() && !locked,
                        reason: view.enabled_locked_reason.clone(),
                        onchange: move |enabled| send(Intent::SetAutomationDraftEnabled { enabled }),
                    }
                    span { "{enable_label}" }
                }
                if let Some(reason) = view.enabled_locked_reason.clone() {
                    span { class: "caption", "{reason}" }
                }
                span { class: "spacer" }
                if let Some(reason) = reason {
                    span { class: "caption modal-reason se-reason", "{reason}" }
                }
                button {
                    class: "btn",
                    "data-slot": "button",
                    disabled: view.saving,
                    onclick: move |_| send(Intent::Back),
                    "Cancel"
                }
                button {
                    class: "btn primary",
                    "data-slot": "button",
                    disabled: !can_save,
                    onclick: move |_| send(Intent::SaveAutomation),
                    "{action}"
                }
            },
            EditorForm { view: view.clone(), online }
        }
    }
}

#[component]
fn EditorForm(view: AutomationEditorView, online: bool) -> Element {
    let locked = !online || view.saving || view.read_only_reason.is_some();
    rsx! {
        fieldset { class: "form editor se-form", disabled: locked,
            if let Some(banner) = &view.banner {
                Banner { text: banner.clone(), tone: view.banner_tone }
            }
            if !online {
                Banner { text: OFFLINE.to_owned(), tone: ot_app_core::Tone::Warning }
            }
            if let Some(reason) = &view.read_only_reason {
                Banner { text: "{reason}.", tone: ot_app_core::Tone::Warning }
            }
            div { class: "se-cols",
                div { class: "se-main",
                    Basics { view: view.clone() }
                    Timing { view: view.clone() }
                    if let Some(items) = view.items.clone() {
                        ItemsSection { items }
                    }
                    if let Some(webhook) = view.webhook.clone() {
                        crate::automation_webhook::WebhookSection { webhook }
                    }
                }
                div { class: "se-side",
                    section { class: "se-section", aria_label: "Where it runs",
                        h3 { class: "se-section-title", "Where it runs" }
                        if view.command.is_none() {
                            Destination { view: view.clone() }
                            WhenBusy { view: view.clone() }
                            CompactBetweenRuns { view: view.clone() }
                        }
                        Workspace { view: view.clone() }
                    }
                    if view.command.is_none() {
                        section { class: "se-section", aria_label: "Agent",
                            h3 { class: "se-section-title", "Agent" }
                            Agent { view: view.clone() }
                        }
                    }
                    section { class: "se-section", aria_label: "Options",
                        h3 { class: "se-section-title", "Options" }
                        Options { view: view.clone() }
                    }
                }
            }
        }
    }
}

/// A field's error, next to it.
#[component]
pub(crate) fn FieldError(text: Option<String>) -> Element {
    match text {
        Some(text) => rsx! { span { class: "caption error", role: "alert", "{text}" } },
        None => rsx! {},
    }
}

/// A right-column row: the label in the shared fixed-width column, then the field at the shared
/// width with its note and error under it.
#[component]
pub(crate) fn Prop(
    label: String,
    note: Option<String>,
    error: Option<String>,
    children: Element,
) -> Element {
    rsx! {
        div { class: "se-prop",
            span { class: "se-prop-label", "{label}" }
            div { class: "se-prop-value",
                {children}
                if let Some(note) = note.filter(|n| !n.is_empty()) {
                    span { class: "caption", "{note}" }
                }
                FieldError { text: error }
            }
        }
    }
}

/// A drop-down over the model's choices: the value at the left, the chevron at the right edge.
#[component]
pub(crate) fn Pick(
    label: String,
    options: Vec<Option4>,
    /// More options under headings, after `options`; an empty group is not drawn.
    #[props(default)]
    groups: Vec<(String, Vec<Option4>)>,
    onpick: EventHandler<String>,
) -> Element {
    rsx! {
        select {
            class: "field se-select",
            aria_label: "{label}",
            onchange: move |event| onpick.call(event.value()),
            PickOptions { options }
            for (heading , options) in groups.into_iter().filter(|(_, options)| !options.is_empty()) {
                optgroup { key: "{heading}", label: "{heading}",
                    PickOptions { options }
                }
            }
        }
    }
}

#[component]
fn PickOptions(options: Vec<Option4>) -> Element {
    rsx! {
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

pub(crate) fn choices(list: &[ot_app_core::ChoiceView]) -> Vec<Option4> {
    list.iter()
        .map(|c| (c.id.clone(), c.label.clone(), c.selected, true))
        .collect()
}

/// Options keyed by their index, for choices whose value is not a string.
fn indexed<'a>(items: impl Iterator<Item = (&'a str, bool, bool)>) -> Vec<Option4> {
    items
        .enumerate()
        .map(|(i, (label, selected, enabled))| (i.to_string(), label.to_owned(), selected, enabled))
        .collect()
}

#[component]
fn Basics(view: AutomationEditorView) -> Element {
    let mut files: Vec<(String, String, ot_app_core::FileIconKind)> = Vec::new();
    for segment in prompt_segments(&view.prompt) {
        if let PromptSegment::FileMention { path, label, icon } = segment
            && !files.iter().any(|(p, _, _)| *p == path)
        {
            files.push((path, label, icon));
        }
    }
    rsx! {
        ActionChoice { view: view.clone() }
        label { class: "form-field",
            span { class: "se-label", "Name" }
            input {
                id: "automation-name",
                class: "field",
                placeholder: "Morning triage",
                initial_value: "{view.name}",
                autofocus: view.is_new,
                oninput: move |e| send(Intent::SetAutomationName { name: e.value() }),
            }
            FieldError { text: view.name_error.clone() }
        }
        if let Some(command) = view.command.clone() {
            CommandField { command }
        } else {
            div { class: "form-field",
                label { class: "se-label", r#for: "automation-prompt", "Prompt" }
                // Made again when the model replaces the prompt, so that it shows the new one.
                for revision in [view.prompt_revision] {
                    textarea {
                        key: "{revision}",
                        id: "automation-prompt",
                        class: "field area se-prompt",
                        rows: "7",
                        placeholder: "What should the agent do each time? Mention a file with @path.",
                        initial_value: "{view.prompt}",
                        oninput: move |e| send(Intent::SetAutomationPrompt { prompt: e.value() }),
                    }
                }
                if let Some(items) = view.items.as_ref().filter(|items| !items.placeholders.is_empty()) {
                    Placeholders { names: items.placeholders.clone() }
                }
                if files.is_empty() {
                    span { class: "caption", "Type @ and a path to point the agent at a file." }
                } else {
                    ul { class: "se-mentions", aria_label: "Files it mentions",
                        for (path, label, icon) in files {
                            li { key: "{path}", class: "se-mention", title: "{path}",
                                FileIcon { kind: icon }
                                span { class: "mono", "{label}" }
                            }
                        }
                    }
                }
                FieldError { text: view.prompt_error.clone() }
            }
        }
    }
}

/// Send a prompt or Run a command. Where a command cannot be made, one line says so instead.
#[component]
fn ActionChoice(view: AutomationEditorView) -> Element {
    let actions: Vec<_> = view.action_choices.iter().map(|c| c.action).collect();
    rsx! {
        if actions.len() > 1 {
            div { class: "form-field",
                span { class: "se-label", "What it does" }
                Segmented {
                    label: "What it does",
                    items: view.action_choices.iter().map(|c| (c.label.clone(), c.selected)).collect::<Vec<_>>(),
                    onpick: move |index: usize| {
                        if let Some(action) = actions.get(index) {
                            command_input(AutomationCommandInput::ActionSelected(*action));
                        }
                    },
                }
            }
        }
        if let Some(note) = &view.action_note {
            span { class: "caption", "{note}" }
        }
    }
}

/// The shell line, with what it may do and where its event arrives. It is one line however long,
/// so Return does nothing; a pasted line break is kept and said to be wrong.
#[component]
fn CommandField(command: AutomationCommandView) -> Element {
    rsx! {
        div { class: "form-field",
            label { class: "se-label", r#for: "automation-command", "Command" }
            textarea {
                id: "automation-command",
                class: "field area code se-command",
                rows: "4",
                placeholder: "python3 scripts/triage.py",
                spellcheck: "false",
                autocapitalize: "off",
                autocomplete: "off",
                initial_value: "{command.command}",
                onkeydown: move |e| {
                    if e.key() == Key::Enter {
                        e.prevent_default();
                    }
                },
                oninput: move |e| command_input(AutomationCommandInput::CommandChanged(e.value())),
            }
            FieldError { text: command.command_error.clone() }
            span { class: "caption warn", "{command.permissions_note}" }
            span { class: "caption", "{command.event_note}" }
            code { class: "se-grant-entry se-event-example", "{command.event_example}" }
        }
    }
}

#[component]
fn Timing(view: AutomationEditorView) -> Element {
    let kinds: Vec<AutomationTriggerKind> = view.kinds.iter().map(|k| k.kind).collect();
    let zones = use_resource(|| async {
        let mut eval = document::eval(
            "let z = []; try { z = Intl.supportedValuesOf('timeZone'); } catch (e) {} dioxus.send(z);",
        );
        eval.recv::<Vec<String>>().await.unwrap_or_default()
    });
    let zone_field = rsx! {
        input {
            class: "field se-zone",
            list: "automation-zones",
            aria_label: "Time zone",
            initial_value: "{view.timezone}",
            oninput: move |e| send(Intent::SetAutomationTimezone { timezone: e.value() }),
        }
        datalist { id: "automation-zones",
            for zone in zones.read().clone().unwrap_or_default() {
                option { key: "{zone}", value: "{zone}" }
            }
        }
    };
    rsx! {
        div { class: "form-field se-when",
            span { class: "se-label", "When" }
            Segmented {
                label: "When",
                items: view.kinds.iter().map(|k| (k.label.clone(), k.selected)).collect::<Vec<_>>(),
                onpick: move |index: usize| {
                    if let Some(kind) = kinds.get(index) {
                        send(Intent::SetAutomationTriggerKind { kind: *kind });
                    }
                },
            }
            match view.kind {
                AutomationTriggerKind::AtTime => rsx! {
                    div { class: "chips se-days", role: "group", aria_label: "Days",
                        for chip in view.weekdays.iter() {
                            {
                                let weekday = chip.weekday;
                                rsx! {
                                    button {
                                        key: "{chip.label}",
                                        class: if chip.selected { "chip selected" } else { "chip" },
                                        aria_pressed: "{chip.selected}",
                                        onclick: move |_| send(Intent::ToggleAutomationWeekday { weekday }),
                                        "{chip.label}"
                                    }
                                }
                            }
                        }
                    }
                    div { class: "se-inline",
                        span { class: "caption", "at" }
                        input {
                            class: "field time",
                            r#type: "time",
                            aria_label: "Time",
                            value: "{view.time}",
                            oninput: move |e| send(Intent::SetAutomationTime { time: e.value() }),
                        }
                        {zone_field}
                    }
                },
                AutomationTriggerKind::Once => rsx! {
                    div { class: "se-inline",
                        input {
                            class: "field time",
                            r#type: "date",
                            aria_label: "Date",
                            value: "{view.once_date}",
                            oninput: move |e| send(Intent::SetAutomationOnceDate { date: e.value() }),
                        }
                        input {
                            class: "field time",
                            r#type: "time",
                            aria_label: "Time",
                            value: "{view.once_time}",
                            oninput: move |e| send(Intent::SetAutomationOnceTime { time: e.value() }),
                        }
                        {zone_field}
                    }
                },
                AutomationTriggerKind::Interval => rsx! {
                    div { class: "se-inline",
                        span { class: "caption", "every" }
                        input {
                            class: "field number",
                            aria_label: "Every",
                            inputmode: "numeric",
                            initial_value: "{view.every}",
                            oninput: move |e| send(Intent::SetAutomationInterval { every: e.value() }),
                        }
                        {
                            let units: Vec<_> = view.unit_choices.iter().map(|u| u.unit).collect();
                            let options = indexed(
                                view.unit_choices.iter().map(|u| (u.label.as_str(), u.selected, true)),
                            );
                            rsx! {
                                select {
                                    class: "field se-select se-unit",
                                    aria_label: "Unit",
                                    onchange: move |event| {
                                        if let Some(unit) = event.value().parse::<usize>().ok().and_then(|i| units.get(i)) {
                                            send(Intent::SetAutomationIntervalUnit { unit: *unit });
                                        }
                                    },
                                    for (value, text, selected, _) in options {
                                        option { key: "{value}", value: "{value}", selected, "{text}" }
                                    }
                                }
                            }
                        }
                    }
                },
                AutomationTriggerKind::Cron => rsx! {
                    div { class: "se-inline",
                        input {
                            class: "field mono se-cron",
                            aria_label: "Cron expression",
                            placeholder: "0 9 * * 1-5",
                            spellcheck: "false",
                            initial_value: "{view.cron}",
                            oninput: move |e| send(Intent::SetAutomationCron { expression: e.value() }),
                        }
                        {zone_field}
                    }
                    span { class: "caption", "{view.cron_hint}" }
                },
                AutomationTriggerKind::Webhook => rsx! {
                    span { class: "caption", "Starts when its webhook URL receives a delivery." }
                },
                // Their fields are a section of their own.
                AutomationTriggerKind::IssueOpened | AutomationTriggerKind::PullRequestOpened => rsx! {},
            }
            FieldError { text: view.spec_error.clone() }
            FieldError { text: view.timezone_error.clone() }
            if !matches!(
                view.kind,
                AutomationTriggerKind::Webhook
                    | AutomationTriggerKind::IssueOpened
                    | AutomationTriggerKind::PullRequestOpened
            ) {
                Preview {
                    fires: view.preview.clone(),
                    description: view.preview_description.clone(),
                    loading: view.preview_loading,
                    zone: view.timezone.clone(),
                }
            }
        }
    }
}

/// When it runs, in words, and its next fire times: the model's relative label beside the instant
/// formatted in the automation's zone by the webview's `Intl` (there is no tz database here), in UTC
/// if that is unavailable.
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
            "const zone = {zone}; const out = {times}.map(ms => {{ try {{ return new Intl.DateTimeFormat(undefined, {{ timeZone: zone, weekday: 'short', month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' }}).format(new Date(ms)); }} catch (e) {{ return null; }} }}); dioxus.send(out);",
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
        div { class: "se-preview", aria_label: "Next runs", aria_live: "polite",
            div { class: "se-preview-words",
                if let Some(description) = &description {
                    span { class: "strong", "{description}" }
                }
                if loading {
                    span { class: "caption", "Working out the next runs…" }
                }
            }
            if !fires.is_empty() {
                div { class: "se-preview-fires",
                    span { class: "caption", "Next" }
                    for (index, fire) in fires.iter().enumerate() {
                        {
                            let when = labels
                                .get(index)
                                .cloned()
                                .flatten()
                                .unwrap_or_else(|| format!("{} UTC", date_time(fire.at_ms)));
                            rsx! {
                                span {
                                    key: "{fire.at_ms}",
                                    class: "se-fire",
                                    "data-tip": "{fire.relative_label}",
                                    "{when}"
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Destination(view: AutomationEditorView) -> Element {
    let destinations: Vec<_> = view
        .destination_choices
        .iter()
        .map(|c| c.destination)
        .collect();
    let options = indexed(
        view.destination_choices
            .iter()
            .map(|c| (c.label.as_str(), c.selected, true)),
    );
    let note = view
        .destination_choices
        .iter()
        .find(|c| c.selected)
        .map(|c| c.description.clone());
    rsx! {
        Prop { label: "Each run", note, error: view.destination_error.clone(),
            Pick {
                label: "Each run",
                options,
                onpick: move |value: String| {
                    if let Some(destination) = value.parse::<usize>().ok().and_then(|i| destinations.get(i)) {
                        send(Intent::SetAutomationDestination { destination: *destination });
                    }
                },
            }
        }
    }
}

/// "When the chat is busy": only for an automation that continues one thread.
#[component]
fn WhenBusy(view: AutomationEditorView) -> Element {
    if view.when_busy_choices.is_empty() {
        return rsx! {};
    }
    let choices: Vec<_> = view.when_busy_choices.iter().map(|c| c.when_busy).collect();
    let options = indexed(
        view.when_busy_choices
            .iter()
            .map(|c| (c.label.as_str(), c.selected, true)),
    );
    let note = view
        .when_busy_choices
        .iter()
        .find(|c| c.selected)
        .map(|c| c.description.clone());
    rsx! {
        Prop { label: "When the chat is busy", note,
            Pick {
                label: "When the chat is busy",
                options,
                onpick: move |value: String| {
                    if let Some(when_busy) = value.parse::<usize>().ok().and_then(|i| choices.get(i)) {
                        send(Intent::SetAutomationWhenBusy { when_busy: *when_busy });
                    }
                },
            }
        }
    }
}

/// "Compact between runs": only for an automation that continues one thread.
#[component]
fn CompactBetweenRuns(view: AutomationEditorView) -> Element {
    let Some(on) = view.compact_between_runs else {
        return rsx! {};
    };
    rsx! {
        Prop {
            label: "Compact between runs",
            note: "Summarize the thread right after a run when the next one is too far off to reuse the agent's prompt cache".to_owned(),
            div { class: "switch-row",
                Switch {
                    label: "Compact between runs",
                    on,
                    enabled: true,
                    reason: None,
                    onchange: move |enabled| send(Intent::SetAutomationCompactBetweenRuns { enabled }),
                }
                span { "Compact after a run" }
            }
        }
    }
}

#[component]
fn Workspace(view: AutomationEditorView) -> Element {
    let all_projects: Vec<Option4> = vec![(
        String::new(),
        "All projects".to_owned(),
        view.no_project_selected,
        true,
    )];
    let project_options = |pinned: bool| -> Vec<Option4> {
        view.projects
            .iter()
            .filter(|p| p.pinned == pinned)
            .map(|p| {
                (
                    p.project.id.clone(),
                    p.project.name.clone(),
                    p.selected,
                    true,
                )
            })
            .collect()
    };
    // The pinned projects come first, under a heading of their own; with none there are no headings.
    let (projects, project_groups) = match project_options(true) {
        pinned if pinned.is_empty() => {
            ([all_projects, project_options(false)].concat(), Vec::new())
        }
        pinned => (
            all_projects,
            vec![
                (PINNED_GROUP.to_owned(), pinned),
                ("Projects".to_owned(), project_options(false)),
            ],
        ),
    };
    let mut repositories: Vec<Option4> = view
        .repositories
        .iter()
        .map(|r| {
            (
                r.id.clone(),
                if r.missing {
                    format!("{} (missing)", r.name)
                } else {
                    r.name.clone()
                },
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
    let workspace_note = {
        let mut lines: Vec<String> = view
            .workspaces
            .iter()
            .find(|w| w.selected)
            .map(|w| w.detail.clone())
            .into_iter()
            .collect();
        lines.extend(
            view.workspaces
                .iter()
                .filter(|w| !w.can_select)
                .filter_map(|w| {
                    w.disabled_reason
                        .as_ref()
                        .map(|reason| format!("{}: {reason}", w.label))
                }),
        );
        lines.join(" ")
    };
    rsx! {
        Prop { label: "Project",
            Pick {
                label: "Project",
                options: projects,
                groups: project_groups,
                onpick: move |value: String| {
                    send(Intent::SetAutomationProject { project_id: (!value.is_empty()).then_some(value) });
                },
            }
        }
        Prop { label: "Repository",
            Pick {
                label: "Repository",
                options: repositories,
                onpick: move |value: String| {
                    if !value.is_empty() {
                        send(Intent::SetAutomationRepository { repository_id: value });
                    }
                },
            }
        }
        if !view.additional_repositories.is_empty() {
            Prop {
                label: "Also in the worktree",
                note: "Each run also gets a worktree of these repositories, on the same branch.".to_owned(),
                div { class: "target-groups",
                    for option in view.additional_repositories.iter().cloned() {
                        {
                            let toggle_id = option.id.clone();
                            rsx! {
                                div { key: "{option.id}", class: "target-row",
                                    label { class: "target-label",
                                        input {
                                            r#type: "checkbox",
                                            checked: option.selected,
                                            aria_label: "{option.name}",
                                            onchange: move |_| send(Intent::ToggleAutomationAdditionalRepository {
                                                repository_id: toggle_id.clone(),
                                            }),
                                        }
                                        span { class: "target-text",
                                            span { class: "target-display", "{option.name}" }
                                        }
                                    }
                                    if option.missing {
                                        span { class: "tag", "Missing" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if !view.workspaces.is_empty() {
            Prop {
                label: "Workspace",
                note: workspace_note,
                error: view.workspace_error.clone(),
                Pick {
                    label: "Workspace",
                    options: workspaces,
                    onpick: move |value: String| {
                        send(Intent::SetAutomationWorkspace {
                            checkout_id: (value != NEW_WORKTREE).then_some(value),
                        });
                    },
                }
            }
        }
        if view.show_base_branch {
            Prop { label: "Base branch", error: view.base_branch_error.clone(),
                input {
                    class: "field se-input",
                    aria_label: "Base branch",
                    placeholder: "{view.base_branch_placeholder}",
                    initial_value: "{view.base_branch}",
                    oninput: move |e| send(Intent::SetAutomationBaseBranch { branch: e.value() }),
                }
            }
        }
    }
}

#[component]
fn Agent(view: AutomationEditorView) -> Element {
    let access: Vec<_> = view.access_modes.iter().map(|a| a.access).collect();
    let access_options = indexed(
        view.access_modes
            .iter()
            .map(|a| (a.label.as_str(), a.selected, a.can_select)),
    );
    let access_note = {
        let mut lines: Vec<String> = view
            .access_modes
            .iter()
            .find(|a| a.selected)
            .map(|a| a.description.clone())
            .into_iter()
            .collect();
        lines.extend(
            view.access_modes
                .iter()
                .filter(|a| !a.can_select)
                .filter_map(|a| {
                    a.disabled_reason
                        .as_ref()
                        .map(|reason| format!("{}: {reason}", a.label))
                }),
        );
        lines.join(" ")
    };
    rsx! {
        Prop { label: "Agent", error: view.driver_error.clone(),
            Pick {
                label: "Agent",
                options: choices(&view.drivers),
                onpick: move |driver: String| send(Intent::SetAutomationDriver { driver }),
            }
        }
        Prop { label: "Model", error: view.model_error.clone(),
            Pick {
                label: "Model",
                options: choices(&view.models),
                onpick: move |model: String| send(Intent::SetAutomationModel { model }),
            }
        }
        Prop { label: "Effort", error: view.effort_error.clone(),
            Pick {
                label: "Effort",
                options: choices(&view.efforts),
                onpick: move |effort: String| send(Intent::SetAutomationEffort { effort }),
            }
        }
        Prop { label: "Access", note: access_note, error: view.access_error.clone(),
            Pick {
                label: "Access",
                options: access_options,
                onpick: move |value: String| {
                    if let Some(access) = value.parse::<usize>().ok().and_then(|i| access.get(i)) {
                        send(Intent::SetAutomationAccess { access: *access });
                    }
                },
            }
            if let Some(warning) = &view.access_warning {
                span { class: "caption warn", "{warning}" }
            }
        }
        if view.allowed_commands_supported {
            Prop {
                label: "Allowed commands",
                note: view.allowed_commands_description.clone(),
                error: view.allowed_commands_error.clone(),
                textarea {
                    class: "field area code se-input",
                    rows: "3",
                    aria_label: "Allowed commands",
                    placeholder: "pnpm run social:x-post *",
                    initial_value: "{view.allowed_commands}",
                    oninput: move |e| send(Intent::SetAutomationAllowedCommands { text: e.value() }),
                }
                // What the agent really allows for an entry it widens, and why it refuses one
                // (plan 01a2804e, Q10): beside the box, never hidden.
                if !view.allowed_command_notes.is_empty() {
                    ul { class: "se-grants", aria_label: "What the agent allows",
                        for note in view.allowed_command_notes.iter() {
                            li {
                                key: "{note.command}",
                                class: if note.refused { "se-grant caption refused" } else { "se-grant caption" },
                                code { class: "se-grant-entry", "{note.command}" }
                                span { Ticked { text: note.note.clone() } }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn Options(view: AutomationEditorView) -> Element {
    let policies: Vec<_> = view.misfire_choices.iter().map(|c| c.policy).collect();
    let misfire_options = indexed(
        view.misfire_choices
            .iter()
            .map(|c| (c.label.as_str(), c.selected, true)),
    );
    let misfire_note = view
        .misfire_choices
        .iter()
        .find(|c| c.selected)
        .map(|c| c.description.clone());
    rsx! {
        if !view.misfire_choices.is_empty() {
            Prop { label: "Missed run", note: misfire_note,
                Pick {
                    label: "If a run is missed",
                    options: misfire_options,
                    onpick: move |value: String| {
                        if let Some(policy) = value.parse::<usize>().ok().and_then(|i| policies.get(i)) {
                            send(Intent::SetAutomationMisfire { policy: *policy });
                        }
                    },
                }
            }
        }
        Overlap { view: view.clone() }
        if let Some(command) = view.command.clone() {
            CommandOptions { view: view.clone(), command }
        } else {
            Prop { label: "Timeout", error: view.timeout_error.clone(),
                div { class: "se-unit-field",
                    input {
                        class: "field se-input",
                        inputmode: "numeric",
                        aria_label: "Timeout in minutes",
                        initial_value: "{view.timeout}",
                        oninput: move |e| send(Intent::SetAutomationTimeout { minutes: e.value() }),
                    }
                    span { class: "se-unit-suffix caption", "min" }
                }
            }
        }
        Prop { label: "Notify", note: view.notify_on_success_description.clone(),
            div { class: "switch-row",
                Switch {
                    label: "Notify when a run completes",
                    on: view.notify_on_success,
                    enabled: true,
                    reason: None,
                    onchange: move |enabled| send(Intent::SetAutomationNotifyOnSuccess { enabled }),
                }
                span { "When a run completes" }
            }
        }
        Prop { label: "Tags",
            NameList { label: "Tag", names: view.tags.clone() }
        }
        if view.keep_applies {
            Prop {
                label: "Keep worktrees",
                note: view.keep_description.clone(),
                error: view.keep_worktrees_error.clone(),
                div { class: "se-unit-field",
                    input {
                        class: "field se-input",
                        inputmode: "numeric",
                        aria_label: "Worktrees kept",
                        initial_value: "{view.keep_worktrees}",
                        oninput: move |e| send(Intent::SetAutomationKeepWorktrees { text: e.value() }),
                    }
                    span { class: "se-unit-suffix caption", "newest" }
                }
            }
            Prop {
                label: "Remove after",
                note: view.keep_days_description.clone(),
                error: view.keep_days_error.clone(),
                div { class: "se-unit-field",
                    input {
                        class: "field se-input",
                        inputmode: "numeric",
                        aria_label: "Remove worktrees after days",
                        placeholder: "Never",
                        initial_value: "{view.keep_days}",
                        oninput: move |e| send(Intent::SetAutomationKeepDays { text: e.value() }),
                    }
                    span { class: "se-unit-suffix caption", "days" }
                }
            }
        }
        Prop { label: "Runs on",
            span { class: "se-static", "{view.runs_on}" }
        }
    }
}

/// "When already running", with how many at once under it when that is the choice.
#[component]
fn Overlap(view: AutomationEditorView) -> Element {
    let kinds: Vec<_> = view.overlap_choices.iter().map(|c| c.overlap).collect();
    let options = indexed(
        view.overlap_choices
            .iter()
            .map(|c| (c.label.as_str(), c.selected, c.can_select)),
    );
    let note = with_reasons(
        view.overlap_choices
            .iter()
            .find(|c| c.selected)
            .map(|c| c.description.as_str()),
        view.overlap_choices
            .iter()
            .map(|c| (c.label.as_str(), c.disabled_reason.as_deref())),
    );
    rsx! {
        Prop { label: "When already running", note, error: view.overlap_error.clone(),
            Pick {
                label: "When already running",
                options,
                onpick: move |value: String| {
                    if let Some(kind) = value.parse::<usize>().ok().and_then(|i| kinds.get(i)) {
                        command_input(AutomationCommandInput::OverlapSelected(*kind));
                    }
                },
            }
            if let Some(limit) = &view.overlap_limit {
                div { class: "se-unit-field",
                    input {
                        class: "field se-input",
                        inputmode: "numeric",
                        aria_label: "Runs at once",
                        initial_value: "{limit}",
                        oninput: move |e| command_input(AutomationCommandInput::OverlapLimitChanged(e.value())),
                    }
                    span { class: "se-unit-suffix caption", "at once" }
                }
            }
        }
    }
}

/// A command's own options: its timeout in minutes or hours, "If interrupted" and what the agents
/// its script starts may use.
#[component]
fn CommandOptions(view: AutomationEditorView, command: AutomationCommandView) -> Element {
    let units: Vec<_> = command.timeout_units.iter().map(|u| u.unit).collect();
    let unit_options = indexed(
        command
            .timeout_units
            .iter()
            .map(|u| (u.label.as_str(), u.selected, true)),
    );
    // The model converts the number with the unit, so the box is made again for each unit.
    let unit = command
        .timeout_units
        .iter()
        .find(|u| u.selected)
        .map(|u| u.label.clone())
        .unwrap_or_default();
    let settings: Vec<_> = command
        .if_interrupted_choices
        .iter()
        .map(|c| c.if_interrupted)
        .collect();
    let interrupted_options = indexed(
        command
            .if_interrupted_choices
            .iter()
            .map(|c| (c.label.as_str(), c.selected, true)),
    );
    let interrupted_note = command
        .if_interrupted_choices
        .iter()
        .find(|c| c.selected)
        .map(|c| c.description.clone());
    let access: Vec<_> = command
        .agent_access_choices
        .iter()
        .map(|c| c.access)
        .collect();
    let access_options = indexed(
        command
            .agent_access_choices
            .iter()
            .map(|c| (c.label.as_str(), c.selected, c.can_select)),
    );
    let access_note = with_reasons(
        Some(command.agent_access_note.as_str()),
        command
            .agent_access_choices
            .iter()
            .map(|c| (c.label.as_str(), c.disabled_reason.as_deref())),
    );
    rsx! {
        Prop {
            label: "Timeout",
            note: "Up to 24 hours. Time spent waiting on a question does not count.".to_owned(),
            error: view.timeout_error.clone(),
            div { class: "se-inline",
                for unit in [unit] {
                    input {
                        key: "{unit}",
                        class: "field number",
                        inputmode: "numeric",
                        aria_label: "Timeout",
                        initial_value: "{view.timeout}",
                        oninput: move |e| send(Intent::SetAutomationTimeout { minutes: e.value() }),
                    }
                }
                select {
                    class: "field se-select se-unit",
                    aria_label: "Timeout unit",
                    onchange: move |event| {
                        if let Some(unit) = event.value().parse::<usize>().ok().and_then(|i| units.get(i)) {
                            command_input(AutomationCommandInput::TimeoutUnitSelected(*unit));
                        }
                    },
                    for (value, text, selected, _) in unit_options {
                        option { key: "{value}", value: "{value}", selected, "{text}" }
                    }
                }
            }
        }
        Prop { label: "If interrupted", note: interrupted_note,
            Pick {
                label: "If interrupted",
                options: interrupted_options,
                onpick: move |value: String| {
                    if let Some(setting) = value.parse::<usize>().ok().and_then(|i| settings.get(i)) {
                        command_input(AutomationCommandInput::IfInterruptedSelected(*setting));
                    }
                },
            }
        }
        Prop {
            label: "Agents it starts may use",
            note: access_note,
            error: command.agent_access_error.clone(),
            Pick {
                label: "Agents it starts may use",
                options: access_options,
                onpick: move |value: String| {
                    if let Some(access) = value.parse::<usize>().ok().and_then(|i| access.get(i)) {
                        command_input(AutomationCommandInput::AgentAccessSelected(*access));
                    }
                },
            }
        }
    }
}

/// `note`, then "Label: reason" for each choice that cannot be picked.
fn with_reasons<'a>(
    note: Option<&'a str>,
    choices: impl Iterator<Item = (&'a str, Option<&'a str>)>,
) -> String {
    let reasons = choices.filter_map(|(label, reason)| Some(format!("{label}: {}", reason?)));
    let mut out = note.map(str::to_owned).unwrap_or_default();
    for reason in reasons {
        if !out.is_empty() {
            out.push_str(if out.ends_with('.') { " " } else { ". " });
        }
        out.push_str(&reason);
    }
    out
}
