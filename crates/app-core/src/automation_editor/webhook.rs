//! The webhook half of the automation editor (plan 01a2a1b8): the "On webhook" kind's signature
//! preset, filters, dedupe, coalescing and rate caps, the one-time URL and secret reveal, the
//! rotate actions behind a confirm, the relay's state, and a live preview of the prompt from
//! `automation.testDelivery`. The model holds text as typed; [`AutomationEditorScreen`] saves it.

use ot_client::domain::{
    AutomationId, DeliveryOutcome, WEBHOOK_MAX_CONDITIONS, WebhookCondition, WebhookConfig,
    WebhookKeyPath, WebhookOperator, WebhookPreset, WebhookSource,
};
use ot_client::{WebhookInfo, WebhookRelayStatus, WebhookRotated, WebhookTestResult};

use super::{AutomationEditorScreen, ChoiceView};
use crate::client::ClientFailure;
use crate::common::Tone;
use crate::effect::Effect;
use crate::toasts::{RetryTarget, Toast};

/// Which of a webhook automation's two secrets a rotation replaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebhookRotation {
    /// The URL's token: the old URL stops accepting at once.
    Token,
    /// The HMAC secret: the old secret fails at once.
    Secret,
}

/// What the user does on the webhook fields (`Intent::AutomationWebhook`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebhookInput {
    PresetSelected(WebhookPreset),
    ToleranceChanged(String),
    ConditionAdded,
    ConditionRemoved(u32),
    ConditionSourceSelected {
        index: u32,
        source: WebhookSource,
    },
    ConditionPathChanged {
        index: u32,
        path: String,
    },
    ConditionOperatorSelected {
        index: u32,
        operator: WebhookOperator,
    },
    ConditionValueChanged {
        index: u32,
        value: String,
    },
    /// `None`: no dedupe key (a `github` automation then falls back to `X-GitHub-Delivery`).
    DedupeSourceSelected(Option<WebhookSource>),
    DedupePathChanged(String),
    CoalesceChanged(String),
    PerMinuteChanged(String),
    PerHourChanged(String),
    /// The sample request the preview renders: its JSON body and its headers, one `Name: value`
    /// per line.
    TestPayloadChanged(String),
    TestHeadersChanged(String),
    TestTapped,
    /// A Rotate button: ask first.
    RotateTapped(WebhookRotation),
    RotateCancelled,
    RotateConfirmed,
    /// The reveal's Done.
    RevealDismissed,
    /// "I have updated the sender".
    SenderNoticeDismissed,
}

/// What can happen to the webhook fields.
#[derive(Clone, Debug, PartialEq)]
pub enum WebhookEvent {
    Input(WebhookInput),
    /// The endpoint's state and the relay's, for a saved automation (`None`: a new one).
    Loaded {
        automation_id: Option<AutomationId>,
        info: Option<Box<WebhookInfo>>,
        relay: Option<Box<WebhookRelayStatus>>,
    },
    LoadFailed {
        message: Option<String>,
    },
    TestLoaded {
        generation: u64,
        result: WebhookTestResult,
    },
    TestFailed {
        generation: u64,
        message: Option<String>,
    },
    Rotated {
        rotation: WebhookRotation,
        rotated: WebhookRotated,
    },
    RotateFailed {
        rotation: WebhookRotation,
        failure: ClientFailure,
    },
}

