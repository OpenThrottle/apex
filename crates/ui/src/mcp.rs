//! MCP servers (OT plan c95247a4): the Settings section ("MCP & Skills": your servers, the catalog,
//! the connect form with its scope picker, a manage panel per server and the hidden skills, drawn by
//! `mcp_skills`) and the card on a repository's page (each server's Inherit / On / Off, with a
//! collapsed "runs differently here" box for its own URL or command, and add-by-URL). Every word, flag
//! and hint comes from app-core's `McpSettingsView` and `McpRepositoryView`; a box that has not been
//! sent yet keeps its text here, and a secret box empties itself the moment it is sent: a saved
//! value never comes back to the screen, only its masked hint does.

use std::sync::atomic::{AtomicU64, Ordering};

use dioxus::prelude::*;
use ot_app_core::{
    Intent, McpAddByUrlView, McpBadgeView, McpConnectForm, McpConnectView, McpEntryForm,
    McpImportInput, McpImportRowView, McpImportView, McpInput, McpManageView, McpMergeInput,
    McpMergeView, McpOAuthClientEntry, McpOAuthView, McpOpenUrlView, McpOverrideRowView,
    McpPresetView, McpRepositoryView, McpSecretEntry, McpSecretRowView, McpServerRowView,
    McpSettingsView, McpToolsView, McpTransportKind, McpTransportOverrideView, Tone,
    mcp_name_problem,
};

use ot_app_core::secrets_settings::{is_reference, save_label};

use crate::common::{Banner, Icon, Pill, Segmented, Switch, send};
use crate::credential::{CredentialField, field_state, use_cleared_when_saved};
use crate::mcp_skills::SkillsSection;
use crate::settings_rows::{Chevron, SettingsSection};

fn mcp(input: McpInput) {
    send(Intent::Mcp { input });
}

/// The `<option>` values of the tri-state select.
fn choice_value(enabled: Option<bool>) -> &'static str {
    match enabled {
        None => "inherit",
        Some(true) => "on",
        Some(false) => "off",
    }
}

#[component]
fn Badges(badges: Vec<McpBadgeView>) -> Element {
    rsx! {
        for badge in badges.iter() {
            Pill { key: "{badge.label}", label: badge.label.clone(), tone: badge.tone }
        }
    }
}

#[component]
fn DocsLink(url: Option<String>) -> Element {
    rsx! {
        if let Some(url) = url {
            a {
                class: "mcp-docs",
                href: "{url}",
                target: "_blank",
                rel: "noopener noreferrer",
                "Docs"
            }
        }
    }
}

/// The last sign-in URL opened, so drawing the section again never opens one twice.
static OPENED_URL: AtomicU64 = AtomicU64::new(0);

/// Opens a sign-in URL in the default browser once per `id`: the desktop webview hands any
/// navigation to an http(s) URL to the system browser and stays where it is.
#[component]
fn OpenUrl(open: Option<McpOpenUrlView>) -> Element {
    use_effect(use_reactive!(|open| {
        if let Some(open) = open
            && OPENED_URL.swap(open.id, Ordering::Relaxed) != open.id
            && let Ok(url) = serde_json::to_string(&open.url)
        {
            document::eval(&format!("window.location.assign({url});"));
        }
    }));
    rsx! {}
}

/// Settings › MCP & Skills: the configured servers (the intro as their caption), adding one from a
/// preset or by URL, then the hidden skills.
#[component]
pub fn McpSection(view: McpSettingsView) -> Element {
    rsx! {
        OpenUrl { open: view.open_url.clone() }
        div { id: "{view.anchor}",
            div { class: "ws-page",
                if let Some(error) = &view.error {
                    Banner { text: error.clone(), tone: Tone::Danger }
                }
                if let Some(notice) = &view.notice {
                    div { class: "subtitle", role: "status", {crate::os_words::words(&notice)} }
                }
                if let Some(reason) = &view.disabled_reason && view.loaded {
                    div { class: "subtitle", {crate::os_words::words(&reason)} }
                }
                if let Some(message) = &view.empty_message {
                    div { class: "subtitle", {crate::os_words::words(&view.intro)} }
                    div { class: "subtitle", {crate::os_words::words(&message)} }
                } else {
                    div { class: "mcp-merge-bar",
                        MergeButton { view: view.merge.clone() }
                    }
                    MergeList { view: view.merge.clone() }
                    SettingsSection {
                        title: view.servers_heading.clone(),
                        description: Some(view.intro.clone()),
                        for server in view.servers.iter() {
                            ServerRow { key: "{server.id}", server: server.clone() }
                            if server.selected && let Some(manage) = view.manage.clone() {
                                ManagePanel { key: "{manage.instance_id}", view: manage }
                            }
                        }
                    }
                    if let Some(connect) = view.connect.clone() {
                        ConnectForm { key: "{connect.preset_key:?}", view: connect }
                    } else {
                        SettingsSection { title: view.add_heading.clone(),
                            for preset in view.presets.iter() {
                                PresetRow { key: "{preset.key:?}", preset: preset.clone() }
                            }
                        }
                    }
                    SkillsSection { view: view.skills.clone() }
                }
            }
        }
    }
}

/// One configured server: name, kind, how it is reached, badges, the switch and "Manage".
#[component]
fn ServerRow(server: McpServerRowView) -> Element {
    let id = server.id.clone();
    let toggle_id = server.id.clone();
    let selected = server.selected;
    rsx! {
        div { class: "ws-row mcp-settings-server", "data-server": "{server.name}",
            div { class: "ws-row-text",
                div { class: "title-row",
                    span { class: "ws-row-title", "{server.name}" }
                    Pill {
                        label: server.kind_label.clone(),
                        tone: if server.builtin { Tone::Active } else { Tone::Neutral },
                    }
                    Badges { badges: server.badges.clone() }
                    if let Some(sign_in) = &server.sign_in {
                        Pill { label: sign_in.label.clone(), tone: sign_in.tone }
                    }
                }
                div { class: "ws-row-desc mcp-transport", title: "{server.transport}", "{server.transport}" }
                if server.needs_secret.is_some() || server.overrides_label.is_some() {
                    div { class: "ws-row-meta",
                        if let Some(text) = &server.needs_secret {
                            span { class: "mcp-warn", "{text}" }
                        }
                        if let Some(text) = &server.overrides_label {
                            span { "{text}" }
                        }
                    }
                }
            }
            div { class: "ws-row-control ws-row-actions",
                span { class: "ws-unit", {crate::os_words::words(&server.status_label)} }
                Switch {
                    label: format!("{} on for all repositories", server.name),
                    on: server.enabled,
                    enabled: server.can_toggle,
                    reason: server.toggle_disabled_reason.clone(),
                    onchange: move |enabled| mcp(McpInput::SetGlobal {
                        instance_id: toggle_id.clone(),
                        enabled,
                    }),
                }
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    onclick: move |_| {
                        if selected {
                            mcp(McpInput::CloseManage);
                        } else {
                            mcp(McpInput::OpenManage { instance_id: id.clone() });
                        }
                    },
                    if selected { "Close" } else { "Manage" }
                }
            }
        }
    }
}

