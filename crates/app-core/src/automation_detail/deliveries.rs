//! A webhook automation's Deliveries tab (plan 01a2a1b8, W10): every request that reached its URL in
//! the last 7 days, newest first, with the outcome and reason it got, and for the one picked its
//! headers (secrets already redacted by the daemon), payload, rendered prompt and run. The list
//! follows `automation.subscribeDeliveries`, so a delivery appears as it is recorded.

use ot_client::domain::{AutomationSpec, DeliveryOutcome, WebhookDelivery, WebhookDeliveryId};

use super::{AutomationDetailScreen, relative_time};
use crate::app::Intent;
use crate::client::ClientFailure;
use crate::common::Tone;
use crate::effect::Effect;
use crate::route_toolbar::ToolbarActionView;

/// The tab's state.
#[derive(Debug, Default)]
pub(super) struct Deliveries {
    pub(super) rows: Vec<WebhookDelivery>,
    pub(super) loaded: bool,
    selected: Option<WebhookDeliveryId>,
    /// The subscription is open (asked once per online stretch).
    following: bool,
    error: Option<String>,
}

impl Deliveries {
    pub(super) const fn set_offline(&mut self) {
        self.following = false;
    }
}

/// One delivery of the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationDeliveryRowView {
    pub id: String,
    /// "2 min ago".
    pub when_label: String,
    pub when_ms: i64,
    /// "Accepted", "Bad signature", …
    pub outcome_label: String,
    pub tone: Tone,
    pub reason: Option<String>,
    pub selected: bool,
}

/// One header of a delivery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationDeliveryHeaderView {
    pub name: String,
    pub value: String,
}

/// The delivery picked, in full.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationDeliveryDetailView {
    pub outcome_label: String,
    pub tone: Tone,
    pub reason: Option<String>,
    pub received_label: String,
    /// `[name, value]`, secrets redacted.
    pub headers: Vec<AutomationDeliveryHeaderView>,
    /// The body as text, pretty-printed when it is JSON.
    pub payload: Option<String>,
    /// Why there is no payload: pruned after 7 days, or too large to be kept.
    pub payload_note: Option<String>,
    pub prompt: Option<String>,
    pub prompt_note: Option<String>,
    /// The chat the run wrote; open it with `Intent::OpenChat`.
    pub chat_id: Option<String>,
    /// "Open run", for one that started a command. Such a delivery has no prompt, so `prompt` and
    /// `prompt_note` are both empty.
    pub open_run: Option<ToolbarActionView>,
}

/// The Deliveries tab, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationDeliveriesTabView {
    pub rows: Vec<AutomationDeliveryRowView>,
    pub detail: Option<AutomationDeliveryDetailView>,
    pub loading: bool,
    pub empty_message: Option<String>,
    pub error: Option<String>,
    pub note: String,
}

pub(super) const fn outcome_label(outcome: DeliveryOutcome) -> &'static str {
    match outcome {
        DeliveryOutcome::Accepted => "Accepted",
        DeliveryOutcome::BadSignature => "Bad signature",
        DeliveryOutcome::StaleTimestamp => "Stale timestamp",
        DeliveryOutcome::Filtered => "Filtered out",
        DeliveryOutcome::Duplicate => "Duplicate",
        DeliveryOutcome::Coalesced => "Coalesced",
        DeliveryOutcome::RateLimited => "Rate limited",
        DeliveryOutcome::Overlapping => "Still running",
        DeliveryOutcome::TooLarge => "Too large",
        DeliveryOutcome::InvalidJson => "Invalid JSON",
        DeliveryOutcome::Expired => "Expired",
    }
}

pub(super) const fn outcome_tone(outcome: DeliveryOutcome) -> Tone {
    match outcome {
        DeliveryOutcome::Accepted => Tone::Success,
        DeliveryOutcome::BadSignature
        | DeliveryOutcome::StaleTimestamp
        | DeliveryOutcome::InvalidJson
        | DeliveryOutcome::TooLarge => Tone::Danger,
        DeliveryOutcome::RateLimited | DeliveryOutcome::Expired => Tone::Warning,
        DeliveryOutcome::Filtered
        | DeliveryOutcome::Duplicate
        | DeliveryOutcome::Coalesced
        | DeliveryOutcome::Overlapping => Tone::Neutral,
    }
}

/// A body as text: JSON pretty-printed, anything else as it came.
fn payload_text(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|value| serde_json::to_string_pretty(&value).ok())
        .unwrap_or_else(|| text.into_owned())
}

impl AutomationDetailScreen {
    /// The automation is an "On webhook" one.
    pub(super) fn is_webhook(&self) -> bool {
        self.item
            .as_ref()
            .is_some_and(|i| i.automation.draft.spec == AutomationSpec::Webhook)
    }