/// What a create or rotation shows once, and `ot` never shows again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Reveal {
    pub url: Option<String>,
    pub secret: Option<String>,
    /// The automation was just made: Done leaves the editor for its detail.
    pub created: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ConditionDraft {
    source: WebhookSource,
    path: String,
    operator: WebhookOperator,
    value: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct WebhookDraft {
    preset: WebhookPreset,
    tolerance: String,
    conditions: Vec<ConditionDraft>,
    dedupe_source: Option<WebhookSource>,
    dedupe_path: String,
    coalesce: String,
    per_minute: String,
    per_hour: String,
    /// The saved endpoint, once read.
    info: Option<WebhookInfo>,
    relay: Option<WebhookRelayStatus>,
    reveal: Option<Reveal>,
    confirming: Option<WebhookRotation>,
    rotating: bool,
    test_payload: String,
    test_headers: String,
    test_generation: u64,
    testing: bool,
    test: Option<Result<WebhookTestResult, String>>,
    error: Option<String>,
}

impl Default for WebhookDraft {
    fn default() -> Self {
        let mut draft = Self {
            preset: WebhookPreset::Generic,
            tolerance: String::new(),
            conditions: Vec::new(),
            dedupe_source: None,
            dedupe_path: String::new(),
            coalesce: String::new(),
            per_minute: String::new(),
            per_hour: String::new(),
            info: None,
            relay: None,
            reveal: None,
            confirming: None,
            rotating: false,
            test_payload: "{\n  \"action\": \"opened\"\n}".to_owned(),
            test_headers: String::new(),
            test_generation: 0,
            testing: false,
            test: None,
            error: None,
        };
        draft.set_config(&WebhookConfig::default());
        draft
    }
}

impl WebhookDraft {
    fn set_config(&mut self, config: &WebhookConfig) {
        self.preset = config.preset;
        self.tolerance = config.timestamp_tolerance_secs.to_string();
        self.conditions = config
            .conditions
            .iter()
            .map(|c| ConditionDraft {
                source: c.source,
                path: c.path.clone(),
                operator: c.operator,
                value: c.value.clone().unwrap_or_default(),
            })
            .collect();
        self.dedupe_source = config.dedupe_key.as_ref().map(|k| k.source);
        self.dedupe_path = config
            .dedupe_key
            .as_ref()
            .map_or_else(String::new, |k| k.path.clone());
        self.coalesce = config.coalesce_window_secs.to_string();
        self.per_minute = config.rate_per_minute.to_string();
        self.per_hour = config.rate_per_hour.to_string();
    }

    /// The config as typed, or what is wrong with it.
    pub(super) fn config(&self) -> Result<WebhookConfig, String> {
        let number = |text: &str, what: &str| {
            text.trim()
                .parse::<u32>()
                .map_err(|_| format!("Enter {what} as a whole number"))
        };
        let mut conditions = Vec::new();
        for condition in &self.conditions {
            let value = match condition.operator {
                WebhookOperator::Exists => None,
                _ => Some(condition.value.clone()),
            };
            conditions.push(WebhookCondition {
                source: condition.source,
                path: condition.path.trim().to_owned(),
                operator: condition.operator,
                value,
            });
        }
        let dedupe_key = self.dedupe_source.map(|source| WebhookKeyPath {
            source,
            path: self.dedupe_path.trim().to_owned(),
        });
        let config = WebhookConfig {
            preset: self.preset,
            timestamp_tolerance_secs: number(&self.tolerance, "the timestamp window in seconds")?,
            conditions,
            dedupe_key,
            coalesce_window_secs: number(&self.coalesce, "the coalescing window in seconds")?,
            rate_per_minute: number(&self.per_minute, "the per-minute cap")?,
            rate_per_hour: number(&self.per_hour, "the per-hour cap")?,
        };
        config.validate()?;
        Ok(config)
    }

    /// The saved config differs from what is typed (or the typed one is not valid yet).
    pub(super) fn changed(&self) -> bool {
        match (&self.info, self.config()) {
            (Some(info), Ok(config)) => info.config != config,
            _ => true,
        }
    }

    /// An existing webhook automation's endpoint has not been read yet.
    pub(super) const fn needs_info(&self) -> bool {
        self.info.is_none()
    }

    pub(super) fn take_created(&mut self) -> bool {
        match self.reveal.take() {
            Some(reveal) => reveal.created,
            None => false,
        }
    }

    pub(super) fn reveal_created(&mut self, url: String, secret: String) {
        self.reveal = Some(Reveal {
            url: Some(url),
            secret: Some(secret),
            created: true,
        });
        self.info = None;
    }
}

// ---- views --------------------------------------------------------------------------------

/// One filter row.
#[derive(Clone, Debug, PartialEq)]
pub struct WebhookConditionView {
    pub index: u32,
    /// Header or Body.
    pub sources: Vec<ChoiceView>,
    pub path: String,
    pub path_placeholder: String,
    /// Equals, Contains, Exists.
    pub operators: Vec<ChoiceView>,
    pub value: String,
    /// `exists` takes no value.
    pub shows_value: bool,
}

/// The one-time reveal: the URL and secret to paste into the sender.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebhookRevealView {
    pub title: String,
    pub url: Option<String>,
    pub secret: Option<String>,
    pub note: String,
    /// "Done" when it just created the automation (it opens the detail), else "Close".
    pub done_label: String,
}