/// A catalog entry (or "Custom server") with its "Add" button.
#[component]
fn PresetRow(preset: McpPresetView) -> Element {
    let key = preset.key.clone();
    rsx! {
        div { class: "ws-row", "data-preset": "{preset.name}",
            div { class: "ws-row-text",
                div { class: "title-row",
                    span { class: "ws-row-title", "{preset.name}" }
                    Badges { badges: preset.badges.clone() }
                }
                div { class: "ws-row-desc", {crate::os_words::words(&preset.description)} }
                if !preset.auth_labels.is_empty() || preset.docs_url.is_some() {
                    div { class: "ws-row-meta",
                        for label in preset.auth_labels.iter() {
                            span { key: "{label}", "{label}" }
                        }
                        DocsLink { url: preset.docs_url.clone() }
                    }
                }
            }
            div { class: "ws-row-control",
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    disabled: !preset.can_add,
                    "data-tip": preset.add_disabled_reason.clone().unwrap_or_default(),
                    onclick: move |_| mcp(McpInput::OpenConnect { preset_key: key.clone() }),
                    "Add"
                }
            }
        }
    }
}

/// One draft env var or header of a custom server.
#[derive(Clone, PartialEq)]
struct EntryDraft {
    key: String,
    value: String,
    secret: bool,
}

