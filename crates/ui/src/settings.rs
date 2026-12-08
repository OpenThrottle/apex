//! Settings, one page at a time (app-core's `SettingsPage`): General (connection, search, offline
//! cache, scheduled runs' wake and notifications, dictation), Agents, Worktrees, Source control, MCP Servers, Connected agents and Devices (phone access and paired devices).
//! A wide window lists the pages under Settings in the sidebar; a narrow one shows them as a
//! segmented control at the top of the screen.

use dioxus::prelude::*;
use ot_app_core::{
    AgentRowView, AppearanceScheme, BrowserInput, BrowserSettingsView, BrowserSitesView,
    DictationModelStatus, DictationSettingsView, ExtraPathView, FontChoice, FontRowView, Intent,
    LocalModelsInput, LocalModelsSettingsView, LoopsInput, LoopsView, NotificationsView,
    ScheduledWorktreeInput, ScheduledWorktreesView, SettingsPage, SettingsView, TerminalFont,
    TerminalSettingsInput, TerminalSettingsView, TerminalShellRowView, TextGenChoiceView,
    TextGenInput, TextGenSettingsView, Tone, WakeView, WorktreeCommandsView, WorktreeField,
    WorktreeGroup, WorktreeInput, WorktreeSettingsView,
};

use crate::agent_clients::AgentClientsPage;
use crate::appearance::{AppearancePrefs, update};
use crate::common::{
    ActionButton, Banner, Field, Modal, Pill, Progress, Segmented, copy, date_time, open_url, send,
};
use crate::mcp::McpSection;
use crate::model_download::ModelDownloadRow;
use crate::pairing::DevicesSection;
use crate::phone::PhoneAccessSection;
use crate::settings_rows::{
    AdvancedRow, Chevron, ChoiceRow, InactiveRow, PlainRow, ScopeBar, SettingsSection, TextRow,
    ToggleRow,
};
use crate::source_control::SourceControlSection;
use crate::text_scale::{TextScale, TextZoom, zoom};

fn worktrees(input: WorktreeInput) {
    send(Intent::Worktrees { input });
}

fn scheduled(input: ScheduledWorktreeInput) {
    send(Intent::ScheduledWorktrees { input });
}

fn textgen(input: TextGenInput) {
    send(Intent::TextGen { input });
}

fn browser(input: BrowserInput) {
    send(Intent::Browser { input });
}

fn local_models(input: LocalModelsInput) {
    send(Intent::LocalModels { input });
}

fn terminal_settings(input: TerminalSettingsInput) {
    send(Intent::TerminalSettings { input });
}

#[component]
pub fn SettingsScreen(view: SettingsView, loops: LoopsView) -> Element {
    // Another screen can send the user to one section (the composer's mic to Dictation): scroll
    // there once per request.
    let reveal = view.reveal.clone();
    use_effect(use_reactive!(|reveal| {
        if let Some(reveal) = reveal {
            let anchor = serde_json::to_string(&reveal.anchor).unwrap_or_default();
            // After the next frame, so the section is laid out; instant, because a smooth scroll is
            // cut short when the page re-renders under it.
            document::eval(&format!(
                "requestAnimationFrame(() => document.getElementById({anchor})?.scrollIntoView({{block: 'start'}}));"
            ));
        }
    }));
    rsx! {
        div { class: "screen",
            PagePicker { view: view.clone() }
            match view.page {
                SettingsPage::General => rsx! { GeneralPage { view, loops } },
                SettingsPage::Appearance => rsx! { AppearancePage {} },
                SettingsPage::Agents => rsx! { AgentsPage { view } },
                SettingsPage::Worktrees => rsx! {
                    WorktreesSection { view: view.worktrees }
                    BrowserSection { view: view.browser }
                    ScheduledWorktreesSection { view: view.scheduled_worktrees }
                },
                SettingsPage::SourceControl => rsx! { SourceControlSection { view: view.source_control } },
                SettingsPage::Issues => rsx! { crate::issue_settings::IssueSettingsSection { view: view.issues } },
                SettingsPage::Mcp => rsx! { McpSection { view: view.mcp } },
                SettingsPage::ConnectedAgents => rsx! { AgentClientsPage { view: view.agent_clients } },
                SettingsPage::Devices => rsx! {
                    if let Some(phone) = view.phone_access.clone() {
                        PhoneAccessSection { view: phone }
                    }
                    DevicesSection { view }
                },
            }
        }
    }
}

/// The pages as a segmented control, for a narrow window, whose bottom tab bar has no room for
/// them. A wide window hides it: its sidebar lists them under Settings.
#[component]
fn PagePicker(view: SettingsView) -> Element {
    rsx! {
        div { class: "segmented settings-pages", role: "tablist", aria_label: "Settings pages",
            for entry in view.pages.iter() {
                {
                    let page = entry.page;
                    rsx! {
                        button {
                            key: "{entry.label}",
                            class: if entry.selected { "seg selected" } else { "seg" },
                            role: "tab",
                            aria_selected: "{entry.selected}",
                            onclick: move |_| send(Intent::OpenSettingsPage { page }),
                            "{entry.label}"
                        }
                    }
                }
            }
        }
    }
}

/// General: the connection, search, the offline cache and dictation.
#[component]
fn GeneralPage(view: SettingsView, loops: LoopsView) -> Element {
    let mode = view
        .search_mode
        .clone()
        .unwrap_or_else(|| "Unknown".to_owned());
    rsx! {
        SettingsSection { title: "Connection".to_owned(), padded: true,
            div { class: "title-row",
                Pill { label: view.connection_label.clone(), tone: view.connection_tone }
                if let Some(ms) = view.latency_ms {
                    span { class: "muted", "{ms} ms" }
                }
            }
            if let Some(detail) = &view.connection_detail {
                div { class: "subtitle", "{detail}" }
            }
            div { class: "fields",
                Field { label: "Daemon", value: view.socket_path.clone() }
            }
        }
        SettingsSection { title: "Search".to_owned(),
            div { class: "ws-row",
                div { class: "ws-row-text",
                    div { class: "ws-row-title", "Mode" }
                    if let Some(note) = &view.search_note {
                        div { class: "ws-row-desc", "{note}" }
                    }
                }
                div { class: "ws-row-control",
                    span { class: "muted", "{mode}" }
                }
            }
            ModelDownloadRow { view: view.model.clone() }
        }
        SettingsSection { title: "Offline cache".to_owned(), padded: true,
            div { class: "fields",
                Field { label: "Location", value: view.cache_path.clone().unwrap_or_else(|| "Not cached".to_owned()) }
                if let Some(ms) = view.cache_saved_at_ms {
                    Field { label: "Saved", value: date_time(ms) }
                }
            }
        }
        LoopsSection { view: loops }
        if let Some(wake) = view.wake.clone() {
            WakeSection { view: wake }
        }
        if let Some(notifications) = view.notifications.clone() {
            NotificationsSection { view: notifications }
        }
        ComposerSection {
            on: view.live_markdown,
            label: view.live_markdown_label.clone(),
            description: view.live_markdown_description.clone(),
        }
        DictationSection { view: view.dictation.clone() }
        ShellSection { view: view.terminal.clone() }
    }
}

