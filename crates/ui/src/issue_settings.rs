//! Settings › Issues (OT plan 01a2344c): the scope bar, the tracker choice, then Linear's API key
//! and team or Jira's site, login and project, drawn from `IssueSettingsView`. It decides nothing:
//! every value, label and enabled state comes from the view, and each control sends an
//! `IssueSettingsInput`. Secrets live only in a local buffer that is emptied on submit. Rows reuse
//! the Source control page's frame.

use dioxus::prelude::*;
use ot_app_core::{
    Intent, IssueCredentialInput, IssueCredentialView, IssuePickerView, IssueSettingsInput,
    IssueSettingsView, IssueTrackerPickerView, JiraSettingsView, LinearSettingsView, Tone,
};

use ot_app_core::secrets_settings::{is_reference, save_label};

use crate::common::{Banner, send, tone};
use crate::credential::{CredentialField, field_state, use_cleared_when_saved};
use crate::scope_bar::{ScopeBar, mixed};
use crate::settings_rows::{Chevron, MIXED_OPTION, RowButton, SettingsSection, hold_mixed};
use crate::source_control::{Row, TextRow};

fn input(input: IssueSettingsInput) {
    send(Intent::IssueSettings { input });
}

#[component]
pub fn IssueSettingsSection(view: IssueSettingsView) -> Element {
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
                onreset: |()| input(IssueSettingsInput::ResetScope),
            }
            if let Some(reason) = &view.disabled_reason {
                div { class: "subtitle", "{reason}" }
            }
            if view.busy {
                div { class: "subtitle", "…" }
            }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            if let Some(message) = &view.empty_message {
                div { class: "subtitle", "{message}" }
            } else {
                SettingsSection {
                    title: view.tracker_heading.clone(),
                    action: rsx! {
                        RowButton {
                            label: view.refresh_label.clone(),
                            enabled: view.can_refresh,
                            onclick: |()| input(IssueSettingsInput::Refresh),
                        }
                    },
                    TrackerRow { view: view.tracker.clone(), locked }
                    if let Some(resolved) = &view.resolved_label {
                        div { class: "ws-note", "{resolved}" }
                    }
                    if let Some(reason) = &view.status_reason {
                        div { class: "ws-note issue-status {tone(view.status_tone)}", "{reason}" }
                    }
                }
                if let Some(linear) = &view.linear {
                    LinearSection { view: linear.clone(), locked }
                }
                if let Some(jira) = &view.jira {
                    JiraSection { view: jira.clone(), locked }
                }
            }
        }
    }
}