/// The connect form: a name, then the preset's secrets or a custom server's transport.
#[component]
fn ConnectForm(view: McpConnectView) -> Element {
    let custom = view.preset_key.is_none();
    let mut name = use_signal(String::new);
    let mut kind = use_signal(|| McpTransportKind::Http);
    let command = use_signal(String::new);
    let args = use_signal(String::new);
    let url = use_signal(String::new);
    let mut entries = use_signal(Vec::<EntryDraft>::new);
    let field_count = view.secret_fields.len();
    let mut secrets = use_signal(move || vec![String::new(); field_count]);
    let oauth_default = view.oauth_default || view.oauth_only;
    let mut oauth = use_signal(move || oauth_default);

    let typed = name();
    let problem = if typed.trim().is_empty() {
        None
    } else {
        mcp_name_problem(&typed, &view.taken_names)
    };
    let http = kind() == McpTransportKind::Http;
    let entry_word = if http { "header" } else { "variable" };
    // OAuth is a choice for a preset that offers it, and for a custom server with a URL.
    let show_oauth_choice = view.oauth_offered && !view.oauth_only && (!custom || http);
    let signs_in = view.oauth_only || (show_oauth_choice && oauth());

    let preset_key = view.preset_key.clone();
    let mut scope = use_signal(|| 0usize);
    let scope_options = view.scope_options.clone();
    let fields: Vec<String> = view.secret_fields.iter().map(|f| f.field.clone()).collect();
    let mut submit = move || {
        mcp(McpInput::Connect {
            form: McpConnectForm {
                preset_key: preset_key.clone(),
                name: name(),
                kind: kind(),
                command: command(),
                args: args(),
                url: url(),
                entries: entries()
                    .into_iter()
                    .map(|e| McpEntryForm {
                        key: e.key,
                        value: e.value,
                        secret: e.secret,
                    })
                    .collect(),
                secrets: fields
                    .iter()
                    .cloned()
                    .zip(secrets())
                    .map(|(field, value)| McpSecretEntry { field, value })
                    .collect(),
                oauth: signs_in,
                repository_id: scope_options
                    .get(scope())
                    .and_then(|o| o.repository_id.clone()),
            },
        });
        // A reference may have to be mended or saved unchecked, so the form stays as it is until
        // the server was added, which closes it.
        let keeps = secrets.peek().iter().any(|value| is_reference(value))
            || entries
                .peek()
                .iter()
                .any(|entry| is_reference(&entry.value));
        if keeps {
            return;
        }
        // The values are sent: the boxes empty at once.
        secrets.set(vec![String::new(); field_count]);
        for entry in entries.write().iter_mut().filter(|e| e.secret) {
            entry.value.clear();
        }
    };

    let typed_fields: Vec<_> = if custom {
        entries()
            .iter()
            .map(|entry| field_state(&entry.value))
            .collect()
    } else if signs_in {
        Vec::new()
    } else {
        secrets().iter().map(|value| field_state(value)).collect()
    };
    let blocked = typed_fields.iter().any(|field| field.blocks_save);

    rsx! {
        SettingsSection { title: view.title.clone(),
            div { class: "ws-row mcp-form",
                div { class: "ws-row-text",
                    div { class: "ws-row-desc", {crate::os_words::words(&view.description)} }
                    div { class: "ws-row-meta",
                        for label in view.auth_labels.iter() {
                            span { key: "{label}", "{label}" }
                        }
                        Badges { badges: view.badges.clone() }
                        DocsLink { url: view.docs_url.clone() }
                    }
                    if let Some(transport) = &view.transport {
                        div { class: "ws-row-desc mcp-transport", "Connects to {transport}" }
                    }
                    if let Some(notes) = &view.notes {
                        div { class: "ws-row-desc", {crate::os_words::words(&notes)} }
                    }
                }
            }
            div { class: "ws-row",
                div { class: "ws-row-text",
                    label { class: "ws-row-title", r#for: "mcp-name", "Name" }
                    div { class: "ws-row-desc",
                        "Lower-case letters, digits and hyphens. Its tools appear as mcp__name__tool."
                    }
                    if let Some(problem) = &problem {
                        div { class: "ws-error", role: "alert", {crate::os_words::words(&problem)} }
                    }
                }
                div { class: "ws-row-control",
                    input {
                        id: "mcp-name",
                        r#type: "text",
                        class: "field ws-input",
                        value: "{name}",
                        placeholder: "{view.default_name}",
                        spellcheck: false,
                        autocomplete: "off",
                        aria_invalid: problem.is_some(),
                        oninput: move |event| name.set(event.value()),
                    }
                }
            }
            if view.scope_options.len() > 1 {
                div { class: "ws-row",
                    div { class: "ws-row-text",
                        label { class: "ws-row-title", r#for: "mcp-scope", "{view.scope_label}" }
                    }
                    div { class: "ws-row-control",
                        span { class: "ws-select compact",
                            select {
                                id: "mcp-scope",
                                onchange: move |event| {
                                    scope.set(event.value().parse().unwrap_or(0));
                                },
                                for (index, option) in view.scope_options.iter().enumerate() {
                                    option {
                                        key: "{index}",
                                        value: "{index}",
                                        selected: index == scope(),
                                        "{option.label}"
                                    }
                                }
                            }
                            Chevron { down: true }
                        }
                    }
                }
            }
            if custom {
                div { class: "ws-row",
                    div { class: "ws-row-text",
                        div { class: "ws-row-title", "How it connects" }
                        div { class: "ws-row-desc",
                            {crate::os_words::words("A URL is a remote server. A command runs on this Mac.")}
                        }
                    }
                    div { class: "ws-row-control",
                        Segmented {
                            label: "Transport",
                            items: vec![("URL".to_owned(), http), ("Command".to_owned(), !http)],
                            onpick: move |index| {
                                kind.set(if index == 0 {
                                    McpTransportKind::Http
                                } else {
                                    McpTransportKind::Stdio
                                });
                                entries.set(Vec::new());
                            },
                        }
                    }
                }
                if http {
                    TextBox {
                        title: "URL",
                        description: "An http or https address that speaks MCP.",
                        placeholder: "https://example.com/mcp",
                        value: url,
                    }
                } else {
                    TextBox {
                        title: "Command",
                        description: "The program to run, such as npx or uvx.",
                        placeholder: "npx",
                        value: command,
                    }
                    TextBox {
                        title: "Arguments",
                        description: "Separated by spaces.",
                        placeholder: "-y @example/server",
                        value: args,
                    }
                }
                for (index, entry) in entries().into_iter().enumerate() {
                    div { key: "{index}", class: "ws-row mcp-entry",
                        div { class: "ws-row-text mcp-entry-fields",
                            input {
                                r#type: "text",
                                class: "field ws-input",
                                aria_label: "Name of {entry_word} {index + 1}",
                                placeholder: if http { "Authorization" } else { "API_KEY" },
                                value: "{entry.key}",
                                spellcheck: false,
                                autocomplete: "off",
                                oninput: move |event| {
                                    if let Some(e) = entries.write().get_mut(index) {
                                        e.key = event.value();
                                    }
                                },
                            }
                            if entry.secret {
                                CredentialField {
                                    id: "mcp-entry-{index}",
                                    label: "Value of {entry_word} {index + 1}",
                                    placeholder: "Secret value",
                                    value: entry.value.clone(),
                                    oninput: move |text| {
                                        if let Some(e) = entries.write().get_mut(index) {
                                            e.value = text;
                                        }
                                    },
                                }
                            } else {
                                input {
                                    r#type: "text",
                                    class: "field ws-input",
                                    aria_label: "Value of {entry_word} {index + 1}",
                                    placeholder: "Value",
                                    value: "{entry.value}",
                                    spellcheck: false,
                                    autocomplete: "off",
                                    oninput: move |event| {
                                        if let Some(e) = entries.write().get_mut(index) {
                                            e.value = event.value();
                                            // Only a secret is read from 1Password.
                                            e.secret = is_reference(&e.value);
                                        }
                                    },
                                }
                            }
                        }
                        div { class: "ws-row-control ws-row-actions",
                            label { class: "mcp-check",
                                input {
                                    r#type: "checkbox",
                                    checked: entry.secret,
                                    onchange: move |event| {
                                        if let Some(e) = entries.write().get_mut(index) {
                                            e.secret = event.checked();
                                        }
                                    },
                                }
                                "Secret"
                            }
                            button {
                                r#type: "button",
                                class: "btn",
                                "data-slot": "button",
                                aria_label: "Remove {entry_word} {index + 1}",
                                onclick: move |_| {
                                    let mut list = entries.write();
                                    if index < list.len() {
                                        list.remove(index);
                                    }
                                },
                                "Remove"
                            }
                        }
                    }
                }
                div { class: "ws-row",
                    div { class: "ws-row-text",
                        div { class: "ws-row-desc",
                            if http {
                                "Headers sent with every request."
                            } else {
                                "Environment variables the command runs with."
                            }
                        }
                        if let Some(hint) = &view.reference_hint {
                            div { class: "ws-row-desc", {crate::os_words::words(&hint)} }
                        }
                    }
                    div { class: "ws-row-control",
                        button {
                            r#type: "button",
                            class: "btn",
                            "data-slot": "button",
                            onclick: move |_| entries.write().push(EntryDraft {
                                key: String::new(),
                                value: String::new(),
                                secret: false,
                            }),
                            if http { "Add header" } else { "Add variable" }
                        }
                    }
                }
            }
            if show_oauth_choice {
                div { class: "ws-row",
                    div { class: "ws-row-text",
                        div { class: "ws-row-title", "{view.oauth_label}" }
                        if let Some(note) = &view.oauth_note {
                            div { class: "ws-row-desc", {crate::os_words::words(&note)} }
                        }
                    }
                    div { class: "ws-row-control",
                        Switch {
                            label: view.oauth_label.clone(),
                            on: oauth(),
                            enabled: true,
                            reason: None,
                            onchange: move |on| oauth.set(on),
                        }
                    }
                }
            } else if view.oauth_only && let Some(note) = &view.oauth_note {
                div { class: "ws-row",
                    div { class: "ws-row-text",
                        div { class: "ws-row-title", "{view.oauth_label}" }
                        div { class: "ws-row-desc", {crate::os_words::words(&note)} }
                    }
                }
            }
            for (index, field) in view.secret_fields.iter().enumerate().filter(|_| !signs_in) {
                div { key: "{field.field}", class: "ws-row",
                    div { class: "ws-row-text",
                        label {
                            class: "ws-row-title",
                            r#for: "mcp-secret-{index}",
                            "{field.label}"
                        }
                        if let Some(note) = &field.note {
                            div { class: "ws-row-desc", {crate::os_words::words(&note)} }
                        }
                        div { class: "ws-row-desc", "Optional now: you can save it later from Manage." }
                    }
                    div { class: "ws-row-control",
                        CredentialField {
                            id: "mcp-secret-{index}",
                            label: field.label.clone(),
                            placeholder: "Paste the value",
                            value: secrets().get(index).cloned().unwrap_or_default(),
                            oninput: move |text| {
                                if let Some(v) = secrets.write().get_mut(index) {
                                    *v = text;
                                }
                            },
                        }
                    }
                }
            }
            if let Some(error) = &view.error {
                div { class: "ws-row",
                    div { class: "ws-error", role: "alert", {crate::os_words::words(&error)} }
                }
            }
            div { class: "ws-row",
                div { class: "ws-row-text",
                    if let Some(reason) = &view.submit_disabled_reason {
                        div { class: "ws-row-desc", {crate::os_words::words(&reason)} }
                    }
                }
                div { class: "ws-row-control ws-row-actions",
                    button {
                        r#type: "button",
                        class: "btn",
                        "data-slot": "button",
                        onclick: move |_| mcp(McpInput::CloseConnect),
                        "Cancel"
                    }
                    button {
                        r#type: "button",
                        class: "btn primary",
                        "data-slot": "button",
                        "data-saves": "mcp-connect",
                        disabled: !view.can_submit || problem.is_some() || blocked,
                        onclick: move |_| submit(),
                        {save_label(&view.submit_label, &typed_fields)}
                    }
                }
            }
        }
    }
}

/// A labelled text box that keeps what is typed in the parent's signal.
#[component]
fn TextBox(
    title: String,
    description: String,
    placeholder: String,
    mut value: Signal<String>,
) -> Element {
    rsx! {
        div { class: "ws-row",
            div { class: "ws-row-text",
                div { class: "ws-row-title", "{title}" }
                div { class: "ws-row-desc", {crate::os_words::words(&description)} }
            }
            div { class: "ws-row-control",
                input {
                    r#type: "text",
                    class: "field ws-input",
                    aria_label: "{title}",
                    value: "{value}",
                    placeholder: "{placeholder}",
                    spellcheck: false,
                    autocomplete: "off",
                    oninput: move |event| value.set(event.value()),
                }
            }
        }
    }
}

/// The manage panel of one server.
#[component]
fn ManagePanel(view: McpManageView) -> Element {
    let toggle_id = view.instance_id.clone();
    let remove_id = view.instance_id.clone();
    let confirm_id = view.instance_id.clone();
    rsx! {
        div { class: "mcp-panel", "data-manage": "{view.name}",
            div { class: "ws-row",
                div { class: "ws-row-text",
                    div { class: "title-row",
                        span { class: "ws-row-title", "Manage {view.name}" }
                        Badges { badges: view.badges.clone() }
                        DocsLink { url: view.docs_url.clone() }
                    }
                    div { class: "ws-row-desc mcp-transport", "{view.transport}" }
                    if let Some(notes) = &view.notes {
                        div { class: "ws-row-desc", {crate::os_words::words(&notes)} }
                    }
                    if let Some(error) = &view.error {
                        div { class: "ws-error", role: "alert", {crate::os_words::words(&error)} }
                    }
                }
            }
            div { class: "ws-row",
                div { class: "ws-row-text",
                    div { class: "ws-row-title", "{view.global_label}" }
                }
                div { class: "ws-row-control",
                    Switch {
                        label: view.global_label.clone(),
                        on: view.enabled,
                        enabled: view.can_toggle,
                        reason: view.toggle_disabled_reason.clone(),
                        onchange: move |enabled| mcp(McpInput::SetGlobal {
                            instance_id: toggle_id.clone(),
                            enabled,
                        }),
                    }
                }
            }
            if let Some(oauth) = view.oauth.clone() {
                OAuthBlock { instance_id: view.instance_id.clone(), view: oauth }
            }
            if let Some(note) = &view.secrets_note {
                div { class: "ws-note", {crate::os_words::words(&note)} }
            }
            for secret in view.secrets.iter() {
                SecretRow {
                    key: "{secret.field}",
                    instance_id: view.instance_id.clone(),
                    secret: secret.clone(),
                }
            }
            ToolsEditor { instance_id: view.instance_id.clone(), tools: view.tools.clone() }
            div { class: "ws-note",
                strong { "{view.overrides_heading}" }
                " {view.overrides_note}"
            }
            if view.overrides.is_empty() {
                div { class: "ws-note", "No repositories yet." }
            }
            for row in view.overrides.iter() {
                OverrideRow { key: "{row.repository_id}", row: row.clone() }
            }
            div { class: "ws-row",
                div { class: "ws-row-text",
                    if let Some(prompt) = &view.remove_prompt {
                        div { class: "ws-row-title", "{prompt}" }
                    } else if let Some(reason) = &view.remove_disabled_reason {
                        div { class: "ws-row-desc", {crate::os_words::words(&reason)} }
                    }
                }
                div { class: "ws-row-control ws-row-actions",
                    if view.remove_prompt.is_some() {
                        button {
                            r#type: "button",
                            class: "btn danger",
                            "data-slot": "button",
                            onclick: move |_| mcp(McpInput::RemoveConfirmed { instance_id: confirm_id.clone() }),
                            "Remove"
                        }
                        button {
                            r#type: "button",
                            class: "btn",
                            "data-slot": "button",
                            onclick: move |_| mcp(McpInput::RemoveCancelled),
                            "Cancel"
                        }
                    } else if !view.builtin {
                        button {
                            r#type: "button",
                            class: "btn danger",
                            "data-slot": "button",
                            disabled: !view.can_remove,
                            onclick: move |_| mcp(McpInput::RemoveAsked { instance_id: remove_id.clone() }),
                            "Remove server"
                        }
                    }
                }
            }
        }
    }
}

/// An OAuth server's sign-in: its state, "Sign in" (the daemon returns the URL, which the section
/// opens in the browser), "Sign out", and the user's own client (its secret write-only).
#[component]
fn OAuthBlock(instance_id: String, view: McpOAuthView) -> Element {
    let sign_in_id = instance_id.clone();
    let sign_out_id = instance_id.clone();
    let base = view.client_id.clone();
    let mut client_id = use_signal(|| base.clone());
    let reset = base.clone();
    use_effect(use_reactive!(|reset| client_id.set(reset)));
    let mut client_secret = use_signal(String::new);
    let field = field_state(&client_secret());
    use_cleared_when_saved(client_secret, view.client_secret_hint.clone());
    let save_client = move |_| {
        mcp(McpInput::SaveOAuthClient {
            instance_id: instance_id.clone(),
            client: McpOAuthClientEntry {
                client_id: client_id(),
                client_secret: client_secret(),
            },
        });
        if !is_reference(&client_secret.peek()) {
            client_secret.set(String::new());
        }
    };
    rsx! {
        div { class: "ws-row mcp-oauth",
            div { class: "ws-row-text",
                div { class: "title-row",
                    span { class: "ws-row-title", "Sign-in" }
                    Pill { label: view.status_label.clone(), tone: view.tone }
                }
                if let Some(detail) = &view.detail {
                    div { class: "ws-row-desc", {crate::os_words::words(&detail)} }
                }
                if let Some(url) = &view.waiting_url {
                    a {
                        class: "mcp-docs",
                        href: "{url}",
                        target: "_blank",
                        rel: "noopener noreferrer",
                        "Open the sign-in page again"
                    }
                }
                if let Some(reason) = &view.sign_in_disabled_reason {
                    div { class: "ws-row-desc", {crate::os_words::words(&reason)} }
                }
                if let Some(error) = &view.error {
                    div { class: "ws-error", role: "alert", {crate::os_words::words(&error)} }
                }
            }
            div { class: "ws-row-control ws-row-actions",
                if view.can_sign_out {
                    button {
                        r#type: "button",
                        class: "btn",
                        "data-slot": "button",
                        onclick: move |_| mcp(McpInput::SignOut { instance_id: sign_out_id.clone() }),
                        "Sign out"
                    }
                }
                button {
                    r#type: "button",
                    class: "btn primary",
                    "data-slot": "button",
                    disabled: !view.can_sign_in,
                    "data-tip": view.sign_in_disabled_reason.clone().unwrap_or_default(),
                    onclick: move |_| mcp(McpInput::SignIn { instance_id: sign_in_id.clone() }),
                    "{view.sign_in_label}"
                }
            }
        }
        div { class: "ws-row mcp-oauth-client",
            div { class: "ws-row-text",
                div { class: "title-row",
                    span { class: "ws-row-title",
                        if view.needs_own_client { "Your OAuth client" } else { "Your own OAuth client" }
                    }
                    if let Some(hint) = &view.client_secret_hint {
                        span { class: "mcp-hint", "{hint}" }
                    }
                }
                div { class: "ws-row-desc", {crate::os_words::words(&view.client_note)} }
            }
            div { class: "ws-row-control ws-row-actions",
                input {
                    r#type: "text",
                    class: "field ws-input",
                    aria_label: "Client ID",
                    placeholder: "Client ID",
                    value: "{client_id}",
                    spellcheck: false,
                    autocomplete: "off",
                    disabled: !view.can_save_client,
                    oninput: move |event| client_id.set(event.value()),
                }
                CredentialField {
                    id: "mcp-client-secret",
                    label: "Client secret",
                    placeholder: if view.client_secret_hint.is_some() { "New client secret" } else { "Client secret" },
                    value: client_secret(),
                    disabled: !view.can_save_client,
                    oninput: move |text| client_secret.set(text),
                }
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    "data-saves": "mcp-client-secret",
                    disabled: !view.can_save_client || field.blocks_save,
                    onclick: save_client,
                    {save_label("Save client", std::slice::from_ref(&field))}
                }
            }
        }
    }
}

/// A write-only secret: the masked hint (or "Not set"), and a box for a new value. The box is
/// never filled in, and empties the moment the value is sent.
#[component]
fn SecretRow(instance_id: String, secret: McpSecretRowView) -> Element {
    let mut draft = use_signal(String::new);
    let typed = field_state(&draft());
    use_cleared_when_saved(draft, secret.saved.then(|| secret.status.clone()));
    let field = secret.field.clone();
    let mut save = move || {
        let value = draft();
        if value.trim().is_empty() {
            return;
        }
        mcp(McpInput::SaveSecret {
            instance_id: instance_id.clone(),
            secret: McpSecretEntry {
                field: field.clone(),
                value: value.clone(),
            },
        });
        if !is_reference(&value) {
            draft.set(String::new());
        }
    };
    let mut save_on_enter = save.clone();
    rsx! {
        div { class: "ws-row mcp-secret", "data-field": "{secret.field}",
            div { class: "ws-row-text",
                div { class: "title-row",
                    span { class: "ws-row-title", "{secret.label}" }
                    span {
                        class: if secret.saved { "mcp-hint" } else { "mcp-hint unset" },
                        "{secret.status}"
                    }
                }
                if let Some(note) = &secret.note {
                    div { class: "ws-row-desc", {crate::os_words::words(&note)} }
                }
                if let Some(error) = &secret.error {
                    div { class: "ws-error", role: "alert", {crate::os_words::words(&error)} }
                }
            }
            div { class: "ws-row-control ws-row-actions",
                CredentialField {
                    id: "mcp-{secret.field}",
                    label: "New value for {secret.label}",
                    placeholder: if secret.saved { "Paste a new value" } else { "Paste the value" },
                    value: draft(),
                    disabled: !secret.can_save,
                    oninput: move |text| draft.set(text),
                    onsubmit: move |()| save_on_enter(),
                }
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    "data-saves": "mcp-{secret.field}",
                    disabled: !secret.can_save || draft().trim().is_empty() || typed.blocks_save,
                    onclick: move |_| save(),
                    {save_label("Save", std::slice::from_ref(&typed))}
                }
            }
        }
    }
}

