//! Usage (plan ed3dae8b): what the agents cost and how many tokens they used, from the agent CLIs'
//! local transcripts, over a range and optionally for one provider.
//!
//! The screen keeps the daemon's last `usage.summary` and builds everything it shows from it, so
//! switching the metric (cost or tokens) or the breakdown (model or day) redraws without asking the
//! daemon again; only a new range or provider fetches. Unpriced cost reads as "Unpriced", never $0.

use ot_charts::{
    HoverPoint, ProportionBar, Segment, Series, TimeSeriesChart, TooltipSide, ValueFormat,
    compact_tokens, percent, usd,
};
use ot_client::UsageSummary;
use ot_client::domain::{
    DAY_MILLIS, UsageBucket, UsageBucketUnit, UsageGroup, UsageRange, UsageTotals,
};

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

/// Which way the keyboard steps the chart's hover.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UsageHoverStep {
    /// Left arrow: the bucket before. With nothing hovered, the last bucket.
    Previous,
    /// Right arrow: the bucket after. With nothing hovered, the first bucket.
    Next,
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
    /// The pointer is over the chart's bucket `index` (from `TimeSeriesChart::nearest_index`),
    /// or `None`: it left the plot, or Escape.
    HoverChart(Option<usize>),
    /// An arrow key on the focused plot. Stops at either end.
    StepChartHover(UsageHoverStep),
    /// The pointer is over the cost bar's segment `index` (from `ProportionBar::segment_at`), or
    /// `None`: it left the bar.
    HoverCostSegment(Option<usize>),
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
    /// How many rows it lists: the models, or the days (hours) with usage. Its tab shows it.
    pub count: u32,
}

/// One entry of the cost-by-type legend: the segment's cost and its share of the bar.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageCostLegendView {
    /// `input`, `cacheRead`, `cacheWrite` or `output`, as on the bar's segment.
    pub key: String,
    /// "Cache read".
    pub label: String,
    /// "$1.23".
    pub value: String,
    /// "45%".
    pub share_label: String,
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

/// One provider's line in the chart tooltip.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageTooltipRowView {
    pub key: String,
    /// "Claude".
    pub label: String,
    /// As [`UsageProviderRowView::color_token`].
    pub color_token: String,
    /// "$17.20", "Unpriced" or "1.2M tokens"; "—" when the provider has nothing in the bucket.
    pub value: String,
    /// Its share of the bucket's metric, `0..=1`; zero for "—" and "Unpriced".
    pub share: f64,
    /// "45%"; `None` for "—" and "Unpriced".
    pub share_label: Option<String>,
}

/// The chart's tooltip for the hovered bucket, with what the hover draws on the plot.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageChartTooltipView {
    /// The hovered bucket.
    pub index: u32,
    /// "Sat, Nov 29", or "14:00" for the one-day range.
    pub label: String,
    /// "3 sessions".
    pub sessions: String,
    /// One per provider shown: every provider in the range, or the filtered one.
    pub rows: Vec<UsageTooltipRowView>,
    /// The bucket's total for the metric: "$21.40", "Unpriced", "3.4M tokens", or "—" when empty.
    pub total: String,
    /// Where the hairline goes across the plot, `0..=1`.
    pub x: f64,
    /// Which side of the hairline the tooltip opens on.
    pub side: TooltipSide,
    /// A dot per drawn series, in series order.
    pub points: Vec<HoverPoint>,
}