/// The notice that senders need a new URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebhookSenderNoticeView {
    pub message: String,
    /// The new URL and secret, when `otd` still has them.
    pub url: Option<String>,
    pub secret: Option<String>,
}

/// A rotate action's confirm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebhookRotateConfirmView {
    pub rotation: WebhookRotation,
    pub message: String,
    pub confirm_label: String,
}

/// The preview of the prompt a sample request would give.
#[derive(Clone, Debug, PartialEq)]
pub struct WebhookTestView {
    pub payload: String,
    pub headers: String,
    pub can_test: bool,
    pub disabled_reason: Option<String>,
    pub testing: bool,
    /// "Accepted" or why the filters refuse the sample.
    pub verdict: Option<String>,
    pub verdict_tone: Tone,
    /// The rendered prompt; none for a command.
    pub prompt: Option<String>,
    pub error: Option<String>,
}

/// The webhook fields, ready to draw. Present while the kind is "On webhook".
#[derive(Clone, Debug, PartialEq)]
pub struct WebhookEditorView {
    pub presets: Vec<ChoiceView>,
    pub preset_note: String,
    pub tolerance: String,
    /// The `github` preset carries no timestamp, so the window does not apply.
    pub tolerance_applies: bool,
    pub conditions: Vec<WebhookConditionView>,
    pub can_add_condition: bool,
    pub conditions_note: String,
    /// None, Header, Body.
    pub dedupe_sources: Vec<ChoiceView>,
    pub dedupe_path: String,
    pub dedupe_note: String,
    pub coalesce: String,
    pub per_minute: String,
    pub per_hour: String,
    /// What is wrong with the fields above, in a line.
    pub config_error: Option<String>,
    pub template_hint: String,
    /// "https://relay…/h/…" is shown once; saved automations show where it is hosted.
    pub endpoint_note: String,
    pub relay_status: String,
    pub relay_tone: Tone,
    pub reveal: Option<WebhookRevealView>,
    pub sender_notice: Option<WebhookSenderNoticeView>,
    /// Rotate token and rotate secret: only for a saved automation.
    pub can_rotate: bool,
    pub rotate_disabled_reason: Option<String>,
    pub rotating: bool,
    pub rotate_confirm: Option<WebhookRotateConfirmView>,
    pub test: WebhookTestView,
    pub error: Option<String>,
}

const fn source_label(source: WebhookSource) -> &'static str {
    match source {
        WebhookSource::Header => "Header",
        WebhookSource::Body => "Body",
    }
}

const fn operator_label(operator: WebhookOperator) -> &'static str {
    match operator {
        WebhookOperator::Equals => "equals",
        WebhookOperator::Contains => "contains",
        WebhookOperator::Exists => "exists",
    }
}

fn outcome_label(outcome: DeliveryOutcome) -> &'static str {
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

fn at(index: u32) -> usize {
    usize::try_from(index).unwrap_or(usize::MAX)
}

/// Header lines `Name: value` as pairs; blank and malformed lines are left out.
fn parse_headers(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
        .filter(|(name, _)| !name.is_empty())
        .collect()
}

impl AutomationEditorScreen {
    /// Whether the automation is, or is becoming, an "On webhook" one.
    pub(super) fn is_webhook(&self) -> bool {
        self.kind == super::AutomationTriggerKind::Webhook
    }

    /// Read the endpoint and the relay for the editor: an existing webhook automation's, or only the
    /// relay's for a new one. Nothing for another kind.
    pub(super) fn webhook_load_effects(&self) -> Vec<Effect> {
        if !self.online || !self.is_webhook() {
            return Vec::new();
        }
        vec![Effect::LoadWebhookEditor {
            automation_id: self.automation_id,
        }]
    }