/// The allowed-tools editor: empty is every tool, else one name per line.
#[component]
fn ToolsEditor(instance_id: String, tools: McpToolsView) -> Element {
    let base = tools.text.clone();
    let mut draft = use_signal(|| base.clone());
    let reset = base.clone();
    use_effect(use_reactive!(|reset| draft.set(reset)));
    let changed = draft() != base;
    rsx! {
        div { class: "ws-row mcp-tools",
            div { class: "ws-row-text",
                div { class: "title-row",
                    span { class: "ws-row-title", "Allowed tools" }
                    span { class: "mcp-hint", "{tools.summary}" }
                }
                div { class: "ws-row-desc", {crate::os_words::words(&tools.help)} }
                if let Some(error) = &tools.error {
                    div { class: "ws-error", role: "alert", {crate::os_words::words(&error)} }
                }
            }
            div { class: "ws-row-control ws-row-actions",
                textarea {
                    class: "field ws-input mcp-area",
                    aria_label: "Allowed tools",
                    rows: "3",
                    placeholder: "{tools.placeholder}",
                    spellcheck: false,
                    disabled: !tools.can_save,
                    value: "{draft}",
                    oninput: move |event| draft.set(event.value()),
                }
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    disabled: !tools.can_save || !changed,
                    onclick: move |_| mcp(McpInput::SaveAllowedTools {
                        instance_id: instance_id.clone(),
                        tools: draft(),
                    }),
                    "Save"
                }
            }
        }
    }
}

