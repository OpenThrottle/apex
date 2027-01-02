//! The Welcome page (OT plan 01a2a1c2): over the whole window on a new data folder, four steps
//! that can each be skipped. The state is `ot_app_core::welcome`; the agents, the past sessions,
//! the add-repository flows and the pairing code are the ones Settings and Repositories draw.

use dioxus::prelude::*;
use ot_app_core::{Intent, WelcomeInput, WelcomeStep, WelcomeView};

use crate::common::send;
use crate::repository_sheets::{AddSheet, EmptyActions};
use crate::settings_rows::{PlainRow, RowButton, SettingsSection};

fn welcome(input: WelcomeInput) {
    send(Intent::Welcome { input });
}

#[component]
pub(crate) fn WelcomePage(view: WelcomeView) -> Element {
    rsx! {
        div { class: "welcome", role: "dialog", aria_modal: "true", aria_label: "{view.title}",
            div { class: "welcome-head",
                h1 { class: "welcome-title", "{view.title}" }
                nav { class: "welcome-steps", aria_label: "Steps",
                    for (index, entry) in view.steps.iter().enumerate() {
                        {
                            let step = entry.step;
                            let number = index + 1;
                            rsx! {
                                button {
                                    key: "{entry.label}",
                                    r#type: "button",
                                    class: if entry.current { "btn primary" } else { "btn" },
                                    "data-slot": "button",
                                    aria_current: if entry.current { "step" } else { "false" },
                                    onclick: move |_| welcome(WelcomeInput::Show { step }),
                                    "{number}. {entry.label}"
                                }
                            }
                        }
                    }
                }
                p { class: "welcome-line", "{view.line}" }
            }
            div { class: "welcome-body",
                div { class: "welcome-column",
                    match view.step {
                        WelcomeStep::Agents => rsx! { Agents { view: view.clone() } },
                        WelcomeStep::Projects => rsx! { Projects { view: view.clone() } },
                        WelcomeStep::Tools => rsx! { Tools { view: view.clone() } },
                        WelcomeStep::Phone => rsx! { Phone { view: view.clone() } },
                    }
                }
            }
            div { class: "welcome-foot",
                button {
                    r#type: "button",
                    class: "btn",
                    "data-slot": "button",
                    "data-welcome": "close",
                    onclick: |_| welcome(WelcomeInput::Close),
                    "{view.skip_label}"
                }
                span { class: "spacer" }
                if view.can_go_back {
                    button {
                        r#type: "button",
                        class: "btn",
                        "data-slot": "button",
                        onclick: |_| welcome(WelcomeInput::Back),
                        "Back"
                    }
                }
                button {
                    r#type: "button",
                    class: "btn primary",
                    "data-slot": "button",
                    "data-welcome": "next",
                    onclick: |_| welcome(WelcomeInput::Next),
                    "{view.next_label}"
                }
            }
            if let Some(add) = &view.add {
                AddSheet { view: add.clone() }
            }
        }
    }
}

#[component]
fn Agents(view: WelcomeView) -> Element {
    let settings = &view.settings;
    rsx! {
        SettingsSection {
            title: "Agents".to_owned(),
            action: rsx! {
                RowButton {
                    label: if settings.agents_refreshing { "Checking…".to_owned() } else { "Re-check".to_owned() },
                    enabled: settings.can_refresh_agents,
                    reason: settings.refresh_agents_disabled_reason.clone(),
                    onclick: move |()| send(Intent::RefreshAgents),
                }
            },
            if !settings.agents_loaded {
                div { class: "ws-note", "{settings.agents_error.clone().unwrap_or_else(|| \"Checking the agent CLIs…\".to_owned())}" }
            }
            for agent in settings.agents.iter() {
                crate::settings::AgentRow { key: "{agent.id}", agent: agent.clone() }
            }
            if settings.agents_loaded && let Some(error) = &settings.agents_error {
                div { class: "ws-note", role: "alert",
                    span { class: "ws-error", {crate::os_words::words(&error)} }
                }
            }
            if let Some(note) = &settings.agents_path_note {
                div { class: "ws-note", "{note.summary} {note.hint}" }
            }
        }
    }
}