    fn test_effects(&mut self) -> Vec<Effect> {
        let Some(automation_id) = self.automation_id else {
            return Vec::new();
        };
        if !self.online || self.original.is_none() {
            return Vec::new();
        }
        self.webhook.test_generation += 1;
        self.webhook.testing = true;
        vec![Effect::TestWebhookDelivery {
            automation_id,
            headers: parse_headers(&self.webhook.test_headers),
            payload: self.webhook.test_payload.clone(),
            generation: self.webhook.test_generation,
        }]
    }

    fn webhook_input(&mut self, input: WebhookInput) -> Vec<Effect> {
        let draft = &mut self.webhook;
        draft.error = None;
        match input {
            WebhookInput::PresetSelected(preset) => draft.preset = preset,
            WebhookInput::ToleranceChanged(text) => draft.tolerance = text,
            WebhookInput::ConditionAdded => {
                if draft.conditions.len() < WEBHOOK_MAX_CONDITIONS {
                    draft.conditions.push(ConditionDraft {
                        source: WebhookSource::Body,
                        path: String::new(),
                        operator: WebhookOperator::Equals,
                        value: String::new(),
                    });
                }
            }
            WebhookInput::ConditionRemoved(index) => {
                let index = at(index);
                if index < draft.conditions.len() {
                    draft.conditions.remove(index);
                }
            }
            WebhookInput::ConditionSourceSelected { index, source } => {
                if let Some(c) = draft.conditions.get_mut(at(index)) {
                    c.source = source;
                }
            }
            WebhookInput::ConditionPathChanged { index, path } => {
                if let Some(c) = draft.conditions.get_mut(at(index)) {
                    c.path = path;
                }
            }
            WebhookInput::ConditionOperatorSelected { index, operator } => {
                if let Some(c) = draft.conditions.get_mut(at(index)) {
                    c.operator = operator;
                }
            }
            WebhookInput::ConditionValueChanged { index, value } => {
                if let Some(c) = draft.conditions.get_mut(at(index)) {
                    c.value = value;
                }
            }
            WebhookInput::DedupeSourceSelected(source) => draft.dedupe_source = source,
            WebhookInput::DedupePathChanged(path) => draft.dedupe_path = path,
            WebhookInput::CoalesceChanged(text) => draft.coalesce = text,
            WebhookInput::PerMinuteChanged(text) => draft.per_minute = text,
            WebhookInput::PerHourChanged(text) => draft.per_hour = text,
            WebhookInput::TestPayloadChanged(text) => {
                draft.test_payload = text;
                return self.test_effects();
            }
            WebhookInput::TestHeadersChanged(text) => {
                draft.test_headers = text;
                return self.test_effects();
            }
            WebhookInput::TestTapped => return self.test_effects(),
            WebhookInput::RotateTapped(rotation) => {
                if self.automation_id.is_some() && self.online && !draft.rotating {
                    draft.confirming = Some(rotation);
                }
            }
            WebhookInput::RotateCancelled => draft.confirming = None,
            WebhookInput::RotateConfirmed => {
                if let (Some(rotation), Some(automation_id)) =
                    (draft.confirming.take(), self.automation_id)
                    && self.online
                    && !draft.rotating
                {
                    draft.rotating = true;
                    return vec![Effect::RotateWebhook {
                        automation_id,
                        rotation,
                    }];
                }
            }
            WebhookInput::RevealDismissed => {
                draft.reveal = None;
            }
            WebhookInput::SenderNoticeDismissed => {
                if let Some(info) = draft.info.as_mut() {
                    info.needs_sender_update = false;
                }
                if let Some(automation_id) = self.automation_id {
                    return vec![Effect::DismissWebhookRelay {
                        automation_id: Some(automation_id),
                    }];
                }
            }
        }
        Vec::new()
    }

