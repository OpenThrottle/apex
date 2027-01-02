//! Settings › Connected agents (OT plan 01a23a7f): the outside agents that use OpenThrottle through
//! `ot-mcp`, a guided setup for adding one, and per agent its tier, last use, expiry, a connection
//! test, renew and revoke. app-core's `AgentClientsSettingsView` decides every word and what is
//! enabled; the SwiftUI page draws the same view.

use dioxus::prelude::*;
use ot_app_core::{
    AgentChoiceView, AgentClientRowView, AgentClientsInput, AgentClientsSettingsView,
    AgentSetupView, Intent, IssuedTokenView, Tone,
};

use crate::common::{ActionButton, Banner, Segmented, send};
use crate::settings_rows::{Chevron, RowButton, SettingsSection};

fn agents(input: AgentClientsInput) {
    send(Intent::AgentClients { input });
}

#[component]
pub fn AgentClientsPage(view: AgentClientsSettingsView) -> Element {
    rsx! {
        div { id: "{view.anchor}", class: "ws-page",
            if let Some(reason) = &view.unavailable {
                p { class: "para", {crate::os_words::words(&view.explanation)} }
                Banner { text: reason.clone(), tone: Tone::Neutral }
            } else {
                if let Some(issued) = &view.issued {
                    IssuedToken { issued: issued.clone() }
                }
                ConnectedList { view: view.clone() }
                SetupSection { setup: view.setup.clone(), reason: view.disabled_reason.clone() }
            }
        }
    }
}

/// The guide: pick a client, then follow its steps.
#[component]
fn SetupSection(setup: AgentSetupView, reason: Option<String>) -> Element {
    let choices = setup.choices.clone();
    let tiers = setup.tiers.clone();
    let tier_detail = setup
        .tiers
        .iter()
        .find(|t| t.selected)
        .and_then(|t| t.detail.clone());
    rsx! {
        SettingsSection { title: "Connect an agent".to_owned(), padded: true,
            Segmented {
                label: "Agent".to_owned(),
                items: setup.choices.iter().map(|c| (c.label.clone(), c.selected)).collect::<Vec<_>>(),
                onpick: move |index: usize| {
                    if let Some(choice) = choices.get(index) {
                        agents(AgentClientsInput::SetSetup { id: choice.id.clone() });
                    }
                },
            }
            if let Some(unavailable) = &setup.unavailable {
                Banner { text: unavailable.clone(), tone: Tone::Neutral }
            }
            if !setup.steps.is_empty() {
                ol { class: "agent-steps",
                    for (index, step) in setup.steps.iter().enumerate() {
                        li { key: "{index}", "{step}" }
                    }
                }
            }
            if !setup.tiers.is_empty() {
                label { class: "field-label", "Access" }
                Segmented {
                    label: "Access".to_owned(),
                    items: setup.tiers.iter().map(|t| (t.label.clone(), t.selected)).collect::<Vec<_>>(),
                    onpick: move |index: usize| {
                        if let Some(tier) = tiers.get(index) {
                            agents(AgentClientsInput::SetSetupTier { tier: tier.id.clone() });
                        }
                    },
                }
                if let Some(detail) = tier_detail {
                    div { class: "caption", {crate::os_words::words(&detail)} }
                }
            }
            if setup.show_name {
                label { class: "field-label", "Name" }
                input {
                    class: "field",
                    value: "{setup.name}",
                    placeholder: "{setup.name_placeholder}",
                    maxlength: "64",
                    oninput: |event| agents(AgentClientsInput::SetName { text: event.value() }),
                }
            }
            if let Some(command) = &setup.command {
                pre { class: "code", "{command}" }
            }
            div { class: "actions",
                if setup.command.is_some() {
                    button {
                        class: "btn",
                        "data-slot": "button",
                        r#type: "button",
                        onclick: |_| agents(AgentClientsInput::CopyCommand),
                        "Copy command"
                    }
                }
                if setup.show_create {
                    ActionButton {
                        label: if setup.creating { "Creating…".to_owned() } else { "Create token".to_owned() },
                        enabled: setup.can_create,
                        reason: reason.clone(),
                        primary: true,
                        onclick: |()| agents(AgentClientsInput::Create),
                    }
                }
            }
        }
    }
}

/// A token just made or renewed, shown once.
#[component]
fn IssuedToken(issued: IssuedTokenView) -> Element {
    rsx! {
        SettingsSection { title: issued.title.clone(), padded: true,
            textarea { class: "field code", readonly: true, rows: "2", aria_label: "Token", "{issued.token}" }
            div { class: "caption", {crate::os_words::words(&issued.note)} }
            div { class: "actions",
                button {
                    class: "btn primary",
                    "data-slot": "button",
                    r#type: "button",
                    onclick: |_| agents(AgentClientsInput::CopyToken),
                    "Copy token"
                }
                button {
                    class: "btn",
                    "data-slot": "button",
                    r#type: "button",
                    onclick: |_| agents(AgentClientsInput::DismissToken),
                    "Done"
                }
            }
        }
    }
}

