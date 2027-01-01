//! Settings › Source control (OT plan 9be2c046): the scope bar, then the Version control, Forges,
//! Pull requests and Host mappings cards, drawn from `SourceControlView`. It decides nothing:
//! every value, label and enabled state comes from the view, and each control sends a
//! `SourceControlInput`. On a phone (`read_only`) it draws a plain list of the same information.
//! Layout follows the SwiftUI section (`SourceControlSettingsSection.swift`).

use dioxus::prelude::*;
use ot_app_core::{
    ForgeChoiceView, ForgeCredentialView, ForgeKindView, ForgeRowView, HostMappingsView, Intent,
    SourceControlCredential, SourceControlInput, SourceControlRowInfo, SourceControlTextView,
    SourceControlToggleView, SourceControlView, Tone, VcsRowView,
};

use ot_app_core::secrets_settings::{is_reference, save_label};

use crate::common::{Banner, Dot, Pill, send};
use crate::credential::{CredentialField, field_state, use_cleared_when_saved};
use crate::scope_bar::{ScopeBar, mixed};
use crate::setting_layers::LayersButton;
use crate::settings_rows::{Chevron, RowButton, SettingsSection, click_mixed};

fn input(input: SourceControlInput) {
    send(Intent::SourceControl { input });
}

fn reset(key: String) {
    input(SourceControlInput::Reset { key });
}

#[component]
pub fn SourceControlSection(view: SourceControlView) -> Element {
    let locked = view.read_only || !view.can_change;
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
                onreset: |()| input(SourceControlInput::ResetScope),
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
            } else if view.read_only {
                ReadOnlyList { view: view.clone() }
            } else {
                SettingsSection { title: view.version_control_heading.clone(),
                    for row in view.version_control.iter() {
                        VcsRow { key: "{row.name}", row: row.clone() }
                    }
                }
                SettingsSection {
                    title: view.forges_heading.clone(),
                    action: rsx! {
                        if view.refreshing {
                            span { class: "ws-unit", "…" }
                        }
                        RowButton {
                            label: view.refresh_label.clone(),
                            enabled: view.can_refresh,
                            onclick: |()| input(SourceControlInput::Refresh),
                        }
                    },
                    for forge in view.forges.iter() {
                        ForgeRow { key: "{forge.forge}", forge: forge.clone(), locked }
                    }
                }
                SettingsSection { title: view.pull_requests_heading.clone(),
                    TextRow {
                        view: view.remote.clone(),
                        locked,
                        oncommit: |text| input(SourceControlInput::RemoteCommitted { text }),
                    }
                    ToggleRow {
                        view: view.draft.clone(),
                        locked,
                        onchange: |on| input(SourceControlInput::DraftToggled { on }),
                    }
                    TextRow {
                        view: view.base_branch.clone(),
                        locked,
                        oncommit: |text| input(SourceControlInput::BaseBranchCommitted { text }),
                    }
                    if let Some(kind) = &view.forge_kind {
                        ForgeKindRow { view: kind.clone(), locked }
                    }
                }
                SettingsSection { title: view.default_branch_heading.clone(),
                    ToggleRow {
                        view: view.auto_pull.clone(),
                        locked,
                        onchange: |on| input(SourceControlInput::AutoPullToggled { on }),
                    }
                }
                HostMappingsCard { view: view.host_mappings.clone(), locked }
            }
        }
    }
}

/// Title, description, error and the source line with its Reset, and the control to the right.
#[component]
pub(crate) fn Row(
    info: SourceControlRowInfo,
    locked: bool,
    /// Where "Reset" goes; the Source control section when absent.
    #[props(default)]
    onreset: Option<EventHandler<()>>,
    children: Element,
) -> Element {
    let off = locked || !info.enabled;
    let class = if off { "ws-row disabled" } else { "ws-row" };
    rsx! {
        div { class: "{class}", "data-key": "{info.key}",
            div { class: "ws-row-text",
                div { class: "ws-title-line",
                    div { class: "ws-row-title", "{info.label}" }
                    LayersButton { setting: info.key.clone(), label: info.label.clone() }
                }
                if !info.description.is_empty() {
                    div { class: "ws-row-desc", "{info.description}" }
                }
                if let Some(error) = &info.error {
                    div { class: "ws-error", role: "alert", "{error}" }
                }
                SourceLine { info: info.clone(), locked, onreset }
            }
            div { class: "ws-row-control", {children} }
        }
    }
}