/// Loops: how many may run at once (`loops.maxConcurrent`). One beyond the cap waits for a slot;
/// raising it starts waiting loops at once, lowering it lets running ones finish.
#[component]
fn LoopsSection(view: LoopsView) -> Element {
    let total = view.slots_total;
    rsx! {
        SettingsSection { title: "Loops".to_owned(),
            PlainRow {
                id: "loops-slots",
                label: "Loops at once".to_owned(),
                description: "A loop started beyond this waits for a slot. Lowering it lets running loops finish.".to_owned(),
                span { class: "ws-select",
                    select {
                        aria_labelledby: "loops-slots-title",
                        aria_describedby: "loops-slots-desc",
                        disabled: !view.loaded || !view.can_create,
                        onchange: move |event| {
                            if let Ok(slots) = event.value().parse::<u32>() {
                                send(Intent::Loops { input: LoopsInput::SetMaxConcurrent { slots } });
                            }
                        },
                        for n in 1..=view.slots_max {
                            option { key: "{n}", value: "{n}", selected: n == total, "{n}" }
                        }
                    }
                    Chevron { down: true }
                }
            }
        }
    }
}

/// "Wake this Mac for scheduled runs": the switch, what it does to the battery, and why a wake
/// could not be registered (macOS lets only an administrator do it). app-core's view decides every
/// word.
#[component]
fn WakeSection(view: WakeView) -> Element {
    let enabled = view.enabled;
    rsx! {
        SettingsSection { title: "Scheduled runs".to_owned(), padded: true,
            div { class: "title-row",
                Pill {
                    label: if enabled { "On".to_owned() } else { "Off".to_owned() },
                    tone: if enabled { view.tone } else { Tone::Neutral },
                }
                span { class: "muted", "{view.status}" }
            }
            p { class: "para", "{view.explanation}" }
            div { class: "actions",
                ActionButton {
                    label: if view.busy {
                        "Working…".to_owned()
                    } else if enabled {
                        "Stop waking this Mac".to_owned()
                    } else {
                        "Wake this Mac for scheduled runs".to_owned()
                    },
                    enabled: view.can_change,
                    reason: view.change_disabled_reason.clone(),
                    primary: !enabled,
                    onclick: move |()| send(Intent::SetWakeForSchedules { enabled: !enabled }),
                }
            }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
        }
    }
}

/// "Notify about scheduled runs": this device's switch and whether successes count too. app-core
/// decides when and what; this app has no system delivery yet, so its view says they are logged.
#[component]
fn NotificationsSection(view: NotificationsView) -> Element {
    let enabled = view.enabled;
    let every_run = view.every_run;
    rsx! {
        SettingsSection { title: "Notifications".to_owned(), padded: true,
            div { class: "title-row",
                Pill {
                    label: if enabled { "On".to_owned() } else { "Off".to_owned() },
                    tone: if enabled { Tone::Success } else { Tone::Neutral },
                }
                span { class: "muted",
                    if every_run { "Every scheduled run" } else { "Failures only" }
                }
            }
            p { class: "para", "{view.explanation}" }
            if let Some(note) = &view.delivery_note {
                Banner { text: note.clone(), tone: Tone::Warning }
            }
            div { class: "actions",
                ActionButton {
                    label: if enabled {
                        "Turn notifications off".to_owned()
                    } else {
                        "Turn notifications on".to_owned()
                    },
                    enabled: true,
                    reason: None,
                    primary: !enabled,
                    onclick: move |()| send(Intent::SetNotificationsEnabled { enabled: !enabled }),
                }
                ActionButton {
                    label: if every_run {
                        "Failures only".to_owned()
                    } else {
                        "Every run".to_owned()
                    },
                    enabled: view.can_pick_scope,
                    reason: (!view.can_pick_scope).then(|| "Turn notifications on first".to_owned()),
                    primary: false,
                    onclick: move |()| send(Intent::SetNotifyEveryRun { every_run: !every_run }),
                }
            }
        }
    }
}

/// Agents: each CLI's version, login and billed account.
#[component]
fn AgentsPage(view: SettingsView) -> Element {
    rsx! {
        SettingsSection { title: "Agents".to_owned(), padded: true,
            if !view.agents_loaded {
                div { class: "subtitle", "{view.agents_error.clone().unwrap_or_else(|| \"Checking the agent CLIs…\".to_owned())}" }
            }
            for agent in view.agents.iter() {
                AgentRow { key: "{agent.id}", agent: agent.clone() }
            }
            if view.agents_loaded && let Some(error) = &view.agents_error {
                div { class: "composer-error", "{error}" }
            }
            if let Some(note) = &view.agents_path_note {
                div { class: "agent-row",
                    div { class: "caption", "{note.summary}" }
                    if let Some(error) = &note.shell_error {
                        div { class: "caption", "{error}" }
                    }
                    div { class: "caption", "{note.hint}" }
                    if let Some(retry) = &note.retry {
                        div { class: "caption", "{retry}" }
                    }
                }
            }
            div { class: "actions",
                ActionButton {
                    label: if view.agents_refreshing { "Refreshing…" } else { "Refresh" },
                    enabled: view.can_refresh_agents,
                    reason: view.refresh_agents_disabled_reason.clone(),
                    onclick: move |()| send(Intent::RefreshAgents),
                }
            }
        }
        if let Some(extra) = &view.extra_path {
            SettingsSection { title: extra.title.clone(), padded: true,
                ExtraPathBlock { view: extra.clone() }
            }
        }
        TextGenSection { view: view.textgen.clone() }
        LocalModelsSection { view: view.local_models.clone() }
    }
}

/// A picker over app-core's choices; `onpick` gets the chosen id.
#[component]
fn ChoicePicker(
    label: String,
    choices: Vec<TextGenChoiceView>,
    enabled: bool,
    onpick: EventHandler<String>,
) -> Element {
    let none_selected = !choices.iter().any(|c| c.selected);
    rsx! {
        label { class: "field-label", "{label}" }
        select {
            class: "select",
            aria_label: "{label}",
            disabled: !enabled,
            onchange: move |event| onpick.call(event.value()),
            if none_selected {
                option { value: "", selected: true, disabled: true, "Choose…" }
            }
            for choice in choices.iter() {
                option {
                    key: "{choice.id}",
                    value: "{choice.id}",
                    selected: choice.selected,
                    "{choice.label}"
                }
            }
        }
    }
}

