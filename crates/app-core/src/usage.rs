//! Usage (plan ed3dae8b): what the agents cost and how many tokens they used, from the agent CLIs'
//! local transcripts, over a range and optionally for one provider.
//!
//! The screen keeps the daemon's last `usage.summary` and builds everything it shows from it, so
//! switching the metric (cost or tokens) or the breakdown (model or day) redraws without asking the
//! daemon again; only a new range or provider fetches. Unpriced cost reads as "Unpriced", never $0.

use ot_charts::{
    ProportionBar, Segment, Series, TimeSeriesChart, ValueFormat, compact_tokens, percent, usd,
};
use ot_client::UsageSummary;
use ot_client::domain::{UsageBucketUnit, UsageRange, UsageTotals};

use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone, count_of};
use crate::effect::Effect;

/// What the headline, the providers and the chart measure.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum UsageMetric {
    #[default]
    Cost,
    Tokens,
}

/// What the table at the bottom groups by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum UsageBreakdown {
    #[default]
    Model,
    /// A day, or an hour while the range is one day.
    Day,
}

/// What can happen to the usage screen.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The tab opened: load it once.
    Opened,
    /// Load again (a refresh, or after reconnecting).
    Refresh,
    SetRange(UsageRange),
    /// `None` shows every provider.
    SetProvider(Option<String>),
    SetMetric(UsageMetric),
    SetBreakdown(UsageBreakdown),
    /// Scan the transcripts now, then load.
    Rescan,
    Loaded {
        generation: u64,
        summary: Box<UsageSummary>,
    },
    Failed {
        generation: u64,
        failure: ClientFailure,
    },
}

/// One choice of range, with the intent's argument.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageRangeChoiceView {
    pub range: UsageRange,
    /// "30 days".
    pub label: String,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UsageMetricChoiceView {
    pub metric: UsageMetric,
    pub label: String,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UsageBreakdownChoiceView {
    pub breakdown: UsageBreakdown,
    /// "Model", and "Day" (or "Hour" for a one-day range).
    pub label: String,
    pub selected: bool,
}

/// One provider's row. Clicking it sends `SetUsageProvider` with `key`, or `None` when it is
/// already `selected`.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageProviderRowView {
    pub key: String,
    /// "Claude".
    pub label: String,
    /// The design token to colour it with: `chart-claude` (CSS `--ot-color-chart-claude`, Swift
    /// `Tokens.Colors.chartClaude`). The chart's series with the same `key` uses it too.
    pub color_token: String,
    /// "12 sessions".
    pub sessions: String,
    /// The metric: "$123.45" or "Unpriced", or "12.3M tokens".
    pub value: String,
    /// Its share of the providers' metric, `0..=1` (zero while nothing is priced).
    pub share: f64,
    /// "45%".
    pub share_label: String,
    /// "12.3M tokens", whatever the metric.
    pub tokens: String,
    pub selected: bool,
}

/// One stat tile.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageTileView {
    /// `processed`, `cachedInput`, `uncachedInput`, `output` or `cacheSavings`.
    pub key: String,
    pub label: String,
    pub value: String,
}

/// One row of the breakdown: a model, or a day or hour.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageBreakdownRowView {
    pub id: String,
    /// The model id, or "Nov 30" / "14:00".
    pub label: String,
    /// Uncached input tokens, compact.
    pub input: String,
    pub output: String,
    /// Cache reads and writes together.
    pub cache: String,
    /// "$1.20", "Unpriced".
    pub cost: String,
    /// "3 sessions".
    pub sessions: String,
}