    pub(super) fn webhook_update(&mut self, event: WebhookEvent) -> Vec<Effect> {
        let draft = &mut self.webhook;
        match event {
            WebhookEvent::Input(input) => return self.webhook_input(input),
            WebhookEvent::Loaded {
                automation_id,
                info,
                relay,
            } => {
                if automation_id != self.automation_id {
                    return Vec::new();
                }
                draft.relay = relay.map(|r| *r);
                if let Some(info) = info {
                    // What is typed wins once the user has started editing it.
                    if draft.info.is_none() {
                        draft.set_config(&info.config);
                    }
                    draft.info = Some(*info);
                    return self.test_effects();
                }
            }
            WebhookEvent::LoadFailed { message } => draft.error = message,
            WebhookEvent::TestLoaded { generation, result } => {
                if generation == draft.test_generation {
                    draft.testing = false;
                    draft.test = Some(Ok(result));
                }
            }
            WebhookEvent::TestFailed {
                generation,
                message,
            } => {
                if generation == draft.test_generation {
                    draft.testing = false;
                    draft.test = Some(Err(
                        message.unwrap_or_else(|| "Could not render the sample".to_owned())
                    ));
                }
            }
            WebhookEvent::Rotated { rotation, rotated } => {
                draft.rotating = false;
                draft.reveal = Some(Reveal {
                    url: rotated.url,
                    secret: rotated.secret,
                    created: false,
                });
                if let Some(info) = draft.info.as_mut() {
                    // A rotation answers any "sender needs the new URL" notice for what it replaced.
                    if matches!(rotation, WebhookRotation::Token) {
                        info.needs_sender_update = false;
                    }
                }
            }
            WebhookEvent::RotateFailed { rotation, failure } => {
                draft.rotating = false;
                let title = match rotation {
                    WebhookRotation::Token => "Could not rotate the URL",
                    WebhookRotation::Secret => "Could not rotate the secret",
                };
                return Toast::action_failed_retry(
                    title,
                    &failure,
                    crate::app::Intent::AutomationWebhook {
                        input: WebhookInput::RotateTapped(rotation),
                    },
                    RetryTarget::AutomationEditor(self.token),
                );
            }
        }
        Vec::new()
    }