/// One server of the card: a dot (green while it is on here), its name and kind, where the setting
/// comes from, and the Inherit / On / Off control.
#[component]
fn OverrideRow(row: McpOverrideRowView) -> Element {
    let options = row.options.clone();
    let instance_id = row.instance_id.clone();
    let repository_id = row.repository_id.clone();
    rsx! {
        div { class: "mcp-server", "data-override": "{row.name}",
            span { class: if row.effective_on { "mcp-server-dot on" } else { "mcp-server-dot" }, aria_hidden: "true" }
            div { class: "mcp-server-text",
                div { class: "mcp-server-name",
                    "{row.name}"
                    if let Some(detail) = &row.detail {
                        span { class: "mcp-server-kind", "{detail}" }
                    }
                    Badges { badges: row.badges.clone() }
                }
                span { class: "caption pg-card-text",
                    "{row.status_label} \u{b7} {row.source_label}"
                }
            }
            div {
                class: "seg-group",
                role: "group",
                aria_label: "{row.group_label}",
                for option in options.iter().cloned() {
                    {
                        let instance_id = instance_id.clone();
                        let repository_id = repository_id.clone();
                        rsx! {
                            button {
                                key: "{choice_value(option.enabled)}",
                                r#type: "button",
                                aria_pressed: "{option.selected}",
                                disabled: !row.can_change,
                                onclick: move |_| mcp(McpInput::SetRepository {
                                    instance_id: instance_id.clone(),
                                    repository_id: repository_id.clone(),
                                    enabled: option.enabled,
                                }),
                                "{option.label}"
                            }
                        }
                    }
                }
            }
        }
        if let Some(transport) = row.transport.clone() {
            TransportOverride {
                key: "{row.instance_id}:{transport.text}",
                instance_id: row.instance_id.clone(),
                repository_id: row.repository_id.clone(),
                transport,
            }
        }
    }
}