/// The usage screen, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageScreenView {
    pub range: UsageRange,
    pub ranges: Vec<UsageRangeChoiceView>,
    /// The provider filter; `None` for all.
    pub provider: Option<String>,
    pub metric: UsageMetric,
    pub metrics: Vec<UsageMetricChoiceView>,
    pub breakdown: UsageBreakdown,
    pub breakdowns: Vec<UsageBreakdownChoiceView>,
    /// The total for the metric: "$123.45", "Unpriced" or "12.3M tokens".
    pub headline: String,
    /// "Excludes 3 unpriced calls", when part of the cost has no price.
    pub headline_note: Option<String>,
    /// "12 sessions".
    pub sessions_label: String,
    /// Some cost was estimated from list prices rather than reported: draw the marker.
    pub estimated: bool,
    pub estimate_note: Option<String>,
    /// Every provider with usage in the range, whatever the filter. Highest cost first.
    pub providers: Vec<UsageProviderRowView>,
    /// "Cost per day".
    pub chart_title: String,
    /// One series per provider (keyed like `providers`), or the one filtered provider's.
    pub chart: TimeSeriesChart,
    /// Shown in place of the chart when there is usage but nothing to draw: in cost, when no
    /// model in it has a price.
    pub chart_note: Option<String>,
    /// The cost split by token kind (input, cache read, cache write, output); `None` while
    /// nothing is priced.
    pub cost_bar: Option<ProportionBar>,
    pub tiles: Vec<UsageTileView>,
    /// "By model", "By day" or "By hour".
    pub breakdown_title: String,
    pub breakdown_rows: Vec<UsageBreakdownRowView>,
    /// What to show instead of the numbers: loading, offline, or no usage.
    pub empty_message: Option<String>,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    pub loading: bool,
    pub can_refresh: bool,
    pub refresh_disabled_reason: Option<String>,
    /// When the transcripts were last scanned, in Unix milliseconds.
    pub last_scanned_at_ms: Option<i64>,
    /// Shown from before the daemon became unreachable.
    pub stale: bool,
}

/// The usage screen's state.
#[derive(Debug)]
pub struct UsageScreen {
    range: UsageRange,
    provider: Option<String>,
    metric: UsageMetric,
    breakdown: UsageBreakdown,
    summary: Option<UsageSummary>,
    /// Bumped on every request, so only the newest answer is kept.
    generation: u64,
    loading: bool,
    online: bool,
    error: Option<String>,
}

impl Default for UsageScreen {
    fn default() -> Self {
        Self::new()
    }
}

