//! Agent usage on the wire (plan ed3dae8b): what `usage.summary` returns, and the skill usage
//! `usage.skills` and `usage.skill` return (plans 01a25698 and 01a256a6).

use ot_domain::{
    RepositoryId, SkillCallPath, SkillRepositoryUsage, SkillUsageDay, SkillUsageStats, UnixMillis,
    UsageBucket, UsageBucketUnit, UsageGroup, UsageRange, UsageTotals,
};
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
    /// nothing was priced; `unpriced_calls`, `approximate_calls` and `has_estimated_cost`
    /// qualify it.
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

/// The window `usage.skills` reads when none is given: the last 30 days, about as far back as
/// Claude Code keeps transcripts.
pub const SKILL_USAGE_DEFAULT_DAYS: u32 = 30;

/// Skill calls over a window, per skill. Read from the Claude Code and Codex transcripts on the
/// daemon's machine; names only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillUsageSummary {
    /// The window, `[start, end)`.
    pub start: UnixMillis,
    pub end: UnixMillis,
    /// The agent filter (`claude` or `codex`), when one was asked for.
    pub agent: Option<String>,
    /// The repository filter, when one was asked for.
    #[serde(default)]
    pub repository: Option<RepositoryId>,
    /// The call path filter, when one was asked for.
    #[serde(default)]
    pub path: Option<SkillCallPath>,
    /// Calls in the window, over every skill.
    pub calls: u64,
    /// Distinct sessions with a call in the window, over every skill; one that called several
    /// skills counts once, so this is not the sum of theirs. A subagent's call counts toward its
    /// parent's session.
    #[serde(default)]
    pub sessions: u64,
    /// Per skill, most called first, then by name. A call that reported no outcome counts as
    /// `outcomes.none`.
    pub skills: Vec<SkillUsageStats>,
    /// When transcripts were last scanned; `None` before the first scan. A skill's outcome shows
    /// after the scan following it.
    pub last_scanned_at: Option<UnixMillis>,
}

/// The longest window `usage.skill` reads, in days, and the most `days` the skill usage methods
/// take.
pub const SKILL_USAGE_MAX_DAYS: u32 = 366;

/// How many calls `usage.skillCalls` returns when the caller names no limit.
pub const SKILL_CALLS_DEFAULT: u32 = 20;
/// The most calls one `usage.skillCalls` call returns.
pub const SKILL_CALLS_MAX: u32 = 200;

/// The page size `usage.skillCalls` uses for a requested `limit`.
#[must_use]
pub fn skill_calls_limit(limit: Option<u32>) -> u32 {
    limit.map_or(SKILL_CALLS_DEFAULT, |limit| limit.clamp(1, SKILL_CALLS_MAX))
}

/// One skill's calls over a window: its totals, and each day's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillUsageDetail {
    pub skill: String,
    /// The window, `[start, end)`.
    pub start: UnixMillis,
    pub end: UnixMillis,
    /// The agent filter (`claude` or `codex`), when one was asked for.
    pub agent: Option<String>,
    /// As `usage.skills` gives it; `None` when nothing called the skill in the window.
    pub stats: Option<SkillUsageStats>,
    /// The skill's calls in the window of equal length just before `start`. `None` when the
    /// stored calls do not reach back over all of it: no call of any skill (by `agent`, when
    /// filtered) is stored from at or before its start.
    #[serde(default)]
    pub previous_calls: Option<u64>,
    /// The calls per registered repository, most first, then by name; those outside one are a
    /// last entry without a repository. They add up to `stats`.
    #[serde(default)]
    pub repositories: Vec<SkillRepositoryUsage>,
    /// One per calendar day in the daemon's time zone, oldest first, covering the window; a day
    /// without calls is zeros. The first and last are cut to the window, so the days add up to
    /// `stats`. A window asked for as `days` has exactly that many.
    pub daily: Vec<SkillUsageDay>,
    /// When transcripts were last scanned; `None` before the first scan.
    pub last_scanned_at: Option<UnixMillis>,
}