/// "From project Apex", or "Set for this project" with its Inherit button.
#[component]
fn SourceLine(
    info: SourceControlRowInfo,
    locked: bool,
    #[props(default)] onreset: Option<EventHandler<()>>,
) -> Element {
    let shown = !info.source_label.is_empty() || info.can_reset;
    let key = info.key.clone();
    rsx! {
        if shown {
            div { class: "ws-row-meta",
                if !info.source_label.is_empty() {
                    span { class: "ws-source", "{info.source_label}" }
                }
                if info.can_reset {
                    button {
                        r#type: "button",
                        class: "ws-reset",
                        disabled: locked || !info.enabled,
                        onclick: move |_| match onreset {
                            Some(onreset) => onreset.call(()),
                            None => reset(key.clone()),
                        },
                        "{info.reset_label}"
                    }
                }
            }
        }
    }
}

#[component]
fn ToggleRow(view: SourceControlToggleView, locked: bool, onchange: EventHandler<bool>) -> Element {
    let off = locked || !view.info.enabled;
    let mixed = mixed(&view.info.key).is_some();
    rsx! {
        Row { info: view.info.clone(), locked,
            input {
                r#type: "checkbox",
                role: "switch",
                class: if mixed { "ws-switch mixed" } else { "ws-switch" },
                checked: view.on && !mixed,
                aria_checked: if mixed { "mixed" } else if view.on { "true" } else { "false" },
                aria_label: "{view.info.label}",
                disabled: off,
                onclick: move |event| {
                    if click_mixed(&event, mixed) {
                        onchange.call(true);
                    }
                },
                onchange: move |event| onchange.call(event.checked()),
            }
        }
    }
}

/// A text box that edits a local draft and commits on Enter or blur, never per keystroke. A
/// refused value stays in the box.
#[component]
pub(crate) fn TextRow(
    view: SourceControlTextView,
    locked: bool,
    oncommit: EventHandler<String>,
) -> Element {
    let mixed = mixed(&view.info.key);
    let is_mixed = mixed.is_some();
    let shown = match (&view.rejected_value, &mixed) {
        (Some(rejected), _) => rejected.clone(),
        (None, Some(_)) => String::new(),
        (None, None) => view.value.clone(),
    };
    let placeholder = mixed.unwrap_or_else(|| view.placeholder.clone());
    let mut draft = use_signal(|| shown.clone());
    let mut base = use_signal(|| shown.clone());
    use_effect(use_reactive!(|shown| {
        draft.set(shown.clone());
        base.set(shown);
    }));
    let mut commit = move || {
        let text = draft.peek().clone();
        if text != *base.peek() {
            base.set(text.clone());
            oncommit.call(text);
            if is_mixed {
                // Mixed until every machine has answered.
                draft.set(String::new());
                base.set(String::new());
            }
        }
    };
    rsx! {
        Row { info: view.info.clone(), locked,
            input {
                r#type: "text",
                class: "field ws-input",
                value: "{draft}",
                placeholder: "{placeholder}",
                spellcheck: false,
                autocomplete: "off",
                aria_label: "{view.info.label}",
                aria_invalid: view.info.error.is_some(),
                disabled: locked || !view.info.enabled,
                oninput: move |event| draft.set(event.value()),
                onblur: move |_| commit(),
                onkeydown: move |event| {
                    if event.key() == Key::Enter {
                        commit();
                    }
                },
            }
        }
    }
}

/// A native select with the Worktrees chevron. `first` is an extra leading option with an empty id.
#[component]
fn Select(
    label: String,
    first: Option<String>,
    options: Vec<ForgeChoiceView>,
    selected: String,
    enabled: bool,
    onchange: EventHandler<String>,
) -> Element {
    rsx! {
        span { class: "ws-select",
            select {
                aria_label: "{label}",
                disabled: !enabled,
                onchange: move |event| onchange.call(event.value()),
                if let Some(first) = &first {
                    option { value: "", selected: selected.is_empty(), "{first}" }
                }
                for option in options.iter() {
                    option {
                        key: "{option.id}",
                        value: "{option.id}",
                        selected: option.id == selected,
                        "{option.label}"
                    }
                }
            }
            Chevron { down: true }
        }
    }
}