/// Settings › Agents › Background text (plan 01a23a7f): which generator writes titles, branch
/// names and commit and PR text, its key, a test, and the recent generations. app-core's view
/// decides every word and what is enabled.
#[component]
fn TextGenSection(view: TextGenSettingsView) -> Element {
    let modes = view.modes.clone();
    let editable = view.disabled_reason.is_none() && !view.busy;
    rsx! {
        SettingsSection { title: view.title.clone(), padded: true,
            div { class: "title-row",
                Pill { label: view.status.clone(), tone: view.tone }
            }
            p { class: "para", "{view.explanation}" }
            Segmented {
                label: "Generator".to_owned(),
                items: view.modes.iter().map(|m| (m.label.clone(), m.selected)).collect::<Vec<_>>(),
                onpick: move |index: usize| {
                    if let Some(mode) = modes.get(index) {
                        textgen(TextGenInput::SetMode { mode: mode.id.clone() });
                    }
                },
            }
            if view.show_driver {
                ChoicePicker {
                    label: "Agent".to_owned(),
                    choices: view.drivers.clone(),
                    enabled: editable,
                    onpick: |driver| textgen(TextGenInput::SetDriver { driver }),
                }
            }
            if view.show_provider {
                ChoicePicker {
                    label: "Provider".to_owned(),
                    choices: view.providers.clone(),
                    enabled: editable,
                    onpick: |provider| textgen(TextGenInput::SetProvider { provider }),
                }
                label { class: "field-label", "Base URL" }
                input {
                    class: "field",
                    value: "{view.base_url}",
                    placeholder: "{view.base_url_placeholder}",
                    disabled: !editable,
                    oninput: |event| textgen(TextGenInput::SetBaseUrl { text: event.value() }),
                }
            }
            if view.show_model {
                label { class: "field-label", "Model" }
                input {
                    class: "field",
                    value: "{view.model}",
                    placeholder: "{view.model_placeholder}",
                    disabled: !editable,
                    oninput: |event| textgen(TextGenInput::SetModel { text: event.value() }),
                }
            }
            if view.show_provider {
                label { class: "field-label", "API key" }
                div { class: "caption", "{view.key_status}" }
                div { class: "actions",
                    input {
                        class: "field",
                        r#type: "password",
                        autocomplete: "off",
                        value: "{view.key}",
                        disabled: !editable,
                        oninput: |event| textgen(TextGenInput::SetKey { text: event.value() }),
                    }
                    ActionButton {
                        label: "Save key".to_owned(),
                        enabled: view.can_save_key,
                        reason: view.disabled_reason.clone(),
                        primary: false,
                        onclick: |()| textgen(TextGenInput::SaveKey),
                    }
                    ActionButton {
                        label: "Delete key".to_owned(),
                        enabled: view.can_clear_key,
                        reason: view.disabled_reason.clone(),
                        primary: false,
                        onclick: |()| textgen(TextGenInput::ClearKey),
                    }
                }
            }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            div { class: "actions",
                ActionButton {
                    label: if view.busy { "Saving…".to_owned() } else { "Save".to_owned() },
                    enabled: view.can_save,
                    reason: view.disabled_reason.clone(),
                    primary: true,
                    onclick: |()| textgen(TextGenInput::Save),
                }
                if view.dirty {
                    ActionButton {
                        label: "Revert".to_owned(),
                        enabled: !view.busy,
                        reason: None,
                        primary: false,
                        onclick: |()| textgen(TextGenInput::Revert),
                    }
                }
                ActionButton {
                    label: if view.testing { "Testing…".to_owned() } else { "Test".to_owned() },
                    enabled: view.can_test,
                    reason: view.disabled_reason.clone(),
                    primary: false,
                    onclick: |()| textgen(TextGenInput::Test),
                }
            }
            if let Some(test) = &view.test {
                Banner {
                    text: if test.detail.is_empty() {
                        test.text.clone()
                    } else {
                        format!("{} ({})", test.text, test.detail)
                    },
                    tone: if test.ok { Tone::Success } else { Tone::Danger },
                }
            }
            div { class: "field-label", "{view.recent_title}" }
            if view.recent.is_empty() {
                div { class: "caption", "{view.recent_empty}" }
            }
            for (index, row) in view.recent.iter().enumerate() {
                div { class: "agent-row", key: "{index}",
                    div { class: "title-row",
                        Pill {
                            label: row.kind_label.clone(),
                            tone: if row.ok { Tone::Neutral } else { Tone::Danger },
                        }
                        span { class: "muted", "{row.generator} · {row.elapsed} · {date_time(row.at_ms)}" }
                    }
                    pre { class: "code", "{row.text}" }
                }
            }
        }
    }
}

/// Settings › Agents › Local models (plan 22da6d99): the OpenAI-compatible endpoint the `local`
/// agent runs on (Ollama, LM Studio or custom), its optional key and a connection test. app-core's
/// view decides every word and what is enabled.
#[component]
fn LocalModelsSection(view: LocalModelsSettingsView) -> Element {
    let kinds = view.kinds.clone();
    let editable = view.disabled_reason.is_none() && !view.busy;
    rsx! {
        div { id: "{view.anchor}",
            SettingsSection { title: view.title.clone(), padded: true,
                div { class: "title-row",
                    Pill { label: view.status.clone(), tone: view.tone }
                }
                p { class: "para", "{view.explanation}" }
                Segmented {
                    label: "Server".to_owned(),
                    items: view.kinds.iter().map(|k| (k.label.clone(), k.selected)).collect::<Vec<_>>(),
                    onpick: move |index: usize| {
                        if let Some(kind) = kinds.get(index) {
                            local_models(LocalModelsInput::SetKind { kind: kind.id.clone() });
                        }
                    },
                }
                if view.show_endpoint {
                    label { class: "field-label", "Base URL" }
                    div { class: "actions",
                        input {
                            class: "field",
                            value: "{view.base_url}",
                            placeholder: "{view.base_url_placeholder}",
                            readonly: !view.base_url_editable,
                            disabled: !editable,
                            oninput: |event| local_models(LocalModelsInput::SetBaseUrl { text: event.value() }),
                        }
                        if view.can_override_url {
                            ActionButton {
                                label: "Edit URL".to_owned(),
                                enabled: editable,
                                reason: view.disabled_reason.clone(),
                                primary: false,
                                onclick: |()| local_models(LocalModelsInput::EditUrl),
                            }
                        }
                        if view.can_reset_url {
                            ActionButton {
                                label: "Use default".to_owned(),
                                enabled: editable,
                                reason: view.disabled_reason.clone(),
                                primary: false,
                                onclick: |()| local_models(LocalModelsInput::ResetUrl),
                            }
                        }
                    }
                    if let Some(error) = &view.url_error {
                        div { class: "caption", "{error}" }
                    }
                    label { class: "field-label", "API key (optional)" }
                    div { class: "caption", "{view.key_status}" }
                    div { class: "actions",
                        input {
                            class: "field",
                            r#type: "password",
                            autocomplete: "off",
                            placeholder: "Paste a key",
                            value: "{view.key}",
                            disabled: !editable,
                            oninput: |event| local_models(LocalModelsInput::SetKey { text: event.value() }),
                        }
                        ActionButton {
                            label: "Save key".to_owned(),
                            enabled: view.can_save_key,
                            reason: view.disabled_reason.clone(),
                            primary: false,
                            onclick: |()| local_models(LocalModelsInput::SaveKey),
                        }
                        ActionButton {
                            label: "Delete key".to_owned(),
                            enabled: view.can_clear_key,
                            reason: view.disabled_reason.clone(),
                            primary: false,
                            onclick: |()| local_models(LocalModelsInput::ClearKey),
                        }
                    }
                }
                if let Some(error) = &view.error {
                    Banner { text: error.clone(), tone: Tone::Danger }
                }
                div { class: "actions",
                    ActionButton {
                        label: if view.busy { "Saving…".to_owned() } else { "Save".to_owned() },
                        enabled: view.can_save,
                        reason: view.disabled_reason.clone(),
                        primary: true,
                        onclick: |()| local_models(LocalModelsInput::Save),
                    }
                    if view.dirty {
                        ActionButton {
                            label: "Revert".to_owned(),
                            enabled: !view.busy,
                            reason: None,
                            primary: false,
                            onclick: |()| local_models(LocalModelsInput::Revert),
                        }
                    }
                    if view.show_endpoint {
                        ActionButton {
                            label: if view.testing {
                                "Testing…".to_owned()
                            } else {
                                "Test connection".to_owned()
                            },
                            enabled: view.can_test,
                            reason: view.disabled_reason.clone(),
                            primary: false,
                            onclick: |()| local_models(LocalModelsInput::Test),
                        }
                    }
                }
                if let Some(progress) = &view.progress {
                    div { class: "caption", "{progress}" }
                }
                if let Some(test) = &view.test {
                    Banner {
                        text: if test.detail.is_empty() {
                            test.text.clone()
                        } else {
                            format!("{} ({})", test.text, test.detail)
                        },
                        tone: if test.ok { Tone::Success } else { Tone::Danger },
                    }
                    if let Some(models) = &test.models {
                        div { class: "caption", "{models}" }
                    }
                }
            }
        }
    }
}

