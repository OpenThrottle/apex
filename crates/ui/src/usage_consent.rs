//! Which usage OpenThrottle may read (plan 01a2d21c): the questions over the Usage page and the
//! switches in Settings › Agent CLIs. app-core's model (`ot_app_core::usage_consent`) decides every
//! word.

use dioxus::prelude::*;
use ot_app_core::domain::UsageConsentKind;
use ot_app_core::usage_consent::{
    UsageConsentCardView, UsageConsentInput, UsageConsentSettingsView,
};
use ot_app_core::{Intent, Tone};

use crate::common::{Banner, send};
use crate::settings_rows::{PlainRow, RowButton, RowButtonKind, SettingsSection};

fn answer(agent: &str, kind: UsageConsentKind, allowed: bool) {
    send(Intent::UsageConsent {
        input: UsageConsentInput::Answered {
            agent: agent.to_owned(),
            kind,
            allowed,
        },
    });
}

/// One agent's question, with Allow and Not now.
#[component]
pub(crate) fn UsageConsentCard(view: UsageConsentCardView) -> Element {
    let (allow, deny) = (view.agent.clone(), view.agent.clone());
    rsx! {
        section {
            class: "usage-card usage-consent",
            aria_label: "{view.title}",
            "data-agent": "{view.agent}",
            h2 { class: "usage-card-title", "{view.title}" }
            p { class: "usage-consent-message", "{view.message}" }
            if let Some(error) = &view.error {
                div { role: "alert", span { class: "ws-error", "{error}" } }
            }
            div { class: "usage-consent-actions",
                RowButton {
                    label: view.allow_label.clone(),
                    kind: RowButtonKind::Primary,
                    enabled: view.enabled,
                    reason: view.disabled_reason.clone(),
                    onclick: move |()| answer(&allow, UsageConsentKind::History, true),
                }
                RowButton {
                    label: view.deny_label.clone(),
                    enabled: view.enabled,
                    reason: view.disabled_reason.clone(),
                    onclick: move |()| answer(&deny, UsageConsentKind::History, false),
                }
            }
        }
    }
}

/// Settings › Agent CLIs' Usage card: two switches per agent.
#[component]
pub(crate) fn UsageConsentSection(view: UsageConsentSettingsView) -> Element {
    rsx! {
        if let Some(error) = &view.error {
            Banner { text: error.clone(), tone: Tone::Danger }
        }
        SettingsSection {
            title: view.heading.clone(),
            description: Some(view.description.clone()),
            if let Some(empty) = &view.empty_label {
                div { class: "ws-note", "{empty}" }
            }
            for row in view.rows.iter() {
                PlainRow {
                    key: "{row.id}",
                    id: row.id.clone(),
                    label: row.label.clone(),
                    description: row.description.clone(),
                    input {
                        r#type: "checkbox",
                        role: "switch",
                        class: "ws-switch",
                        checked: row.on,
                        disabled: !view.enabled,
                        title: view.disabled_reason.clone().unwrap_or_default(),
                        aria_checked: if row.on { "true" } else { "false" },
                        aria_labelledby: "{row.id}-title",
                        aria_describedby: "{row.id}-desc",
                        onchange: {
                            let agent = row.agent.clone();
                            let kind = row.kind;
                            move |event: FormEvent| answer(&agent, kind, event.checked())
                        },
                    }
                }
            }
        }
    }
}
