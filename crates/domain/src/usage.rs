//! Agent usage (plan ed3dae8b): tokens and cost per model call, read from the agent CLIs' local
//! transcripts, and the aggregates the Usage screen shows.

use serde::{Deserialize, Serialize};

use crate::UnixMillis;

/// One hour, in milliseconds.
pub const HOUR_MILLIS: i64 = 60 * 60 * 1000;
/// One day, in milliseconds (a calendar day may be an hour longer or shorter across a DST change).
pub const DAY_MILLIS: i64 = 24 * HOUR_MILLIS;

/// The most calendar days `usage.days` covers.
pub const USAGE_DAYS_MAX: u32 = 366;

/// The window the Usage screen summarises, ending now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UsageRange {
    /// The last 24 hours, in hourly buckets.
    Day,
    /// The last 7 days, in daily buckets.
    Week,
    /// The last 30 days, in daily buckets. The screen's default.
    #[default]
    Month,
    SixtyDays,
    NinetyDays,
}

impl UsageRange {
    /// Every range, shortest first: the order the screen offers them in.
    pub const ALL: [Self; 5] = [
        Self::Day,
        Self::Week,
        Self::Month,
        Self::SixtyDays,
        Self::NinetyDays,
    ];

    /// How many days the range covers.
    #[must_use]
    pub const fn days(self) -> u32 {
        match self {
            Self::Day => 1,
            Self::Week => 7,
            Self::Month => 30,
            Self::SixtyDays => 60,
            Self::NinetyDays => 90,
        }
    }

    /// How the range is bucketed: hourly for one day, daily otherwise.
    #[must_use]
    pub const fn bucket_unit(self) -> UsageBucketUnit {
        match self {
            Self::Day => UsageBucketUnit::Hour,
            _ => UsageBucketUnit::Day,
        }
    }

    /// What the range picker shows, such as `30 days`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Day => "1 day",
            Self::Week => "7 days",
            Self::Month => "30 days",
            Self::SixtyDays => "60 days",
            Self::NinetyDays => "90 days",
        }
    }
}

/// The width of one chart bucket.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UsageBucketUnit {
    Hour,
    /// A calendar day in the daemon's local time zone.
    Day,
}

/// What a call's price depends on besides its model and token counts, as its transcript wrote it.
/// A `None` field is one the transcript did not name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageBilling {
    /// Cache writes kept for 5 minutes (Codex: its short write), part of `cache_write`.
    pub cache_write_5m: Option<u64>,
    /// Cache writes kept for 1 hour, part of `cache_write`.
    pub cache_write_1h: Option<u64>,
    pub speed: Option<String>,
    pub service_tier: Option<String>,
    pub inference_geo: Option<String>,
}

/// One model call's usage, as read from a transcript. Never carries transcript text.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageEntry {
    /// The agent CLI that made the call, such as `claude` or `codex`.
    pub provider: String,
    pub session_id: String,
    /// The provider's id for the call; unique within the provider.
    pub message_id: String,
    pub model: String,
    pub at: UnixMillis,
    /// Uncached input tokens.
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    /// Reasoning tokens, where the provider reports them apart (already counted in `output`).
    pub reasoning: u64,
    /// `None` when the model is not priced: counted as unpriced, never as $0.
    pub cost_usd: Option<f64>,
    /// Whether `cost_usd` was estimated from the pricing table rather than reported.
    pub cost_estimated: bool,
    /// Whether `cost_usd` assumed billing details that were never recorded.
    #[serde(default)]
    pub cost_approximate: bool,
    /// `None` when no billing details were recorded for the call.
    #[serde(default)]
    pub billing: Option<UsageBilling>,
}

/// Usage summed over a set of entries.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageTotals {
    /// How many model calls.
    pub calls: u64,
    /// Distinct sessions (per provider).
    pub sessions: u64,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub reasoning: u64,
    /// The sum over priced calls; `None` when no call in the set is priced.
    pub cost_usd: Option<f64>,
    /// Calls whose model has no price, so `cost_usd` leaves them out.
    pub unpriced_calls: u64,
    /// Priced calls whose cost assumed billing details nobody recorded
    /// ([`UsageEntry::cost_approximate`]). Zero from a daemon that does not count them.
    #[serde(default)]
    pub approximate_calls: u64,
    /// Whether any cost in the sum was estimated, from a shipped price or the user's own, rather
    /// than reported by the CLI.
    pub has_estimated_cost: bool,
}

impl UsageTotals {
    /// Every token processed: uncached input, cache reads and writes, and output.
    #[must_use]
    pub const fn processed_tokens(&self) -> u64 {
        self.input
            .saturating_add(self.output)
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
    }