impl UsageScreen {
    #[must_use]
    pub fn new() -> Self {
        Self {
            range: UsageRange::default(),
            provider: None,
            metric: UsageMetric::default(),
            breakdown: UsageBreakdown::default(),
            summary: None,
            generation: 0,
            loading: false,
            online: false,
            error: None,
        }
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
        }
    }

    /// Ask for the summary of the current range and provider.
    fn load(&mut self, scan: bool) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        self.generation += 1;
        self.loading = true;
        let (range, provider, generation) = (self.range, self.provider.clone(), self.generation);
        vec![if scan {
            Effect::RefreshUsage {
                range,
                provider,
                generation,
            }
        } else {
            Effect::LoadUsage {
                range,
                provider,
                generation,
            }
        }]
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened => {
                if self.summary.is_some() {
                    Vec::new()
                } else {
                    self.load(false)
                }
            }
            Event::Refresh => self.load(false),
            Event::Rescan => self.load(true),
            Event::SetRange(range) => {
                if range == self.range {
                    return Vec::new();
                }
                self.range = range;
                self.load(false)
            }
            Event::SetProvider(provider) => {
                if provider == self.provider {
                    return Vec::new();
                }
                self.provider = provider;
                self.load(false)
            }
            Event::SetMetric(metric) => {
                self.metric = metric;
                Vec::new()
            }
            Event::SetBreakdown(breakdown) => {
                self.breakdown = breakdown;
                Vec::new()
            }
            Event::Loaded {
                generation,
                summary,
            } => {
                if generation == self.generation {
                    self.summary = Some(*summary);
                    self.loading = false;
                    self.error = None;
                }
                Vec::new()
            }
            Event::Failed {
                generation,
                failure,
            } => {
                if generation == self.generation {
                    self.loading = false;
                    self.error = Some(failure.message);
                }
                Vec::new()
            }
        }
    }

    fn value_of(&self, totals: &UsageTotals) -> f64 {
        match self.metric {
            UsageMetric::Cost => totals.cost_or_zero(),
            UsageMetric::Tokens => tokens_f64(totals.processed_tokens()),
        }
    }

    /// The metric of `totals` as text.
    fn value_text(&self, totals: &UsageTotals) -> String {
        match self.metric {
            UsageMetric::Cost => cost_text(totals),
            UsageMetric::Tokens => tokens_text(totals.processed_tokens()),
        }
    }

    pub fn view(&self) -> UsageScreenView {
        let summary = self.summary.as_ref();
        let totals = summary.map(|s| &s.totals);
        let unit = self.range.bucket_unit();
        let unit_word = match unit {
            UsageBucketUnit::Hour => "hour",
            UsageBucketUnit::Day => "day",
        };
        UsageScreenView {
            range: self.range,
            ranges: UsageRange::ALL
                .iter()
                .map(|range| UsageRangeChoiceView {
                    range: *range,
                    label: range.label().to_owned(),
                    selected: *range == self.range,
                })
                .collect(),
            provider: self.provider.clone(),
            metric: self.metric,
            metrics: [(UsageMetric::Cost, "Cost"), (UsageMetric::Tokens, "Tokens")]
                .into_iter()
                .map(|(metric, label)| UsageMetricChoiceView {
                    metric,
                    label: label.to_owned(),
                    selected: metric == self.metric,
                })
                .collect(),
            breakdown: self.breakdown,
            breakdowns: [
                (UsageBreakdown::Model, "Model".to_owned()),
                (UsageBreakdown::Day, capitalised(unit_word)),
            ]
            .into_iter()
            .map(|(breakdown, label)| UsageBreakdownChoiceView {
                breakdown,
                label,
                selected: breakdown == self.breakdown,
            })
            .collect(),
            headline: totals.map_or_else(|| "—".to_owned(), |t| self.value_text(t)),
            headline_note: totals.and_then(|t| self.headline_note(t)),
            sessions_label: count_of(
                totals.map_or(0, |t| clamp_u32(t.sessions)),
                "session",
                "sessions",
            ),
            estimated: totals.is_some_and(|t| t.has_estimated_cost),
            estimate_note: totals
                .is_some_and(|t| t.has_estimated_cost)
                .then(|| "Estimated at list price".to_owned()),
            providers: summary.map_or_else(Vec::new, |s| self.provider_rows(s)),
            chart_title: format!(
                "{} per {unit_word}",
                match self.metric {
                    UsageMetric::Cost => "Cost",
                    UsageMetric::Tokens => "Tokens",
                }
            ),
            chart: summary.map_or_else(TimeSeriesChart::default, |s| self.chart(s)),
            chart_note: summary.and_then(|s| self.chart_note(s)),
            cost_bar: summary.and_then(cost_bar),
            tiles: totals.map_or_else(Vec::new, |t| {
                tiles(t, summary.and_then(|s| s.cache_savings_usd))
            }),
            breakdown_title: match self.breakdown {
                UsageBreakdown::Model => "By model".to_owned(),
                UsageBreakdown::Day => format!("By {unit_word}"),
            },
            breakdown_rows: summary.map_or_else(Vec::new, |s| self.breakdown_rows(s)),
            empty_message: self.empty_message(),
            banner: self.error.clone(),
            banner_tone: Tone::Danger,
            loading: self.loading,
            can_refresh: self.online,
            refresh_disabled_reason: (!self.online).then(|| OFFLINE_REASON.to_owned()),
            last_scanned_at_ms: summary.and_then(|s| s.last_scanned_at).map(|at| at.0),
            stale: !self.online,
        }
    }

    fn headline_note(&self, totals: &UsageTotals) -> Option<String> {
        if self.metric != UsageMetric::Cost || totals.unpriced_calls == 0 {
            return None;
        }
        let calls = count_of(
            clamp_u32(totals.unpriced_calls),
            "unpriced call",
            "unpriced calls",
        );
        Some(if totals.cost_usd.is_some() {
            format!("Excludes {calls}")
        } else {
            calls
        })
    }

    fn provider_rows(&self, summary: &UsageSummary) -> Vec<UsageProviderRowView> {
        let total: f64 = summary
            .providers
            .iter()
            .map(|group| self.value_of(&group.totals))
            .sum();
        summary
            .providers
            .iter()
            .map(|group| {
                let value = self.value_of(&group.totals);
                let share = if total > 0.0 { value / total } else { 0.0 };
                UsageProviderRowView {
                    key: group.key.clone(),
                    label: provider_label(&group.key),
                    color_token: provider_color_token(&group.key).to_owned(),
                    sessions: count_of(clamp_u32(group.totals.sessions), "session", "sessions"),
                    value: self.value_text(&group.totals),
                    share,
                    share_label: percent(share),
                    tokens: tokens_text(group.totals.processed_tokens()),
                    selected: self.provider.as_deref() == Some(group.key.as_str()),
                }
            })
            .collect()
    }

    /// One line per provider, or the one provider the summary was asked for. In cost, a provider
    /// with nothing priced draws no line: unpriced is never a $0 line.
    fn chart(&self, summary: &UsageSummary) -> TimeSeriesChart {
        let priced =
            |totals: &UsageTotals| self.metric != UsageMetric::Cost || totals.cost_usd.is_some();
        let series: Vec<Series> = match &summary.provider {
            Some(_) if !priced(&summary.totals) => Vec::new(),
            Some(key) => vec![Series {
                key: key.clone(),
                values: summary
                    .buckets
                    .iter()
                    .map(|bucket| self.value_of(&bucket.totals))
                    .collect(),
            }],
            None => summary
                .providers
                .iter()
                .filter(|provider| priced(&provider.totals))
                .map(|provider| Series {
                    key: provider.key.clone(),
                    values: summary
                        .buckets
                        .iter()
                        .map(|bucket| {
                            bucket
                                .providers
                                .iter()
                                .find(|group| group.key == provider.key)
                                .map_or(0.0, |group| self.value_of(&group.totals))
                        })
                        .collect(),
                })
                .collect(),
        };
        let format = match self.metric {
            UsageMetric::Cost => ValueFormat::Usd,
            UsageMetric::Tokens => ValueFormat::Tokens,
        };
        TimeSeriesChart::build(&series, &summary.bucket_labels, format)
    }

    fn chart_note(&self, summary: &UsageSummary) -> Option<String> {
        let unpriced = self.metric == UsageMetric::Cost
            && summary.totals.calls > 0
            && summary.totals.cost_usd.is_none();
        unpriced
            .then(|| "No prices for these models yet. Switch to Tokens to chart them.".to_owned())
    }

    fn breakdown_rows(&self, summary: &UsageSummary) -> Vec<UsageBreakdownRowView> {
        match self.breakdown {
            UsageBreakdown::Model => summary
                .models
                .iter()
                .map(|group| row(&group.key, &group.key, &group.totals))
                .collect(),
            // Newest first, and only the buckets that have usage.
            UsageBreakdown::Day => summary
                .buckets
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, bucket)| bucket.totals.calls > 0)
                .map(|(index, bucket)| {
                    let label = summary
                        .bucket_labels
                        .get(index)
                        .cloned()
                        .unwrap_or_default();
                    row(&bucket.start.0.to_string(), &label, &bucket.totals)
                })
                .collect(),
        }
    }

    fn empty_message(&self) -> Option<String> {
        let Some(summary) = &self.summary else {
            return Some(if self.loading {
                "Loading usage…".to_owned()
            } else if !self.online {
                "Offline: usage has not loaded yet".to_owned()
            } else {
                "Usage has not loaded".to_owned()
            });
        };
        if summary.totals.calls > 0 {
            return None;
        }
        let span = match summary.range {
            UsageRange::Day => "day".to_owned(),
            range => range.label().to_owned(),
        };
        Some(match &summary.provider {
            Some(provider) => format!("No {} usage in the last {span}", provider_label(provider)),
            None => format!("No usage in the last {span}"),
        })
    }
}

