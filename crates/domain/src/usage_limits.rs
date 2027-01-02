//! How much of a subscription is left, as an agent CLI reports it (plan 01a2d21c).

use serde::{Deserialize, Serialize};

use crate::{UnixMillis, UsageSourceRef};

/// What a limit window counts, by its length.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LimitWindowKind {
    /// Some hours.
    Session,
    Weekly,
    Monthly,
    /// Any other length, or one the agent did not report.
    Other,
}

/// One limit of an account, and how much of it is used.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitWindow {
    /// Stable for the account, such as `seven_day` or `codex:43200`.
    pub id: String,
    /// For people: `5-hour`, `Weekly`.
    pub label: String,
    pub kind: LimitWindowKind,
    /// How long the window is; `None` when the agent does not say.
    pub duration_minutes: Option<u32>,
    /// From 0 to 100: see [`clamp_percent`].
    pub used_percent: f64,
    /// When it starts again; `None` when the agent does not say.
    pub resets_at: Option<UnixMillis>,
}

/// `percent` held between 0 and 100; `None` when it is not a number.
#[must_use]
pub fn clamp_percent(percent: f64) -> Option<f64> {
    (!percent.is_nan()).then(|| percent.clamp(0.0, 100.0))
}

/// Limit resets an account has banked. Shown only: nothing in OpenThrottle spends one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetCredits {
    pub available: u32,
    /// When the first of them expires; `None` when none does or the agent does not say.
    pub next_expires_at: Option<UnixMillis>,
}

/// What one good answer from an agent said. Nothing else of the answer is kept.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LimitsReading {
    pub plan: Option<String>,
    pub windows: Vec<LimitWindow>,
    pub reset_credits: Option<ResetCredits>,
}

/// Why there is no reading, or why the one shown is not newer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LimitsGap {
    /// The user has not allowed reading this agent's limits.
    NotAllowed,
    NotInstalled,
    NotSignedIn,
    /// A run bills an API key, which has no subscription to read.
    ApiKey,
    /// This agent has no way to report limits.
    NotReported,
    /// The last try at `at` failed.
    Failed {
        at: UnixMillis,
        message: String,
    },
}

/// One account's limits. With no `read_at` nothing was read yet, and `gap` says why when that is known;
/// with both, the windows are the last good reading and `gap` is why there is no newer one.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountLimits {
    /// The agent to list it under, such as `claude`; `None` for an account of `source` that names no
    /// agent known here, which is listed under the source's label.
    pub provider: Option<String>,
    /// The HTTP quota source that reports it; `None` when the agent's own CLI does.
    #[serde(default)]
    pub source: Option<UsageSourceRef>,
    /// [`crate::AgentAccountIdentity::external_account_id`], the same on every machine, or the
    /// source's own id for it; `None` when the entry is about the agent or the source and no account.
    pub account: Option<String>,
    /// What `source` calls the account.
    #[serde(default)]
    pub label: Option<String>,
    pub email: Option<String>,
    pub plan: Option<String>,
    /// When the windows and credits were read.
    pub read_at: Option<UnixMillis>,
    pub windows: Vec<LimitWindow>,
    /// `None` when the agent reports none of its own.
    pub reset_credits: Option<ResetCredits>,
    pub gap: Option<LimitsGap>,
}

impl AccountLimits {
    /// An entry about `provider` itself, with no account.
    #[must_use]
    pub fn of_agent(provider: &str, gap: Option<LimitsGap>) -> Self {
        Self {
            provider: Some(provider.to_owned()),
            gap,
            ..Self::default()
        }
    }

    /// When the agent was last asked, whether or not it answered.
    #[must_use]
    pub fn asked_at(&self) -> Option<UnixMillis> {
        match &self.gap {
            Some(LimitsGap::Failed { at, .. }) => Some(*at),
            _ => self.read_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_percentage_stays_between_0_and_100() {
        for (got, want) in [
            (-3.0, Some(0.0)),
            (24.8, Some(24.8)),
            (130.0, Some(100.0)),
            (f64::INFINITY, Some(100.0)),
            (f64::NAN, None),
        ] {
            assert_eq!(clamp_percent(got), want);
        }
    }

    #[test]
    fn a_failure_is_when_the_agent_was_last_asked() {
        let mut limits = AccountLimits {
            read_at: Some(UnixMillis(1)),
            ..AccountLimits::default()
        };
        assert_eq!(limits.asked_at(), Some(UnixMillis(1)));
        limits.gap = Some(LimitsGap::Failed {
            at: UnixMillis(5),
            message: String::new(),
        });
        assert_eq!(limits.asked_at(), Some(UnixMillis(5)));
    }
}