#[component]
fn TrackerRow(view: IssueTrackerPickerView, locked: bool) -> Element {
    let off = locked || !view.info.enabled;
    let mixed = mixed(&view.info.key).is_some();
    rsx! {
        Row { info: view.info.clone(), locked,
            div { class: "issue-trackers", role: "radiogroup", aria_label: "{view.info.label}",
                for option in view.options.iter() {
                    {
                        let id = option.id.clone();
                        rsx! {
                            button {
                                key: "{option.id}",
                                r#type: "button",
                                class: if option.selected && !mixed { "issue-tracker selected" } else { "issue-tracker" },
                                role: "radio",
                                aria_checked: "{option.selected && !mixed}",
                                disabled: off,
                                onclick: move |_| input(IssueSettingsInput::TrackerChosen { tracker: id.clone() }),
                                span { class: "ws-row-title", "{option.label}" }
                                span { class: "ws-row-desc", "{option.detail}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn LinearSection(view: LinearSettingsView, locked: bool) -> Element {
    rsx! {
        SettingsSection { title: view.heading.clone(),
            CredentialCard { view: view.api_key.clone(), locked }
            PickerRow {
                view: view.team.clone(),
                locked,
                onchange: |team| input(IssueSettingsInput::LinearTeamChosen { team }),
            }
        }
    }
}

#[component]
fn JiraSection(view: JiraSettingsView, locked: bool) -> Element {
    rsx! {
        SettingsSection { title: view.heading.clone(),
            TextRow {
                view: view.site.clone(),
                locked,
                oncommit: |text| input(IssueSettingsInput::JiraSiteCommitted { text }),
            }
            if let Some(login) = &view.login {
                CredentialCard { view: login.clone(), locked }
            } else if let Some(note) = &view.login_note {
                div { class: "ws-note", "{note}" }
            }
            PickerRow {
                view: view.project.clone(),
                locked,
                onchange: |project| input(IssueSettingsInput::JiraProjectChosen { project }),
            }
        }
    }
}

/// A saved login and the fields to replace it. The secret is submitted and then forgotten here.
#[component]
fn CredentialCard(view: IssueCredentialView, locked: bool) -> Element {
    let mut username = use_signal(String::new);
    let mut secret = use_signal(String::new);
    let off = locked || !view.can_edit;
    let has_username_field = view.username_label.is_some();
    let field = field_state(&secret());
    let can_save = !off
        && !secret().is_empty()
        && !field.blocks_save
        && (!has_username_field || !username().trim().is_empty());
    use_cleared_when_saved(secret, view.hint.clone());
    let save_tracker = view.tracker.clone();
    let clear_tracker = view.tracker.clone();
    rsx! {
        div { class: "ws-row issue-credential",
            div { class: "sc-credential",
                div { class: "ws-row-title", "{view.title}" }
                div { class: "ws-row-desc", "{view.help}" }
                div { class: "sc-status-line",
                    span { class: "caption {tone(view.status_tone)} sc-status", "{view.status_label}" }
                    if view.is_set {
                        if let Some(name) = &view.username {
                            span { class: "mono muted", "{name}" }
                        }
                        if let Some(hint) = &view.hint {
                            span { class: "mono muted", "{hint}" }
                        }
                        button {
                            r#type: "button",
                            class: "btn danger",
                            "data-slot": "button",
                            disabled: locked || !view.can_clear,
                            onclick: move |_| {
                                input(IssueSettingsInput::CredentialCleared { tracker: clear_tracker.clone() });
                            },
                            "{view.clear_label}"
                        }
                    }
                }
                if let Some(label) = &view.username_label {
                    input {
                        r#type: "text",
                        class: "field ws-input",
                        value: "{username}",
                        placeholder: "{label}",
                        aria_label: "{label}",
                        spellcheck: false,
                        autocomplete: "off",
                        disabled: off,
                        oninput: move |event| username.set(event.value()),
                    }
                }
                CredentialField {
                    id: "{view.tracker}-secret",
                    value: secret(),
                    placeholder: view.secret_placeholder.clone(),
                    label: view.secret_label.clone(),
                    disabled: off,
                    oninput: move |text| secret.set(text),
                }
                div { class: "ws-inline",
                    button {
                        r#type: "button",
                        class: "btn",
                        "data-slot": "button",
                        "data-saves": "{view.tracker}-secret",
                        disabled: !can_save,
                        onclick: move |_| {
                            input(IssueSettingsInput::CredentialSubmitted {
                                tracker: save_tracker.clone(),
                                credential: IssueCredentialInput {
                                    username: username.peek().trim().to_owned(),
                                    secret: secret.peek().clone(),
                                },
                            });
                            if !is_reference(&secret.peek()) {
                                secret.set(String::new());
                            }
                        },
                        {save_label(&view.save_label, std::slice::from_ref(&field))}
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
}

/// The Linear team or Jira project picker: a select, or the reason it cannot be filled.
#[component]
fn PickerRow(
    view: IssuePickerView,
    locked: bool,
    onchange: EventHandler<Option<String>>,
) -> Element {
    let off = locked || !view.info.enabled || view.reason.is_some();
    let selected = view.selected.clone().unwrap_or_default();
    let mixed = mixed(&view.info.key);
    let is_mixed = mixed.is_some();
    let select_id = format!("setting-{}", view.info.key);
    let held = select_id.clone();
    rsx! {
        Row { info: view.info.clone(), locked,
            if let Some(reason) = &view.reason {
                span { class: "ws-row-desc", "{reason}" }
            } else {
                span { class: "ws-select",
                    select {
                        aria_label: "{view.info.label}",
                        id: "{select_id}",
                        disabled: off,
                        onchange: move |event| {
                            let value = event.value();
                            onchange.call((!value.is_empty()).then_some(value));
                            if is_mixed {
                                hold_mixed(&held);
                            }
                        },
                        if let Some(mixed) = &mixed {
                            option { value: MIXED_OPTION, selected: true, disabled: true, "{mixed}" }
                        }
                        option { value: "", selected: mixed.is_none() && selected.is_empty(), "{view.none_label}" }
                        for option in view.options.iter() {
                            option {
                                key: "{option.id}",
                                value: "{option.id}",
                                selected: mixed.is_none() && option.id == selected,
                                "{option.label}"
                            }
                        }
                    }
                    Chevron { down: true }
                }
                if view.loading {
                    span { class: "subtitle", "…" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ot_app_core::issue_settings::IssueSettings;

    fn render(view: IssueSettingsView) {
        #[derive(Clone, PartialEq, Props)]
        struct Root {
            view: IssueSettingsView,
        }
        fn root(props: Root) -> Element {
            rsx! { IssueSettingsSection { view: props.view.clone() } }
        }
        let mut dom = VirtualDom::new_with_props(root, Root { view });
        dom.rebuild_in_place();
    }

    #[test]
    fn the_default_page_builds() {
        render(IssueSettings::default().view());
    }

    #[test]
    fn a_credential_card_builds_set_and_unset() {
        let mut view = IssueSettings::default().view();
        view.empty_message = None;
        view.loaded = true;
        view.can_change = true;
        let card = IssueCredentialView {
            tracker: "jira".to_owned(),
            title: "Login".to_owned(),
            help: "Make a token".to_owned(),
            username_label: Some("Email".to_owned()),
            secret_label: "API token".to_owned(),
            secret_placeholder: "token".to_owned(),
            save_label: "Save".to_owned(),
            clear_label: "Remove".to_owned(),
            is_set: true,
            username: Some("me@example.com".to_owned()),
            hint: Some("abc…wxyz".to_owned()),
            status_label: "Saved for all repositories".to_owned(),
            status_tone: Tone::Success,
            can_edit: true,
            can_clear: true,
            busy: false,
            error: Some("Refused".to_owned()),
        };
        let unset = IssueCredentialView {
            is_set: false,
            username: None,
            hint: None,
            ..card.clone()
        };
        for credential in [card, unset] {
            let mut view = view.clone();
            let picker = |reason: Option<&str>| IssuePickerView {
                info: view.tracker.info.clone(),
                options: Vec::new(),
                selected: None,
                none_label: "Choose".to_owned(),
                loading: false,
                reason: reason.map(str::to_owned),
            };
            view.linear = Some(LinearSettingsView {
                heading: "Linear".to_owned(),
                api_key: credential.clone(),
                team: picker(Some("Not connected")),
            });
            render(view);
        }
    }
}
