//! Agent usage on the wire (plan ed3dae8b): what `usage.summary` returns.

use ot_domain::{UnixMillis, UsageBucket, UsageBucketUnit, UsageGroup, UsageRange, UsageTotals};
use serde::{Deserialize, Serialize};

/// Usage over a range, aggregated in the daemon. Read from the agent CLIs' local transcripts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSummary {
    pub range: UsageRange,
    /// The provider filter, when one was asked for.
    pub provider: Option<String>,
    /// The window, `[start, end)`, ending with the current hour (one day) or today.
    pub start: UnixMillis,
    pub end: UnixMillis,
    pub bucket_unit: UsageBucketUnit,
    /// Everything in the window (for the filtered provider). Its `cost_usd` is `None` when
    /// nothing was priced; `unpriced_calls` and `has_estimated_cost` qualify it.
    pub totals: UsageTotals,
    /// What cache reads saved over uncached input at list price, over the priced models.
    pub cache_savings_usd: Option<f64>,
    /// The cost split by token kind, at list price over the priced models. `None` when nothing in
    /// the window is priced.
    pub cost_by_type: Option<UsageCostByType>,
    /// Every provider with usage in the window, ignoring the filter, so the list can switch to
    /// another. Highest cost first.
    pub providers: Vec<UsageGroup>,
    /// Per model (for the filtered provider), highest cost first.
    pub models: Vec<UsageGroup>,
    /// One per bucket, oldest first, covering the window; empty buckets are zeros.
    pub buckets: Vec<UsageBucket>,
    /// One per bucket in the daemon's time zone: `14:00` for an hour, `Nov 30` for a day.
    pub bucket_labels: Vec<String>,
    /// When transcripts were last scanned; `None` before the first scan.
    pub last_scanned_at: Option<UnixMillis>,
}

/// Cost by token kind, in USD.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageCostByType {
    pub input: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub output: f64,
}