/// The cost bar's tooltip for the hovered segment.
#[derive(Clone, Debug, PartialEq)]
pub struct UsageCostTooltipView {
    /// The hovered segment; dim the others.
    pub index: u32,
    /// `input`, `cacheRead`, `cacheWrite` or `output`.
    pub key: String,
    /// "Cache read".
    pub label: String,
    /// "$4.20".
    pub cost: String,
    pub share: f64,
    /// "38%".
    pub share_label: String,
    /// "1.2M tokens" of that kind.
    pub tokens: String,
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
    /// "Excludes 3 unpriced calls: gpt-6-luna", when part of the cost has no price. A warning.
    pub headline_note: Option<String>,
    /// "Includes 489 calls with an approximate cost", when part of the cost is approximate. Not a
    /// warning, and it can show together with `headline_note`.
    pub approximate_note: Option<String>,
    /// "12 sessions".
    pub sessions_label: String,
    /// Some cost was estimated from list prices rather than reported: draw the marker.
    pub estimated: bool,
    /// What the marker means, and what an approximate cost is when the total has any.
    pub estimate_note: Option<String>,
    /// Every provider with usage in the range, whatever the filter. Highest cost first.
    pub providers: Vec<UsageProviderRowView>,
    /// "Cost per day".
    pub chart_title: String,
    /// One series per provider (keyed like `providers`), or the one filtered provider's.
    pub chart: TimeSeriesChart,
    /// In cost, when some calls have no price. Shown above the chart, which then draws less than
    /// was spent, or in its place when nothing is priced and it has no series. A warning.
    pub chart_note: Option<String>,
    /// The cost split by token kind (input, cache read, cache write, output); `None` while
    /// nothing is priced.
    pub cost_bar: Option<ProportionBar>,
    /// The hovered chart bucket's tooltip.
    pub chart_tooltip: Option<UsageChartTooltipView>,
    /// The hovered cost-bar segment's tooltip.
    pub cost_tooltip: Option<UsageCostTooltipView>,
    /// The cost bar's legend, a line per segment in bar order; empty with no bar.
    pub cost_legend: Vec<UsageCostLegendView>,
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
    /// The hovered chart bucket; cleared whenever what the chart shows changes.
    chart_hover: Option<usize>,
    /// The hovered cost-bar segment; cleared like `chart_hover`.
    cost_hover: Option<usize>,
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
            chart_hover: None,
            cost_hover: None,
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
                self.clear_hover();
                self.load(false)
            }
            Event::SetProvider(provider) => {
                if provider == self.provider {
                    return Vec::new();
                }
                self.provider = provider;
                self.clear_hover();
                self.load(false)
            }
            Event::SetMetric(metric) => {
                if metric != self.metric {
                    self.metric = metric;
                    self.clear_hover();
                }
                Vec::new()
            }
            Event::SetBreakdown(breakdown) => {
                self.breakdown = breakdown;
                Vec::new()
            }
            Event::HoverChart(index) => {
                self.chart_hover = index.filter(|index| *index < self.bucket_count());
                Vec::new()
            }
            Event::StepChartHover(step) => {
                let count = self.bucket_count();
                self.chart_hover = match (self.chart_hover, step) {
                    _ if count == 0 => None,
                    (None, UsageHoverStep::Previous) => Some(count - 1),
                    (None, UsageHoverStep::Next) => Some(0),
                    (Some(index), UsageHoverStep::Previous) => Some(index.saturating_sub(1)),
                    (Some(index), UsageHoverStep::Next) => Some((index + 1).min(count - 1)),
                };
                Vec::new()
            }
            Event::HoverCostSegment(index) => {
                self.cost_hover = index;
                Vec::new()
            }
            Event::Loaded {
                generation,
                summary,
            } => {
                if generation == self.generation {
                    self.summary = Some(*summary);
                    self.clear_hover();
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

    fn clear_hover(&mut self) {
        self.chart_hover = None;
        self.cost_hover = None;
    }

    /// How many buckets the loaded summary has: the chart's x positions.
    fn bucket_count(&self) -> usize {
        self.summary.as_ref().map_or(0, |s| s.buckets.len())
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
        let chart = summary.map_or_else(TimeSeriesChart::default, |s| self.chart(s));
        let cost_bar = summary.and_then(cost_bar);
        let cost_legend = cost_bar.as_ref().map_or_else(Vec::new, cost_legend);
        let chart_tooltip = summary.and_then(|s| self.chart_tooltip(s, &chart));
        let cost_tooltip = summary.and_then(|s| self.cost_tooltip(s, cost_bar.as_ref()?));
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
                count: summary.map_or(0, |s| breakdown_count(s, breakdown)),
            })
            .collect(),
            headline: totals.map_or_else(|| "—".to_owned(), |t| self.value_text(t)),
            headline_note: summary.and_then(|s| self.headline_note(s)),
            approximate_note: totals.and_then(|t| self.approximate_note(t)),
            sessions_label: count_of(
                totals.map_or(0, |t| clamp_u32(t.sessions)),
                "session",
                "sessions",
            ),
            estimated: totals.is_some_and(|t| t.has_estimated_cost),
            estimate_note: totals.and_then(estimate_note),
            providers: summary.map_or_else(Vec::new, |s| self.provider_rows(s)),
            chart_title: format!(
                "{} per {unit_word}",
                match self.metric {
                    UsageMetric::Cost => "Cost",
                    UsageMetric::Tokens => "Tokens",
                }
            ),
            chart,
            chart_note: summary.and_then(|s| self.chart_note(s)),
            cost_bar,
            chart_tooltip,
            cost_tooltip,
            cost_legend,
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

    fn headline_note(&self, summary: &UsageSummary) -> Option<String> {
        let totals = &summary.totals;
        if self.metric != UsageMetric::Cost || totals.unpriced_calls == 0 {
            return None;
        }
        let calls = count_of(
            clamp_u32(totals.unpriced_calls),
            "unpriced call",
            "unpriced calls",
        );
        let calls = match unpriced_models(&summary.models) {
            Some(models) => format!("{calls}: {models}"),
            None => calls,
        };
        Some(if totals.cost_usd.is_some() {
            format!("Excludes {calls}")
        } else {
            calls
        })
    }

    fn approximate_note(&self, totals: &UsageTotals) -> Option<String> {
        if self.metric != UsageMetric::Cost || totals.approximate_calls == 0 {
            return None;
        }
        Some(format!(
            "Includes {} with an approximate cost",
            count_of(clamp_u32(totals.approximate_calls), "call", "calls")
        ))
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

    /// The tooltip for the hovered bucket, or `None` with nothing hovered or nothing drawn.
    fn chart_tooltip(
        &self,
        summary: &UsageSummary,
        chart: &TimeSeriesChart,
    ) -> Option<UsageChartTooltipView> {
        let index = self.chart_hover?;
        let hover = chart.hover(index)?;
        let bucket = summary.buckets.get(index)?;
        let label = summary
            .bucket_labels
            .get(index)
            .cloned()
            .unwrap_or_default();
        let label = match summary.bucket_unit {
            UsageBucketUnit::Hour => label,
            UsageBucketUnit::Day => format!("{}, {label}", weekday(bucket)),
        };
        let keys: Vec<&str> = match &summary.provider {
            Some(key) => vec![key.as_str()],
            None => summary.providers.iter().map(|p| p.key.as_str()).collect(),
        };
        let groups: Vec<(&str, Option<&UsageTotals>)> = keys
            .into_iter()
            .map(|key| {
                let totals = bucket
                    .providers
                    .iter()
                    .find(|group| group.key == key)
                    .map(|group| &group.totals)
                    .filter(|totals| totals.calls > 0);
                (key, totals)
            })
            .collect();
        let shown =
            |totals: &UsageTotals| self.metric != UsageMetric::Cost || totals.cost_usd.is_some();
        let sum: f64 = groups
            .iter()
            .filter_map(|(_, totals)| totals.filter(|t| shown(t)))
            .map(|totals| self.value_of(totals))
            .sum();
        let rows = groups
            .into_iter()
            .map(|(key, totals)| {
                let (value, share) = match totals {
                    None => (EMPTY.to_owned(), None),
                    Some(totals) if !shown(totals) => ("Unpriced".to_owned(), None),
                    Some(totals) => {
                        let value = self.value_of(totals);
                        let share = if sum > 0.0 { value / sum } else { 0.0 };
                        (self.value_text(totals), Some(share))
                    }
                };
                UsageTooltipRowView {
                    key: key.to_owned(),
                    label: provider_label(key),
                    color_token: provider_color_token(key).to_owned(),
                    value,
                    share: share.unwrap_or(0.0),
                    share_label: share.map(percent),
                }
            })
            .collect();
        Some(UsageChartTooltipView {
            index: hover.index,
            label,
            sessions: count_of(clamp_u32(bucket.totals.sessions), "session", "sessions"),
            rows,
            total: if bucket.totals.calls > 0 {
                self.value_text(&bucket.totals)
            } else {
                EMPTY.to_owned()
            },
            x: hover.x,
            side: hover.side,
            points: hover.points,
        })
    }

    /// The tooltip for the hovered cost-bar segment, or `None` with nothing hovered or the
    /// segment not drawn.
    fn cost_tooltip(
        &self,
        summary: &UsageSummary,
        bar: &ProportionBar,
    ) -> Option<UsageCostTooltipView> {
        let index = self.cost_hover?;
        let segment = bar.segments.get(index).filter(|s| s.width > 0.0)?;
        let totals = &summary.totals;
        let tokens = match segment.key.as_str() {
            "input" => totals.input,
            "cacheRead" => totals.cache_read,
            "cacheWrite" => totals.cache_write,
            _ => totals.output,
        };
        Some(UsageCostTooltipView {
            index: u32::try_from(index).ok()?,
            key: segment.key.clone(),
            label: segment.label.clone(),
            cost: usd(segment.value),
            share: segment.share,
            share_label: percent(segment.share),
            tokens: tokens_text(tokens),
        })
    }

    fn chart_note(&self, summary: &UsageSummary) -> Option<String> {
        let totals = &summary.totals;
        if self.metric != UsageMetric::Cost || totals.unpriced_calls == 0 {
            return None;
        }
        Some(
            if totals.cost_usd.is_some() {
                "Incomplete: some calls have no price yet. Switch to Tokens to see all usage."
            } else {
                "No prices for these models yet. Switch to Tokens to chart them."
            }
            .to_owned(),
        )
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
                .filter(|(_, bucket)| has_usage(bucket))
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

/// What a tooltip shows for a provider or bucket with nothing in it, rather than $0.00.
/// How many models without a price the headline note names before "and N more".
const NAMED_UNPRICED_MODELS: usize = 2;

const EMPTY: &str = "—";

/// "Sat" for a daily bucket. Read at the bucket's middle, which is the same calendar day in UTC
/// as in any zone within twelve hours of it, so no time zone is needed here.
fn weekday(bucket: &UsageBucket) -> &'static str {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"]; // 1970-01-01: Thu.
    let middle = bucket.start.0 + (bucket.end.0 - bucket.start.0) / 2;
    let day = usize::try_from(middle.div_euclid(DAY_MILLIS).rem_euclid(7)).unwrap_or(0);
    DAYS.get(day).copied().unwrap_or("")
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

/// What the "est." marker means.
fn estimate_note(totals: &UsageTotals) -> Option<String> {
    let note = "Estimated at list price";
    if !totals.has_estimated_cost {
        None
    } else if totals.approximate_calls == 0 {
        Some(note.to_owned())
    } else {
        Some(format!(
            "{note}. An approximate cost is for a call whose transcript is gone, so its price \
             assumes standard speed and tier."
        ))
    }
}

/// The models with unpriced calls, most such calls first: "a, b", then "and 2 more".
fn unpriced_models(models: &[UsageGroup]) -> Option<String> {
    let mut unpriced: Vec<_> = models
        .iter()
        .filter(|model| model.totals.unpriced_calls > 0)
        .collect();
    unpriced.sort_by(|a, b| {
        b.totals
            .unpriced_calls
            .cmp(&a.totals.unpriced_calls)
            .then_with(|| a.key.cmp(&b.key))
    });
    let named = unpriced.len().min(NAMED_UNPRICED_MODELS);
    let names = unpriced
        .iter()
        .take(named)
        .map(|model| model.key.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    match unpriced.len() - named {
        _ if names.is_empty() => None,
        0 => Some(names),
        more => Some(format!("{names} and {more} more")),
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
/// A bucket the by-day breakdown lists: one with any calls.
const fn has_usage(bucket: &UsageBucket) -> bool {
    bucket.totals.calls > 0
}

/// How many rows `breakdown` lists for `summary`.
fn breakdown_count(summary: &UsageSummary, breakdown: UsageBreakdown) -> u32 {
    let count = match breakdown {
        UsageBreakdown::Model => summary.models.len(),
        UsageBreakdown::Day => summary.buckets.iter().filter(|b| has_usage(b)).count(),
    };
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// The legend under the cost bar: each segment's cost and share, zero ones included.
fn cost_legend(bar: &ProportionBar) -> Vec<UsageCostLegendView> {
    bar.segments
        .iter()
        .map(|segment| UsageCostLegendView {
            key: segment.key.clone(),
            label: segment.label.clone(),
            value: usd(segment.value),
            share_label: percent(segment.share),
        })
        .collect()
}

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
pub(crate) fn provider_color_token(key: &str) -> &'static str {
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
    use ot_client::domain::{HOUR_MILLIS, UnixMillis};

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
                    let codex = codex(x);
                    UsageTotals {
                        calls: sum.calls + codex.calls,
                        sessions: sum.sessions + codex.sessions,
                        input: sum.input + codex.input,
                        output: sum.output + codex.output,
                        cache_read: sum.cache_read + codex.cache_read,
                        cache_write: sum.cache_write + codex.cache_write,
                        unpriced_calls: codex.unpriced_calls,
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
    fn a_partly_priced_cost_names_the_models_left_out_and_says_it_is_incomplete() {
        let unpriced = |key: &str, calls: u64| UsageGroup {
            key: key.to_owned(),
            totals: UsageTotals {
                calls,
                unpriced_calls: calls,
                ..UsageTotals::default()
            },
        };
        let mut screen = online();
        screen.update(Event::Opened);
        for (extra, note) in [
            (
                vec![unpriced("new-a", 3)],
                "Excludes 3 unpriced calls: new-a",
            ),
            (
                vec![unpriced("new-a", 1), unpriced("new-b", 2)],
                "Excludes 3 unpriced calls: new-b, new-a",
            ),
            (
                vec![
                    unpriced("new-c", 1),
                    unpriced("new-b", 1),
                    unpriced("new-a", 1),
                    unpriced("new-d", 5),
                ],
                "Excludes 8 unpriced calls: new-d, new-a and 2 more",
            ),
        ] {
            let mut partly = summary(None);
            partly.totals.unpriced_calls = extra.iter().map(|m| m.totals.calls).sum();
            partly.models.extend(extra);
            loaded(&mut screen, partly);
            let view = screen.view();
            assert_eq!(view.headline_note.as_deref(), Some(note));
            assert!(
                view.chart_note
                    .is_some_and(|note| note.starts_with("Incomplete"))
            );
            assert!(!view.chart.series.is_empty(), "the priced part is drawn");
            screen.update(Event::SetMetric(UsageMetric::Tokens));
            let view = screen.view();
            assert_eq!((view.headline_note, view.chart_note), (None, None));
            screen.update(Event::SetMetric(UsageMetric::Cost));
        }

        // Claude alone is all priced.
        screen.update(Event::SetProvider(Some("claude".to_owned())));
        loaded(&mut screen, summary(Some("claude")));
        let view = screen.view();
        assert_eq!((view.headline_note, view.chart_note), (None, None));
    }

    #[test]
    fn an_approximate_cost_is_noted_with_its_call_count() {
        let mut screen = online();
        screen.update(Event::Opened);
        assert_eq!(screen.view().approximate_note, None, "nothing loaded");
        for (calls, note) in [
            (0, None),
            (1, Some("Includes 1 call with an approximate cost")),
            (489, Some("Includes 489 calls with an approximate cost")),
        ] {
            let mut some = summary(None);
            some.totals.approximate_calls = calls;
            loaded(&mut screen, some);
            let view = screen.view();
            assert_eq!(view.approximate_note.as_deref(), note);
            // The unpriced warnings are the same with it and without.
            assert_eq!(
                view.headline_note.as_deref(),
                Some("Excludes 3 unpriced calls")
            );
            assert!(view.chart_note.is_some_and(|n| n.starts_with("Incomplete")));
            let estimate = view.estimate_note.unwrap_or_default();
            assert!(estimate.starts_with("Estimated at list price"));
            assert_eq!(estimate.contains("transcript is gone"), calls > 0);

            screen.update(Event::SetMetric(UsageMetric::Tokens));
            assert_eq!(screen.view().approximate_note, None);
            screen.update(Event::SetMetric(UsageMetric::Cost));
        }

        // The filtered provider's own totals have none.
        screen.update(Event::SetProvider(Some("claude".to_owned())));
        loaded(&mut screen, summary(Some("claude")));
        assert_eq!(screen.view().approximate_note, None);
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
        assert_eq!(view.cost_legend.len(), 4);
        for (entry, segment) in view
            .cost_legend
            .iter()
            .zip(bar.map(|b| b.segments.clone()).unwrap_or_default())
        {
            assert_eq!(entry.key, segment.key);
            assert_eq!(entry.value, usd(segment.value));
            assert_eq!(entry.share_label, percent(segment.share));
        }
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
        let counts: Vec<_> = view.breakdowns.iter().map(|b| b.count).collect();
        assert_eq!(counts, [1, 2]);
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

    fn hovered(screen: &mut UsageScreen, index: usize) -> UsageChartTooltipView {
        screen.update(Event::HoverChart(Some(index)));
        screen.view().chart_tooltip.expect("a tooltip")
    }

    fn rows(tooltip: &UsageChartTooltipView) -> Vec<(&str, &str, Option<&str>)> {
        tooltip
            .rows
            .iter()
            .map(|r| (r.key.as_str(), r.value.as_str(), r.share_label.as_deref()))
            .collect()
    }

    #[test]
    fn the_chart_tooltip_in_cost_says_unpriced_and_dashes_an_empty_provider() {
        let mut screen = online();
        screen.update(Event::Opened);
        loaded(&mut screen, summary(None));
        assert_eq!(screen.view().chart_tooltip, None, "nothing hovered");

        let tooltip = hovered(&mut screen, 2);
        assert_eq!(tooltip.index, 2);
        assert_eq!(tooltip.label, "Sat, Jan 3");
        assert_eq!(tooltip.sessions, "4 sessions");
        assert_eq!(
            rows(&tooltip),
            [
                ("claude", "$4.00", Some("100%")),
                ("codex", "Unpriced", None)
            ]
        );
        assert_eq!(tooltip.rows[0].color_token, "chart-claude");
        assert_eq!(tooltip.rows[1].label, "Codex");
        assert_eq!(tooltip.total, "$4.00");
        assert_eq!(tooltip.x, 1.0);
        assert_eq!(tooltip.side, TooltipSide::Left);
        let dots: Vec<_> = tooltip.points.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(dots, ["claude"], "codex draws no cost line");

        // An empty day: a dash, never $0.00.
        let tooltip = hovered(&mut screen, 1);
        assert_eq!(tooltip.label, "Fri, Jan 2");
        assert_eq!(
            rows(&tooltip),
            [("claude", "—", None), ("codex", "—", None)]
        );
        assert_eq!(tooltip.total, "—");
        assert_eq!(tooltip.sessions, "0 sessions");
        assert_eq!(tooltip.side, TooltipSide::Right);
    }

    #[test]
    fn the_chart_tooltip_in_tokens_shares_the_bucket() {
        let mut screen = online();
        screen.update(Event::Opened);
        loaded(&mut screen, summary(None));
        screen.update(Event::SetMetric(UsageMetric::Tokens));
        let tooltip = hovered(&mut screen, 0);
        assert_eq!(tooltip.label, "Thu, Jan 1");
        assert_eq!(
            rows(&tooltip),
            [
                ("claude", "1M tokens", Some("67%")),
                ("codex", "500K tokens", Some("33%"))
            ]
        );
        assert!((tooltip.rows[0].share - 2.0 / 3.0).abs() < 1e-9);
        assert_eq!(tooltip.total, "1.5M tokens");
        assert_eq!(tooltip.points.len(), 2);
        assert_eq!(tooltip.points[1].point.value, 500_000.0);
    }

    #[test]
    fn a_filtered_tooltip_has_that_providers_row_only() {
        let mut screen = online();
        screen.update(Event::Opened);
        loaded(&mut screen, summary(None));
        screen.update(Event::SetProvider(Some("claude".to_owned())));
        loaded(&mut screen, summary(Some("claude")));
        let tooltip = hovered(&mut screen, 2);
        assert_eq!(rows(&tooltip), [("claude", "$4.00", Some("100%"))]);

        // Codex alone in cost draws nothing, so there is nothing to hover; in tokens there is.
        screen.update(Event::SetProvider(Some("codex".to_owned())));
        loaded(&mut screen, summary(Some("codex")));
        screen.update(Event::HoverChart(Some(2)));
        assert_eq!(screen.view().chart_tooltip, None);
        screen.update(Event::SetMetric(UsageMetric::Tokens));
        let tooltip = hovered(&mut screen, 2);
        assert_eq!(rows(&tooltip), [("codex", "1M tokens", Some("100%"))]);
    }

    #[test]
    fn the_one_day_range_labels_the_tooltip_by_hour() {
        let mut screen = online();
        screen.update(Event::SetRange(UsageRange::Day));
        let mut hourly = summary(None);
        hourly.range = UsageRange::Day;
        hourly.bucket_unit = UsageBucketUnit::Hour;
        for (hour, bucket) in (13_i64..).zip(hourly.buckets.iter_mut()) {
            bucket.start = UnixMillis(hour * HOUR_MILLIS);
            bucket.end = UnixMillis((hour + 1) * HOUR_MILLIS);
        }
        hourly.bucket_labels = vec!["13:00".into(), "14:00".into(), "15:00".into()];
        loaded(&mut screen, hourly);
        assert_eq!(hovered(&mut screen, 1).label, "14:00");
    }

    #[test]
    fn stepping_walks_the_buckets_and_stops_at_either_end() {
        let mut screen = online();
        screen.update(Event::Opened);
        screen.update(Event::StepChartHover(UsageHoverStep::Next));
        assert_eq!(screen.chart_hover, None, "nothing loaded to step through");
        loaded(&mut screen, summary(None));
        let index = |screen: &UsageScreen| screen.view().chart_tooltip.map(|t| t.index);

        screen.update(Event::StepChartHover(UsageHoverStep::Next));
        assert_eq!(index(&screen), Some(0), "from nothing, the first");
        screen.update(Event::StepChartHover(UsageHoverStep::Previous));
        assert_eq!(index(&screen), Some(0), "stops at the start");
        screen.update(Event::StepChartHover(UsageHoverStep::Next));
        screen.update(Event::StepChartHover(UsageHoverStep::Next));
        screen.update(Event::StepChartHover(UsageHoverStep::Next));
        assert_eq!(index(&screen), Some(2), "stops at the end");

        screen.update(Event::HoverChart(None));
        screen.update(Event::StepChartHover(UsageHoverStep::Previous));
        assert_eq!(index(&screen), Some(2), "from nothing, the last");
        screen.update(Event::HoverChart(Some(9)));
        assert_eq!(index(&screen), None, "past the end hovers nothing");
    }

    #[test]
    fn hover_clears_on_range_metric_provider_and_reload() {
        let mut screen = online();
        screen.update(Event::Opened);
        loaded(&mut screen, summary(None));
        let hover_both = |screen: &mut UsageScreen| {
            screen.update(Event::HoverChart(Some(0)));
            screen.update(Event::HoverCostSegment(Some(0)));
            let view = screen.view();
            assert!(view.chart_tooltip.is_some() && view.cost_tooltip.is_some());
        };
        let cleared = |screen: &UsageScreen, why: &str| {
            let view = screen.view();
            assert!(view.chart_tooltip.is_none(), "{why}");
            assert!(view.cost_tooltip.is_none(), "{why}");
        };

        hover_both(&mut screen);
        screen.update(Event::SetMetric(UsageMetric::Tokens));
        cleared(&screen, "metric");

        hover_both(&mut screen);
        screen.update(Event::SetRange(UsageRange::Week));
        cleared(&screen, "range");
        loaded(&mut screen, summary(None));

        hover_both(&mut screen);
        screen.update(Event::SetProvider(Some("claude".to_owned())));
        cleared(&screen, "provider");
        loaded(&mut screen, summary(Some("claude")));

        hover_both(&mut screen);
        screen.update(Event::Refresh);
        let view = screen.view();
        assert!(view.chart_tooltip.is_some(), "kept while the reload is out");
        loaded(&mut screen, summary(Some("claude")));
        cleared(&screen, "reload");

        hover_both(&mut screen);
        screen.update(Event::SetBreakdown(UsageBreakdown::Day));
        assert!(
            screen.view().chart_tooltip.is_some(),
            "the breakdown keeps it"
        );
    }

    #[test]
    fn the_cost_tooltip_has_label_cost_share_and_tokens() {
        let mut screen = online();
        screen.update(Event::Opened);
        loaded(&mut screen, summary(None));
        screen.update(Event::HoverCostSegment(Some(1)));
        let tooltip = screen.view().cost_tooltip.expect("a tooltip");
        assert_eq!(tooltip.index, 1);
        assert_eq!(tooltip.key, "cacheRead");
        assert_eq!(tooltip.label, "Cache read");
        assert_eq!(tooltip.cost, "$2.00");
        assert_eq!(tooltip.share_label, "33%");
        assert_eq!(tooltip.tokens, "2.1M tokens");
        screen.update(Event::HoverCostSegment(Some(7)));
        assert_eq!(screen.view().cost_tooltip, None);
        screen.update(Event::HoverCostSegment(None));
        assert_eq!(screen.view().cost_tooltip, None);

        // Nothing priced: no bar, so no tooltip.
        screen.update(Event::SetProvider(Some("codex".to_owned())));
        let mut unpriced = summary(Some("codex"));
        unpriced.cost_by_type = None;
        loaded(&mut screen, unpriced);
        screen.update(Event::HoverCostSegment(Some(0)));
        assert_eq!(screen.view().cost_tooltip, None);
    }
}
