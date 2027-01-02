//! An HTTP endpoint of the user's that reports quotas, in T3 Code's JSON format (plan 01a2d21c).

use serde::{Deserialize, Serialize};

use crate::{LimitWindow, UnixMillis, UsageSourceId};

/// A source as it is shown. Its token is in the secret store and never here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSource {
    pub id: UsageSourceId,
    /// The user's name for it.
    pub label: String,
    /// Asked with GET.
    pub url: String,
    /// The masked token, or its 1Password reference; `None` when it has none.
    pub token_hint: Option<String>,
}

/// Which source an account's limits come from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSourceRef {
    /// This machine's id for it: the same endpoint added on another machine has another.
    pub id: UsageSourceId,
    pub label: String,
    /// A hash of its URL: the same for the same endpoint on every machine, without showing the
    /// address, which may have a key in it. Empty from an otd that does not send it.
    #[serde(default)]
    pub endpoint: String,
}

/// One account of a source's answer, as it is stored.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceAccount {
    /// The source's id for it; `None` when a skipped one has none.
    pub id: Option<String>,
    pub label: String,
    /// The `providerInstanceId` it was sent with, whether or not it is an agent known here.
    pub agent: Option<String>,
    /// When the windows were read; `None` when they never were.
    pub read_at: Option<UnixMillis>,
    pub windows: Vec<LimitWindow>,
    /// Why it was skipped in the last answer. The windows are then those of an earlier one.
    pub problem: Option<String>,
}
