//! Settings, one page at a time (app-core's `SettingsPage`, 22 pages in 6 groups).
//! Every page is a centred 680px column under its title and one-line description
//! (`SettingsPageColumn`). A wide window lists the pages under Settings in the sidebar; a narrow
//! one shows them as a segmented control at the top of the screen.

use dioxus::prelude::*;
use ot_app_core::OpenLinksIn;
use ot_app_core::chat_files::{FileSpanView, highlighted};
use ot_app_core::theme_editor::ThemeDraft;
use ot_app_core::{
    AgentModelsInput, AgentModelsSettingsView, AgentRowView, AnnouncementLevel,
    AppearancePreviewView, AppearanceScheme, AutomationLimitInput, AutomationLimitView,
    AutomationWorktreeInput, AutomationWorktreesView, BrowserChoiceRowView, BrowserInput,
    BrowserPagesView, BrowserProfileRowView, BrowserProfilesView, BrowserSettingsView,
    BrowserSitesView, DictationModelStatus, DictationSettingsView, ExtraPathView, FontChoice,
    FontRowView, Intent, KeepAwakeView, LocalModelsInput, LocalModelsSettingsView, LoopsInput,
    LoopsView, NotificationsView, PermissionsView, PreviewLanguage, SettingsPage, SettingsView,
    TerminalFont, TerminalPagesRowView, TerminalSettingsInput, TerminalSettingsView,
    TerminalShellRowView, TextGenChoiceView, TextGenInput, TextGenSettingsView, Tone, WakeView,
    WorktreeCommandsView, WorktreeField, WorktreeGroup, WorktreeInput, WorktreeSettingsView,
};

use ot_app_core::secrets_settings::save_label;

use crate::agent_clients::AgentClientsPage;
use crate::appearance::{AppearancePrefs, SystemDark, Themes, catalogue, update};
use crate::common::{
    ActionButton, Banner, Icon, Modal, Pill, Progress, Segmented, copy, date_time, open_url, send,
    tone,
};
use crate::credential::{CredentialField, field_state};
use crate::files::token_class;
use crate::machine_themes::HeldCss;
use crate::markdown::Markdown;
use crate::mcp::McpSection;
use crate::model_download::ModelDownloadRow;
use crate::pairing::{
    AccessRequestsSection, ConnectionTestSection, DevicesSection, EnvironmentSection,
};
use crate::phone::PhoneAccessSection;
use crate::scope_bar::ScopeBar;
use crate::settings_rows::{
    AdvancedRow, Chevron, ChoiceRow, InactiveRow, PillRow, PlainRow, RowButton, RowButtonKind,
    SegmentedRow, SelectOption, SelectRow, SettingsPageColumn, SettingsSection, TextRow, ToggleRow,
    ValueRow,
};
use crate::sign_in_import::ImportSignInsSheet;
use crate::source_control::SourceControlSection;
use crate::text_scale::{TextScale, TextZoom, zoom};
use crate::theme_actions::{BrokenThemes, DeleteTheme, ThemeAction, act};
use crate::theme_cards::{ThemeCards, ThemePick};
use crate::theme_editor::ThemeEditor;
use crate::theme_import::ImportThemes;

fn worktrees(input: WorktreeInput) {
    send(Intent::Worktrees { input });
}

fn automation_worktrees(input: AutomationWorktreeInput) {
    send(Intent::AutomationWorktrees { input });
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
    // Another screen can send the user to one section (the composer's mic to Dictation), and a
    // Search settings hit to one row: scroll there once per request. A row is found by its
    // `setting_key` in `data-setting`, or failing that by a row title or card heading with the same
    // key (rows drawn without the shared row components), and a hit lights it for a moment.
    let reveal = view.reveal.clone();
    use_effect(use_reactive!(|reveal| {
        if let Some(reveal) = reveal {
            let anchor = serde_json::to_string(&reveal.anchor).unwrap_or_default();
            let highlight = reveal.highlight;
            // After the next frame, so the section is laid out; instant, because a smooth scroll is
            // cut short when the page re-renders under it.
            document::eval(&format!(
                r"requestAnimationFrame(() => {{
                    const a = {anchor};
                    const key = (t) => 'setting' + t.toLowerCase().split(/[^\p{{L}}\p{{N}}]+/u).filter(Boolean).map((w) => '-' + w).join('');
                    let el = document.getElementById(a)
                        || document.querySelector('.settings [data-setting=' + JSON.stringify(a) + ']');
                    if (!el) {{
                        const title = [...document.querySelectorAll('.settings .ws-row-title, .settings .ws-heading')]
                            .find((t) => key(t.textContent) === a);
                        el = title && (title.closest('.ws-row') || title.closest('section'));
                    }}
                    if (!el) return;
                    el.scrollIntoView({{block: {block}}});
                    if ({highlight}) {{
                        el.classList.remove('settings-flash');
                        void el.offsetWidth;
                        el.classList.add('settings-flash');
                        setTimeout(() => el.classList.remove('settings-flash'), 1600);
                    }}
                }});",
                block = if highlight { "'center'" } else { "'start'" },
            ));
        }
    }));
    crate::setting_layers::use_inspector(view.inspector.clone());
    crate::scope_bar::use_environments(view.environments.clone());
    crate::credential::use_credential_checks(view.credential_checks.clone());
    let page = view.page;
    rsx! {
        div { class: "screen settings", "data-slot": "settings",
            PagePicker { view: view.clone() }
            SettingsPageColumn {
                title: page.label().to_owned(),
                description: page.description().to_owned(),
                SettingsPageBody { view, loops }
            }
        }
    }
}

/// The sections of the page on show.
#[component]
fn SettingsPageBody(view: SettingsView, loops: LoopsView) -> Element {
    rsx! {
            match view.page {
                SettingsPage::General => rsx! { GeneralPage { view, loops } },
                SettingsPage::Threads => rsx! { crate::thread_settings::ThreadSettingsSection { view: view.threads } },
                SettingsPage::Import => rsx! { crate::session_import::SessionImportPage { view: view.import } },
                SettingsPage::Appearance => rsx! { AppearancePage { announcements: view.announcements } },
                SettingsPage::Terminal => rsx! {
                    ShellSection { view: view.terminal }
                    TerminalAppearanceSection {}
                },
                SettingsPage::Dictation => rsx! { DictationSection { view: view.dictation } },
                SettingsPage::SnapShots => rsx! { crate::snap_shot_settings::SnapShotsPage { view: view.snap_shots } },
                SettingsPage::AgentClis => rsx! { AgentsPage { view } },
                SettingsPage::Models => rsx! {
                    AgentModelsSection { view: view.agent_models }
                    TextGenSection { view: view.textgen }
                    LocalModelsSection { view: view.local_models }
                },
                SettingsPage::Browser => rsx! {
                    BrowserSection { view: view.browser, open_links_in: view.open_links_in }
                },
                SettingsPage::Devices => rsx! { crate::devices_settings::DevicesSettingsPage { view: view.host_devices } },
                SettingsPage::Worktrees => rsx! { WorktreesSection { view: view.worktrees } },
                SettingsPage::Automations => rsx! {
                    if let Some(wake) = view.wake.clone() {
                        WakeSection { view: wake }
                    }
                    if let Some(limit) = view.automation_limit.clone() {
                        AutomationLimitSection { view: limit }
                    }
                    if let Some(webhook_relay) = view.webhook_relay.clone() {
                        WebhookRelaySection { view: webhook_relay }
                    }
                    if let Some(notifications) = view.notifications.clone() {
                        NotificationsSection { view: notifications }
                    }
                    AutomationWorktreesSection { view: view.automation_worktrees }
                },
                SettingsPage::SourceControl => rsx! { SourceControlSection { view: view.source_control } },
                SettingsPage::Issues => rsx! { crate::issue_settings::IssueSettingsSection { view: view.issues } },
                SettingsPage::Permissions => rsx! {
                    crate::permission_settings::PermissionSettingsSection { view: view.thread_permissions }
                },
                SettingsPage::Mcp => rsx! { McpSection { view: view.mcp } },
                SettingsPage::ConnectedAgents => rsx! { AgentClientsPage { view: view.agent_clients } },
                SettingsPage::Machines => rsx! { crate::machines::MachinesPage { view } },
                SettingsPage::Secrets => rsx! { crate::secrets_settings::SecretsPage { view: view.secrets } },
                SettingsPage::Storage => rsx! { StorageSection { view: view.storage } },
                SettingsPage::Updates => rsx! { UpdatesSection { view: view.updates } },
                SettingsPage::Licenses => rsx! { crate::licenses::LicensesPage { view: view.licenses } },
                SettingsPage::Diagnostics => rsx! { crate::diagnostics::DiagnosticsPage { view: view.diagnostics, agent_feedback: view.agent_feedback } },
                SettingsPage::PairedDevices => rsx! {
                    AccessRequestsSection { view: view.clone() }
                    crate::pairing::MachineOffersSection { view: view.clone() }
                    if let Some(relay) = view.relay.clone() {
                        crate::phone::RelaySection { view: relay }
                    }
                    if let Some(phone) = view.phone_access.clone() {
                        PhoneAccessSection { view: phone }
                    }
                    crate::pairing::PortsSection { view: view.clone() }
                    crate::source_switch::SourceSwitchSection {}
                    EnvironmentSection { view: view.clone() }
                    ConnectionTestSection { view: view.clone() }
                    DevicesSection { view }
                },
            }
    }
}

/// The pages as a segmented control, for a narrow window, whose bottom tab bar has no room for
/// them. A wide window hides it: the Settings sidebar (`settings_nav`) lists them.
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
                            "data-page": page.id(),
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