#[component]
fn Projects(view: WelcomeView) -> Element {
    let import = &view.settings.import;
    let found = !import.rows.is_empty() || !import.missing.is_empty() || import.progress.is_some();
    rsx! {
        SettingsSection { title: "Your code".to_owned(), padded: true,
            if view.repositories.is_empty() {
                p { class: "welcome-line", "No repositories yet." }
            } else {
                p { class: "welcome-line", role: "status", "Added: {view.repositories.join(\", \")}" }
            }
            EmptyActions { actions: view.add_actions.clone() }
        }
        if found {
            crate::session_import::SessionImportPage { view: import.clone() }
        }
    }
}

#[component]
fn Tools(view: WelcomeView) -> Element {
    let tools = &view.tools;
    rsx! {
        SettingsSection { title: "Command-line tools".to_owned(),
            PlainRow {
                id: "welcome-tools",
                label: "ot and ot-mcp".to_owned(),
                description: if tools.available {
                    "Links them into a folder on your PATH and adds ot-mcp to Claude Code and Codex, when they are installed. May ask for your password.".to_owned()
                } else {
                    "This app cannot install them here. Run `ot cli install` in a terminal.".to_owned()
                },
                if tools.available {
                    button {
                        r#type: "button",
                        class: "btn primary",
                        "data-slot": "button",
                        "data-welcome": "install",
                        disabled: tools.busy,
                        onclick: |_| welcome(WelcomeInput::InstallTools),
                        "{tools.button_label}"
                    }
                }
            }
            if !tools.lines.is_empty() {
                div { class: "ws-note welcome-output", role: "status",
                    for line in tools.lines.iter() {
                        div { key: "{line}", "{line}" }
                    }
                }
            }
            if !tools.errors.is_empty() {
                div { class: "ws-note welcome-output", role: "alert",
                    for line in tools.errors.iter() {
                        div { key: "{line}", class: "ws-error", {crate::os_words::words(&line)} }
                    }
                }
            }
        }
    }
}

#[component]
fn Phone(view: WelcomeView) -> Element {
    let settings = &view.settings;
    let phone = settings.phone_access.as_ref();
    let can = settings.can_pair
        || (settings.pair_needs_phone_access && phone.is_some_and(|p| p.can_change));
    rsx! {
        SettingsSection { title: "Phone".to_owned(),
            if let Some(pairing) = &settings.pairing {
                div { class: "ws-row ws-row-stack",
                    crate::pairing::PairingCode { pairing: pairing.clone() }
                }
            } else {
                PlainRow {
                    id: "welcome-pair",
                    label: "Pair a phone".to_owned(),
                    description: if settings.pair_needs_phone_access {
                        "Turns on phone access, then shows a one-time code to scan with the OpenThrottle app.".to_owned()
                    } else {
                        "Shows a one-time code to scan with the OpenThrottle app.".to_owned()
                    },
                    button {
                        r#type: "button",
                        class: "btn primary",
                        "data-slot": "button",
                        "data-welcome": "pair",
                        disabled: !can || settings.pairing_busy,
                        title: if can { String::new() } else { settings.pair_disabled_reason.clone().unwrap_or_default() },
                        onclick: |_| welcome(WelcomeInput::PairPhone),
                        if settings.pairing_busy || phone.is_some_and(|p| p.busy) { "Working…" } else { "Pair a phone" }
                    }
                }
            }
            if let Some(notice) = &settings.devices_notice {
                div { class: "ws-note", role: "status", {crate::os_words::words(&notice)} }
            }
            for error in settings.devices_error.iter().chain(phone.and_then(|p| p.error.as_ref())) {
                div { key: "{error}", class: "ws-note", role: "alert",
                    span { class: "ws-error", {crate::os_words::words(&error)} }
                }
            }
        }
    }
}