/// "Runs differently here": a disclosure under a repository's row with the repository's own URL
/// or command, a Save button and, once set, a way back to the global setting.
#[component]
fn TransportOverride(
    instance_id: String,
    repository_id: String,
    transport: McpTransportOverrideView,
) -> Element {
    let mut text = use_signal(|| transport.text.clone());
    let (save_instance, save_repository) = (instance_id.clone(), repository_id.clone());
    rsx! {
        details { class: "mcp-transport-override", open: transport.overridden,
            summary { class: "ws-row",
                div { class: "ws-row-text",
                    div { class: "ws-row-desc",
                        span { class: "mcp-docs", "{transport.label}" }
                        " · {transport.status_label}"
                    }
                }
            }
            div { class: "ws-row",
                div { class: "ws-row-text",
                    div { class: "ws-row-desc", "{transport.help}" }
                }
                div { class: "ws-row-control ws-row-actions",
                    input {
                        r#type: "text",
                        class: "field ws-input",
                        aria_label: "{transport.label}",
                        value: "{text}",
                        placeholder: "{transport.placeholder}",
                        disabled: !transport.can_change,
                        spellcheck: false,
                        autocomplete: "off",
                        oninput: move |event| text.set(event.value()),
                    }
                    button {
                        r#type: "button",
                        class: "btn",
                        "data-slot": "button",
                        disabled: !transport.can_change,
                        onclick: move |_| mcp(McpInput::SetRepositoryTransport {
                            instance_id: save_instance.clone(),
                            repository_id: save_repository.clone(),
                            text: Some(text()),
                        }),
                        "{transport.save_label}"
                    }
                    if transport.overridden {
                        button {
                            r#type: "button",
                            class: "btn",
                            "data-slot": "button",
                            disabled: !transport.can_change,
                            onclick: move |_| mcp(McpInput::SetRepositoryTransport {
                                instance_id: instance_id.clone(),
                                repository_id: repository_id.clone(),
                                text: None,
                            }),
                            "{transport.reset_label}"
                        }
                    }
                }
            }
        }
    }
}

/// The MCP servers card of a repository's page (board 4): the heading with how many are on, the
/// notice for servers the repository configures itself, one row per server with its Inherit / On /
/// Off control, and "Add a server by URL". Draws nothing until the servers have arrived. The
/// hidden-skills card is its own block: it does not wait for the servers.
#[component]
pub fn McpRepositoryBlock(view: McpRepositoryView) -> Element {
    if !view.loaded && view.error.is_none() {
        return rsx! {};
    }
    let taken: Vec<String> = view.rows.iter().map(|r| r.name.clone()).collect();
    rsx! {
        section { class: "pg-card", aria_label: "{view.heading}",
            div { class: "pg-card-head",
                h2 { class: "pg-card-title", "{view.heading}" }
                span { class: "pg-card-sub", {crate::os_words::words(&view.note)} }
                if !view.summary.is_empty() {
                    span { class: "pg-card-count", "{view.summary}" }
                }
                MergeButton { view: view.merge.clone() }
            }
            MergeList { view: view.merge.clone() }
            if let Some(error) = &view.error {
                div { class: "pg-card-body",
                    Banner { text: error.clone(), tone: Tone::Danger }
                }
            }
            if let Some(reason) = &view.disabled_reason {
                div { class: "pg-card-body pg-card-text", "{reason}" }
            }
            ImportBlock { view: view.import.clone() }
            if let Some(message) = &view.empty_message {
                div { class: "pg-card-body pg-card-text", "{message}" }
            }
            for row in view.rows.iter() {
                OverrideRow { key: "{row.instance_id}", row: row.clone() }
            }
            AddByUrl {
                repository_id: view.import.repository_id.clone(),
                taken,
                enabled: view.can_change,
                labels: view.add_by_url.clone(),
            }
        }
    }
}

