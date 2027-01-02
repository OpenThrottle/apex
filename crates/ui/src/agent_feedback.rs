//! Agents' reports about OpenThrottle (plan 01a2d21b), over app-core's `agent_feedback` model: the
//! card, in its thread and in Settings, and Settings › Diagnostics' Agent feedback section.

use dioxus::prelude::*;
use ot_app_core::{
    AgentFeedbackCardView, AgentFeedbackInput, AgentFeedbackPanelView, AgentFeedbackThreadCard,
    Intent,
};

use crate::common::{Banner, Segmented, send, tone};
use crate::settings_rows::{RowButton, RowButtonKind, SettingsSection};

fn input(input: AgentFeedbackInput) {
    send(Intent::AgentFeedback { input });
}

/// One report. While it waits it shows the exact text and the two answers; afterwards how it
/// ended.
#[component]
pub(crate) fn FeedbackCard(card: AgentFeedbackCardView) -> Element {
    let id = card.id.clone();
    let declined = card.id.clone();
    let reason = card.disabled_reason.clone().unwrap_or_default();
    rsx! {
        article { class: "feedback-card", "data-open": "{card.open}", "data-text-menu": "true",
            div { class: "feedback-card-head",
                span { class: "feedback-card-heading", "{card.heading}" }
                span { class: "muted feedback-card-origin", "{card.origin}" }
            }
            p { class: "feedback-card-title", "{card.title}" }
            if card.open {
                pre { class: "feedback-card-body", tabindex: "0", aria_label: "The issue's text",
                    "{card.body}"
                }
            }
            if let Some(note) = &card.note {
                p { class: "para muted", "{note}" }
            }
            if let Some(status) = &card.status {
                p { class: "para feedback-card-status {tone(card.tone)}", role: "status", "{status}" }
            }
            if let Some(url) = card.url.clone() {
                div { class: "feedback-card-actions",
                    a {
                        href: "{url}",
                        onclick: move |event| {
                            event.prevent_default();
                            send(Intent::OpenLink { url: url.clone() });
                        },
                        "{url}"
                    }
                }
            }
            if card.open {
                div { class: "feedback-card-actions",
                    RowButton {
                        label: card.file_label.clone(),
                        kind: RowButtonKind::Primary,
                        enabled: card.can_answer,
                        reason: reason.clone(),
                        onclick: move |()| input(AgentFeedbackInput::File { id: id.clone() }),
                    }
                    RowButton {
                        label: "Don't send",
                        enabled: card.can_answer,
                        reason: reason.clone(),
                        onclick: move |()| input(AgentFeedbackInput::Decline { id: declined.clone() }),
                    }
                    if !card.can_answer {
                        span { class: "muted", "{reason}" }
                    }
                }
            }
        }
    }
}

/// The thread's cards drawn under the turn `after`, or, with `None`, those at its end.
#[component]
pub(crate) fn ThreadFeedback(
    cards: Vec<AgentFeedbackThreadCard>,
    after: Option<String>,
) -> Element {
    rsx! {
        for entry in cards.into_iter().filter(|entry| entry.after_turn == after) {
            FeedbackCard { key: "{entry.card.id}", card: entry.card }
        }
    }
}

#[component]
pub(crate) fn AgentFeedbackSection(view: AgentFeedbackPanelView) -> Element {
    let modes = view
        .modes
        .iter()
        .map(|mode| (mode.label.clone(), mode.selected))
        .collect::<Vec<_>>();
    let keys = view
        .modes
        .iter()
        .map(|mode| mode.key.clone())
        .collect::<Vec<_>>();
    let can_change = view.can_change;
    rsx! {
        SettingsSection {
            title: "Agent feedback".to_owned(),
            description: "Reports agents write about OpenThrottle itself.".to_owned(),
            padded: true,
            fieldset {
                class: "feedback-modes",
                disabled: !can_change,
                title: view.change_disabled_reason.clone().unwrap_or_default(),
                Segmented {
                    label: "Let agents send feedback",
                    items: modes,
                    onpick: move |index: usize| {
                        if let Some(key) = keys.get(index) {
                            input(AgentFeedbackInput::SetMode { key: key.clone() });
                        }
                    },
                }
            }
            p { class: "para muted", "{view.explanation}" }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: ot_app_core::Tone::Danger }
            }
            if let Some(empty) = &view.empty {
                p { class: "para muted", "{empty}" }
            }
            div { class: "feedback-reports",
                for card in view.reports.iter() {
                    FeedbackCard { key: "{card.id}", card: card.clone() }
                }
            }
        }
    }
}