fn row(id: &str, label: &str, totals: &UsageTotals) -> UsageBreakdownRowView {
    UsageBreakdownRowView {
        id: id.to_owned(),
        label: label.to_owned(),
        input: compact_tokens(totals.input),
        output: compact_tokens(totals.output),
        cache: compact_tokens(totals.cache_read.saturating_add(totals.cache_write)),
        cost: cost_text(totals),
        sessions: count_of(clamp_u32(totals.sessions), "session", "sessions"),
    }
}

/// Cost to the cent, or "Unpriced" when calls were made and none has a price. Never "$0.00" for
/// those.
fn cost_text(totals: &UsageTotals) -> String {
    match totals.cost_usd {
        Some(cost) => usd(cost),
        None if totals.calls > 0 => "Unpriced".to_owned(),
        None => usd(0.0),
    }
}

fn tokens_text(tokens: u64) -> String {
    if tokens == 1 {
        "1 token".to_owned()
    } else {
        format!("{} tokens", compact_tokens(tokens))
    }
}

/// The cost by token kind as one bar, in the order a request flows: input, cache read, cache write,
/// output.
fn cost_bar(summary: &UsageSummary) -> Option<ProportionBar> {
    let by_type = summary.cost_by_type?;
    let segment = |key: &str, label: &str, value: f64| Segment {
        key: key.to_owned(),
        label: label.to_owned(),
        value,
    };
    Some(ProportionBar::build(&[
        segment("input", "Input", by_type.input),
        segment("cacheRead", "Cache read", by_type.cache_read),
        segment("cacheWrite", "Cache write", by_type.cache_write),
        segment("output", "Output", by_type.output),
    ]))
}