    /// Read the deliveries, and follow them once.
    pub(super) fn deliveries_effects(&mut self) -> Vec<Effect> {
        if !self.online || !self.is_webhook() {
            return Vec::new();
        }
        let mut effects = vec![Effect::LoadDeliveries {
            automation_id: self.automation_id,
        }];
        if !self.deliveries.following {
            self.deliveries.following = true;
            effects.push(Effect::SubscribeDeliveries {
                automation_id: self.automation_id,
            });
        }
        effects
    }

    pub(super) fn deliveries_loaded(&mut self, rows: Vec<WebhookDelivery>) {
        self.deliveries.rows = rows;
        self.deliveries.loaded = true;
        self.deliveries.error = None;
        // The first one is shown until the user picks another.
        let kept = self
            .deliveries
            .selected
            .is_some_and(|id| self.deliveries.rows.iter().any(|d| d.id == id));
        if !kept {
            self.deliveries.selected = self.deliveries.rows.first().map(|d| d.id);
        }
    }

    pub(super) fn deliveries_failed(&mut self, failure: &ClientFailure) {
        self.deliveries.error = failure.display();
    }

    pub(super) fn select_delivery(&mut self, id: &str) {
        if let Some(row) = self.deliveries.rows.iter().find(|d| d.id.to_string() == id) {
            self.deliveries.selected = Some(row.id);
        }
    }

    /// `None` for an automation that is not a webhook one.
    pub(super) fn deliveries_tab(&self, now: i64) -> Option<AutomationDeliveriesTabView> {
        if !self.is_webhook() {
            return None;
        }
        let d = &self.deliveries;
        let rows = d
            .rows
            .iter()
            .map(|row| AutomationDeliveryRowView {
                id: row.id.to_string(),
                when_label: relative_time(now, row.received_at.0),
                when_ms: row.received_at.0,
                outcome_label: outcome_label(row.outcome).to_owned(),
                tone: outcome_tone(row.outcome),
                reason: row.reason.clone(),
                selected: Some(row.id) == d.selected,
            })
            .collect();
        let detail = d
            .selected
            .and_then(|id| d.rows.iter().find(|row| row.id == id))
            .map(|row| {
                let (payload, payload_note) = match (&row.body, row.outcome) {
                    (Some(body), _) => (Some(payload_text(body)), None),
                    (None, DeliveryOutcome::TooLarge) => (
                        None,
                        Some("Over 1 MiB: only the request's details are kept.".to_owned()),
                    ),
                    (None, DeliveryOutcome::Expired) => (
                        None,
                        Some("Held at the relay for 24 hours and never pulled.".to_owned()),
                    ),
                    (None, _) => (
                        None,
                        Some("Payloads are kept for 7 days, then removed.".to_owned()),
                    ),
                };
                let (prompt, prompt_note) = match (&row.rendered_prompt, row.outcome) {
                    // A command reads the delivery from its event file.
                    _ if row.runs_command
                        || (self.command().is_some() && row.rendered_prompt.is_none()) =>
                    {
                        (None, None)
                    }
                    (Some(prompt), _) => (Some(prompt.clone()), None),
                    (None, DeliveryOutcome::Accepted) => (
                        None,
                        Some("The prompt is removed with the payload after 7 days.".to_owned()),
                    ),
                    (None, _) => (
                        None,
                        Some("Not accepted, so no prompt was made and no run started.".to_owned()),
                    ),
                };
                let chat_id = row
                    .run_id
                    .and_then(|run| self.runs.iter().find(|r| r.id == run))
                    .and_then(|run| run.chat_id)
                    .map(|id| id.to_string());
                AutomationDeliveryDetailView {
                    outcome_label: outcome_label(row.outcome).to_owned(),
                    tone: outcome_tone(row.outcome),
                    reason: row.reason.clone(),
                    received_label: relative_time(now, row.received_at.0),
                    headers: row
                        .headers
                        .iter()
                        .map(|(name, value)| AutomationDeliveryHeaderView {
                            name: name.clone(),
                            value: value.clone(),
                        })
                        .collect(),
                    payload,
                    payload_note,
                    prompt,
                    prompt_note,
                    chat_id,
                    open_run: row.run_id.filter(|_| row.runs_command).map(|run_id| {
                        ToolbarActionView::new(
                            "Open run",
                            Intent::OpenAutomationRun {
                                automation_id: row.automation_id.to_string(),
                                run_id: run_id.to_string(),
                            },
                        )
                    }),
                }
            });
        let empty_message = (d.loaded && d.rows.is_empty()).then(|| {
            "No deliveries yet. Send a request to the automation's URL, or run `ot automation fire`."
                .to_owned()
        });
        Some(AutomationDeliveriesTabView {
            rows,
            detail,
            loading: !d.loaded && d.error.is_none(),
            empty_message,
            error: d.error.clone(),
            note: "The last 200 deliveries from the past 7 days. Every delivery has exactly one outcome, and only an accepted one starts a run.".to_owned(),
        })
    }
}