    /// The webhook fields for the view: `None` unless the kind is "On webhook".
    pub(super) fn webhook_view(&self) -> Option<WebhookEditorView> {
        if !self.is_webhook() {
            return None;
        }
        let draft = &self.webhook;
        let choice = |id: &str, label: &str, selected: bool| ChoiceView {
            id: id.to_owned(),
            label: label.to_owned(),
            selected,
        };
        let github = draft.preset == WebhookPreset::Github;
        let conditions = draft
            .conditions
            .iter()
            .enumerate()
            .map(|(index, c)| WebhookConditionView {
                index: u32::try_from(index).unwrap_or(u32::MAX),
                sources: [WebhookSource::Header, WebhookSource::Body]
                    .into_iter()
                    .map(|s| choice(&s.to_string(), source_label(s), s == c.source))
                    .collect(),
                path: c.path.clone(),
                path_placeholder: match c.source {
                    WebhookSource::Header => "X-GitHub-Event".to_owned(),
                    WebhookSource::Body => "pull_request.base.ref".to_owned(),
                },
                operators: [
                    WebhookOperator::Equals,
                    WebhookOperator::Contains,
                    WebhookOperator::Exists,
                ]
                .into_iter()
                .map(|o| choice(&o.to_string(), operator_label(o), o == c.operator))
                .collect(),
                value: c.value.clone(),
                shows_value: c.operator != WebhookOperator::Exists,
            })
            .collect();
        let config_error = draft.config().err();
        let (relay_status, relay_tone) = match &draft.relay {
            None => ("Checking the relay…".to_owned(), Tone::Neutral),
            Some(r) if r.idle => (
                format!(
                    "This Mac connects to the relay once this is saved: {}",
                    r.url
                ),
                Tone::Neutral,
            ),
            Some(r) if r.connected => (format!("Relay connected: {}", r.url), Tone::Success),
            Some(r) => (
                format!(
                    "Relay not connected: {}",
                    r.error.as_deref().unwrap_or("connecting…")
                ),
                Tone::Danger,
            ),
        };
        let saved = self.automation_id.is_some() && self.original.is_some();
        let sender_notice = draft
            .info
            .as_ref()
            .filter(|info| info.needs_sender_update)
            .map(|info| {
                let update = draft.relay.as_ref().and_then(|r| {
                    r.sender_updates
                        .iter()
                        .find(|u| Some(u.automation_id) == self.automation_id)
                });
                let _ = info;
                WebhookSenderNoticeView {
                    message: "This Mac registered with the relay again, so this automation has a new URL and secret. Give them to the sender (GitHub, a script); the old ones no longer work.".to_owned(),
                    url: update.and_then(|u| u.url.clone()),
                    secret: update.and_then(|u| u.secret.clone()),
                }
            });
        let (verdict, verdict_tone, prompt, test_error) = match &draft.test {
            Some(Ok(result)) => (
                Some(match (&result.outcome, &result.reason) {
                    (DeliveryOutcome::Accepted, _) if result.runs_command => {
                        "Accepted: this sample would start the command, which reads it from the file in OT_EVENT_FILE".to_owned()
                    }
                    (DeliveryOutcome::Accepted, _) => {
                        "Accepted: this sample would start a run".to_owned()
                    }
                    (outcome, Some(reason)) => format!("{}: {reason}", outcome_label(*outcome)),
                    (outcome, None) => outcome_label(*outcome).to_owned(),
                }),
                if result.outcome == DeliveryOutcome::Accepted {
                    Tone::Success
                } else {
                    Tone::Neutral
                },
                result.prompt.clone(),
                None,
            ),
            Some(Err(message)) => (None, Tone::Danger, None, Some(message.clone())),
            None => (None, Tone::Neutral, None, None),
        };
        let test_disabled_reason = if !self.online {
            Some(crate::common::OFFLINE_REASON.to_owned())
        } else if !saved {
            Some(
                if self.is_command() {
                    "Save the automation to test a delivery"
                } else {
                    "Save the automation to preview its prompt"
                }
                .to_owned(),
            )
        } else {
            None
        };
        Some(WebhookEditorView {
            presets: [
                (WebhookPreset::Generic, "Generic"),
                (WebhookPreset::Github, "GitHub"),
            ]
            .into_iter()
            .map(|(p, label)| choice(&p.to_string(), label, p == draft.preset))
            .collect(),
            preset_note: if github {
                "GitHub's X-Hub-Signature-256 over the body. It has no timestamp, so repeats are caught by the X-GitHub-Delivery header."
            } else {
                "HMAC-SHA256 over \"<timestamp>.<body>\", sent as X-OT-Timestamp and X-OT-Signature."
            }
            .to_owned(),
            tolerance: draft.tolerance.clone(),
            tolerance_applies: !github,
            conditions,
            can_add_condition: draft.conditions.len() < WEBHOOK_MAX_CONDITIONS,
            conditions_note: format!(
                "A delivery runs only when every condition matches (up to {WEBHOOK_MAX_CONDITIONS}). Body paths look like a.b.0.c."
            ),
            dedupe_sources: [
                (None, "None"),
                (Some(WebhookSource::Header), "Header"),
                (Some(WebhookSource::Body), "Body"),
            ]
            .into_iter()
            .map(|(s, label)| {
                choice(
                    s.map_or_else(|| "none".to_owned(), |s| s.to_string()).as_str(),
                    label,
                    s == draft.dedupe_source,
                )
            })
            .collect(),
            dedupe_path: draft.dedupe_path.clone(),
            dedupe_note: if github && draft.dedupe_source.is_none() {
                "Defaults to the X-GitHub-Delivery header. A repeated key is remembered for 7 days."
            } else {
                "A delivery whose key was seen in the last 7 days is recorded as a duplicate."
            }
            .to_owned(),
            coalesce: draft.coalesce.clone(),
            per_minute: draft.per_minute.clone(),
            per_hour: draft.per_hour.clone(),
            config_error,
            template_hint: if self.is_command() {
                "The command gets the whole delivery in OT_EVENT_FILE, unchanged. An outside sender wrote it: quote every value your script reads from it, and never run one."
            } else {
                "Put {{payload.path}} and {{headers.name}} in the prompt. Values are redacted, shortened and wrapped as untrusted data, behind a fixed preamble."
            }
            .to_owned(),
            endpoint_note: if saved {
                "The URL and secret were shown when the automation was made. Rotate to get new ones.".to_owned()
            } else {
                "Saving shows its URL and secret once. Copy them then.".to_owned()
            },
            relay_status,
            relay_tone,
            reveal: draft.reveal.as_ref().map(|reveal| WebhookRevealView {
                title: match (&reveal.url, &reveal.secret, reveal.created) {
                    (_, _, true) => "Webhook created: copy these now".to_owned(),
                    (Some(_), None, false) => "New URL".to_owned(),
                    _ => "New secret".to_owned(),
                },
                url: reveal.url.clone(),
                secret: reveal.secret.clone(),
                note: "This is the only time the secret is shown; lose it and rotate it. The URL accepts a request only with a valid signature.".to_owned(),
                done_label: if reveal.created { "Done" } else { "Close" }.to_owned(),
            }),
            sender_notice,
            can_rotate: saved && self.online && !draft.rotating,
            rotate_disabled_reason: if !self.online {
                Some(crate::common::OFFLINE_REASON.to_owned())
            } else if !saved {
                Some("Save the automation first".to_owned())
            } else if draft.rotating {
                Some("Rotating…".to_owned())
            } else {
                None
            },
            rotating: draft.rotating,
            rotate_confirm: draft.confirming.map(|rotation| match rotation {
                WebhookRotation::Token => WebhookRotateConfirmView {
                    rotation,
                    message: "Give this automation a new URL? The old URL stops working at once, and every sender must be given the new one.".to_owned(),
                    confirm_label: "Rotate URL".to_owned(),
                },
                WebhookRotation::Secret => WebhookRotateConfirmView {
                    rotation,
                    message: "Give this automation a new secret? Deliveries signed with the old one are refused at once, until the sender has the new one.".to_owned(),
                    confirm_label: "Rotate secret".to_owned(),
                },
            }),
            test: WebhookTestView {
                payload: draft.test_payload.clone(),
                headers: draft.test_headers.clone(),
                can_test: test_disabled_reason.is_none(),
                disabled_reason: test_disabled_reason,
                testing: draft.testing,
                verdict,
                verdict_tone,
                prompt,
                error: test_error,
            },
            error: draft.error.clone(),
        })
    }