/// General: the connection, search, the offline cache, loops and the composer.
#[component]
fn GeneralPage(view: SettingsView, loops: LoopsView) -> Element {
    let mode = view
        .search_mode
        .clone()
        .unwrap_or_else(|| "Unknown".to_owned());
    rsx! {
        SettingsSection { title: "Connection".to_owned(),
            PillRow {
                id: "general-connection",
                label: "Daemon".to_owned(),
                description: view.connection_detail.clone().unwrap_or_default(),
                pill: view.connection_label.clone(),
                tone: view.connection_tone,
                note: view.latency_ms.map(|ms| format!("{ms} ms")),
            }
            ValueRow {
                id: "general-socket",
                label: "Socket".to_owned(),
                value: view.socket_path.clone(),
                sub: true,
            }
        }
        if let Some(permissions) = view.permissions.clone() {
            PermissionsSection { view: permissions }
        }
        if view.keep_awake.is_some() || view.power.is_some() {
            SettingsSection { title: "Power".to_owned(),
                if let Some(keep_awake) = view.keep_awake.clone() {
                    KeepAwakeRows { view: keep_awake }
                }
                if let Some(power) = view.power.clone() {
                    crate::power_settings::PowerRows { view: power }
                }
            }
        }
        SettingsSection { title: "Search".to_owned(),
            ValueRow {
                id: "general-search-mode",
                label: "Mode".to_owned(),
                description: view.search_note.clone().unwrap_or_default(),
                value: mode,
            }
            ModelDownloadRow { view: view.model.clone() }
        }
        SettingsSection { title: "Offline cache".to_owned(),
            ValueRow {
                id: "general-cache-location",
                label: "Location".to_owned(),
                value: view.cache_path.clone().unwrap_or_else(|| "Not cached".to_owned()),
            }
            if let Some(ms) = view.cache_saved_at_ms {
                ValueRow {
                    id: "general-cache-saved",
                    label: "Saved".to_owned(),
                    value: date_time(ms),
                }
            }
        }
        LoopsSection { view: loops }
        ComposerSection {
            on: view.live_markdown,
            label: view.live_markdown_label.clone(),
            description: view.live_markdown_description.clone(),
            steer: view.steer_follow_ups,
            follow_ups_label: view.follow_ups_label.clone(),
            follow_ups_description: view.follow_ups_description.clone(),
            suggest: view.suggest_prompts,
            suggest_label: view.suggest_prompts_label.clone(),
            suggest_description: view.suggest_prompts_description.clone(),
        }
    }
}

/// Loops: how many may run at once (`loops.maxConcurrent`). One beyond the cap waits for a slot;
/// raising it starts waiting loops at once, lowering it lets running ones finish.
#[component]
fn LoopsSection(view: LoopsView) -> Element {
    let total = view.slots_total;
    rsx! {
        SettingsSection { title: "Loops".to_owned(),
            SelectRow {
                id: "loops-slots",
                label: "Loops at once".to_owned(),
                description: "A loop started beyond this waits for a slot. Lowering it lets running loops finish.".to_owned(),
                options: (1..=view.slots_max).map(|n| SelectOption::new(n.to_string(), n.to_string())).collect::<Vec<_>>(),
                selected: total.to_string(),
                enabled: view.loaded && view.can_create,
                onchange: move |value: String| {
                    if let Ok(slots) = value.parse::<u32>() {
                        send(Intent::Loops { input: LoopsInput::SetMaxConcurrent { slots } });
                    }
                },
            }
        }
    }
}