/// "Add a server by URL": a name and a URL, added for this repository only (off everywhere else).
#[component]
fn AddByUrl(
    repository_id: String,
    taken: Vec<String>,
    enabled: bool,
    labels: McpAddByUrlView,
) -> Element {
    let mut open = use_signal(|| false);
    let mut name = use_signal(String::new);
    let mut url = use_signal(String::new);
    let typed = name();
    let problem = if typed.trim().is_empty() {
        None
    } else {
        mcp_name_problem(&typed, &taken)
    };
    let ready =
        enabled && !typed.trim().is_empty() && problem.is_none() && !url().trim().is_empty();
    let submit = use_callback(move |()| {
        mcp(McpInput::OpenConnect { preset_key: None });
        mcp(McpInput::Connect {
            form: McpConnectForm {
                preset_key: None,
                name: name().trim().to_owned(),
                kind: McpTransportKind::Http,
                command: String::new(),
                args: String::new(),
                url: url().trim().to_owned(),
                entries: Vec::new(),
                secrets: Vec::new(),
                oauth: false,
                repository_id: Some(repository_id.clone()),
            },
        });
        name.set(String::new());
        url.set(String::new());
        open.set(false);
    });
    rsx! {
        button {
            r#type: "button",
            class: "pg-card-foot",
            aria_expanded: "{open()}",
            disabled: !enabled,
            onclick: move |_| open.toggle(),
            Icon { d: "M12 5v14M5 12h14" }
            "{labels.label}"
        }
        if open() {
            div { class: "pg-card-form",
                input {
                    r#type: "text",
                    class: "field",
                    aria_label: "{labels.name_label}",
                    placeholder: "{labels.name_placeholder}",
                    value: "{name}",
                    spellcheck: false,
                    aria_invalid: problem.is_some(),
                    oninput: move |event| name.set(event.value()),
                }
                input {
                    r#type: "url",
                    class: "field",
                    aria_label: "{labels.url_label}",
                    placeholder: "{labels.url_placeholder}",
                    value: "{url}",
                    spellcheck: false,
                    oninput: move |event| url.set(event.value()),
                    onkeydown: move |event| {
                        if event.key() == Key::Enter && ready {
                            submit.call(());
                        }
                    },
                }
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    disabled: !ready,
                    onclick: move |_| submit.call(()),
                    "{labels.submit_label}"
                }
                if let Some(problem) = &problem {
                    div { class: "ws-error", role: "alert", {crate::os_words::words(&problem)} }
                }
            }
        }
    }
}

fn merge(input: McpMergeInput) {
    mcp(McpInput::Merge(input));
}

/// "Merge N duplicate servers": drawn only while the daemon finds copies to merge (OT plan
/// 01a29ee7). It opens the list of what a merge keeps and removes; nothing merges by itself.
#[component]
fn MergeButton(view: McpMergeView) -> Element {
    if !view.available {
        return rsx! {};
    }
    rsx! {
        button {
            r#type: "button",
            class: "btn mcp-merge-action",
            "data-slot": "button",
            "data-merge": "action",
            aria_expanded: "{view.open}",
            onclick: move |_| {
                merge(if view.open { McpMergeInput::Close } else { McpMergeInput::Open });
            },
            "{view.action_label}"
        }
    }
}

/// What a merge would do, listed before it runs: each server kept and the copies removed, and the
/// servers left alone because they differ.
#[component]
fn MergeList(view: McpMergeView) -> Element {
    if let Some(notice) = &view.notice
        && !view.available
    {
        return rsx! {
            Banner { text: notice.clone(), tone: Tone::Success }
        };
    }
    if !view.available || !view.open {
        return rsx! {};
    }
    rsx! {
        div { class: "pg-import mcp-merge", "data-merge": "list",
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            div { class: "ws-row",
                div { class: "ws-row-text",
                    div { class: "ws-row-desc", {crate::os_words::words(&view.hint)} }
                }
            }
            for set in view.sets.iter() {
                div { class: "ws-row mcp-merge-row", "data-kept": "{set.kept}",
                    div { class: "ws-row-text",
                        div { class: "title-row",
                            span { class: "ws-row-title", "Keeps {set.kept}" }
                        }
                        div { class: "ws-row-desc", {crate::os_words::words(&set.removes)} }
                        if let Some(carries) = &set.carries {
                            div { class: "ws-row-desc", {crate::os_words::words(&carries)} }
                        }
                    }
                }
            }
            for line in view.differing.iter() {
                div { class: "ws-note mcp-warn", {crate::os_words::words(&line)} }
            }
            div { class: "ws-row",
                div { class: "ws-row-text" }
                div { class: "ws-row-control",
                    button {
                        r#type: "button",
                        class: "btn",
                        "data-slot": "button",
                        onclick: move |_| merge(McpMergeInput::Close),
                        "{view.cancel_label}"
                    }
                    button {
                        r#type: "button",
                        class: "btn primary",
                        "data-slot": "button",
                        disabled: view.merging,
                        onclick: move |_| merge(McpMergeInput::Confirm),
                        "{view.confirm_label}"
                    }
                }
            }
        }
    }
}

fn import(input: McpImportInput) {
    mcp(McpInput::Import(input));
}

/// "Import from .mcp.json" (OT plan 01a23052): the action while closed, the list of the
/// repository's own servers while open. Draws nothing when its files hold none.
#[component]
fn ImportBlock(view: McpImportView) -> Element {
    if !view.available && view.notice.is_none() && view.error.is_none() {
        return rsx! {};
    }
    let repository_id = view.repository_id.clone();
    rsx! {
        if let Some(notice) = &view.notice {
            Banner { text: notice.clone(), tone: Tone::Success }
        }
        if let Some(error) = &view.error {
            Banner { text: error.clone(), tone: Tone::Danger }
        }
        div { class: "pg-import mcp-import", "data-import": "{view.repository_id}",
            div { class: "ws-row",
                div { class: "ws-row-text",
                    div { class: "title-row",
                        span { class: "ws-row-title", "{view.title}" }
                        if let Some(badge) = &view.changed_badge {
                            Pill { label: badge.clone(), tone: Tone::Warning }
                        }
                    }
                    if let Some(summary) = &view.summary {
                        div { class: "ws-row-desc", {crate::os_words::words(&summary)} }
                    }
                }
                div { class: "ws-row-control",
                    if view.open {
                        button {
                            r#type: "button",
                            class: "btn",
                            "data-slot": "button",
                            onclick: move |_| import(McpImportInput::Close),
                            "{view.cancel_label}"
                        }
                    } else {
                        button {
                            r#type: "button",
                            class: "btn",
                            "data-slot": "button",
                            disabled: !view.available,
                            onclick: move |_| import(McpImportInput::Open {
                                repository_id: repository_id.clone(),
                            }),
                            "{view.action_label}"
                        }
                    }
                }
            }
            if view.open {
                for row in view.rows.iter() {
                    ImportRow { key: "{row.row_id}", row: row.clone() }
                }
                for problem in view.problems.iter() {
                    div { class: "ws-note mcp-warn", {crate::os_words::words(&problem)} }
                }
                div { class: "ws-row",
                    div { class: "ws-row-text",
                        div { class: "ws-row-desc", {crate::os_words::words(&view.hint)} }
                    }
                    div { class: "ws-row-control",
                        button {
                            r#type: "button",
                            class: "btn primary",
                            "data-slot": "button",
                            disabled: !view.can_import,
                            onclick: move |_| import(McpImportInput::Import),
                            "{view.import_label}"
                        }
                    }
                }
            }
        }
    }
}

