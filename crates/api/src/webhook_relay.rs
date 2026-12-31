//! The webhook relay as `otd` sees it (plan 01a2a1b8, W3 to W6): the setting, the connection, the
//! gap notice and the automations whose senders need a new URL. For Settings and `ot doctor`.

use serde::{Deserialize, Serialize};

use crate::domain::{AutomationId, UnixMillis};

/// Deliveries the relay dropped before `otd` could pull them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookRelayGap {
    /// Held 24 hours without `otd` pulling them (it was off or offline).
    pub expired: u64,
    /// Refused because the relay's mailbox was full.
    pub dropped: u64,
    /// When the gap was last noticed.
    pub at: Option<UnixMillis>,
}

/// A webhook automation whose URL and secret changed because `otd` registered a new account: the
/// sender (GitHub, a script) must be given the new ones until this is dismissed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookSenderUpdate {
    #[serde(flatten, with = "ot_domain::former_names::automation_id")]
    pub automation_id: AutomationId,
    pub name: String,
    /// The automation's URL on the relay; `None` when its token is not in the secret store.
    #[serde(default)]
    pub url: Option<String>,
    /// The HMAC secret to paste into the sender.
    #[serde(default)]
    pub secret: Option<String>,
}

/// The relay setting and how the connection to it is doing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookRelayStatus {
    /// The relay in use.
    pub url: String,
    /// Whether `url` is the built-in default rather than one the user set.
    pub default_url: bool,
    /// There is no webhook automation, so `otd` does not contact the relay.
    #[serde(default)]
    pub idle: bool,
    /// This Mac's account on the relay, once registered.
    #[serde(default)]
    pub account: Option<String>,
    /// A pull is open now.
    pub connected: bool,
    /// When the last pull was answered.
    #[serde(default)]
    pub last_pull_at: Option<UnixMillis>,
    /// Why it is not connected, in words.
    #[serde(default)]
    pub error: Option<String>,
    /// Deliveries lost to the 24-hour expiry or a full mailbox, until dismissed.
    #[serde(default)]
    pub gap: Option<WebhookRelayGap>,
    /// Deliveries written down and waiting for the intake.
    pub inbox_pending: u64,
    /// Automations whose senders need the new URL and secret.
    #[serde(default)]
    pub sender_updates: Vec<WebhookSenderUpdate>,
}

/// What `webhookRelay.set` changes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookRelayUpdate {
    /// The relay's base URL; an empty one goes back to the default.
    #[serde(default)]
    pub url: Option<String>,
}