/// The webhook relay: where webhook deliveries are held for this Mac, its address and whether
/// this Mac is pulling from it (plan 01a2a1b8). app-core's view decides every word.
#[component]
fn WebhookRelaySection(view: ot_app_core::WebhookRelayView) -> Element {
    // What is typed and not saved yet; `None` shows what the daemon has.
    let mut url = use_signal(|| None::<String>);
    let shown_url = url().unwrap_or_else(|| {
        if view.default_url {
            String::new()
        } else {
            view.url.clone()
        }
    });
    rsx! {
        SettingsSection { title: "Webhooks".to_owned(), padded: true,
            div { class: "title-row",
                Pill { label: if view.tone == Tone::Success { "Connected".to_owned() } else { "Relay".to_owned() }, tone: view.tone }
                span { class: "muted", "{view.status}" }
            }
            p { class: "para", "{view.explanation}" }
            if let Some(gap) = view.gap.clone() {
                div { class: "wh-box wh-notice", role: "status",
                    span { "{gap}" }
                    div { class: "actions",
                        RowButton {
                            label: "Dismiss".to_owned(),
                            enabled: view.can_change,
                            reason: view.change_disabled_reason.clone(),
                            kind: RowButtonKind::Plain,
                            onclick: move |()| send(Intent::DismissWebhookGap),
                        }
                    }
                }
            }
            div { class: "ws-inline",
                input {
                    r#type: "text",
                    class: "field ws-input",
                    aria_label: "Webhook relay address",
                    value: "{shown_url}",
                    disabled: !view.can_change,
                    placeholder: if view.default_url { view.url.clone() } else { "https://relay.example.workers.dev".to_owned() },
                    spellcheck: false,
                    oninput: move |event| url.set(Some(event.value())),
                }
                RowButton {
                    label: if view.busy { "Saving…".to_owned() } else { "Save".to_owned() },
                    enabled: view.can_change && url().is_some(),
                    reason: view.change_disabled_reason.clone(),
                    kind: RowButtonKind::Primary,
                    onclick: move |()| {
                        send(Intent::SetWebhookRelayUrl { url: url().unwrap_or_default() });
                        url.set(None);
                    },
                }
            }
            if let Some(account) = &view.account {
                div { class: "caption muted", "Account on the relay: {account}" }
            }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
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
        SettingsSection { title: "Wake".to_owned(), padded: true,
            div { class: "title-row",
                Pill {
                    label: if enabled { "On".to_owned() } else { "Off".to_owned() },
                    tone: if enabled { view.tone } else { Tone::Neutral },
                }
                span { class: "muted", "{view.status}" }
            }
            p { class: "para", "{view.explanation}" }
            div { class: "actions",
                RowButton {
                    label: if view.busy {
                        "Working…".to_owned()
                    } else if enabled {
                        "Stop waking this Mac".to_owned()
                    } else {
                        "Wake this Mac for scheduled runs".to_owned()
                    },
                    enabled: view.can_change,
                    reason: view.change_disabled_reason.clone(),
                    kind: if enabled { RowButtonKind::Danger } else { RowButtonKind::Primary },
                    onclick: move |()| send(Intent::SetWakeForAutomations { enabled: !enabled }),
                }
            }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
        }
    }
}

/// "Run at most N automations at once": the count, its switch, and why a count was refused.
/// app-core's view decides every word.
#[component]
fn AutomationLimitSection(view: AutomationLimitView) -> Element {
    let mut draft = use_signal(|| view.value.clone());
    let value = view.value.clone();
    use_effect(use_reactive!(|value| draft.set(value)));
    let held = view.value.clone();
    let commit = use_callback(move |()| {
        let text = draft.peek().clone();
        if text != held {
            send(Intent::AutomationLimit {
                input: AutomationLimitInput::Committed { text },
            });
        }
    });
    let id = "automation-limit";
    let described = if view.error.is_some() {
        format!("{id}-desc {id}-error")
    } else {
        format!("{id}-desc")
    };
    rsx! {
        SettingsSection { title: "Overall limit".to_owned(),
            PlainRow {
                id: id.to_owned(),
                label: view.title.clone(),
                description: view.explanation.clone(),
                error: view.error.clone(),
                div { class: "ws-inline", aria_busy: if view.busy { "true" } else { "false" },
                    if view.on {
                        input {
                            r#type: "text",
                            inputmode: "numeric",
                            class: "field ws-input ws-number",
                            value: "{draft}",
                            aria_labelledby: "{id}-title",
                            aria_describedby: "{described}",
                            aria_invalid: view.error.is_some(),
                            disabled: !view.can_change,
                            "data-tip": view.change_disabled_reason.clone().unwrap_or_default(),
                            oninput: move |event| draft.set(event.value()),
                            onblur: move |_| commit(()),
                            onkeydown: move |event| {
                                if event.key() == Key::Enter {
                                    commit(());
                                }
                            },
                        }
                    }
                    crate::common::Switch {
                        label: view.title.clone(),
                        on: view.on,
                        enabled: view.can_change,
                        reason: view.change_disabled_reason.clone(),
                        onchange: move |on: bool| send(Intent::AutomationLimit {
                            input: AutomationLimitInput::Toggled { on },
                        }),
                    }
                }
            }
        }
    }
}

/// "Keep this Mac awake": the switch, its status, and why it does not work or was refused.
/// app-core's view decides every word.
#[component]
fn KeepAwakeRows(view: KeepAwakeView) -> Element {
    rsx! {
        PlainRow {
            id: "general-keep-awake",
            label: view.title.clone(),
            description: view.explanation.clone(),
            div { class: "ws-inline", aria_busy: if view.busy { "true" } else { "false" },
                span { role: "status",
                    Pill { label: view.status.clone(), tone: view.tone }
                }
                crate::common::Switch {
                    label: view.title.clone(),
                    on: view.enabled,
                    enabled: view.can_change,
                    reason: view.change_disabled_reason.clone(),
                    onchange: move |enabled: bool| send(Intent::SetKeepAwake { enabled }),
                }
            }
        }
        if let Some(error) = &view.error {
            div { class: "ws-note ws-error", role: "alert", "{error}" }
        }
    }
}

/// Settings › Storage: the sizes, and Reclaim. app-core's view decides every word.
#[component]
fn StorageSection(view: ot_app_core::StorageView) -> Element {
    rsx! {
        SettingsSection {
            title: "Storage".to_owned(),
            action: rsx! {
                div {
                    class: "ws-inline",
                    "data-action": "refresh-storage",
                    aria_busy: if view.loading { "true" } else { "false" },
                    RowButton {
                        label: view.refresh_label.clone(),
                        enabled: view.can_refresh,
                        reason: view.refresh_disabled_reason.clone(),
                        onclick: move |()| send(Intent::RefreshStorage),
                    }
                }
            },
            for row in view.rows.iter() {
                ValueRow {
                    key: "{row.label}",
                    id: format!("storage-{}", row.label.to_lowercase().replace(' ', "-")),
                    label: row.label.clone(),
                    description: row.detail.clone(),
                    value: row.size.clone(),
                }
            }
            if view.loading && view.rows.is_empty() {
                div { class: "ws-note", role: "status", "Measuring…" }
            }
            if let Some(notice) = &view.sizes_notice {
                PlainRow {
                    id: "storage-failed",
                    label: "Could not measure the sizes",
                    description: "",
                    error: notice.clone(),
                    RowButton {
                        label: "Try again",
                        enabled: view.can_refresh,
                        onclick: move |()| send(Intent::RefreshStorage),
                    }
                }
            }
        }
        if !view.retention.is_empty() {
            SettingsSection { title: "Kept files".to_owned(),
                for row in view.retention.iter() {
                    RetentionRow {
                        key: "{row.label}",
                        view: row.clone(),
                        asking: view.confirm.is_some(),
                    }
                }
            }
        }
        if let Some(confirm) = &view.confirm {
            Modal {
                title: confirm.title.clone(),
                small: true,
                onclose: |()| send(Intent::CancelRetention),
                footer: rsx! {
                    button { class: "btn", "data-slot": "button", onclick: |_| send(Intent::CancelRetention), "{confirm.cancel_label}" }
                    button {
                        class: "btn danger",
                        "data-slot": "button",
                        "data-action": "confirm-retention",
                        onclick: |_| send(Intent::ConfirmRetention),
                        "{confirm.confirm_label}"
                    }
                },
                p { class: "para", "{confirm.message}" }
            }
        }
        SettingsSection { title: "Reclaim".to_owned(), padded: true,
            p { class: "para",
                "Prunes old events and unsent attachments, then folds the write-ahead log into the database and compacts it so the file shrinks. It waits for no one: it is refused while a thread or plan run is working."
            }
            div { class: "actions",
                RowButton {
                    label: view.reclaim_label.clone(),
                    enabled: view.can_reclaim,
                    reason: view.notice.clone().filter(|_| !view.can_reclaim),
                    kind: RowButtonKind::Primary,
                    onclick: move |()| send(Intent::ReclaimStorage),
                }
                if let Some(last) = &view.last_result {
                    span { class: "muted", "{last}" }
                }
            }
            if let Some(note) = &view.reclaim_note {
                p { class: "para muted", "{note}" }
            }
            if let Some(notice) = &view.notice {
                if view.can_reclaim {
                    Banner { text: notice.clone(), tone: Tone::Danger }
                }
            }
        }
    }
}

/// How many days one kind of file is kept: a day count, with a switch where it can be off. `asking`:
/// the dialog about a shorter time is open, which puts the saved count back once it closes.
#[component]
fn RetentionRow(view: ot_app_core::RetentionRowView, asking: bool) -> Element {
    let (kind, days, max_days) = (view.kind, view.days, view.max_days);
    let mut draft = use_signal(|| days.to_string());
    use_effect(use_reactive!(|(days, asking)| {
        if !asking {
            draft.set(days.to_string());
        }
    }));
    let mut commit = move || {
        let typed = draft.peek().trim().parse::<u32>().ok();
        match typed.map(|typed| typed.clamp(1, max_days)) {
            Some(typed) => {
                draft.set(typed.to_string());
                if typed != days {
                    send(Intent::SetRetention {
                        kind,
                        days: Some(typed),
                    });
                }
            }
            // Not a number: put the saved count back.
            None => draft.set(days.to_string()),
        }
    };
    let id = match kind {
        ot_app_core::RetentionKind::Logs => "retention-logs",
        ot_app_core::RetentionKind::Captures => "retention-captures",
    };
    let tip = view.disabled_reason.clone().unwrap_or_default();
    rsx! {
        PlainRow { id: id.to_owned(), label: view.label.clone(), description: view.detail.clone(),
            div { class: "ws-inline",
                if view.on {
                    input {
                        r#type: "text",
                        inputmode: "numeric",
                        class: "field ws-input ws-number",
                        value: "{draft}",
                        aria_labelledby: "{id}-title",
                        aria_describedby: "{id}-desc",
                        disabled: !view.enabled,
                        "data-tip": "{tip}",
                        oninput: move |event| draft.set(event.value()),
                        onblur: move |_| commit(),
                        onkeydown: move |event| {
                            if event.key() == Key::Enter {
                                commit();
                            }
                        },
                    }
                    span { class: "ws-unit", "{view.unit_label}" }
                } else {
                    span { class: "ws-unit", "{view.off_label}" }
                }
                if view.can_be_off {
                    crate::common::Switch {
                        label: view.label.clone(),
                        on: view.on,
                        enabled: view.enabled,
                        reason: view.disabled_reason.clone(),
                        onchange: move |on: bool| send(Intent::SetRetention {
                            kind,
                            days: on.then_some(days),
                        }),
                    }
                }
            }
        }
    }
}

/// Settings › Updates: the versions, the track, Check now and the update card. app-core's view
/// decides every word.
#[component]
fn UpdatesSection(view: ot_app_core::UpdatesView) -> Element {
    let daemon = view
        .daemon_version
        .clone()
        .unwrap_or_else(|| "Not connected".to_owned());
    let items: Vec<(String, bool)> = view
        .tracks
        .iter()
        .map(|track| (track.label.clone(), track.selected))
        .collect();
    let ids: Vec<String> = view.tracks.iter().map(|track| track.id.clone()).collect();
    let track_note = view
        .tracks
        .iter()
        .find(|track| track.selected)
        .map(|track| track.description.clone())
        .unwrap_or_default();
    let enabled = view.enabled;
    rsx! {
        SettingsSection { title: "Version".to_owned(),
            ValueRow {
                id: "updates-app-version",
                label: "OpenThrottle".to_owned(),
                description: "The app you are looking at.".to_owned(),
                value: view.app_version.clone(),
            }
            ValueRow {
                id: "updates-daemon-version",
                label: "otd".to_owned(),
                description: "The daemon that runs your threads and plans.".to_owned(),
                value: daemon,
            }
            if let Some(method) = &view.install_method {
                ValueRow {
                    id: "updates-install-method",
                    label: "Installed with".to_owned(),
                    description: "How this copy was installed decides how it updates.".to_owned(),
                    value: method.clone(),
                }
            }
        }
        crate::licenses::LicensesRow {}
        SettingsSection { title: "Release track".to_owned(),
            SegmentedRow {
                id: "updates-track",
                label: "Track".to_owned(),
                description: track_note,
                items,
                onpick: move |index: usize| {
                    if enabled && let Some(track) = ids.get(index) {
                        send(Intent::SetUpdateTrack { track: track.clone() });
                    }
                },
            }
            PlainRow {
                id: "updates-check-automatically",
                label: "Check automatically".to_owned(),
                description: "Look for an update when otd starts and every few hours.".to_owned(),
                input {
                    r#type: "checkbox",
                    role: "switch",
                    class: "ws-switch",
                    checked: view.check_automatically,
                    disabled: !enabled,
                    title: view.disabled_reason.clone().unwrap_or_default(),
                    aria_checked: if view.check_automatically { "true" } else { "false" },
                    aria_labelledby: "updates-check-automatically-title",
                    aria_describedby: "updates-check-automatically-desc",
                    onchange: move |event| send(Intent::SetCheckUpdatesAutomatically {
                        on: event.checked(),
                    }),
                }
            }
        }
        SettingsSection { title: "Update everything".to_owned(), padded: true,
            p { class: "para muted",
                "Linked machines and agent CLIs first, this computer last: it restarts."
            }
            for row in view.rows.iter() {
                div {
                    key: "{row.key}",
                    class: "update-row",
                    "data-row": "update-row",
                    "data-key": "{row.key}",
                    div { class: "update-row-text",
                        span { class: "update-row-label", "{row.label}" }
                        span {
                            class: if row.failed { "update-row-detail failed" } else { "update-row-detail muted" },
                            "aria-live": "polite",
                            "{row.detail}"
                        }
                        if let Some(percent) = row.progress {
                            progress { class: "update-progress", max: "100", value: "{percent}" }
                        }
                    }
                    if row.can_retry {
                        RowButton {
                            label: "Retry".to_owned(),
                            onclick: {
                                let key = row.key.clone();
                                move |()| send(Intent::RetryUpdate { key: key.clone() })
                            },
                        }
                    }
                }
            }
            if let Some(note) = &view.track_note {
                p { class: "para muted", "{note}" }
            }
            div { class: "actions", "data-row": "update-everything",
                RowButton {
                    label: view.update_everything_label.clone(),
                    kind: RowButtonKind::Primary,
                    enabled: view.can_update_everything,
                    reason: view.disabled_reason.clone(),
                    onclick: move |()| send(Intent::UpdateEverything),
                }
            }
        }
        SettingsSection { title: "Update".to_owned(), padded: true,
            if let Some(card) = &view.card {
                div { class: "update-card", "data-row": "update-card",
                    h4 { class: "ws-subheading", "{card.headline}" }
                    if let Some(percent) = card.progress {
                        progress { class: "update-progress", max: "100", value: "{percent}" }
                    }
                    if let Some(detail) = &card.detail {
                        p { class: "para muted", "{detail}" }
                    }
                    if let Some(doc) = &card.notes {
                        div { class: "update-notes",
                            Markdown { doc: doc.clone() }
                        }
                    }
                    if let Some(manager) = &card.managed_by {
                        p { class: "para", "This copy is updated by {manager}. Run:" }
                        if let Some(command) = &card.command {
                            div { class: "actions",
                                code { class: "update-command", "{command}" }
                                RowButton {
                                    label: "Copy".to_owned(),
                                    onclick: move |()| send(Intent::CopyUpdateCommand),
                                }
                            }
                        }
                    }
                }
            } else if let Some(line) = &view.status_line {
                p { class: "para", "{line}" }
            }
            div { class: "actions", "data-row": "update-check",
                RowButton {
                    label: view.check_label.clone(),
                    enabled: enabled && !view.checking,
                    reason: view.disabled_reason.clone(),
                    onclick: move |()| send(Intent::CheckUpdates),
                }
                if let Some(card) = &view.card {
                    if card.can_install {
                        RowButton {
                            label: card.install_label.clone(),
                            kind: RowButtonKind::Primary,
                            enabled,
                            reason: view.disabled_reason.clone(),
                            onclick: move |()| send(Intent::InstallUpdate),
                        }
                    }
                }
            }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
        }
    }
}

/// otd's macOS permissions: Screen Recording's live status, **Reset and ask** when it is not
/// granted, and **Restart otd** whenever it is not granted. app-core's view decides every word.
#[component]
fn PermissionsSection(view: PermissionsView) -> Element {
    let row = view.screen_recording;
    let restart = crate::connection_state::daemon_host().map(|host| host.restart);
    rsx! {
        SettingsSection { title: "Permissions".to_owned(), padded: true,
            div { class: "title-row", id: "permission-screen-recording",
                Pill { label: row.status.clone(), tone: row.tone }
                span { class: "muted", "{row.label}" }
            }
            p { class: "para", "{row.explanation}" }
            if !row.granted {
                div { class: "actions",
                    RowButton {
                        label: if row.busy { "Working…".to_owned() } else { "Reset and ask".to_owned() },
                        enabled: row.can_ask,
                        reason: row.ask_disabled_reason.clone(),
                        kind: RowButtonKind::Primary,
                        onclick: move |()| send(Intent::AskForScreenRecording),
                    }
                    if row.offer_restart {
                        if let Some(restart) = restart {
                            RowButton {
                                label: "Restart otd".to_owned(),
                                enabled: true,
                                reason: None,
                                kind: RowButtonKind::Plain,
                                onclick: move |()| restart(),
                            }
                        }
                    }
                }
            }
            if row.offer_restart {
                Banner {
                    text: "Allow OpenThrottle in the macOS prompt or in System Settings, then come back to this window: the status updates by itself. If it still says Not granted, press Restart otd. That interrupts running loops and chats.".to_owned(),
                    tone: Tone::Warning,
                }
            }
            if let Some(error) = &row.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
        }
    }
}

/// "Notify about automation runs": this device's switch and whether successes count too. app-core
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
                    if every_run { "Every automation run" } else { "Failures only" }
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

/// Agent CLIs: which agents may run at the chosen scope, then this computer's own: each CLI's
/// version, login and billed account as a row with its status on the right, and the folders agents
/// are found in.
#[component]
fn AgentsPage(view: SettingsView) -> Element {
    rsx! {
        crate::agent_switches::AgentSwitchesSection { view: view.agent_switches.clone() }
        if view.agent_switches.show_machine_cards {
            crate::usage_consent::UsageConsentSection { view: view.usage_consent.clone() }
            crate::usage_sources::UsageSourcesSection { view: view.usage_sources.clone() }
            InstalledAgents { view }
        }
    }
}

#[component]
fn InstalledAgents(view: SettingsView) -> Element {
    rsx! {
        SettingsSection {
            title: "Installed".to_owned(),
            description: Some("On this computer, whichever scope is chosen above.".to_owned()),
            action: rsx! {
                RowButton {
                    label: if view.agents_refreshing { "Refreshing…".to_owned() } else { "Refresh".to_owned() },
                    enabled: view.can_refresh_agents,
                    reason: view.refresh_agents_disabled_reason.clone(),
                    onclick: move |()| send(Intent::RefreshAgents),
                }
            },
            if !view.agents_loaded {
                div { class: "ws-note", "{view.agents_error.clone().unwrap_or_else(|| \"Checking the agent CLIs…\".to_owned())}" }
            }
            for agent in view.agents.iter() {
                AgentRow { key: "{agent.id}", agent: agent.clone() }
            }
            if view.agents_loaded && let Some(error) = &view.agents_error {
                div { class: "ws-note", role: "alert",
                    span { class: "ws-error", "{error}" }
                }
            }
            if let Some(note) = &view.agents_path_note {
                div { class: "ws-row",
                    div { class: "ws-row-text",
                        div { class: "ws-row-title", "{note.summary}" }
                        if let Some(error) = &note.shell_error {
                            div { class: "ws-row-desc", "{error}" }
                        }
                        div { class: "ws-row-desc", "{note.hint}" }
                        if let Some(retry) = &note.retry {
                            div { class: "ws-row-desc", "{retry}" }
                        }
                    }
                }
            }
        }
        if let Some(extra) = &view.extra_path {
            SettingsSection { title: extra.title.clone(), description: Some(extra.explanation.clone()),
                ExtraPathBlock { view: extra.clone() }
            }
        }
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

fn agent_models(input: AgentModelsInput) {
    send(Intent::AgentModels { input });
}

/// Settings › Models › Agent models (plan 01a29437): each agent's list, with the models the user
/// added and renamed. app-core's view decides every word and what is enabled.
#[component]
fn AgentModelsSection(view: AgentModelsSettingsView) -> Element {
    let editable = view.can_edit;
    rsx! {
        div { id: "{view.anchor}",
            SettingsSection { title: view.title.clone(), padded: true,
                p { class: "para", "{view.explanation}" }
                if !view.loaded {
                    div { class: "caption", "Loading the agents…" }
                }
                label { class: "field-label", "Agent" }
                select {
                    class: "select",
                    onchange: |event| agent_models(AgentModelsInput::PickAgent { driver: event.value() }),
                    for agent in view.agents.iter() {
                        option {
                            key: "{agent.id}",
                            value: "{agent.id}",
                            selected: agent.selected,
                            "{agent.label}"
                        }
                    }
                }
                for model in view.models.iter() {
                    div { class: "ws-row", key: "{model.id}",
                        div { class: "ws-row-text",
                            if let Some(name) = &model.renaming {
                                input {
                                    class: "field",
                                    aria_label: "Name for {model.id}",
                                    value: "{name}",
                                    oninput: |event| agent_models(AgentModelsInput::SetRename { text: event.value() }),
                                }
                            } else {
                                div { class: "ws-row-title", "{model.name}" }
                            }
                            div { class: "ws-note",
                                code { class: "mono", "{model.id}" }
                                if !model.detail.is_empty() {
                                    " · {model.detail}"
                                }
                            }
                        }
                        div { class: "ws-row-control",
                            if model.renaming.is_some() {
                                RowButton {
                                    label: "Save".to_owned(),
                                    enabled: editable,
                                    reason: view.disabled_reason.clone(),
                                    onclick: |()| agent_models(AgentModelsInput::SaveRename),
                                }
                                RowButton {
                                    label: "Cancel".to_owned(),
                                    onclick: |()| agent_models(AgentModelsInput::CancelRename),
                                }
                            } else {
                                RowButton {
                                    label: "Rename".to_owned(),
                                    enabled: editable,
                                    reason: view.disabled_reason.clone(),
                                    onclick: {
                                        let id = model.id.clone();
                                        move |()| agent_models(AgentModelsInput::Rename { id: id.clone() })
                                    },
                                }
                                if let Some(label) = &model.remove_label {
                                    RowButton {
                                        label: label.clone(),
                                        enabled: editable,
                                        reason: view.disabled_reason.clone(),
                                        onclick: {
                                            let id = model.id.clone();
                                            move |()| agent_models(AgentModelsInput::Remove { id: id.clone() })
                                        },
                                    }
                                }
                            }
                        }
                    }
                }
                label { class: "field-label", "Add a model" }
                div { class: "actions",
                    input {
                        class: "field",
                        aria_label: "Model id",
                        placeholder: "Model id",
                        autocomplete: "off",
                        spellcheck: "false",
                        value: "{view.new_id}",
                        oninput: |event| agent_models(AgentModelsInput::SetId { text: event.value() }),
                    }
                    input {
                        class: "field",
                        aria_label: "Name (optional)",
                        placeholder: "Name (optional)",
                        value: "{view.new_name}",
                        oninput: |event| agent_models(AgentModelsInput::SetName { text: event.value() }),
                    }
                    input {
                        class: "field",
                        aria_label: "Context window in tokens (optional)",
                        placeholder: "Context window (optional)",
                        inputmode: "numeric",
                        value: "{view.new_context_window}",
                        oninput: |event| agent_models(AgentModelsInput::SetContextWindow { text: event.value() }),
                    }
                    ActionButton {
                        label: "Add model".to_owned(),
                        enabled: view.can_add,
                        reason: view.disabled_reason.clone(),
                        primary: true,
                        onclick: |()| agent_models(AgentModelsInput::Add),
                    }
                }
                if let Some(error) = &view.add_error {
                    div { class: "caption", "{error}" }
                }
                if let Some(error) = &view.error {
                    Banner { text: error.clone(), tone: Tone::Danger }
                }
            }
        }
    }
}

/// Settings › Models › Background text (plan 01a23a7f): which generator writes titles, branch
/// names and commit and PR text, its key, a test, and the recent generations. app-core's view
/// decides every word and what is enabled.
#[component]
fn TextGenSection(view: TextGenSettingsView) -> Element {
    let modes = view.modes.clone();
    let editable = view.disabled_reason.is_none() && !view.busy;
    let key = field_state(&view.key);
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
            label { class: "field-label", "Title style" }
            input {
                class: "field",
                value: "{view.title_style}",
                placeholder: "e.g. sentence case, under six words",
                maxlength: "{view.title_style_max}",
                disabled: !editable,
                oninput: |event| textgen(TextGenInput::SetTitleStyle { text: event.value() }),
            }
            div { class: "caption", "How new thread titles read. A project can set its own in its editor." }
            label { class: "field-label", "Commit and pull request instructions" }
            textarea {
                id: "textgen-commit-instructions",
                class: "field area",
                rows: "3",
                value: "{view.commit_instructions}",
                placeholder: "e.g. mention the ticket number in the body",
                maxlength: "{view.commit_instructions_max}",
                disabled: !editable,
                oninput: |event| textgen(TextGenInput::SetCommitInstructions { text: event.value() }),
            }
            div { class: "caption", "What generated commit messages and pull request text should follow. The repository's own commit style and commit-msg hook still apply after it. A project can set its own in its editor." }
            if view.show_provider {
                label { class: "field-label", "API key" }
                div { class: "caption", "{view.key_status}" }
                div { class: "actions",
                    CredentialField {
                        id: "textgen-key",
                        label: "API key",
                        placeholder: "Paste a key",
                        value: view.key.clone(),
                        disabled: !editable,
                        oninput: |text| textgen(TextGenInput::SetKey { text }),
                    }
                    ActionButton {
                        label: save_label("Save key", std::slice::from_ref(&key)),
                        enabled: view.can_save_key && !key.blocks_save,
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

/// Settings › Models › Local models (plan 22da6d99): the OpenAI-compatible endpoint the `local`
/// agent runs on (Ollama, LM Studio or custom), its optional key and a connection test. app-core's
/// view decides every word and what is enabled.
#[component]
fn LocalModelsSection(view: LocalModelsSettingsView) -> Element {
    let kinds = view.kinds.clone();
    let editable = view.disabled_reason.is_none() && !view.busy;
    let key = field_state(&view.key);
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
                        CredentialField {
                            id: "local-models-key",
                            label: "API key",
                            placeholder: "Paste a key",
                            value: view.key.clone(),
                            disabled: !editable,
                            oninput: |text| local_models(LocalModelsInput::SetKey { text }),
                        }
                        ActionButton {
                            label: save_label("Save key", std::slice::from_ref(&key)),
                            enabled: view.can_save_key && !key.blocks_save,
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
        if view.folders.is_empty() {
            div { class: "ws-note", "{view.empty_label}" }
        }
        for folder in view.folders.iter() {
            div { class: "ws-row", key: "{folder}",
                div { class: "ws-row-text",
                    code { class: "ws-row-title mono", "{folder}" }
                }
                div { class: "ws-row-control",
                    RowButton {
                        label: "Remove".to_owned(),
                        enabled: view.can_change,
                        reason: view.change_disabled_reason.clone(),
                        onclick: {
                            let folder = folder.clone();
                            move |()| send(Intent::RemoveExtraPath { folder: folder.clone() })
                        },
                    }
                }
            }
        }
        if let Some(error) = &view.error {
            div { class: "ws-note", role: "alert",
                span { class: "ws-error", "{error}" }
            }
        }
        PlainRow {
            id: "agents-extra-path-add",
            label: "Add a folder".to_owned(),
            description: String::new(),
            div { class: "ws-inline",
                input {
                    r#type: "text",
                    class: "field ws-input",
                    aria_labelledby: "agents-extra-path-add-title",
                    value: "{draft}",
                    disabled: !view.can_change,
                    placeholder: "/opt/homebrew/bin",
                    spellcheck: false,
                    oninput: move |event| draft.set(event.value()),
                }
                RowButton {
                    label: "Add".to_owned(),
                    enabled: view.can_change && !draft().trim().is_empty(),
                    reason: view.change_disabled_reason.clone(),
                    onclick: move |()| {
                        send(Intent::AddExtraPath { folder: draft() });
                        draft.set(String::new());
                    },
                }
            }
        }
        div { class: "ws-row ws-row-stack",
            div { class: "ws-row-desc", "PATH agents run with" }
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

/// A cross, to remove one allowed site.
const ICON_REMOVE: &str = "M6 6l12 12M18 6L6 18";

/// The allowed sites of the Browser section, stacked like the rows above it: the label over the
/// description, the saved hosts as chips (each with its own remove cross), then a box to add one.
/// An empty list says it allows any site. app-core's view decides every word.
#[component]
fn BrowserSites(view: BrowserSitesView) -> Element {
    let mut draft = use_signal(String::new);
    let mut add = move || {
        if !draft().trim().is_empty() {
            browser(BrowserInput::SiteAdded { text: draft() });
            draft.set(String::new());
        }
    };
    rsx! {
        div { id: "browser-sites", class: "ws-row ws-row-stack browser-sites", "data-row": "browser-sites",
            div { class: "ws-row-text",
                div { class: "ws-row-title", "{view.label}" }
                div { class: "ws-row-desc", "{view.description}" }
            }
            if view.sites.is_empty() {
                div { class: "ws-row-desc", "{view.empty_note}" }
            } else {
                ul { class: "site-chips", aria_label: "{view.label}",
                    for site in view.sites.iter() {
                        li { class: "site-chip", key: "{site}",
                            span { class: "site-chip-host", "{site}" }
                            button {
                                class: "icon-btn site-chip-remove",
                                disabled: !view.can_edit,
                                aria_label: "{view.remove_label} {site}",
                                "data-tip": view.disabled_reason.clone().unwrap_or_else(|| format!("{} {site}", view.remove_label)),
                                onclick: {
                                    let site = site.clone();
                                    move |_| browser(BrowserInput::SiteRemoved { site: site.clone() })
                                },
                                Icon { d: ICON_REMOVE }
                            }
                        }
                    }
                }
            }
            if let Some(error) = &view.error {
                div { class: "composer-error", role: "alert", "{error}" }
            }
            div { class: "site-add",
                input {
                    class: "field",
                    value: "{draft}",
                    disabled: !view.can_edit,
                    placeholder: "{view.placeholder}",
                    aria_label: "{view.placeholder}",
                    oninput: move |event| draft.set(event.value()),
                    onkeydown: move |event| {
                        if event.key() == Key::Enter {
                            add();
                        }
                    },
                }
                RowButton {
                    label: view.add_label.clone(),
                    enabled: view.can_edit && !draft().trim().is_empty(),
                    reason: view.disabled_reason.clone(),
                    onclick: move |()| add(),
                }
            }
        }
    }
}

/// A Pages row as a select: the zoom levels, the search engines.
#[component]
fn BrowserChoiceSelect(id: String, view: BrowserChoiceRowView, enabled: bool) -> Element {
    let selected = view
        .options
        .iter()
        .find(|option| option.selected)
        .map(|option| option.id.clone())
        .unwrap_or_default();
    let row = view.row;
    rsx! {
        SelectRow {
            id,
            label: view.label.clone(),
            description: view.help.clone(),
            options: view
                .options
                .iter()
                .map(|option| SelectOption::new(option.id.clone(), option.label.clone()))
                .collect::<Vec<_>>(),
            selected,
            enabled: enabled && !view.busy,
            onchange: move |id| browser(BrowserInput::ChoosePageOption { row, id }),
        }
        if let Some(error) = &view.error {
            div { class: "composer-error", role: "alert", "{error}" }
        }
    }
}

/// A Pages row of a few choices, all in view: the colour scheme, where new windows go.
#[component]
fn BrowserChoiceSegments(id: String, view: BrowserChoiceRowView, enabled: bool) -> Element {
    let row = view.row;
    let ids: Vec<String> = view
        .options
        .iter()
        .map(|option| option.id.clone())
        .collect();
    rsx! {
        SegmentedRow {
            id,
            label: view.label.clone(),
            description: view.help.clone(),
            items: view
                .options
                .iter()
                .map(|option| (option.label.clone(), option.selected))
                .collect::<Vec<_>>(),
            onpick: move |index: usize| {
                if enabled && let Some(id) = ids.get(index) {
                    browser(BrowserInput::ChoosePageOption { row, id: id.clone() });
                }
            },
        }
        if let Some(error) = &view.error {
            div { class: "composer-error", role: "alert", "{error}" }
        }
    }
}

/// Settings › Browser › Pages (plan 01a27bad): the Browser pane's default zoom, page appearance,
/// where new windows go and the search engine, with a custom engine's address under it.
#[component]
fn BrowserPages(view: BrowserPagesView) -> Element {
    let enabled = view.can_change;
    rsx! {
        div { id: "browser-pages" }
        SettingsSection { title: view.title.clone(),
            div { class: "ws-note", "{view.explanation}" }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            BrowserChoiceSelect { id: "browser-page-zoom".to_owned(), view: view.zoom.clone(), enabled }
            BrowserChoiceSegments {
                id: "browser-page-scheme".to_owned(),
                view: view.color_scheme.clone(),
                enabled,
            }
            BrowserChoiceSegments {
                id: "browser-new-window".to_owned(),
                view: view.new_window.clone(),
                enabled,
            }
            BrowserChoiceSelect { id: "browser-search".to_owned(), view: view.search.clone(), enabled }
            if let Some(custom) = &view.custom_search {
                PlainRow {
                    id: "browser-search-custom".to_owned(),
                    label: "Search address".to_owned(),
                    description: custom.help.clone(),
                    sub: true,
                    div { class: "actions",
                        input {
                            class: "field",
                            value: "{custom.text}",
                            placeholder: "{custom.placeholder}",
                            disabled: !enabled,
                            oninput: move |event| browser(BrowserInput::SetCustomSearch { text: event.value() }),
                            onkeydown: move |event| {
                                if event.key() == Key::Enter {
                                    browser(BrowserInput::SaveCustomSearch);
                                }
                            },
                        }
                        ActionButton {
                            label: custom.save_label.clone(),
                            enabled: custom.can_save,
                            reason: None,
                            primary: false,
                            onclick: |()| browser(BrowserInput::SaveCustomSearch),
                        }
                    }
                }
                if let Some(problem) = &custom.problem {
                    div { class: "composer-error", role: "alert", "{problem}" }
                }
            }
            BrowserChoiceSegments {
                id: "browser-opened-links".to_owned(),
                view: view.opened_links.clone(),
                enabled,
            }
            BrowserChoiceSegments {
                id: "browser-agent-tabs".to_owned(),
                view: view.agent_tabs.clone(),
                enabled,
            }
            BrowserChoiceSegments {
                id: "browser-recording-fps".to_owned(),
                view: view.recording_frame_rate.clone(),
                enabled,
            }
            BrowserChoiceSegments {
                id: "browser-recording-input".to_owned(),
                view: view.recording_input.clone(),
                enabled,
            }
        }
    }
}

/// One browser profile (plan 01a27bad-f70c): its name, the Default tag and whether its browser
/// runs, its folder, and Sign in, Clear, Rename, Make default and Delete. While it is being
/// renamed its name is a field: Enter saves it, Escape leaves it as it was.
#[component]
fn BrowserProfileRow(row: BrowserProfileRowView) -> Element {
    let mut draft = use_signal(|| row.name.clone());
    let id = row.id.clone();
    let title_id = format!("browser-profile-{id}-title");
    rsx! {
        div { class: "ws-row browser-profile", "data-row": "browser-profile",
            div { class: "ws-row-text",
                if row.renaming {
                    input {
                        class: "field browser-profile-name",
                        value: "{draft}",
                        aria_label: "Profile name",
                        autofocus: true,
                        oninput: move |event| draft.set(event.value()),
                        onkeydown: {
                            let id = id.clone();
                            move |event: KeyboardEvent| {
                                if event.key() == Key::Enter {
                                    browser(BrowserInput::Rename { id: id.clone(), name: draft() });
                                } else if event.key() == Key::Escape {
                                    browser(BrowserInput::CancelRename);
                                }
                            }
                        },
                    }
                } else {
                    div { id: "{title_id}", class: "ws-row-title browser-profile-title",
                        span { class: "browser-profile-label", "{row.name}" }
                        if let Some(badge) = &row.default_badge {
                            span { class: "tag", "{badge}" }
                        }
                        if !row.status_label.is_empty() {
                            span { class: "caption {tone(row.status_tone)}", "{row.status_label}" }
                        }
                    }
                }
                div { class: "ws-row-desc browser-profile-folder", title: "{row.folder}", "{row.folder}" }
            }
            div { class: "ws-row-control browser-profile-actions",
                if row.renaming {
                    RowButton {
                        label: "Save".to_owned(),
                        enabled: !draft().trim().is_empty(),
                        onclick: {
                            let id = id.clone();
                            move |()| browser(BrowserInput::Rename { id: id.clone(), name: draft() })
                        },
                    }
                    RowButton {
                        label: "Cancel".to_owned(),
                        onclick: |()| browser(BrowserInput::CancelRename),
                    }
                } else {
                    RowButton {
                        label: row.sign_in_label.clone(),
                        enabled: row.can_sign_in,
                        reason: row.sign_in_reason.clone(),
                        onclick: {
                            let id = id.clone();
                            move |()| browser(BrowserInput::Open { id: id.clone() })
                        },
                    }
                    RowButton {
                        label: row.import_label.clone(),
                        enabled: row.can_import,
                        reason: row.import_reason.clone(),
                        onclick: {
                            let id = id.clone();
                            move |()| browser(BrowserInput::OpenImport { id: id.clone() })
                        },
                    }
                    RowButton {
                        label: row.rename_label.clone(),
                        enabled: row.can_rename,
                        onclick: {
                            let id = id.clone();
                            let name = row.name.clone();
                            move |()| {
                                draft.set(name.clone());
                                browser(BrowserInput::StartRename { id: id.clone() });
                            }
                        },
                    }
                    if let Some(label) = &row.make_default_label {
                        RowButton {
                            label: label.clone(),
                            enabled: row.can_make_default,
                            onclick: {
                                let id = id.clone();
                                move |()| browser(BrowserInput::MakeDefault { id: id.clone() })
                            },
                        }
                    }
                    RowButton {
                        label: row.clear_label.clone(),
                        kind: RowButtonKind::Danger,
                        enabled: row.can_clear,
                        reason: row.clear_reason.clone(),
                        onclick: {
                            let id = id.clone();
                            move |()| browser(BrowserInput::RequestClear { id: id.clone() })
                        },
                    }
                    RowButton {
                        label: row.delete_label.clone(),
                        kind: RowButtonKind::Danger,
                        enabled: row.can_delete,
                        reason: row.delete_reason.clone(),
                        onclick: {
                            let id = id.clone();
                            move |()| browser(BrowserInput::RequestDelete { id: id.clone() })
                        },
                    }
                }
            }
        }
    }
}

/// Settings › Browser › Profiles: every profile, then a box to add one.
#[component]
fn BrowserProfiles(view: BrowserProfilesView) -> Element {
    let mut draft = use_signal(String::new);
    let mut add = move || {
        if !draft().trim().is_empty() {
            browser(BrowserInput::AddProfile { name: draft() });
            draft.set(String::new());
        }
    };
    rsx! {
        div { id: "browser-profiles" }
        SettingsSection { title: view.title.clone(),
            div { class: "ws-note", "{view.explanation}" }
            for row in view.rows.iter().cloned() {
                BrowserProfileRow { key: "{row.id}", row }
            }
            if let Some(error) = &view.error {
                div { class: "composer-error", role: "alert", "{error}" }
            }
            div { class: "ws-row", "data-row": "browser-profile-add",
                input {
                    class: "field browser-profile-new",
                    value: "{draft}",
                    disabled: !view.can_add,
                    placeholder: "{view.add_placeholder}",
                    aria_label: "{view.add_placeholder}",
                    oninput: move |event| draft.set(event.value()),
                    onkeydown: move |event| {
                        if event.key() == Key::Enter {
                            add();
                        }
                    },
                }
                div { class: "ws-row-control",
                    RowButton {
                        label: view.add_label.clone(),
                        enabled: view.can_add && !draft().trim().is_empty(),
                        reason: view.disabled_reason.clone(),
                        onclick: move |()| add(),
                    }
                }
            }
        }
    }
}

/// The Browser section (plan 01a25310): the installed browser, the original profile's folder in
/// the style of the folder rows above it, the allowed sites, then the profiles (plan
/// 01a27bad-f70c), each with its own Sign in and Clear, and Clear or Delete ask first.
#[component]
fn BrowserSection(view: BrowserSettingsView, open_links_in: OpenLinksIn) -> Element {
    rsx! {
        div { id: "{view.anchor}", class: "ws-page",
            SettingsSection { title: view.title.clone(),
                div { class: "ws-note", "{view.explanation}" }
                ValueRow {
                    id: "browser-installed".to_owned(),
                    label: "Browser".to_owned(),
                    description: view.detail.clone(),
                    value: view.status_label.clone(),
                }
                TextRow {
                    view: view.location.clone(),
                    oncommit: |text| browser(BrowserInput::LocationCommitted { text }),
                    onreset: |_| browser(BrowserInput::ResetLocation),
                }
                crate::default_browser::DefaultBrowserRow {}
                crate::default_browser::OpenLinksRow { current: open_links_in }
                BrowserSites { view: view.sites.clone() }
            }
            BrowserProfiles { view: view.profiles.clone() }
            if let Some(notice) = &view.notice {
                div { class: "subtitle", "{notice}" }
            }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            BrowserPages { view: view.pages.clone() }
            if let Some(import) = &view.import {
                ImportSignInsSheet { view: import.clone() }
            }
            if let Some(confirm) = &view.confirm {
                Modal {
                    title: confirm.heading.clone(),
                    small: true,
                    onclose: |()| browser(BrowserInput::CancelConfirm),
                    footer: rsx! {
                        button { class: "btn", "data-slot": "button", onclick: |_| browser(BrowserInput::CancelConfirm), "{confirm.cancel_label}" }
                        button {
                            class: "btn danger",
                            "data-slot": "button",
                            onclick: |_| browser(BrowserInput::Confirm),
                            "{confirm.confirm_label}"
                        }
                    },
                    p { class: "para", "{confirm.message}" }
                }
            }
        }
    }
}

/// The Worktrees page (OT plan 4ae66d2c): scope bar, the repository's own commands, then the
/// Creation, Branches and Cleanup cards (Preview and Clean up now in Cleanup's heading, their
/// results at its foot) and Recent cleanup.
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
                status: view.scope_status.clone(),
                reset_label: view.scope_reset_label.clone(),
                reset_note: view.scope_reset_note.clone(),
                can_reset: view.scope_can_reset,
                onreset: |()| worktrees(WorktreeInput::ResetScope),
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
                    ChoiceRow {
                        view: view.thread_mode.clone(),
                        onchange: |value| worktrees(WorktreeInput::ThreadModeChosen { value }),
                        onreset: reset,
                    }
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
                        TextRow {
                            view: view.sparse_patterns_path.clone(),
                            oncommit: |text| worktrees(WorktreeInput::SparsePatternsPathCommitted { text }),
                            onreset: reset,
                        }
                        ToggleRow {
                            view: view.fast_clone.clone(),
                            onchange: |on| worktrees(WorktreeInput::FastCloneToggled { on }),
                            onreset: reset,
                        }
                        ToggleRow {
                            view: view.prepare_while_typing.clone(),
                            onchange: |on| worktrees(WorktreeInput::PrepareWhileTypingToggled { on }),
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
                    for example in view.branch_examples.iter() {
                        ValueRow {
                            key: "{example.label}",
                            id: ot_app_core::setting_key(&example.label),
                            label: example.label.clone(),
                            description: example.note.clone(),
                            value: example.name.clone(),
                            sub: true,
                        }
                    }
                    if let Some(instructions) = &view.branch_instructions {
                        TextRow {
                            view: instructions.clone(),
                            area: view.branch_instructions_max,
                            oncommit: |text| worktrees(WorktreeInput::BranchInstructionsCommitted { text }),
                            onreset: reset,
                        }
                    }
                    TextRow {
                        view: view.branch_prefix.clone(),
                        oncommit: |text| worktrees(WorktreeInput::BranchPrefixCommitted { text }),
                        onreset: reset,
                    }
                }
                SettingsSection {
                    title: view.cleanup_heading.clone(),
                    description: Some(view.cleanup_note.clone()),
                    action: rsx! { CleanupActions { view: view.clone() } },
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
                    PreviewResults { view: view.clone() }
                }
                CleanupLog { view: view.clone() }
                // A project or repository resets from the scope bar; this stays for All repositories.
                if view.can_reset_scope && view.scope_repository_id.is_none() && view.scope_project_id.is_none() {
                    div { class: "ws-reset-scope",
                        RowButton {
                            label: view.reset_scope_label.clone(),
                            enabled: view.can_change,
                            reason: Some(view.reset_scope_description.clone()),
                            onclick: |()| worktrees(WorktreeInput::ResetScope),
                        }
                        span { class: "ws-row-desc", "{view.reset_scope_description}" }
                    }
                }
            }
        }
    }
}

/// A repository's own worktree commands and `setup` and `teardown` lists from
/// `.openthrottle/worktree.json` (OT plan a2a61f62): the exact text each runs, a list's timeout,
/// whether it is approved, and Approve or Revoke. A command never runs until
/// the user approved this text; a file that changed since needs approving again.
#[component]
fn WorktreeCommands(view: WorktreeCommandsView) -> Element {
    rsx! {
        SettingsSection { title: view.heading.clone(), description: Some(view.description.clone()),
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
                                if let Some(timeout) = &row.timeout_label {
                                    div { class: "ws-row-desc", "{timeout}" }
                                }
                            }
                            div { class: "ws-row-control ws-row-actions",
                                if row.approved {
                                    button {
                                        class: "btn",
                                        "data-slot": "button",
                                        disabled: !row.can_revoke || row.busy,
                                        "data-tip": "{tip}",
                                        aria_label: "Revoke approval of the {row.label}",
                                        onclick: move |_| worktrees(WorktreeInput::RevokeCommand { kind: revoke_kind.clone() }),
                                        "Revoke"
                                    }
                                } else {
                                    button {
                                        class: "btn primary",
                                        "data-slot": "button",
                                        disabled: !row.can_approve || row.busy,
                                        "data-tip": "{tip}",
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

/// The worktrees automation runs left, by automation: size, run, state, and removing them. Removing
/// one with uncommitted or unpushed work asks in its row first.
#[component]
fn AutomationWorktreesSection(view: AutomationWorktreesView) -> Element {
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
                    onclick: |()| automation_worktrees(AutomationWorktreeInput::Refresh),
                }
                ActionButton {
                    label: view.remove_clean_label.clone(),
                    enabled: view.can_remove_clean,
                    reason: view.disabled_reason.clone(),
                    primary: false,
                    onclick: |()| automation_worktrees(AutomationWorktreeInput::RemoveClean),
                }
                ActionButton {
                    label: view.prune_label.clone(),
                    enabled: view.can_prune,
                    reason: view.disabled_reason.clone(),
                    primary: false,
                    onclick: |()| automation_worktrees(AutomationWorktreeInput::PruneBranches),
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
                section { key: "{group.automation_id}", class: "ws-section",
                    h4 { class: "ws-subheading", "{group.title}" }
                    div { class: "subtitle", "{group.subtitle}" }
                    div { class: "ws-card",
                        for row in group.rows.iter() {
                            AutomationWorktreeRow { key: "{row.checkout_id}", row: row.clone() }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn AutomationWorktreeRow(row: ot_app_core::AutomationWorktreeRowView) -> Element {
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
                        "data-slot": "button",
                        onclick: move |_| {
                            automation_worktrees(AutomationWorktreeInput::Confirm {
                                checkout_id: confirm_id.clone(),
                            });
                        },
                        "{row.confirm_label}"
                    }
                    button {
                        class: "btn",
                        "data-slot": "button",
                        onclick: |_| automation_worktrees(AutomationWorktreeInput::CancelConfirm),
                        "Cancel"
                    }
                } else {
                    button {
                        class: "btn",
                        "data-slot": "button",
                        disabled: !row.can_remove,
                        "data-tip": row.remove_disabled_reason.clone().unwrap_or_default(),
                        onclick: move |_| {
                            automation_worktrees(AutomationWorktreeInput::Remove {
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

/// "Preview cleanup" and "Clean up now", at the right of the Cleanup heading.
#[component]
fn CleanupActions(view: WorktreeSettingsView) -> Element {
    let preview = &view.preview;
    let clean_now = &view.clean_now;
    let reason = view
        .disabled_reason
        .clone()
        .or_else(crate::scope_bar::action_note);
    rsx! {
        RowButton {
            label: preview.button_label.clone(),
            enabled: preview.can_run,
            reason: reason.clone(),
            onclick: |()| worktrees(WorktreeInput::PreviewCleanup),
        }
        RowButton {
            label: clean_now.button_label.clone(),
            enabled: clean_now.can_run,
            reason,
            onclick: |()| worktrees(WorktreeInput::CleanUpNow),
        }
    }
}

/// What "Preview cleanup" and "Clean up now" found, at the foot of the Cleanup card.
#[component]
fn PreviewResults(view: WorktreeSettingsView) -> Element {
    let preview = &view.preview;
    let clean_now = &view.clean_now;
    rsx! {
        if preview.running || clean_now.running {
            div { class: "ws-note", "Working…" }
        }
        for error in [&preview.error, &clean_now.error].into_iter().flatten() {
            div { class: "ws-note", role: "alert",
                span { class: "ws-error", "{error}" }
            }
        }
        for summary in [&clean_now.summary, &preview.summary].into_iter().flatten() {
            div { class: "ws-note ws-preview-summary", "{summary}" }
        }
        for (index, row) in clean_now.rows.iter().chain(&preview.rows).enumerate() {
            div { key: "{index}", class: "ws-row sub",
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

/// "Recent cleanup": what cleanup removed or kept, newest first, and "Load more".
#[component]
fn CleanupLog(view: WorktreeSettingsView) -> Element {
    let log = &view.cleanup_log;
    let more = log.can_load_more || (log.loading && !log.rows.is_empty());
    rsx! {
        SettingsSection {
            title: log.heading.clone(),
            action: more.then(|| rsx! {
                RowButton {
                    label: log.load_more_label.clone(),
                    enabled: log.can_load_more,
                    reason: view.disabled_reason.clone(),
                    onclick: |()| worktrees(WorktreeInput::LoadMoreCleanupLog),
                }
            }),
            if let Some(error) = &log.error {
                div { class: "ws-note", role: "alert",
                    span { class: "ws-error", "{error}" }
                }
            }
            if log.rows.is_empty() {
                div { class: "ws-note",
                    if log.loading { "Working…" } else { "{log.empty_label}" }
                }
            }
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
}

/// One agent CLI as a settings row: name and version, the account a run on it would bill (or the
/// fix it needs, or how to install it), and its status pill on the right.
#[component]
pub(crate) fn AgentRow(agent: AgentRowView) -> Element {
    rsx! {
        div { class: "ws-row", "data-row": "agent-{agent.id}",
            div { class: "ws-row-text",
                div { class: "ws-row-title",
                    "{agent.name}"
                    if let Some(version) = &agent.version {
                        span { class: "ws-unit", " {version}" }
                    }
                }
                if let Some(account) = &agent.account {
                    div { class: "ws-row-desc", "Billed to {account}" }
                } else if let Some(note) = &agent.account_note {
                    div { class: "ws-row-desc", "{note}" }
                }
                if let Some(fix) = &agent.fix {
                    div { class: "caption warn", "{fix}" }
                }
                if let Some(how) = &agent.install_method {
                    div { class: "ws-row-desc", "Installed with {how}" }
                }
                if let Some(line) = &agent.update_line {
                    div { class: "ws-row-desc", "{line}" }
                }
                if let Some(note) = &agent.update_note {
                    div { class: "caption", "{note}" }
                }
                if let Some(note) = &agent.subagents_note {
                    div { class: "caption", "{note}" }
                }
                if let Some(install) = &agent.install {
                    div { class: "install",
                        button {
                            class: "link",
                            r#type: "button",
                            "data-tip": "{install.url}",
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
            div { class: "ws-row-control",
                if agent.can_update {
                    RowButton {
                        label: if agent.updating { "Updating…".to_owned() } else { "Update".to_owned() },
                        enabled: agent.update_enabled,
                        reason: agent.update_disabled_reason.clone(),
                        onclick: {
                            let driver = agent.id.clone();
                            move |()| send(Intent::UpdateAgent { driver: driver.clone() })
                        },
                    }
                }
                Pill { label: agent.status_label.clone(), tone: agent.tone }
            }
        }
    }
}

/// Settings › Composer: the live Markdown editor's switch, and queue or steer.
#[component]
fn ComposerSection(
    on: bool,
    label: String,
    description: String,
    steer: bool,
    follow_ups_label: String,
    follow_ups_description: String,
    suggest: bool,
    suggest_label: String,
    suggest_description: String,
) -> Element {
    rsx! {
        SettingsSection { title: "Composer".to_owned(),
            PlainRow {
                id: "composer-live-markdown",
                label,
                description,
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
            SegmentedRow {
                id: "composer-follow-ups",
                label: follow_ups_label,
                description: follow_ups_description,
                items: vec![("Queue".to_owned(), !steer), ("Steer".to_owned(), steer)],
                onpick: move |index| send(Intent::SetSteerFollowUps { enabled: index == 1 }),
            }
            PlainRow {
                id: "composer-suggest",
                label: suggest_label,
                description: suggest_description,
                input {
                    r#type: "checkbox",
                    role: "switch",
                    class: "ws-switch",
                    checked: suggest,
                    aria_checked: if suggest { "true" } else { "false" },
                    aria_labelledby: "composer-suggest-title",
                    aria_describedby: "composer-suggest-desc",
                    onchange: move |event| send(Intent::SetSuggestPrompts { enabled: event.checked() }),
                }
            }
        }
    }
}

/// Appearance: the color scheme, themes, accent, fonts and text size, with a small live preview.
/// Everything applies at once: the page root and the sandboxed frames follow
/// [`crate::use_appearance`]'s signal, the text size follows [`crate::use_text_scale`]'s.
#[component]
fn AppearancePage(announcements: AnnouncementLevel) -> Element {
    let (Some(appearance), Some(scale)) = (
        try_use_context::<Signal<AppearancePrefs>>(),
        try_use_context::<Signal<TextScale>>(),
    ) else {
        return rsx! {};
    };
    let (Some(mut themes), Some(system_dark)) =
        (try_use_context::<Themes>(), try_use_context::<SystemDark>())
    else {
        return rsx! {};
    };
    // Files put in the folder, or fixed there, since it was read.
    use_effect(move || {
        let library = themes.peek_library().reloaded();
        themes.set_library(library);
    });
    let mut deleting = use_signal(|| None::<String>);
    let mut importing = use_signal(|| false);
    let mut viewing_css = use_signal(|| None::<String>);
    let prefs = appearance();
    if themes.draft.read().is_some() {
        return rsx! {
            ThemeEditor {
                themes,
                appearance,
                preview: rsx! { AppearancePreview { view: prefs.preview() } },
            }
        };
    }
    let library = themes.library();
    let published = themes.published();
    let machine_cards = prefs.machine_cards(&catalogue());
    let viewed =
        viewing_css().and_then(|id| machine_cards.iter().find(|card| card.id == id).cloned());
    let allow_css = move |css: String| update(appearance, |p| p.with_css_allowed(&css));
    let page = prefs.page(&catalogue(), scale());
    // The accent picker shows the colour the theme would use in the scheme the page is in now.
    let accent_default = if prefs.scheme == AppearanceScheme::Dark {
        page.accent_default_dark.clone()
    } else {
        page.accent_default_light.clone()
    };
    let accent_value = page.accent.clone().unwrap_or(accent_default);
    rsx! {
        div { class: "ws-page appearance-page",
            SettingsSection { title: "Color".to_owned(),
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
                    id: "ap-theme",
                    label: page.palette_label.clone(),
                    description: page.palette_help.clone(),
                    ThemeCards {
                        id: "ap-theme",
                        themes: page.palettes.clone(),
                        sides: page.theme_sides.clone(),
                        onpick: move |pick: ThemePick| update(appearance, |p| match pick.side {
                            Some(side) => p.with_side_theme(&catalogue(), side, &pick.id),
                            None => p.with_theme(&catalogue(), &pick.id),
                        }),
                        own: library.themes().iter().map(|own| own.id.clone()).collect::<Vec<_>>(),
                        with_image: library
                            .themes()
                            .iter()
                            .filter(|own| own.image.is_some())
                            .map(|own| own.id.clone())
                            .collect::<Vec<_>>(),
                        onaction: move |(id, action): (String, ThemeAction)| {
                            act(&id, action, appearance, themes, system_dark, deleting);
                        },
                        oncreate: move |()| {
                            let prefs = appearance.peek();
                            let side = prefs.scheme.side(*system_dark.0.peek());
                            themes.draft.set(Some(ThemeDraft::create(&prefs, &catalogue(), side)));
                        },
                        onimport: move |()| importing.set(true),
                        machine: machine_cards.clone(),
                        onviewcss: move |id| viewing_css.set(Some(id)),
                        onallowcss: allow_css,
                    }
                    BrokenThemes { files: library.broken().to_vec() }
                    BrokenThemes { files: published.problems.clone(), machine: published.machine.clone() }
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
            SettingsSection { title: "Text".to_owned(),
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
                            "data-slot": "button",
                            aria_label: "Decrease text size",
                            disabled: !page.can_decrease_text,
                            onclick: move |_| zoom(scale, TextZoom::Decrease),
                            "\u{2212}"
                        }
                        span { class: "ap-percent", "{page.text_size_percent}%" }
                        button {
                            r#type: "button",
                            class: "btn",
                            "data-slot": "button",
                            aria_label: "Increase text size",
                            disabled: !page.can_increase_text,
                            onclick: move |_| zoom(scale, TextZoom::Increase),
                            "+"
                        }
                    }
                }
                PlainRow {
                    id: "ap-render-math",
                    label: "Render math".to_owned(),
                    description: "Typeset formulas in replies and Markdown previews: $\u{2026}$, $$\u{2026}$$, \\(\u{2026}\\), \\[\u{2026}\\] and math code blocks. Copying one gives its TeX.".to_owned(),
                    input {
                        r#type: "checkbox",
                        role: "switch",
                        class: "ws-switch",
                        checked: prefs.render_math,
                        aria_checked: if prefs.render_math { "true" } else { "false" },
                        aria_labelledby: "ap-render-math-title",
                        aria_describedby: "ap-render-math-desc",
                        onchange: move |event| {
                            let on = event.checked();
                            update(appearance, |p| p.with_render_math(on));
                        },
                    }
                }
            }
            crate::panels::MotionSection { appearance }
            crate::broadcast_mode::ScreenSharingSection { appearance }
            SettingsSection { title: "Accessibility".to_owned(),
                PlainRow {
                    id: "ap-announcements",
                    label: "Announcements".to_owned(),
                    description: "How much of a thread a screen reader is told. Permission requests, questions and errors are always announced.".to_owned(),
                    div { class: "segmented", role: "group", aria_labelledby: "ap-announcements-title",
                        for level in AnnouncementLevel::ALL {
                            button {
                                key: "{level.slug()}",
                                r#type: "button",
                                class: if level == announcements { "seg selected" } else { "seg" },
                                aria_pressed: "{level == announcements}",
                                onclick: move |_| send(Intent::SetAnnouncementLevel { level }),
                                "{level.label()}"
                            }
                        }
                    }
                }
            }
            AppearancePreview { view: prefs.preview() }
            if let Some(id) = deleting() {
                DeleteTheme { key: "{id}", id, onclose: move |()| deleting.set(None) }
            }
            if let Some(card) = viewed {
                HeldCss { card, onallow: allow_css, onclose: move |()| viewing_css.set(None) }
            }
            if importing() {
                ImportThemes { themes, appearance, onclose: move |()| importing.set(false) }
            }
        }
    }
}

/// Settings › Terminal › Shell: the shell the integrated terminal runs and its arguments (the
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
        if let Some(row) = view.pages.clone() {
            SettingsSection { title: "Pages".to_owned(),
                PagesRow {
                    row,
                    enabled: view.can_change,
                    disabled_reason: view.change_disabled_reason.clone(),
                }
            }
        }
    }
}

/// Settings › Terminal › Pages that commands open (the daemon's setting).
#[component]
fn PagesRow(row: TerminalPagesRowView, enabled: bool, disabled_reason: Option<String>) -> Element {
    let tooltip = disabled_reason.unwrap_or_default();
    rsx! {
        PlainRow {
            id: "tm-pages",
            label: row.label.clone(),
            description: row.help.clone(),
            div { class: "segmented", role: "group", aria_labelledby: "tm-pages-title",
                for option in row.options.iter().cloned() {
                    button {
                        key: "{option.id}",
                        r#type: "button",
                        class: if option.selected { "seg selected" } else { "seg" },
                        "data-tip": "{tooltip}",
                        aria_pressed: "{option.selected}",
                        disabled: !enabled || row.busy,
                        onclick: move |_| terminal_settings(TerminalSettingsInput::SetPagesTarget {
                            id: option.id.clone(),
                        }),
                        "{option.label}"
                    }
                }
            }
        }
        if let Some(error) = &row.error {
            div { class: "ws-error", role: "alert", "{error}" }
        }
    }
}

/// Settings › Terminal › Appearance: the terminal's font, size and theme (this device's appearance
/// prefs).
#[component]
fn TerminalAppearanceSection() -> Element {
    let Some(appearance) = try_use_context::<Signal<AppearancePrefs>>() else {
        return rsx! {};
    };
    let page = appearance().terminal_page(&catalogue());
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
                        "data-slot": "button",
                        aria_label: "Smaller terminal text",
                        disabled: !page.can_decrease_size,
                        onclick: move |_| update(appearance, |p| p.with_terminal_font_size(size - 1)),
                        "\u{2212}"
                    }
                    span { class: "ap-percent", "{page.font_size} pt" }
                    button {
                        r#type: "button",
                        class: "btn",
                        "data-slot": "button",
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
                        "data-tip": "{tooltip}",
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
                        "data-slot": "button",
                        disabled: !row.can_save,
                        onclick: move |_| onsave.call(()),
                        if row.busy { "Saving…" } else { "Save" }
                    }
                }
            }
        }
    }
}

/// Settings › Appearance › Preview: an interface sample and a code sample drawn in the live tokens,
/// so a change to the theme, accent, fonts or size shows here as it is made. The samples
/// are app-core's; only the chosen language is an input. The code is highlighted as the Files view
/// highlights it, so a theme's syntax colours show too.
#[component]
fn AppearancePreview(view: AppearancePreviewView) -> Element {
    let Some(appearance) = try_use_context::<Signal<AppearancePrefs>>() else {
        return rsx! {};
    };
    let selected = view
        .languages
        .iter()
        .find(|choice| choice.selected)
        .map(|choice| choice.id.clone())
        .unwrap_or_default();
    // Numbers right-aligned to the widest, so the code starts in one column.
    let width = view.lines.len().to_string().len();
    let extension = view.file_name.rsplit('.').next().unwrap_or_default();
    let (code, _) = highlighted(extension, &view.lines.join("\n"));
    let lines: Vec<(String, Vec<FileSpanView>)> = code
        .into_iter()
        .enumerate()
        .map(|(index, line)| (format!("{:>width$}", index + 1), line.spans))
        .collect();
    rsx! {
        SettingsSection { title: view.title.clone(), description: Some(view.description.clone()),
            div { class: "ap-preview", aria_label: "Interface sample",
                div { class: "ap-preview-row",
                    div { class: "ap-preview-text",
                        div { class: "ap-preview-title", "{view.row_title}" }
                        div { class: "ap-preview-detail",
                            "{view.row_detail} "
                            span { class: "ap-preview-link", "{view.row_link}" }
                        }
                    }
                    span { class: "pill ap-preview-pill", "{view.row_status}" }
                    span { class: "btn primary ap-preview-button", "data-slot": "button", aria_hidden: "true", "{view.row_action}" }
                }
            }
            div { class: "ap-code",
                div { class: "ap-code-head",
                    span { class: "ap-code-file mono", "{view.file_name}" }
                    span { class: "ws-select ap-code-language",
                        select {
                            aria_label: "{view.language_label}",
                            onchange: move |event| {
                                let language = PreviewLanguage::from_id(&event.value());
                                update(appearance, |p| p.with_preview_language(language));
                            },
                            for choice in view.languages.iter() {
                                option {
                                    key: "{choice.id}",
                                    value: "{choice.id}",
                                    selected: choice.id == selected,
                                    "{choice.label}"
                                }
                            }
                        }
                        Chevron { down: true }
                    }
                }
                pre { class: "ap-code-body mono", aria_label: "Code sample in {view.file_name}",
                    for (number, spans) in lines.into_iter() {
                        div { key: "{number}", class: "ap-code-line",
                            span { class: "ap-code-number", aria_hidden: "true", "{number}" }
                            span { class: "ap-code-text",
                                for (index, span) in spans.into_iter().enumerate() {
                                    span { key: "{index}", class: token_class(span.class), "{span.text}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// One terminal theme as a button: its name under a strip of its colours, light and dark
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

/// A strip of a theme's colours: the first is the strip's background, the
/// rest its dots. `class` is `light` or `dark` (the stylesheet shows the one matching the scheme in
/// force).
fn chips(colors: &[String], class: &str) -> Element {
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