    /// The cost, or zero when nothing was priced. Only for shares and charts; show
    /// [`Self::cost_usd`] so "unpriced" never reads as $0.
    #[must_use]
    pub fn cost_or_zero(&self) -> f64 {
        self.cost_usd.unwrap_or(0.0)
    }
}

/// Totals for one key, such as a provider.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageGroup {
    pub key: String,
    pub totals: UsageTotals,
}

/// Totals for one model of one provider, with the models the user mapped to it counted in.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageModel {
    /// The model id, as the CLI writes it.
    pub key: String,
    /// The agent whose model it is ([`UsageEntry::provider`]). Empty from a daemon older than
    /// custom prices.
    #[serde(default)]
    pub provider: String,
    pub totals: UsageTotals,
    /// Whether any of the cost is at a price the user set.
    #[serde(default)]
    pub custom_price: bool,
    /// The other model ids whose calls are counted here because the user mapped them, by id. Only
    /// those with calls in the window.
    #[serde(default)]
    pub merged: Vec<String>,
}

/// A price the user set for one model, in USD per million tokens. It replaces the shipped price
/// and a cost the CLI reported, with no long-prompt tier, speed or geography multiplier.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsagePrice {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    /// For the 5-minute and the 1-hour writes alike.
    pub cache_write: f64,
}

impl UsagePrice {
    /// Refuse a rate that is not a finite number of zero or more, naming it.
    pub fn check(&self) -> Result<(), String> {
        for (name, rate) in [
            ("input", self.input),
            ("output", self.output),
            ("cache read", self.cache_read),
            ("cache write", self.cache_write),
        ] {
            if !rate.is_finite() {
                return Err(format!("the {name} price must be a finite number"));
            }
            if rate < 0.0 {
                return Err(format!("the {name} price must be zero or more"));
            }
        }
        Ok(())
    }

    /// What `tokens` cost at this price, in USD.
    #[must_use]
    pub fn cost(&self, tokens: UsageTokens) -> f64 {
        usd_at(tokens.input, self.input)
            + usd_at(tokens.output, self.output)
            + usd_at(tokens.cache_read, self.cache_read)
            + usd_at(tokens.cache_write, self.cache_write)
    }
}

/// What `tokens` cost at `rate` USD per million.
#[must_use]
#[allow(clippy::cast_precision_loss)] // Token counts are far below 2^52.
pub fn usd_at(tokens: u64, rate: f64) -> f64 {
    tokens as f64 * rate / 1_000_000.0
}

/// Tokens by the kinds a price tells apart.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageTokens {
    /// Uncached input.
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

/// The tokens in a window that are priced as `model`: its own calls', and those of a mapped model
/// that had no cost of their own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageRatedTokens {
    pub provider: String,
    pub model: String,
    /// The user's price for `model`, or `None` for its shipped one, if it has any.
    pub custom: Option<UsagePrice>,
    pub tokens: UsageTokens,
}

/// A shipped price, in USD per million tokens.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageListRates {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write_5m: f64,
    pub cache_write_1h: f64,
}

/// One model's shipped price.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageListPrice {
    pub rates: UsageListRates,
    /// What a call with a longer prompt pays instead, for a model that has such a tier.
    pub long_prompt: Option<UsageLongPrompt>,
}

/// The rates of every token of a call whose prompt is over `over_tokens`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageLongPrompt {
    pub over_tokens: u64,
    pub rates: UsageListRates,
}

/// How one model is priced, and which model its calls count as (`usage.prices.list`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageModelPricing {
    pub provider: String,
    pub model: String,
    /// How many stored calls it made, over all time. Zero for one that is only priced or mapped.
    pub calls: u64,
    /// The price shipped with `otd`, if it has one.
    pub shipped: Option<UsageListPrice>,
    /// The user's price, if they set one.
    pub custom: Option<UsagePrice>,
    /// The model of the same provider its calls count as, if the user mapped it.
    pub mapped_to: Option<String>,
}

/// One chart bucket, `[start, end)`. A bucket with no calls is present with zero totals.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageBucket {
    pub start: UnixMillis,
    pub end: UnixMillis,
    pub totals: UsageTotals,
    /// Per provider, by key; only providers with calls in the bucket.
    pub providers: Vec<UsageGroup>,
}

/// What to aggregate: `[start, end)`, optionally one provider, cut at `bucket_edges`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageWindow {
    pub start: UnixMillis,
    pub end: UnixMillis,
    pub provider: Option<String>,
    /// Ascending bucket boundaries, `start` first and `end` last; `n + 1` edges make `n` buckets.
    /// Computed by the caller, which knows the local time zone.
    pub bucket_edges: Vec<UnixMillis>,
}