#[component]
fn ForgeKindRow(view: ForgeKindView, locked: bool) -> Element {
    rsx! {
        Row { info: view.info.clone(), locked,
            Select {
                label: view.info.label.clone(),
                first: Some(view.detect_label.clone()),
                options: view.options.clone(),
                selected: view.selected.clone().unwrap_or_default(),
                enabled: !locked && view.info.enabled,
                onchange: |id: String| {
                    input(SourceControlInput::ForgeKindChosen {
                        forge: if id.is_empty() { None } else { Some(id) },
                    });
                },
            }
        }
    }
}

#[component]
fn VcsRow(row: VcsRowView) -> Element {
    let class = if row.coming_soon {
        "ws-row sc-vcs disabled"
    } else {
        "ws-row sc-vcs"
    };
    rsx! {
        div { class: "{class}",
            span { class: "sc-icon", Icon { name: "branch" } }
            span { class: "ws-row-title", "{row.name}" }
            if row.coming_soon {
                Pill { label: row.detail.clone(), tone: Tone::Neutral }
            } else if row.available {
                span { class: "mono muted", "{row.detail}" }
            }
            span { class: "sc-spacer" }
            if !row.coming_soon {
                span { class: "caption {crate::common::tone(row.tone)} sc-status",
                    if row.available {
                        "Available"
                    } else {
                        "{row.detail}"
                    }
                }
            }
        }
    }
}

/// A stand-in glyph per forge (no brand assets): a short monogram in a rounded square.
#[component]
fn Icon(name: String) -> Element {
    let glyph = match name.as_str() {
        "github" => "GH",
        "gitlab" => "GL",
        "bitbucket" => "BB",
        "forgejo" => "FJ",
        "azureDevOps" => "AZ",
        "branch" => "⑂",
        _ => "·",
    };
    rsx! { span { class: "sc-glyph", "{glyph}" } }
}