/// Settings › Agents › the body of the Extra PATH folders section, whose heading the page draws:
/// the saved folders (add by typing a path, remove one) and the PATH agents run with. app-core's
/// view decides every word and whether editing is allowed.
#[component]
fn ExtraPathBlock(view: ExtraPathView) -> Element {
    let mut draft = use_signal(String::new);
    rsx! {
        div { class: "agent-row",
            div { class: "caption", "{view.explanation}" }
            if view.folders.is_empty() {
                div { class: "caption", "{view.empty_label}" }
            }
            for folder in view.folders.iter() {
                div { class: "actions", key: "{folder}",
                    pre { class: "code", "{folder}" }
                    ActionButton {
                        label: "Remove".to_owned(),
                        enabled: view.can_change,
                        reason: view.change_disabled_reason.clone(),
                        primary: false,
                        onclick: {
                            let folder = folder.clone();
                            move |()| send(Intent::RemoveExtraPath { folder: folder.clone() })
                        },
                    }
                }
            }
            if let Some(error) = &view.error {
                div { class: "composer-error", role: "alert", "{error}" }
            }
            div { class: "actions",
                input {
                    class: "field",
                    value: "{draft}",
                    disabled: !view.can_change,
                    placeholder: "/opt/homebrew/bin",
                    oninput: move |event| draft.set(event.value()),
                }
                ActionButton {
                    label: "Add".to_owned(),
                    enabled: view.can_change && !draft().trim().is_empty(),
                    reason: view.change_disabled_reason.clone(),
                    primary: false,
                    onclick: move |()| {
                        send(Intent::AddExtraPath { folder: draft() });
                        draft.set(String::new());
                    },
                }
            }
            pre { class: "code", "{view.effective}" }
        }
    }
}

/// Settings › Dictation: the speech model, the button that downloads it, and how dictation has been
/// used. app-core's view decides every word; later dictation settings become more rows here.
#[component]
fn DictationSection(view: DictationSettingsView) -> Element {
    let downloading = view.model.status == DictationModelStatus::Downloading;
    rsx! {
        div { id: "{view.anchor}",
            SettingsSection { title: view.title.clone(),
                if let Some(note) = &view.unavailable_note {
                    div { class: "ws-row",
                        div { class: "ws-row-text",
                            div { class: "ws-row-desc", "{note}" }
                        }
                    }
                } else {
                    div { class: "ws-row",
                        div { class: "ws-row-text",
                            div { class: "ws-row-title", "{view.model_title}" }
                            if let Some(language) = &view.language {
                                div { class: "ws-row-desc", "{language}" }
                            }
                            if let Some(detail) = &view.detail {
                                if view.model.status == DictationModelStatus::Failed {
                                    div { class: "ws-error", role: "alert", "{detail}" }
                                } else {
                                    div { class: "ws-row-desc", "{detail}" }
                                }
                            }
                            if downloading && let Some(percent) = view.model.percent {
                                Progress { value: f32::from(percent) / 100.0, tone: None }
                            }
                        }
                        div { class: "ws-row-control ws-row-actions",
                            Pill { label: view.status_label.clone(), tone: view.status_tone }
                            if let Some(action) = view.action_label.clone() {
                                ActionButton {
                                    label: action,
                                    enabled: true,
                                    reason: None,
                                    primary: true,
                                    onclick: move |()| send(Intent::InstallDictationModel),
                                }
                            }
                        }
                    }
                }
                if let Some(usage) = &view.usage {
                    div { class: "ws-row",
                        div { class: "ws-row-text",
                            div { class: "ws-row-title", "Usage" }
                            div { class: "ws-row-desc", "{usage}" }
                        }
                    }
                }
            }
        }
    }
}

/// The allowed sites of the Browser section: the saved hosts (each removable), a box to add one, and
/// the line that says an empty list allows any site. app-core's view decides every word.
#[component]
fn BrowserSites(view: BrowserSitesView) -> Element {
    let mut draft = use_signal(String::new);
    rsx! {
        div { id: "browser-sites", class: "agent-row",
            div { class: "ws-row-title", "{view.label}" }
            div { class: "caption", "{view.description}" }
            if view.sites.is_empty() {
                div { class: "caption", "{view.empty_note}" }
            }
            for site in view.sites.iter() {
                div { class: "actions", key: "{site}",
                    pre { class: "code", "{site}" }
                    ActionButton {
                        label: view.remove_label.clone(),
                        enabled: view.can_edit,
                        reason: view.disabled_reason.clone(),
                        primary: false,
                        onclick: {
                            let site = site.clone();
                            move |()| browser(BrowserInput::SiteRemoved { site: site.clone() })
                        },
                    }
                }
            }
            if let Some(error) = &view.error {
                div { class: "composer-error", role: "alert", "{error}" }
            }
            div { class: "actions",
                input {
                    class: "field",
                    value: "{draft}",
                    disabled: !view.can_edit,
                    placeholder: "{view.placeholder}",
                    oninput: move |event| draft.set(event.value()),
                    onkeydown: move |event| {
                        if event.key() == Key::Enter && !draft().trim().is_empty() {
                            browser(BrowserInput::SiteAdded { text: draft() });
                            draft.set(String::new());
                        }
                    },
                }
                ActionButton {
                    label: view.add_label.clone(),
                    enabled: view.can_edit && !draft().trim().is_empty(),
                    reason: view.disabled_reason.clone(),
                    primary: false,
                    onclick: move |()| {
                        browser(BrowserInput::SiteAdded { text: draft() });
                        draft.set(String::new());
                    },
                }
            }
        }
    }
}

/// The Browser section (plan 01a25310): the profile folder, in the style of the folder rows above it,
/// the button that opens the profile in a visible window to sign in, and "Clear profile", which asks first.
#[component]
fn BrowserSection(view: BrowserSettingsView) -> Element {
    let clear_tip = if view.can_clear {
        String::new()
    } else {
        view.clear_disabled_reason.clone().unwrap_or_default()
    };
    rsx! {
        div { id: "{view.anchor}", class: "ws-page",
            SettingsSection { title: view.title.clone(),
                div { class: "ws-note", "{view.explanation}" }
                TextRow {
                    view: view.location.clone(),
                    oncommit: |text| browser(BrowserInput::LocationCommitted { text }),
                    onreset: |_| browser(BrowserInput::ResetLocation),
                }
                BrowserSites { view: view.sites.clone() }
                PlainRow {
                    id: "browser-sign-in".to_owned(),
                    label: "Sign in".to_owned(),
                    description: format!("{}: {}", view.status_label, view.detail),
                    ActionButton {
                        label: if view.busy { "Working…".to_owned() } else { view.open_label.clone() },
                        enabled: view.can_open,
                        reason: view.open_disabled_reason.clone(),
                        primary: false,
                        onclick: |()| browser(BrowserInput::Open),
                    }
                }
                PlainRow {
                    id: "browser-clear".to_owned(),
                    label: "Clear profile".to_owned(),
                    description: "Signs you out of every site in the browser profile.".to_owned(),
                    div { class: "action",
                        button {
                            class: "btn danger",
                            disabled: !view.can_clear,
                            title: "{clear_tip}",
                            onclick: |_| browser(BrowserInput::RequestClear),
                            "{view.clear_label}"
                        }
                        if !view.can_clear && let Some(reason) = &view.clear_disabled_reason {
                            div { class: "caption", "{reason}" }
                        }
                    }
                }
            }
            if let Some(notice) = &view.notice {
                div { class: "subtitle", "{notice}" }
            }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            if let Some(confirm) = &view.confirm_clear {
                Modal {
                    title: confirm.heading.clone(),
                    small: true,
                    onclose: |()| browser(BrowserInput::CancelClear),
                    footer: rsx! {
                        button { class: "btn", onclick: |_| browser(BrowserInput::CancelClear), "{confirm.cancel_label}" }
                        button {
                            class: "btn danger",
                            onclick: |_| browser(BrowserInput::ConfirmClear),
                            "{confirm.confirm_label}"
                        }
                    },
                    p { class: "para", "{confirm.message}" }
                }
            }
        }
    }
}