/// The aggregates over a [`UsageWindow`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageAggregate {
    pub totals: UsageTotals,
    /// By cost, highest first, then by key.
    pub providers: Vec<UsageGroup>,
    /// By cost, highest first, then by key.
    pub models: Vec<UsageModel>,
    /// One per bucket, oldest first, covering the whole window.
    pub buckets: Vec<UsageBucket>,
    /// Each bucket's models, in the order of `buckets`; within one as `models` is.
    pub bucket_models: Vec<Vec<UsageModel>>,
    /// The window's tokens by the price they are under, by provider and model.
    pub rated: Vec<UsageRatedTokens>,
}

/// How far a transcript file has been read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageCursor {
    pub path: String,
    pub provider: String,
    /// The file's size when it was last read.
    pub size: u64,
    /// The file's modification time when it was last read.
    pub mtime: UnixMillis,
    /// The byte offset just past the last complete line read.
    pub offset: u64,
    /// The reader's own state at `offset`, as JSON (`{}` for none).
    pub context: String,
    pub scanned_at: UnixMillis,
}

/// What the user is asked about for each agent before `otd` reads it (plan 01a2d21c).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UsageConsentKind {
    /// Its transcripts: token counts, costs and skill calls.
    History,
    /// How much of its subscription is left.
    Limits,
}

impl UsageConsentKind {
    /// The stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::History => "history",
            Self::Limits => "limits",
        }
    }
}

/// What the user said. Only [`Self::Allowed`] lets anything be read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UsageConsentAnswer {
    /// Not asked yet, or not answered.
    #[default]
    Unanswered,
    Allowed,
    Refused,
}

impl UsageConsentAnswer {
    #[must_use]
    pub const fn is_allowed(self) -> bool {
        matches!(self, Self::Allowed)
    }
}

impl From<bool> for UsageConsentAnswer {
    fn from(allowed: bool) -> Self {
        if allowed {
            Self::Allowed
        } else {
            Self::Refused
        }
    }
}

/// What the user said about one agent's usage.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageConsent {
    /// The agent, such as `claude`: [`UsageEntry::provider`].
    pub agent: String,
    pub history: UsageConsentAnswer,
    pub limits: UsageConsentAnswer,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_bucket_hourly_for_a_day_and_daily_otherwise() {
        assert_eq!(UsageRange::Day.bucket_unit(), UsageBucketUnit::Hour);
        for range in &UsageRange::ALL[1..] {
            assert_eq!(range.bucket_unit(), UsageBucketUnit::Day);
        }
        assert_eq!(UsageRange::default(), UsageRange::Month);
    }

    #[test]
    fn a_price_is_finite_and_zero_or_more() {
        let price = UsagePrice {
            input: 1.0,
            ..UsagePrice::default()
        };
        assert_eq!(price.check(), Ok(()));
        for (bad, why) in [
            (-0.5, "the output price must be zero or more"),
            (f64::INFINITY, "the output price must be a finite number"),
            (f64::NAN, "the output price must be a finite number"),
        ] {
            let price = UsagePrice {
                output: bad,
                ..price
            };
            assert_eq!(price.check(), Err(why.to_owned()));
        }
    }

    #[test]
    fn a_model_from_an_older_daemon_is_not_custom_priced() -> Result<(), serde_json::Error> {
        let older = serde_json::json!({ "key": "m", "totals": UsageTotals::default() });
        let model: UsageModel = serde_json::from_value(older)?;
        assert_eq!(
            model,
            UsageModel {
                key: "m".to_owned(),
                ..UsageModel::default()
            }
        );
        Ok(())
    }

    #[test]
    fn unpriced_totals_have_no_cost() {
        let totals = UsageTotals {
            calls: 2,
            unpriced_calls: 2,
            input: 3,
            output: 4,
            ..UsageTotals::default()
        };
        assert_eq!(totals.cost_usd, None);
        assert_eq!(totals.processed_tokens(), 7);
    }

    #[test]
    fn totals_from_an_older_daemon_have_no_approximate_calls() -> Result<(), serde_json::Error> {
        let totals = UsageTotals {
            calls: 2,
            cost_usd: Some(1.5),
            approximate_calls: 1,
            ..UsageTotals::default()
        };
        let mut json = serde_json::to_value(&totals)?;
        assert_eq!(serde_json::from_value::<UsageTotals>(json.clone())?, totals);
        let removed = json
            .as_object_mut()
            .and_then(|fields| fields.remove("approximateCalls"));
        assert_eq!(removed, Some(1.into()));
        let older: UsageTotals = serde_json::from_value(json)?;
        assert_eq!(
            older,
            UsageTotals {
                approximate_calls: 0,
                ..totals
            }
        );
        Ok(())
    }
}
