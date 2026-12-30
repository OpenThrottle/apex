//! Agent usage (plan ed3dae8b): tokens and cost per model call, read from the agent CLIs' local
//! transcripts, and the aggregates the Usage screen shows.

use serde::{Deserialize, Serialize};

use crate::UnixMillis;

/// One hour, in milliseconds.
pub const HOUR_MILLIS: i64 = 60 * 60 * 1000;
/// One day, in milliseconds (a calendar day may be an hour longer or shorter across a DST change).
pub const DAY_MILLIS: i64 = 24 * HOUR_MILLIS;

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
    /// Whether any cost in the sum was estimated.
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

/// Totals for one key: a provider, or a model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageGroup {
    pub key: String,
    pub totals: UsageTotals,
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
    pub models: Vec<UsageGroup>,
    /// One per bucket, oldest first, covering the whole window.
    pub buckets: Vec<UsageBucket>,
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