/// The Worktrees section (OT plan 4ae66d2c): scope bar, then Creation, Branches and Cleanup cards.
#[component]
fn WorktreesSection(view: WorktreeSettingsView) -> Element {
    let reset = |field: WorktreeField| worktrees(WorktreeInput::ResetField { field });
    let advanced = |group: WorktreeGroup| worktrees(WorktreeInput::ToggleAdvanced { group });
    rsx! {
        div { class: "ws-page",
            ScopeBar {
                label: view.scope_label.clone(),
                groups: view.scope_groups.clone(),
                selected_label: view.scope_selected_label.clone(),
                enabled: view.scope_enabled,
                onchange: |repository_id| worktrees(WorktreeInput::ScopeChanged { repository_id }),
            }
            if let Some(reason) = &view.disabled_reason {
                div { class: "subtitle", "{reason}" }
            }
            if view.busy {
                div { class: "subtitle", "Saving…" }
            }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            if let Some(message) = &view.empty_message {
                div { class: "subtitle", "{message}" }
            } else {
                if let Some(commands) = &view.commands {
                    WorktreeCommands { view: commands.clone() }
                }
                SettingsSection { title: view.creation_heading.clone(),
                    TextRow {
                        view: view.location.clone(),
                        oncommit: |text| worktrees(WorktreeInput::LocationCommitted { text }),
                        onreset: reset,
                    }
                    if let Some(repositories) = &view.repositories_location {
                        TextRow {
                            view: repositories.clone(),
                            oncommit: |text| worktrees(WorktreeInput::RepositoriesLocationCommitted { text }),
                            onreset: reset,
                        }
                    }
                    ToggleRow {
                        view: view.start_from_remote.clone(),
                        onchange: |on| worktrees(WorktreeInput::StartFromRemoteToggled { on }),
                        onreset: reset,
                    }
                    AdvancedRow { view: view.creation_advanced.clone(), ontoggle: advanced,
                        ChoiceRow {
                            view: view.submodules.clone(),
                            onchange: |value| worktrees(WorktreeInput::SubmodulesChosen { value }),
                            onreset: reset,
                        }
                    }
                }
                SettingsSection { title: view.branches_heading.clone(),
                    ChoiceRow {
                        view: view.branch_naming.clone(),
                        onchange: |value| worktrees(WorktreeInput::BranchNamingChosen { value }),
                        onreset: reset,
                    }
                    TextRow {
                        view: view.branch_prefix.clone(),
                        oncommit: |text| worktrees(WorktreeInput::BranchPrefixCommitted { text }),
                        onreset: reset,
                    }
                }
                SettingsSection { title: view.cleanup_heading.clone(),
                    div { class: "ws-note", "{view.cleanup_note}" }
                    ToggleRow {
                        view: view.delete_with_deleted.clone(),
                        onchange: |on| worktrees(WorktreeInput::DeleteWithDeletedToggled { on }),
                        onreset: reset,
                    }
                    ToggleRow {
                        view: view.delete_merged.clone(),
                        onchange: |on| worktrees(WorktreeInput::DeleteMergedToggled { on }),
                        onreset: reset,
                    }
                    InactiveRow {
                        view: view.inactive.clone(),
                        ontoggle: |on| worktrees(WorktreeInput::InactiveToggled { on }),
                        oncommit_days: |days| worktrees(WorktreeInput::InactiveDaysCommitted { days }),
                        onreset: reset,
                    }
                    AdvancedRow { view: view.cleanup_advanced.clone(), ontoggle: advanced,
                        ToggleRow {
                            view: view.delete_merged_branches.clone(),
                            onchange: |on| worktrees(WorktreeInput::DeleteMergedBranchesToggled { on }),
                            onreset: reset,
                        }
                        ToggleRow {
                            view: view.dry_run.clone(),
                            onchange: |on| worktrees(WorktreeInput::DryRunToggled { on }),
                            onreset: reset,
                        }
                    }
                }
                PreviewBlock { view: view.clone() }
            }
        }
    }
}

/// A repository's own worktree commands from `.openthrottle/worktree.json` (OT plan a2a61f62): the
/// exact text each runs, whether it is approved, and Approve or Revoke. A command never runs until
/// the user approved this text; a file that changed since needs approving again.
#[component]
fn WorktreeCommands(view: WorktreeCommandsView) -> Element {
    rsx! {
        SettingsSection { title: view.heading.clone(),
            div { class: "ws-note", "{view.description}" }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            if let Some(message) = &view.empty_message {
                div { class: "ws-note", "{message}" }
            }
            for row in view.rows.iter().cloned() {
                {
                    let (approve_kind, revoke_kind) = (row.kind.clone(), row.kind.clone());
                    let tip = row.disabled_reason.clone().unwrap_or_default();
                    rsx! {
                        div { key: "{row.kind}", class: "ws-row ws-command",
                            div { class: "ws-row-text",
                                div { class: "ws-row-title",
                                    "{row.label}"
                                    Pill { label: row.status_label.clone(), tone: row.tone }
                                }
                                div { class: "ws-row-desc", "{row.description}" }
                                pre { class: "code", aria_label: "{row.label}", "{row.command}" }
                            }
                            div { class: "ws-row-control ws-row-actions",
                                if row.approved {
                                    button {
                                        class: "btn",
                                        disabled: !row.can_revoke || row.busy,
                                        title: "{tip}",
                                        aria_label: "Revoke approval of the {row.label}",
                                        onclick: move |_| worktrees(WorktreeInput::RevokeCommand { kind: revoke_kind.clone() }),
                                        "Revoke"
                                    }
                                } else {
                                    button {
                                        class: "btn primary",
                                        disabled: !row.can_approve || row.busy,
                                        title: "{tip}",
                                        aria_label: "Approve the {row.label}",
                                        onclick: move |_| worktrees(WorktreeInput::ApproveCommand { kind: approve_kind.clone() }),
                                        "Approve"
                                    }
                                }
                            }
                        }
                    }
                }
            }
            for warning in view.warnings.iter() {
                div { class: "ws-note warn", "{warning}" }
            }
        }
    }
}