/// Processed tokens split so the three token tiles add up: cached input is what cache reads
/// served, uncached input is every other input token (cache writes included).
fn tiles(totals: &UsageTotals, cache_savings: Option<f64>) -> Vec<UsageTileView> {
    let tile = |key: &str, label: &str, value: String| UsageTileView {
        key: key.to_owned(),
        label: label.to_owned(),
        value,
    };
    vec![
        tile(
            "processed",
            "Processed",
            compact_tokens(totals.processed_tokens()),
        ),
        tile(
            "cachedInput",
            "Cached input",
            compact_tokens(totals.cache_read),
        ),
        tile(
            "uncachedInput",
            "Uncached input",
            compact_tokens(totals.input.saturating_add(totals.cache_write)),
        ),
        tile("output", "Output", compact_tokens(totals.output)),
        tile(
            "cacheSavings",
            "Cache savings",
            match cache_savings {
                Some(saved) => usd(saved),
                None if totals.calls > 0 => "Unpriced".to_owned(),
                None => usd(0.0),
            },
        ),
    ]
}

/// "Claude" for `claude`; an unknown provider is its key with a capital.
fn provider_label(key: &str) -> String {
    match key {
        "claude" => "Claude".to_owned(),
        "codex" => "Codex".to_owned(),
        other => capitalised(other),
    }
}

/// The design token a provider's colour comes from; one without its own gets `chart-other`.
fn provider_color_token(key: &str) -> &'static str {
    match key {
        "claude" => "chart-claude",
        "codex" => "chart-codex",
        _ => "chart-other",
    }
}

fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

fn clamp_u32(n: u64) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

#[allow(clippy::cast_precision_loss)] // Display only: three significant figures.
const fn tokens_f64(tokens: u64) -> f64 {
    tokens as f64
}

#[cfg(test)]
mod tests {
    use ot_client::UsageCostByType;
    use ot_client::domain::{DAY_MILLIS, UnixMillis, UsageBucket, UsageGroup};

    use super::*;

    fn totals(calls: u64, tokens: u64, cost: Option<f64>) -> UsageTotals {
        UsageTotals {
            calls,
            sessions: calls.min(2),
            input: tokens / 10,
            output: tokens / 10,
            cache_read: tokens * 7 / 10,
            cache_write: tokens / 10,
            cost_usd: cost,
            unpriced_calls: if cost.is_some() { 0 } else { calls },
            has_estimated_cost: cost.is_some(),
            ..UsageTotals::default()
        }
    }

    fn group(key: &str, totals: UsageTotals) -> UsageGroup {
        UsageGroup {
            key: key.to_owned(),
            totals,
        }
    }