/// One server of the import list: a checkbox, what it runs, its secrets by hint, and a rename box
/// when its name is taken.
#[component]
fn ImportRow(row: McpImportRowView) -> Element {
    let pick_id = row.row_id.clone();
    let rename_id = row.row_id.clone();
    let check_id = format!("mcp-import-{}", row.row_id);
    rsx! {
        div { class: "ws-row mcp-import-row", "data-candidate": "{row.key}",
            div { class: "ws-row-text",
                label { class: "mcp-check mcp-import-pick", r#for: "{check_id}",
                    input {
                        id: "{check_id}",
                        r#type: "checkbox",
                        checked: row.picked,
                        onchange: move |event| import(McpImportInput::Pick {
                            row_id: pick_id.clone(),
                            picked: event.checked(),
                        }),
                    }
                    span { class: "ws-row-title", "{row.title}" }
                    if let Some(existing) = &row.existing {
                        Pill { label: existing.clone(), tone: Tone::Neutral }
                    }
                }
                if let Some(sources) = &row.sources {
                    div { class: "ws-row-desc mcp-sources", {crate::os_words::words(&sources)} }
                }
                div { class: "ws-row-desc mcp-transport", "{row.transport}" }
                for secret in row.secrets.iter() {
                    div { class: "ws-row-desc", span { class: "mcp-hint", "{secret}" } }
                }
                if let Some(note) = &row.env_note {
                    div { class: "ws-row-desc", {crate::os_words::words(&note)} }
                }
                for warning in row.warnings.iter() {
                    div { class: "ws-row-desc mcp-warn", {crate::os_words::words(&warning)} }
                }
                if let Some(error) = row.rename.as_ref().and_then(|r| r.error.clone()) {
                    div { class: "ws-error", role: "alert", {crate::os_words::words(&error)} }
                }
            }
            if let Some(rename) = &row.rename {
                div { class: "ws-row-control",
                    input {
                        r#type: "text",
                        class: "field ws-input",
                        aria_label: "{row.rename_label}",
                        value: "{rename.text}",
                        placeholder: "{rename.placeholder}",
                        spellcheck: false,
                        autocomplete: "off",
                        aria_invalid: rename.error.is_some(),
                        oninput: move |event| import(McpImportInput::Rename {
                            row_id: rename_id.clone(),
                            name: event.value(),
                        }),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_app_core::McpChoiceView;

    use super::*;

    fn row() -> McpOverrideRowView {
        McpOverrideRowView {
            instance_id: "i".to_owned(),
            repository_id: "r".to_owned(),
            name: "linear".to_owned(),
            detail: Some("Linear".to_owned()),
            effective_on: true,
            inherited_on: true,
            status_label: "On".to_owned(),
            source_label: "Follows the global setting".to_owned(),
            group_label: "linear in this repository".to_owned(),
            badges: vec![McpBadgeView {
                label: "needs uv".to_owned(),
                tone: Tone::Warning,
            }],
            options: vec![
                McpChoiceView {
                    enabled: None,
                    label: "Inherit (On)".to_owned(),
                    selected: true,
                },
                McpChoiceView {
                    enabled: Some(true),
                    label: "On".to_owned(),
                    selected: false,
                },
            ],
            can_change: true,
            transport: Some(McpTransportOverrideView {
                label: "Command".to_owned(),
                text: "uvx linear".to_owned(),
                placeholder: "npx linear".to_owned(),
                overridden: true,
                status_label: "Runs differently here".to_owned(),
                help: "help".to_owned(),
                save_label: "Save".to_owned(),
                reset_label: "Use the global setting".to_owned(),
                can_change: true,
            }),
        }
    }

    #[test]
    fn the_tri_state_values_are_distinct() {
        assert_ne!(choice_value(None), choice_value(Some(true)));
        assert_ne!(choice_value(Some(true)), choice_value(Some(false)));
    }

    #[test]
    fn the_repository_block_and_the_tools_editor_build_without_panicking() {
        fn page() -> Element {
            let block = McpRepositoryView {
                heading: "MCP servers".to_owned(),
                note: "note".to_owned(),
                rows: vec![row()],
                loaded: true,
                ..McpRepositoryView::default()
            };
            let tools = McpToolsView {
                summary: "All tools".to_owned(),
                all: true,
                text: String::new(),
                placeholder: "All".to_owned(),
                help: "help".to_owned(),
                error: None,
                can_save: true,
            };
            let mut with_import = block.clone();
            with_import.import = McpImportView {
                repository_id: "r".to_owned(),
                available: true,
                open: true,
                changed_badge: Some("Changed since last import".to_owned()),
                rows: vec![McpImportRowView {
                    row_id: ".mcp.json:linear".to_owned(),
                    key: "linear".to_owned(),
                    title: "linear (.mcp.json)".to_owned(),
                    picked: true,
                    secrets: vec!["API_TOKEN ghp_…ER00 → moves to the Keychain".to_owned()],
                    rename: Some(ot_app_core::McpImportRenameView {
                        text: String::new(),
                        placeholder: "linear-2".to_owned(),
                        error: None,
                    }),
                    ..McpImportRowView::default()
                }],
                can_import: true,
                import_label: "Import 1 server".to_owned(),
                ..McpImportView::default()
            };
            rsx! {
                McpRepositoryBlock { view: block }
                McpRepositoryBlock { view: with_import }
                McpRepositoryBlock { view: McpRepositoryView::default() }
                ToolsEditor { instance_id: "i".to_owned(), tools }
            }
        }
        let mut dom = VirtualDom::new(page);
        dom.rebuild_in_place();
    }
}