/// The connected agents, one row each, with Refresh at the right of the heading and the page's
/// explanation as the caption.
#[component]
fn ConnectedList(view: AgentClientsSettingsView) -> Element {
    rsx! {
        SettingsSection {
            title: "Connected".to_owned(),
            description: Some(view.explanation.clone()),
            action: rsx! {
                RowButton {
                    label: if view.refreshing { "Refreshing…".to_owned() } else { "Refresh".to_owned() },
                    enabled: view.can_refresh,
                    reason: view.disabled_reason.clone(),
                    onclick: |()| agents(AgentClientsInput::Refresh),
                }
            },
            if let Some(error) = &view.error {
                div { class: "ws-note", role: "alert",
                    span { class: "ws-error", {crate::os_words::words(&error)} }
                }
            }
            if view.clients.is_empty() {
                div { class: "ws-note", {crate::os_words::words(&view.empty_message)} }
            }
            for row in view.clients.iter() {
                ClientRow { key: "{row.id}", row: row.clone(), reason: view.disabled_reason.clone() }
            }
        }
    }
}

#[component]
fn TierSelect(id: String, name: String, tiers: Vec<AgentChoiceView>, enabled: bool) -> Element {
    let title = tiers
        .iter()
        .find(|t| t.selected)
        .and_then(|t| t.detail.clone())
        .unwrap_or_default();
    rsx! {
        span { class: "ws-select compact", title: "{title}",
            select {
                aria_label: "Access for {name}",
                disabled: !enabled,
                onchange: move |event| agents(AgentClientsInput::SetTier { id: id.clone(), tier: event.value() }),
                for tier in tiers.iter() {
                    option { key: "{tier.id}", value: "{tier.id}", selected: tier.selected, "{tier.label}" }
                }
            }
            Chevron { down: true }
        }
    }
}

#[component]
fn ClientRow(row: AgentClientRowView, reason: Option<String>) -> Element {
    let id = row.id.clone();
    rsx! {
        div { class: "ws-row agent-client", "data-row": "client-{row.id}",
            div { class: "ws-row-text",
                div { class: "ws-row-title", "{row.name}" }
                div { class: if row.expired { "ws-row-desc t-warning" } else { "ws-row-desc" }, "{row.detail}" }
                if let Some(hint) = &row.hint {
                    div { class: "caption", {crate::os_words::words(&hint)} }
                }
                if let Some(command) = &row.hint_command {
                    pre { class: "code", "{command}" }
                }
                if let Some(test) = &row.test {
                    Banner {
                        text: test.text.clone(),
                        tone: if test.running { Tone::Active } else if test.ok { Tone::Success } else { Tone::Warning },
                    }
                }
                if let Some(error) = &row.error {
                    Banner { text: error.clone(), tone: Tone::Danger }
                }
                if let Some(question) = &row.confirm_revoke {
                    div { class: "caption", {crate::os_words::words(&question)} }
                    div { class: "actions",
                        button {
                            class: "btn danger",
                            "data-slot": "button",
                            r#type: "button",
                            onclick: |_| agents(AgentClientsInput::ConfirmRevoke),
                            "Revoke"
                        }
                        button {
                            class: "btn",
                            "data-slot": "button",
                            r#type: "button",
                            onclick: |_| agents(AgentClientsInput::CancelRevoke),
                            "Cancel"
                        }
                    }
                } else {
                    div { class: "actions",
                        if row.test.as_ref().is_some_and(|t| t.running) {
                            button {
                                class: "btn",
                                "data-slot": "button",
                                r#type: "button",
                                onclick: |_| agents(AgentClientsInput::StopTest),
                                "Stop test"
                            }
                        } else {
                            ActionButton {
                                label: "Test connection".to_owned(),
                                enabled: row.can_test,
                                reason: reason.clone(),
                                primary: false,
                                onclick: {
                                    let id = id.clone();
                                    move |()| agents(AgentClientsInput::Test { id: id.clone() })
                                },
                            }
                        }
                        if row.hint_command.is_some() {
                            button {
                                class: "btn",
                                "data-slot": "button",
                                r#type: "button",
                                onclick: {
                                    let id = id.clone();
                                    move |_| agents(AgentClientsInput::CopyHint { id: id.clone() })
                                },
                                "Copy command"
                            }
                        }
                        if row.can_renew {
                            ActionButton {
                                label: "Renew token".to_owned(),
                                enabled: row.can_renew,
                                reason: reason.clone(),
                                primary: false,
                                onclick: {
                                    let id = id.clone();
                                    move |()| agents(AgentClientsInput::Renew { id: id.clone() })
                                },
                            }
                        }
                        ActionButton {
                            label: "Revoke".to_owned(),
                            enabled: row.can_change,
                            reason: reason.clone(),
                            primary: false,
                            onclick: {
                                let id = id.clone();
                                move |()| agents(AgentClientsInput::Revoke { id: id.clone() })
                            },
                        }
                    }
                }
            }
            div { class: "ws-row-control",
                TierSelect { id: row.id.clone(), name: row.name.clone(), tiers: row.tiers.clone(), enabled: row.can_change }
            }
        }
    }
}