    /// Leave the reveal: for an automation just made, the app then opens its detail. Returns whether
    /// it was that.
    pub(crate) fn webhook_reveal_done(&mut self) -> bool {
        self.webhook.take_created()
    }

    /// A new webhook automation was made: show its URL and secret, and read its endpoint.
    pub(super) fn webhook_created(
        &mut self,
        item: &ot_client::AutomationListItem,
        url: String,
        secret: String,
    ) -> Vec<Effect> {
        self.saving = false;
        self.error = None;
        self.field_errors.clear();
        self.automation_id = Some(item.automation.id);
        self.load(item);
        self.webhook.reveal_created(url, secret);
        self.webhook_load_effects()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_default_config_is_valid_and_round_trips() {
        let draft = WebhookDraft::default();
        assert_eq!(draft.config(), Ok(WebhookConfig::default()));
    }

    #[test]
    fn a_condition_without_a_path_is_refused() {
        let mut draft = WebhookDraft::default();
        draft.conditions.push(ConditionDraft {
            source: WebhookSource::Body,
            path: String::new(),
            operator: WebhookOperator::Equals,
            value: "x".to_owned(),
        });
        assert!(draft.config().is_err());
        draft.conditions[0].path = "action".to_owned();
        let config = draft.config().expect("valid");
        assert_eq!(config.conditions[0].value.as_deref(), Some("x"));
    }

    #[test]
    fn exists_takes_no_value_and_caps_must_be_numbers() {
        let mut draft = WebhookDraft::default();
        draft.conditions.push(ConditionDraft {
            source: WebhookSource::Header,
            path: "X-Event".to_owned(),
            operator: WebhookOperator::Exists,
            value: "ignored".to_owned(),
        });
        assert_eq!(draft.config().expect("valid").conditions[0].value, None);
        draft.per_minute = "many".to_owned();
        assert!(draft.config().is_err());
    }

    #[test]
    fn header_lines_are_parsed_as_pairs() {
        assert_eq!(
            parse_headers("X-A: 1\nbad line\n: no\nX-B:two"),
            vec![
                ("X-A".to_owned(), "1".to_owned()),
                ("X-B".to_owned(), "two".to_owned())
            ]
        );
    }
}