    /// Three days: claude priced, codex not.
    fn summary(provider: Option<&str>) -> UsageSummary {
        let claude = |n| totals(n, 1_000_000 * n, Some(2.0 * n as f64));
        let codex = |n| totals(n, 500_000 * n, None);
        let bucket = |day: i64, c: u64, x: u64| {
            let mut providers = Vec::new();
            let mut sum = UsageTotals::default();
            if provider != Some("codex") && c > 0 {
                providers.push(group("claude", claude(c)));
                sum = claude(c);
            }
            if provider != Some("claude") && x > 0 {
                providers.push(group("codex", codex(x)));
                sum = if providers.len() == 2 {
                    UsageTotals {
                        calls: sum.calls + x,
                        ..sum
                    }
                } else {
                    codex(x)
                };
            }
            UsageBucket {
                start: UnixMillis(day * DAY_MILLIS),
                end: UnixMillis((day + 1) * DAY_MILLIS),
                totals: sum,
                providers,
            }
        };
        UsageSummary {
            range: UsageRange::Week,
            provider: provider.map(str::to_owned),
            start: UnixMillis(0),
            end: UnixMillis(3 * DAY_MILLIS),
            bucket_unit: UsageBucketUnit::Day,
            totals: match provider {
                Some("codex") => codex(3),
                Some(_) => claude(3),
                None => UsageTotals {
                    calls: 6,
                    sessions: 4,
                    unpriced_calls: 3,
                    ..claude(3)
                },
            },
            cache_savings_usd: Some(1.5),
            cost_by_type: Some(UsageCostByType {
                input: 1.0,
                cache_read: 2.0,
                cache_write: 0.5,
                output: 2.5,
            }),
            providers: match provider {
                Some("codex") => vec![group("codex", codex(3))],
                Some(_) => vec![group("claude", claude(3))],
                None => vec![group("claude", claude(3)), group("codex", codex(3))],
            },
            models: vec![group("claude-opus-5-5", claude(3))],
            buckets: vec![bucket(0, 1, 1), bucket(1, 0, 0), bucket(2, 2, 2)],
            bucket_labels: vec!["Jan 1".into(), "Jan 2".into(), "Jan 3".into()],
            last_scanned_at: Some(UnixMillis(42)),
        }
    }

    fn loaded(screen: &mut UsageScreen, summary: UsageSummary) {
        let generation = screen.generation;
        screen.update(Event::Loaded {
            generation,
            summary: Box::new(summary),
        });
    }

    fn online() -> UsageScreen {
        let mut screen = UsageScreen::new();
        screen.set_online(true);
        screen
    }

    #[test]
    fn opening_loads_the_default_range_once() {
        let mut screen = online();
        assert_eq!(
            screen.update(Event::Opened),
            [Effect::LoadUsage {
                range: UsageRange::Month,
                provider: None,
                generation: 1
            }]
        );
        assert!(screen.view().loading);
        assert_eq!(
            screen.view().empty_message.as_deref(),
            Some("Loading usage…")
        );
        loaded(&mut screen, summary(None));
        assert!(!screen.view().loading);
        assert!(screen.update(Event::Opened).is_empty(), "already loaded");
    }

    #[test]
    fn range_and_provider_fetch_but_metric_and_breakdown_do_not() {
        let mut screen = online();
        screen.update(Event::Opened);
        loaded(&mut screen, summary(None));
        assert_eq!(
            screen.update(Event::SetRange(UsageRange::Week)),
            [Effect::LoadUsage {
                range: UsageRange::Week,
                provider: None,
                generation: 2
            }]
        );
        assert!(screen.update(Event::SetRange(UsageRange::Week)).is_empty());
        assert_eq!(
            screen.update(Event::SetProvider(Some("claude".to_owned()))),
            [Effect::LoadUsage {
                range: UsageRange::Week,
                provider: Some("claude".to_owned()),
                generation: 3
            }]
        );
        assert!(
            screen
                .update(Event::SetMetric(UsageMetric::Tokens))
                .is_empty()
        );
        assert!(
            screen
                .update(Event::SetBreakdown(UsageBreakdown::Day))
                .is_empty()
        );
        assert_eq!(screen.generation, 3);
    }