/// The worktrees scheduled runs left, by schedule: size, run, state, and removing them. Removing
/// one with uncommitted or unpushed work asks in its row first.
#[component]
fn ScheduledWorktreesSection(view: ScheduledWorktreesView) -> Element {
    rsx! {
        h3 { class: "ws-heading", "{view.title}" }
        div { class: "ws-page",
            div { class: "ws-note", "{view.note}" }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            if let Some(notice) = &view.notice {
                Banner { text: notice.clone(), tone: Tone::Success }
            }
            div { class: "actions",
                ActionButton {
                    label: "Refresh".to_owned(),
                    enabled: !view.loading,
                    reason: view.disabled_reason.clone(),
                    primary: false,
                    onclick: |()| scheduled(ScheduledWorktreeInput::Refresh),
                }
                ActionButton {
                    label: view.remove_clean_label.clone(),
                    enabled: view.can_remove_clean,
                    reason: view.disabled_reason.clone(),
                    primary: false,
                    onclick: |()| scheduled(ScheduledWorktreeInput::RemoveClean),
                }
                ActionButton {
                    label: view.prune_label.clone(),
                    enabled: view.can_prune,
                    reason: view.disabled_reason.clone(),
                    primary: false,
                    onclick: |()| scheduled(ScheduledWorktreeInput::PruneBranches),
                }
            }
            if view.busy {
                div { class: "subtitle", "Working…" }
            }
            if let Some(summary) = &view.summary {
                div { class: "ws-preview-summary", "{summary}" }
            }
            if let Some(message) = &view.empty_message {
                div { class: "subtitle", "{message}" }
            }
            for group in view.groups.iter() {
                section { key: "{group.schedule_id}", class: "ws-section",
                    h4 { class: "ws-subheading", "{group.title}" }
                    div { class: "subtitle", "{group.subtitle}" }
                    div { class: "ws-card",
                        for row in group.rows.iter() {
                            ScheduledWorktreeRow { key: "{row.checkout_id}", row: row.clone() }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ScheduledWorktreeRow(row: ot_app_core::ScheduledWorktreeRowView) -> Element {
    let remove_id = row.checkout_id.clone();
    let confirm_id = row.checkout_id.clone();
    rsx! {
        div { class: "ws-row",
            div { class: "ws-row-text",
                div { class: "ws-row-title", "{row.title}" }
                div { class: "ws-row-desc", "{row.repository} · {row.path}" }
                div { class: "ws-row-desc",
                    "Run {date_time(row.run_at_ms)} · {row.run_status_label} · {row.size_label}"
                }
                if let Some(message) = &row.confirm_message {
                    Banner { text: message.clone(), tone: Tone::Warning }
                }
            }
            div { class: "ws-row-control",
                Pill { label: row.state_label.clone(), tone: row.state_tone }
                if row.confirming {
                    button {
                        class: "btn danger",
                        onclick: move |_| {
                            scheduled(ScheduledWorktreeInput::Confirm {
                                checkout_id: confirm_id.clone(),
                            });
                        },
                        "{row.confirm_label}"
                    }
                    button {
                        class: "btn",
                        onclick: |_| scheduled(ScheduledWorktreeInput::CancelConfirm),
                        "Cancel"
                    }
                } else {
                    button {
                        class: "btn",
                        disabled: !row.can_remove,
                        title: row.remove_disabled_reason.clone().unwrap_or_default(),
                        onclick: move |_| {
                            scheduled(ScheduledWorktreeInput::Remove {
                                checkout_id: remove_id.clone(),
                            });
                        },
                        "{row.remove_label}"
                    }
                }
            }
        }
    }
}

/// "Preview cleanup", "Clean up now", their results, "Recent cleanup" and "Reset this scope".
#[component]
fn PreviewBlock(view: WorktreeSettingsView) -> Element {
    let preview = &view.preview;
    let clean_now = &view.clean_now;
    let log = &view.cleanup_log;
    rsx! {
        div { class: "ws-preview",
            div { class: "actions",
                ActionButton {
                    label: preview.button_label.clone(),
                    enabled: preview.can_run,
                    reason: view.disabled_reason.clone(),
                    primary: false,
                    onclick: |()| worktrees(WorktreeInput::PreviewCleanup),
                }
                ActionButton {
                    label: clean_now.button_label.clone(),
                    enabled: clean_now.can_run,
                    reason: view.disabled_reason.clone(),
                    primary: false,
                    onclick: |()| worktrees(WorktreeInput::CleanUpNow),
                }
                if view.can_reset_scope {
                    ActionButton {
                        label: view.reset_scope_label.clone(),
                        enabled: view.can_change,
                        reason: Some(view.reset_scope_description.clone()),
                        primary: false,
                        onclick: |()| worktrees(WorktreeInput::ResetScope),
                    }
                }
            }
            if preview.running || clean_now.running {
                div { class: "subtitle", "Working…" }
            }
            if let Some(error) = &preview.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            if let Some(error) = &clean_now.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            if let Some(summary) = &clean_now.summary {
                div { class: "ws-preview-summary", "{summary}" }
            }
            if let Some(summary) = &preview.summary {
                div { class: "ws-preview-summary", "{summary}" }
            }
            if !preview.rows.is_empty() {
                div { class: "ws-card",
                    for (index, row) in preview.rows.iter().enumerate() {
                        div { key: "{index}", class: "ws-row",
                            div { class: "ws-row-text",
                                div { class: "ws-row-title", "{row.path}" }
                                if let Some(branch) = &row.branch {
                                    div { class: "ws-row-desc", "{branch}" }
                                }
                                div { class: "ws-row-desc", "{row.policy_label}: {row.reason}" }
                            }
                            div { class: "ws-row-control",
                                Pill { label: row.action_label.clone(), tone: row.tone }
                            }
                        }
                    }
                }
            }
            div { class: "ws-row-title", "{log.heading}" }
            if let Some(error) = &log.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            if log.rows.is_empty() {
                if log.loading {
                    div { class: "subtitle", "Working…" }
                } else {
                    div { class: "subtitle", "{log.empty_label}" }
                }
            } else {
                div { class: "ws-card",
                    for (index, row) in log.rows.iter().enumerate() {
                        div { key: "{index}", class: "ws-row",
                            div { class: "ws-row-text",
                                div { class: "ws-row-title", "{row.path}" }
                                if let Some(branch) = &row.branch {
                                    div { class: "ws-row-desc", "{branch}" }
                                }
                                div { class: "ws-row-desc", "{row.policy_label}: {row.reason}" }
                                div { class: "ws-row-desc", "{row.when_label}" }
                            }
                            div { class: "ws-row-control",
                                Pill { label: row.action_label.clone(), tone: row.tone }
                            }
                        }
                    }
                }
            }
            if log.can_load_more || (log.loading && !log.rows.is_empty()) {
                div { class: "actions",
                    ActionButton {
                        label: log.load_more_label.clone(),
                        enabled: log.can_load_more,
                        reason: view.disabled_reason.clone(),
                        primary: false,
                        onclick: |()| worktrees(WorktreeInput::LoadMoreCleanupLog),
                    }
                }
            }
            if view.can_reset_scope {
                div { class: "subtitle", "{view.reset_scope_description}" }
            }
        }
    }
}

/// One agent CLI: its version, whether it can run, and the account a run on it would bill.
#[component]
fn AgentRow(agent: AgentRowView) -> Element {
    rsx! {
        div { class: "agent-row",
            div { class: "title-row",
                strong { "{agent.name}" }
                if let Some(version) = &agent.version {
                    span { class: "muted", "{version}" }
                }
                Pill { label: agent.status_label.clone(), tone: agent.tone }
            }
            if let Some(account) = &agent.account {
                div { class: "caption", "Billed to {account}" }
            } else if let Some(note) = &agent.account_note {
                div { class: "caption", "{note}" }
            }
            if let Some(fix) = &agent.fix {
                div { class: "caption warn", "{fix}" }
            }
            if let Some(install) = &agent.install {
                div { class: "install",
                    button {
                        class: "link",
                        r#type: "button",
                        title: "{install.url}",
                        onclick: {
                            let url = install.url.clone();
                            move |_| open_url(&url)
                        },
                        "{install.link_label}"
                    }
                    for command in install.commands.iter() {
                        div { key: "{command}", class: "install-command",
                            code { class: "mono", "{command}" }
                            button {
                                class: "link",
                                r#type: "button",
                                onclick: {
                                    let command = command.clone();
                                    move |_| copy(&command, "command")
                                },
                                "{install.copy_label}"
                            }
                        }
                    }
                    div { class: "caption", "{install.refresh_hint}" }
                }
            }
        }
    }
}

/// Settings › Composer: the live Markdown editor's switch.
#[component]
fn ComposerSection(on: bool, label: String, description: String) -> Element {
    rsx! {
        SettingsSection { title: "Composer".to_owned(), padded: true,
            div { class: "ws-row",
                div { class: "ws-row-text",
                    div { id: "composer-live-markdown-title", class: "ws-row-title", "{label}" }
                    div { id: "composer-live-markdown-desc", class: "ws-row-desc", "{description}" }
                }
                input {
                    r#type: "checkbox",
                    role: "switch",
                    class: "ws-switch",
                    checked: on,
                    aria_checked: if on { "true" } else { "false" },
                    aria_labelledby: "composer-live-markdown-title",
                    aria_describedby: "composer-live-markdown-desc",
                    onchange: move |event| send(Intent::SetLiveMarkdown { enabled: event.checked() }),
                }
            }
        }
    }
}

/// Appearance: the color scheme, palette, accent, fonts and text size, with a small live preview.
/// Everything applies at once: the page root and the sandboxed frames follow
/// [`crate::use_appearance`]'s signal, the text size follows [`crate::use_text_scale`]'s.
#[component]
fn AppearancePage() -> Element {
    let (Some(appearance), Some(scale)) = (
        try_use_context::<Signal<AppearancePrefs>>(),
        try_use_context::<Signal<TextScale>>(),
    ) else {
        return rsx! {};
    };
    let prefs = appearance();
    let page = prefs.page(scale());
    // The accent picker shows the colour the palette would use in the scheme the page is in now.
    let accent_default = if prefs.scheme == AppearanceScheme::Dark {
        page.accent_default_dark.clone()
    } else {
        page.accent_default_light.clone()
    };
    let accent_value = page.accent.clone().unwrap_or(accent_default);
    rsx! {
        div { class: "ws-page",
            AppearancePreview {}
            div { class: "ws-card",
                PlainRow {
                    id: "ap-scheme",
                    label: page.scheme_label.clone(),
                    description: page.scheme_help.clone(),
                    div { class: "segmented", role: "group", aria_labelledby: "ap-scheme-title",
                        for choice in page.scheme.iter() {
                            {
                                let scheme = choice.scheme;
                                rsx! {
                                    button {
                                        key: "{choice.label}",
                                        r#type: "button",
                                        class: if choice.selected { "seg selected" } else { "seg" },
                                        aria_pressed: "{choice.selected}",
                                        onclick: move |_| update(appearance, |p| p.with_scheme(scheme)),
                                        "{choice.label}"
                                    }
                                }
                            }
                        }
                    }
                }
                PlainRow {
                    id: "ap-palette",
                    label: page.palette_label.clone(),
                    description: page.palette_help.clone(),
                    div { class: "ap-swatches", role: "group", aria_labelledby: "ap-palette-title",
                        for swatch in page.palettes.iter() {
                            Swatch {
                                key: "{swatch.id}",
                                id: swatch.id.clone(),
                                label: swatch.label.clone(),
                                selected: swatch.selected,
                                light: swatch.light.clone(),
                                dark: swatch.dark.clone(),
                                onchoose: move |id: String| update(appearance, |p| p.with_palette(&id)),
                            }
                        }
                    }
                }
                PlainRow {
                    id: "ap-accent",
                    label: page.accent_label.clone(),
                    description: page.accent_help.clone(),
                    reset_label: page.can_reset_accent.then(|| "Reset".to_owned()),
                    onreset: move |()| update(appearance, |p| p.with_accent(None)),
                    input {
                        r#type: "color",
                        class: "ap-color",
                        value: "{accent_value}",
                        aria_labelledby: "ap-accent-title",
                        aria_describedby: "ap-accent-desc",
                        onchange: move |event| {
                            let hex = event.value().to_ascii_uppercase();
                            update(appearance, |p| p.with_accent(Some(hex)));
                        },
                    }
                }
            }
            div { class: "ws-card",
                FontRow {
                    id: "ap-ui-font",
                    row: page.ui_font.clone(),
                    onchoose: move |pick: FontPick| update(appearance, |p| p.with_ui_font(pick.font_choice())),
                }
                FontRow {
                    id: "ap-mono-font",
                    row: page.mono_font.clone(),
                    onchoose: move |pick: FontPick| update(appearance, |p| p.with_mono_font(pick.font_choice())),
                }
                PlainRow {
                    id: "ap-text-size",
                    label: page.text_size_label.clone(),
                    description: page.text_size_help.clone(),
                    reset_label: (!page.text_size_is_default).then(|| "Reset".to_owned()),
                    onreset: move |()| zoom(scale, TextZoom::Reset),
                    div { class: "ws-inline", role: "group", aria_labelledby: "ap-text-size-title",
                        button {
                            r#type: "button",
                            class: "btn",
                            aria_label: "Decrease text size",
                            disabled: !page.can_decrease_text,
                            onclick: move |_| zoom(scale, TextZoom::Decrease),
                            "\u{2212}"
                        }
                        span { class: "ap-percent", "{page.text_size_percent}%" }
                        button {
                            r#type: "button",
                            class: "btn",
                            aria_label: "Increase text size",
                            disabled: !page.can_increase_text,
                            onclick: move |_| zoom(scale, TextZoom::Increase),
                            "+"
                        }
                    }
                }
            }
            TerminalAppearanceSection {}
        }
    }
}

/// Settings › General › Terminal: the shell the integrated terminal runs and its arguments (the
/// daemon's settings).
#[component]
fn ShellSection(view: TerminalSettingsView) -> Element {
    rsx! {
        SettingsSection { title: view.title.clone(),
            if let Some(error) = &view.load_error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            ShellRow {
                id: "tm-shell",
                row: view.shell.clone(),
                enabled: view.can_change,
                disabled_reason: view.change_disabled_reason.clone(),
                oninput: move |text| terminal_settings(TerminalSettingsInput::SetShell { text }),
                onsave: move |()| terminal_settings(TerminalSettingsInput::SaveShell),
                onreset: move |()| terminal_settings(TerminalSettingsInput::UseLoginShell),
            }
            ShellRow {
                id: "tm-args",
                row: view.args.clone(),
                enabled: view.can_change,
                disabled_reason: view.change_disabled_reason.clone(),
                oninput: move |text| terminal_settings(TerminalSettingsInput::SetArgs { text }),
                onsave: move |()| terminal_settings(TerminalSettingsInput::SaveArgs),
                onreset: move |()| terminal_settings(TerminalSettingsInput::UseDefaultArgs),
            }
            div { class: "ws-row-desc tm-note", "{view.explanation}" }
        }
    }
}

/// Settings › Appearance › Terminal: the terminal's font, size and theme (this device's appearance
/// prefs).
#[component]
fn TerminalAppearanceSection() -> Element {
    let Some(appearance) = try_use_context::<Signal<AppearancePrefs>>() else {
        return rsx! {};
    };
    let page = appearance().terminal_page();
    let default_size = i64::from(page.default_font_size);
    let size = i64::from(page.font_size);
    rsx! {
        SettingsSection { title: page.title.clone(),
            FontRow {
                id: "tm-font",
                row: page.font.clone(),
                onchoose: move |pick: FontPick| update(appearance, |p| p.with_terminal_font(pick.terminal_font())),
            }
            PlainRow {
                id: "tm-size",
                label: page.size_label.clone(),
                description: page.size_help.clone(),
                reset_label: (!page.size_is_default).then(|| "Reset".to_owned()),
                onreset: move |()| update(appearance, |p| p.with_terminal_font_size(default_size)),
                div { class: "ws-inline", role: "group", aria_labelledby: "tm-size-title",
                    button {
                        r#type: "button",
                        class: "btn",
                        aria_label: "Smaller terminal text",
                        disabled: !page.can_decrease_size,
                        onclick: move |_| update(appearance, |p| p.with_terminal_font_size(size - 1)),
                        "\u{2212}"
                    }
                    span { class: "ap-percent", "{page.font_size} pt" }
                    button {
                        r#type: "button",
                        class: "btn",
                        aria_label: "Larger terminal text",
                        disabled: !page.can_increase_size,
                        onclick: move |_| update(appearance, |p| p.with_terminal_font_size(size + 1)),
                        "+"
                    }
                }
            }
            PlainRow {
                id: "tm-theme",
                label: page.theme_label.clone(),
                description: page.theme_help.clone(),
                div { class: "ap-swatches", role: "group", aria_labelledby: "tm-theme-title",
                    for theme in page.themes.iter() {
                        Swatch {
                            key: "{theme.id}",
                            id: theme.id.clone(),
                            label: theme.label.clone(),
                            selected: theme.selected,
                            light: theme.light.clone(),
                            dark: theme.dark.clone(),
                            onchoose: move |id: String| update(appearance, |p| p.with_terminal_theme(&id)),
                        }
                    }
                }
            }
        }
    }
}

/// A shell setting: a text box edited as a draft, "Save", and a reset to the default, with the
/// daemon's refusal under it.
#[component]
fn ShellRow(
    id: String,
    row: TerminalShellRowView,
    enabled: bool,
    disabled_reason: Option<String>,
    oninput: EventHandler<String>,
    onsave: EventHandler<()>,
    onreset: EventHandler<()>,
) -> Element {
    let title_id = format!("{id}-title");
    let desc_id = format!("{id}-desc");
    let error_id = format!("{id}-error");
    let described = if row.error.is_some() {
        format!("{desc_id} {error_id}")
    } else {
        desc_id.clone()
    };
    let can_save = row.can_save;
    let tooltip = disabled_reason.unwrap_or_default();
    rsx! {
        div { class: if enabled { "ws-row" } else { "ws-row disabled" }, "data-row": "{id}",
            div { class: "ws-row-text",
                div { id: "{title_id}", class: "ws-row-title", "{row.label}" }
                div { id: "{desc_id}", class: "ws-row-desc", "{row.help}" }
                div { class: "ws-row-meta",
                    span { class: "ws-source", "{row.current}" }
                    if row.can_reset {
                        button {
                            r#type: "button",
                            class: "ws-reset",
                            aria_describedby: "{title_id}",
                            onclick: move |_| onreset.call(()),
                            "{row.reset_label}"
                        }
                    }
                }
                if let Some(error) = &row.error {
                    div { id: "{error_id}", class: "ws-error", role: "alert", "{error}" }
                }
            }
            div { class: "ws-row-control",
                div { class: "ws-inline",
                    input {
                        r#type: "text",
                        class: "field ws-input mono",
                        value: "{row.draft}",
                        placeholder: "{row.placeholder}",
                        spellcheck: false,
                        autocomplete: "off",
                        title: "{tooltip}",
                        aria_labelledby: "{title_id}",
                        aria_describedby: "{described}",
                        aria_invalid: row.error.is_some(),
                        disabled: !enabled || row.busy,
                        oninput: move |event| oninput.call(event.value()),
                        onkeydown: move |event| {
                            if event.key() == Key::Enter && can_save {
                                onsave.call(());
                            }
                        },
                    }
                    button {
                        r#type: "button",
                        class: "btn",
                        disabled: !row.can_save,
                        onclick: move |_| onsave.call(()),
                        if row.busy { "Saving…" } else { "Save" }
                    }
                }
            }
        }
    }
}

/// A few lines drawn in the live tokens, so a change shows here as it is made.
#[component]
fn AppearancePreview() -> Element {
    rsx! {
        div { class: "ap-preview", role: "img", aria_label: "Preview of the chosen appearance",
            div { class: "ap-preview-title", "Preview" }
            div { class: "ap-preview-body", "The quick brown fox jumps over the lazy dog." }
            code { class: "mono", "cargo xtask ci --fast" }
            div { class: "ap-preview-pills",
                span { class: "ap-preview-pill", "Active" }
                span { class: "ap-preview-pill ok", "Passed" }
            }
        }
    }
}

/// One palette or terminal theme as a button: its name under a strip of its colours, light and dark
/// (the stylesheet shows the half that matches the scheme in force). The first colour is the
/// strip's background, the rest its dots.
#[component]
fn Swatch(
    id: String,
    label: String,
    selected: bool,
    light: Vec<String>,
    dark: Vec<String>,
    onchoose: EventHandler<String>,
) -> Element {
    let chips = |colors: &[String], class: &'static str| {
        let frame = colors
            .first()
            .map(|background| format!("background: {background};"))
            .unwrap_or_default();
        let dots: Vec<String> = colors.iter().skip(1).cloned().collect();
        rsx! {
            span { class: "ap-chips {class}", style: "{frame}", aria_hidden: "true",
                for (index, color) in dots.into_iter().enumerate() {
                    span { key: "{index}", class: "ap-chip", style: "background: {color};" }
                }
            }
        }
    };
    rsx! {
        button {
            r#type: "button",
            class: if selected { "ap-swatch selected" } else { "ap-swatch" },
            aria_pressed: "{selected}",
            onclick: move |_| onchoose.call(id.clone()),
            {chips(&light, "light")}
            {chips(&dark, "dark")}
            span { class: "ap-swatch-label", "{label}" }
        }
    }
}

/// What a font row picked: a preset by its stored id, or a typed custom family.
#[derive(Clone, Debug, PartialEq)]
enum FontPick {
    Preset(String),
    Custom(String),
}

impl FontPick {
    fn font_choice(self) -> FontChoice {
        match self {
            Self::Preset(id) => FontChoice::from_stored(&id),
            Self::Custom(name) => FontChoice::custom(&name),
        }
    }

    fn terminal_font(self) -> TerminalFont {
        match self {
            Self::Preset(id) => TerminalFont::from_stored(&id),
            Self::Custom(name) => TerminalFont::custom(&name),
        }
    }
}

/// A font row: a select of the presets and Custom, and, once Custom is chosen, a box for the
/// family name that commits on blur or Enter.
#[component]
fn FontRow(id: String, row: FontRowView, onchoose: EventHandler<FontPick>) -> Element {
    // Custom with no name yet is still "System" in the prefs; keep the box open until a preset
    // is picked.
    let mut custom_open = use_signal(|| false);
    let custom_selected = row.choices.iter().any(|c| c.selected && c.custom);
    let open = custom_open() || custom_selected;
    let shown = if open {
        "custom".to_owned()
    } else {
        row.choices
            .iter()
            .find(|c| c.selected)
            .map(|c| c.id.clone())
            .unwrap_or_default()
    };
    let name = row.custom_name.clone();
    let mut draft = use_signal(|| name.clone());
    use_effect(use_reactive!(|name| draft.set(name)));
    let commit = move || {
        let text = draft.peek().clone();
        onchoose.call(FontPick::Custom(text));
    };
    let title_id = format!("{id}-title");
    let desc_id = format!("{id}-desc");
    rsx! {
        PlainRow {
            id: id.clone(),
            label: row.label.clone(),
            description: row.help.clone(),
            div { class: "ap-stack",
                span { class: "ws-select",
                    select {
                        aria_labelledby: "{title_id}",
                        aria_describedby: "{desc_id}",
                        onchange: move |event| {
                            let value = event.value();
                            if value == "custom" {
                                custom_open.set(true);
                            } else {
                                custom_open.set(false);
                                onchoose.call(FontPick::Preset(value));
                            }
                        },
                        for choice in row.choices.iter() {
                            option {
                                key: "{choice.id}",
                                value: "{choice.id}",
                                selected: choice.id == shown,
                                "{choice.label}"
                            }
                        }
                    }
                    crate::settings_rows::Chevron { down: true }
                }
                if open {
                    input {
                        r#type: "text",
                        class: "field ws-input",
                        value: "{draft}",
                        placeholder: "{row.custom_placeholder}",
                        spellcheck: false,
                        autocomplete: "off",
                        aria_label: "{row.label}",
                        aria_describedby: "{id}-custom-help",
                        oninput: move |event| draft.set(event.value()),
                        onblur: move |_| commit(),
                        onkeydown: move |event| {
                            if event.key() == Key::Enter {
                                commit();
                            }
                        },
                    }
                    span { id: "{id}-custom-help", class: "ws-row-desc", "{row.custom_help}" }
                }
            }
        }
    }
}