#[component]
fn ForgeRow(forge: ForgeRowView, locked: bool) -> Element {
    let mut expanded = use_signal(|| false);
    let open = expanded();
    let status = forge
        .reason
        .clone()
        .unwrap_or_else(|| forge.status_label.clone());
    let name = forge.forge.clone();
    let toggle_off = locked || !forge.enabled.info.enabled;
    let info = &forge.enabled.info;
    let mixed = mixed(&info.key).is_some();
    let clicked = forge.forge.clone();
    rsx! {
        div { class: "sc-forge",
            div { class: "ws-row sc-forge-head",
                button {
                    r#type: "button",
                    class: "sc-disclosure",
                    aria_label: "{forge.name} details",
                    aria_expanded: open,
                    onclick: move |_| expanded.set(!open),
                    Chevron { down: open }
                }
                Icon { name: forge.forge.clone() }
                div { class: "ws-row-text",
                    div { class: "sc-name",
                        span { class: "ws-row-title", "{forge.name}" }
                        if let Some(cli) = &forge.cli_label {
                            span { class: "mono muted", "{cli}" }
                        }
                        LayersButton { setting: info.key.clone(), label: forge.name.clone() }
                    }
                    div { class: "sc-status-line",
                        Dot { tone: forge.tone, active: false }
                        span { class: "ws-row-desc", "{status}" }
                    }
                }
                div { class: "ws-row-control",
                    input {
                        r#type: "checkbox",
                        role: "switch",
                        class: if mixed { "ws-switch mixed" } else { "ws-switch" },
                        checked: forge.enabled.on && !mixed,
                        aria_checked: if mixed { "mixed" } else if forge.enabled.on { "true" } else { "false" },
                        aria_label: "{forge.name}",
                        disabled: toggle_off,
                        onclick: move |event| {
                            if click_mixed(&event, mixed) {
                                input(SourceControlInput::ForgeToggled {
                                    forge: clicked.clone(),
                                    on: true,
                                });
                            }
                        },
                        onchange: move |event| {
                            input(SourceControlInput::ForgeToggled {
                                forge: name.clone(),
                                on: event.checked(),
                            });
                        },
                    }
                }
            }
            if open {
                div { class: "sc-details",
                    if !info.description.is_empty() {
                        div { class: "ws-row-desc", "{info.description}" }
                    }
                    if let Some(account) = &forge.account
                        && forge.reason.is_some()
                    {
                        div { class: "ws-row-desc", "Signed in as {account}" }
                    }
                    if let Some(error) = &info.error {
                        div { class: "ws-error", role: "alert", "{error}" }
                    }
                    SourceLine { info: info.clone(), locked }
                    if let Some(credential) = &forge.credential {
                        CredentialEditor {
                            forge: forge.forge.clone(),
                            view: credential.clone(),
                            locked,
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn CredentialEditor(forge: String, view: ForgeCredentialView, locked: bool) -> Element {
    let mut username = use_signal(String::new);
    let mut token = use_signal(String::new);
    let off = locked || !view.can_edit;
    let field = field_state(&token());
    let can_save = !off && !username().is_empty() && !token().is_empty() && !field.blocks_save;
    use_cleared_when_saved(token, view.hint.clone());
    let save_forge = forge.clone();
    let clear_forge = forge.clone();
    rsx! {
        div { class: "sc-credential",
            div { class: "ws-row-title", "{view.title}" }
            div { class: "ws-row-desc", "{view.help}" }
            if view.is_set && let Some(hint) = &view.hint {
                div { class: "mono muted", "{hint}" }
            }
            input {
                r#type: "text",
                class: "field ws-input",
                value: "{username}",
                placeholder: "{view.username_label}",
                aria_label: "{view.username_label}",
                spellcheck: false,
                autocomplete: "off",
                disabled: off,
                oninput: move |event| username.set(event.value()),
            }
            CredentialField {
                id: "{forge}-token",
                value: token(),
                placeholder: view.token_label.clone(),
                label: view.token_label.clone(),
                disabled: off,
                oninput: move |text| token.set(text),
            }
            div { class: "ws-inline",
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    "data-saves": "{forge}-token",
                    disabled: !can_save,
                    onclick: move |_| {
                        input(SourceControlInput::CredentialSubmitted {
                            credential: SourceControlCredential {
                                forge: save_forge.clone(),
                                username: username.peek().clone(),
                                token: token.peek().clone(),
                            },
                        });
                        if !is_reference(&token.peek()) {
                            token.set(String::new());
                        }
                    },
                    {save_label(&view.save_label, std::slice::from_ref(&field))}
                }
                button {
                    r#type: "button",
                    class: "btn danger",
                    "data-slot": "button",
                    disabled: off || !view.can_clear,
                    onclick: move |_| {
                        input(SourceControlInput::CredentialCleared { forge: clear_forge.clone() });
                    },
                    "{view.clear_label}"
                }
                if view.busy {
                    span { class: "subtitle", "…" }
                }
            }
            if let Some(error) = &view.error {
                div { class: "ws-error", role: "alert", "{error}" }
            }
        }
    }
}

#[component]
fn HostMappingsCard(view: HostMappingsView, locked: bool) -> Element {
    let mut host = use_signal(String::new);
    let mut forge = use_signal(String::new);
    let off = locked || !view.info.enabled;
    let trimmed = host().trim().to_owned();
    let can_add = !off && !trimmed.is_empty() && !forge().is_empty();
    rsx! {
        SettingsSection {
            title: view.info.label.clone(),
            action: rsx! {
                LayersButton { setting: view.info.key.clone(), label: view.info.label.clone() }
            },
            if view.rows.is_empty() {
                div { class: "ws-note", "{view.empty_message}" }
            }
            for row in view.rows.iter() {
                {
                    let removed = row.host.clone();
                    rsx! {
                        div { key: "{row.host}", class: "ws-row sc-mapping",
                            span { class: "mono", "{row.host}" }
                            span { class: "muted", "→" }
                            span { "{row.forge_label}" }
                            span { class: "sc-spacer" }
                            button {
                                r#type: "button",
                                class: "btn danger",
                                "data-slot": "button",
                                disabled: locked,
                                onclick: move |_| {
                                    input(SourceControlInput::HostMappingRemoved {
                                        host: removed.clone(),
                                    });
                                },
                                "{view.remove_label}"
                            }
                        }
                    }
                }
            }
            div { class: "ws-row sc-mapping",
                input {
                    r#type: "text",
                    class: "field ws-input",
                    value: "{host}",
                    placeholder: "git.example.com",
                    aria_label: "Host",
                    spellcheck: false,
                    autocomplete: "off",
                    autocapitalize: "off",
                    disabled: off,
                    oninput: move |event| host.set(event.value()),
                }
                Select {
                    label: "Forge",
                    first: Some("Choose…".to_owned()),
                    options: view.options.clone(),
                    selected: forge(),
                    enabled: !off,
                    onchange: move |id: String| forge.set(id),
                }
                span { class: "sc-spacer" }
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    disabled: !can_add,
                    onclick: move |_| {
                        input(SourceControlInput::HostMappingAdded {
                            host: host.peek().trim().to_owned(),
                            forge: forge.peek().clone(),
                        });
                        host.set(String::new());
                        forge.set(String::new());
                    },
                    "{view.add_label}"
                }
            }
        }
        if let Some(error) = &view.info.error {
            div { class: "ws-error", role: "alert", "{error}" }
        }
    }
}

/// The same information as plain rows: no switches, fields or buttons.
#[component]
fn ReadOnlyList(view: SourceControlView) -> Element {
    let on_off = |on: bool| if on { "On" } else { "Off" };
    let or_placeholder = |text: &SourceControlTextView| {
        if text.value.is_empty() {
            text.placeholder.clone()
        } else {
            text.value.clone()
        }
    };
    rsx! {
        SettingsSection { title: view.version_control_heading.clone(),
            for row in view.version_control.iter() {
                Line {
                    key: "{row.name}",
                    title: row.name.clone(),
                    value: if row.coming_soon || !row.available {
                        row.detail.clone()
                    } else {
                        format!("{} · Available", row.detail)
                    },
                }
            }
        }
        SettingsSection { title: view.forges_heading.clone(),
            for forge in view.forges.iter() {
                Line {
                    key: "{forge.forge}",
                    title: forge.name.clone(),
                    value: [
                        forge.cli_label.clone(),
                        Some(forge.reason.clone().unwrap_or_else(|| forge.status_label.clone())),
                        Some(on_off(forge.enabled.on).to_owned()),
                    ]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" · "),
                }
            }
        }
        SettingsSection { title: view.pull_requests_heading.clone(),
            Line { title: view.remote.info.label.clone(), value: or_placeholder(&view.remote) }
            Line { title: view.draft.info.label.clone(), value: on_off(view.draft.on).to_owned() }
            Line { title: view.base_branch.info.label.clone(), value: or_placeholder(&view.base_branch) }
            if let Some(kind) = &view.forge_kind {
                Line {
                    title: kind.info.label.clone(),
                    value: kind
                        .options
                        .iter()
                        .find(|option| Some(&option.id) == kind.selected.as_ref())
                        .map_or_else(|| kind.detect_label.clone(), |option| option.label.clone()),
                }
            }
        }
        SettingsSection { title: view.default_branch_heading.clone(),
            Line { title: view.auto_pull.info.label.clone(), value: on_off(view.auto_pull.on).to_owned() }
        }
        SettingsSection { title: view.host_mappings.info.label.clone(),
            if view.host_mappings.rows.is_empty() {
                Line {
                    title: view.host_mappings.info.label.clone(),
                    value: view.host_mappings.empty_message.clone(),
                }
            }
            for row in view.host_mappings.rows.iter() {
                Line { key: "{row.host}", title: row.host.clone(), value: row.forge_label.clone() }
            }
        }
    }
}

#[component]
fn Line(title: String, value: String) -> Element {
    rsx! {
        div { class: "ws-row sc-line",
            span { class: "ws-row-title", "{title}" }
            span { class: "ws-row-desc", "{value}" }
        }
    }
}