    #[test]
    fn rescan_scans_then_loads_and_refresh_only_loads() {
        let mut screen = online();
        assert!(matches!(
            screen.update(Event::Rescan).as_slice(),
            [Effect::RefreshUsage { generation: 1, .. }]
        ));
        assert!(matches!(
            screen.update(Event::Refresh).as_slice(),
            [Effect::LoadUsage { generation: 2, .. }]
        ));
    }

    #[test]
    fn a_late_answer_is_dropped() {
        let mut screen = online();
        screen.update(Event::Opened);
        screen.update(Event::SetRange(UsageRange::Day));
        screen.update(Event::Loaded {
            generation: 1,
            summary: Box::new(summary(None)),
        });
        assert!(screen.view().loading, "still waiting for the newest");
        assert!(screen.summary.is_none());
    }

    #[test]
    fn the_headline_follows_the_metric_and_unpriced_is_never_zero() {
        let mut screen = online();
        screen.update(Event::Opened);
        loaded(&mut screen, summary(None));
        let view = screen.view();
        assert_eq!(view.headline, "$6.00");
        assert_eq!(
            view.headline_note.as_deref(),
            Some("Excludes 3 unpriced calls")
        );
        assert_eq!(view.sessions_label, "4 sessions");
        assert!(view.estimated);

        screen.update(Event::SetMetric(UsageMetric::Tokens));
        let view = screen.view();
        assert_eq!(view.headline, "3M tokens");
        assert_eq!(view.headline_note, None);
        assert_eq!(view.chart_title, "Tokens per day");

        // Codex alone: calls were made, nothing is priced.
        screen.update(Event::SetMetric(UsageMetric::Cost));
        screen.update(Event::SetProvider(Some("codex".to_owned())));
        loaded(&mut screen, summary(Some("codex")));
        let view = screen.view();
        assert_eq!(view.headline, "Unpriced");
        assert_eq!(view.headline_note.as_deref(), Some("3 unpriced calls"));
        assert!(!view.estimated);
        assert_eq!(view.providers[0].value, "Unpriced");
        assert_eq!(view.providers[0].share, 0.0);
        assert!(view.breakdown_rows.is_empty() || view.breakdown_rows[0].cost != "$0.00");
    }

    #[test]
    fn providers_have_labels_colours_shares_and_a_selection() {
        let mut screen = online();
        screen.update(Event::Opened);
        loaded(&mut screen, summary(None));
        let view = screen.view();
        let rows: Vec<_> = view
            .providers
            .iter()
            .map(|p| (p.key.as_str(), p.label.as_str(), p.color_token.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("claude", "Claude", "chart-claude"),
                ("codex", "Codex", "chart-codex")
            ]
        );
        assert_eq!(
            view.providers[0].share_label, "100%",
            "only claude is priced"
        );
        assert!(view.providers.iter().all(|p| !p.selected));

        screen.update(Event::SetProvider(Some("codex".to_owned())));
        assert!(screen.view().providers[1].selected);
        assert_eq!(provider_color_token("gemini"), "chart-other");
        assert_eq!(provider_label("gemini"), "Gemini");
    }

    #[test]
    fn the_chart_has_a_series_per_provider_or_one_when_filtered() {
        let mut screen = online();
        screen.update(Event::Opened);
        loaded(&mut screen, summary(None));
        let chart = screen.view().chart;
        let keys: Vec<_> = chart.series.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys, ["claude"], "codex has no price, so no cost line");
        assert_eq!(chart.series[0].points.len(), 3);
        assert_eq!(
            chart.series[0].points[2].value, 4.0,
            "two claude calls at $2"
        );
        screen.update(Event::SetMetric(UsageMetric::Tokens));
        let keys: Vec<_> = screen
            .view()
            .chart
            .series
            .iter()
            .map(|s| s.key.clone())
            .collect();
        assert_eq!(keys, ["claude", "codex"]);
        screen.update(Event::SetMetric(UsageMetric::Cost));

        screen.update(Event::SetProvider(Some("claude".to_owned())));
        loaded(&mut screen, summary(Some("claude")));
        let chart = screen.view().chart;
        assert_eq!(chart.series.len(), 1);
        assert_eq!(chart.series[0].key, "claude");
    }

    #[test]
    fn switching_the_metric_rebuilds_the_chart_from_the_same_summary() {
        let mut screen = online();
        screen.update(Event::Opened);
        loaded(&mut screen, summary(None));
        let cost = screen.view().chart;
        screen.update(Event::SetMetric(UsageMetric::Tokens));
        let tokens = screen.view().chart;
        assert_ne!(cost, tokens);
        assert_eq!(tokens.series[1].points[0].value, 500_000.0);
        assert_eq!(tokens.y_ticks.last().map(|t| t.label.as_str()), Some("2M"));
        assert_eq!(cost.x_labels.len(), 3);
    }

    #[test]
    fn the_cost_bar_and_tiles_come_from_the_summary() {
        let mut screen = online();
        screen.update(Event::Opened);
        loaded(&mut screen, summary(None));
        let view = screen.view();
        let bar = view.cost_bar.as_ref();
        let segments: Vec<_> = bar
            .map(|b| b.segments.iter().map(|s| s.key.as_str()).collect())
            .unwrap_or_default();
        assert_eq!(segments, ["input", "cacheRead", "cacheWrite", "output"]);
        let tiles: Vec<_> = view
            .tiles
            .iter()
            .map(|t| (t.key.as_str(), t.value.as_str()))
            .collect();
        assert_eq!(
            tiles,
            [
                ("processed", "3M"),
                ("cachedInput", "2.1M"),
                ("uncachedInput", "600K"),
                ("output", "300K"),
                ("cacheSavings", "$1.50"),
            ]
        );
    }

    #[test]
    fn the_breakdown_is_by_model_or_by_day_newest_first_skipping_empty_days() {
        let mut screen = online();
        screen.update(Event::Opened);
        loaded(&mut screen, summary(None));
        let view = screen.view();
        assert_eq!(view.breakdown_title, "By model");
        assert_eq!(view.breakdown_rows.len(), 1);
        assert_eq!(view.breakdown_rows[0].label, "claude-opus-5-5");
        assert_eq!(view.breakdown_rows[0].cost, "$6.00");

        screen.update(Event::SetBreakdown(UsageBreakdown::Day));
        let view = screen.view();
        assert_eq!(view.breakdown_title, "By day");
        let labels: Vec<_> = view
            .breakdown_rows
            .iter()
            .map(|r| r.label.as_str())
            .collect();
        assert_eq!(labels, ["Jan 3", "Jan 1"]);
        assert_eq!(view.breakdowns[1].label, "Day");
    }

    #[test]
    fn an_empty_range_says_so() {
        let mut screen = online();
        screen.update(Event::Opened);
        let mut empty = summary(None);
        empty.totals = UsageTotals::default();
        loaded(&mut screen, empty.clone());
        assert_eq!(
            screen.view().empty_message.as_deref(),
            Some("No usage in the last 7 days")
        );
        assert_eq!(screen.view().headline, "$0.00");
        screen.update(Event::SetProvider(Some("codex".to_owned())));
        empty.provider = Some("codex".to_owned());
        loaded(&mut screen, empty);
        assert_eq!(
            screen.view().empty_message.as_deref(),
            Some("No Codex usage in the last 7 days")
        );
    }

    #[test]
    fn offline_keeps_the_last_summary_stale_and_cannot_refresh() {
        let mut screen = online();
        screen.update(Event::Opened);
        loaded(&mut screen, summary(None));
        screen.set_online(false);
        let view = screen.view();
        assert!(view.stale && !view.can_refresh);
        assert_eq!(
            view.refresh_disabled_reason.as_deref(),
            Some(OFFLINE_REASON)
        );
        assert_eq!(view.headline, "$6.00", "the last known state stays");
        assert!(screen.update(Event::SetRange(UsageRange::Day)).is_empty());
        assert_eq!(view.last_scanned_at_ms, Some(42));
    }

    #[test]
    fn a_failed_load_shows_a_banner_and_stops_loading() {
        let mut screen = online();
        screen.update(Event::Opened);
        screen.update(Event::Failed {
            generation: 1,
            failure: ClientFailure::unreachable("down"),
        });
        let view = screen.view();
        assert!(!view.loading);
        assert_eq!(view.banner.as_deref(), Some("down"));
    }
}
