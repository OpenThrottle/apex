//! The Skills list's model: tabs with counts, a text filter, a group and a sort choice, rows ready
//! to draw, and the inspector's totals.

use std::collections::{BTreeMap, BTreeSet};

use ot_charts::{ProportionBar, Segment, percent};
use ot_client::domain::{SkillOutcomeCounts, SkillPathCounts, SkillUsageStats};
use ot_client::{CatalogSkill, SkillSource};

use super::{
    OUTCOMES, SkillLibraryScreen, SkillRange, SkillRangeChoiceView, agent_label, clamp, len,
    outcome_values, share,
};
use crate::catalog::Catalog;
use crate::common::{Tone, count_of};
use crate::repositories::RepositoryKeyHintView;
use crate::scheduled::relative_time;
use crate::usage::provider_color_token;

/// Fewer calls than this say nothing about how a skill does.
const ATTENTION_MIN_CALLS: u64 = 5;
/// The share of calls, in percent, that ended in an error from which a skill is worth a look.
const ATTENTION_ERROR_PERCENT: u64 = 15;
/// As [`ATTENTION_ERROR_PERCENT`], for abandoned calls: they are often just a stopped run.
const ATTENTION_ABANDONED_PERCENT: u64 = 25;

const USAGE_FAILED: &str = "Usage could not be read";

/// One of the list's five tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SkillLibraryTab {
    #[default]
    All,
    /// Called at least once in the range.
    Called,
    NeverCalled,
    /// A high share of its calls ended in an error or were abandoned.
    WorthALook,
    /// Hidden from every run in Settings.
    Hidden,
}

impl SkillLibraryTab {
    /// The tabs in the order they are drawn.
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::Called,
        Self::NeverCalled,
        Self::WorthALook,
        Self::Hidden,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Called => "Called",
            Self::NeverCalled => "Never called",
            Self::WorthALook => "Worth a look",
            Self::Hidden => "Hidden",
        }
    }

    #[must_use]
    pub const fn tone(self) -> Tone {
        match self {
            Self::All | Self::NeverCalled | Self::Hidden => Tone::Neutral,
            Self::Called => Tone::Success,
            Self::WorthALook => Tone::Warning,
        }
    }

    /// Whether the tab cannot be told without the usage.
    const fn needs_usage(self) -> bool {
        matches!(self, Self::Called | Self::NeverCalled | Self::WorthALook)
    }
}

/// How the list is grouped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SkillLibraryGroupBy {
    /// In repositories, on this Mac, from plugins.
    #[default]
    Source,
    None,
}

impl SkillLibraryGroupBy {
    pub const ALL: [Self; 2] = [Self::Source, Self::None];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Source => "Source",
            Self::None => "No grouping",
        }
    }
}

/// How the rows are ordered (within a group, when grouped).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SkillLibrarySort {
    #[default]
    MostCalled,
    LastCalled,
    Name,
}

impl SkillLibrarySort {
    pub const ALL: [Self; 3] = [Self::MostCalled, Self::LastCalled, Self::Name];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::MostCalled => "Most called",
            Self::LastCalled => "Last called",
            Self::Name => "Name",
        }
    }
}

/// One tab, with how many skills it holds (ignoring the filter).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillLibraryTabView {
    /// What `SetTab` takes.
    pub tab: SkillLibraryTab,
    pub label: String,
    /// `None` while the usage it depends on is not known.
    pub count: Option<u32>,
    pub tone: Tone,
    pub selected: bool,
}

/// One entry of the Group menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillLibraryGroupChoiceView {
    pub group_by: SkillLibraryGroupBy,
    pub label: String,
    pub selected: bool,
}

/// One entry of the Sort menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillLibrarySortChoiceView {
    pub sort: SkillLibrarySort,
    pub label: String,
    pub selected: bool,
}

/// The note after a row's description: "18% errors", "2 versions".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillFlagView {
    pub label: String,
    pub tone: Tone,
}

/// An agent that called a skill: a small square.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillAgentBadgeView {
    /// `claude`, `codex`.
    pub key: String,
    /// "Claude Code".
    pub label: String,
    /// The design token to colour it with, as the Usage screen's providers: `chart-claude`.
    pub color_token: String,
}

/// A row's calls column.
#[derive(Clone, Debug, PartialEq)]
pub enum SkillCallsView {
    Loading,
    /// The usage could not be read: "Usage could not be read".
    Unavailable {
        message: String,
    },
    /// "Never called".
    Never {
        label: String,
    },
    Called {
        /// "212".
        calls: String,
        /// Success, error, abandoned and no outcome, in that order; zero ones left out.
        bar: ProportionBar,
        /// "196 success, 6 error, 4 abandoned, 6 no outcome".
        bar_label: String,
    },
}

/// One skill's row, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillLibraryRowView {
    /// Also what `SkillLibraryInput::Open` takes.
    pub name: String,
    pub description: Option<String>,
    /// Hidden from every run: a dashed dot and a muted name.
    pub hidden: bool,
    /// The dot's label: "Shown to agents" or "Hidden in Settings".
    pub state_label: String,
    pub flag: Option<SkillFlagView>,
    /// "apex, monorepo", "3 repositories", "Every repository", or the plugin's name.
    pub location: String,
    /// The agents that called it in the range.
    pub agents: Vec<SkillAgentBadgeView>,
    /// "Claude Code and Codex", "No agent yet"; empty while the usage is not known.
    pub agents_label: String,
    pub calls: SkillCallsView,
    /// "4 m"; empty when never called.
    pub last_called: String,
    /// Whether `SetHidden` works on it.
    pub can_hide: bool,
}

/// A run of rows under one header.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillLibraryGroupView {
    /// "In repositories", "On this Mac", "From plugins".
    pub label: String,
    /// The header is drawn; false when the list is not grouped.
    pub show_header: bool,
    pub count: u32,
    /// ".claude/skills", in monospace; empty for none.
    pub path_hint: String,
    pub rows: Vec<SkillLibraryRowView>,
}

/// One way calls ended: "Success", 489, "85%".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillOutcomeRowView {
    /// `success`, `error`, `abandoned` or `none`, as on the bar's segment.
    pub key: String,
    pub label: String,
    pub count: u32,
    pub share_label: String,
    pub tone: Tone,
}

/// One way skills were called: "The agent picked it", 388.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillCountView {
    /// `tool`, `command` or `subagent`.
    pub key: String,
    pub label: String,
    pub count: u32,
}

/// One agent's calls: "Claude Code", 498.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillAgentCountView {
    pub agent: SkillAgentBadgeView,
    pub count: u32,
}

/// One entry of "Worth a look"; a link that sends `SkillLibraryInput::Open`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillAttentionView {
    pub name: String,
    /// "7 of 38 calls ended in an error".
    pub reason: String,
    pub tone: Tone,
}

/// The list's inspector.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillLibraryInspectorView {
    /// "Calls, last 30 days".
    pub calls_heading: String,
    /// "573"; `None` while the usage is not known (then `message` says why).
    pub calls: Option<String>,
    /// "85% succeeded"; `None` when no call reported an outcome.
    pub succeeded: Option<String>,
    /// "11 of 14 skills called".
    pub detail: Option<String>,
    /// "Reading usage…", "Usage could not be read", "No calls in the last 30 days".
    pub message: Option<String>,
    pub outcomes_heading: String,
    /// `None` with no calls.
    pub outcome_bar: Option<ProportionBar>,
    pub outcome_bar_label: String,
    /// All four outcomes; empty with no calls.
    pub outcomes: Vec<SkillOutcomeRowView>,
    pub paths_heading: String,
    pub paths: Vec<SkillCountView>,
    /// Most calls first.
    pub agents: Vec<SkillAgentCountView>,
    pub attention_heading: String,
    /// The tab's skills, then those whose copies differ.
    pub attention: Vec<SkillAttentionView>,
    /// Where the numbers come from, and how far back they go.
    pub notes: Vec<String>,
}

/// The Skills list, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillLibraryView {
    pub range: SkillRange,
    pub ranges: Vec<SkillRangeChoiceView>,
    pub tab: SkillLibraryTab,
    pub tabs: Vec<SkillLibraryTabView>,
    pub filter: String,
    /// "Filter skills".
    pub filter_label: String,
    /// "Filter by name, description or repository".
    pub filter_placeholder: String,
    pub group_by: SkillLibraryGroupBy,
    pub group_label: String,
    pub group_choices: Vec<SkillLibraryGroupChoiceView>,
    pub sort: SkillLibrarySort,
    pub sort_label: String,
    pub sort_choices: Vec<SkillLibrarySortChoiceView>,
    pub groups: Vec<SkillLibraryGroupView>,
    /// Why no row is shown: "Reading skills…", "No skills found", "No skill matches “x”."
    pub empty_message: Option<String>,
    /// The catalog could not be read; the rows, if any, are the last ones read.
    pub banner: Option<String>,
    pub banner_tone: Tone,
    pub loading: bool,
    pub stale: bool,
    pub inspector: SkillLibraryInspectorView,
    pub key_hints: Vec<RepositoryKeyHintView>,
    /// "14 skills · 3 sources · 4 repositories".
    pub footer: String,
}

/// Why a skill is worth a look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Attention {
    Errors,
    Abandoned,
}

/// One skill of the catalog with its calls.
struct Entry<'a> {
    skill: &'a CatalogSkill,
    /// `None` when the range has no call of it, or the usage is not known.
    stats: Option<&'a SkillUsageStats>,
    /// The names of the repositories that carry it.
    repositories: Vec<&'a str>,
}

/// Where a skill is listed: the first place a run finds it.
pub(super) fn source_of(skill: &CatalogSkill) -> SkillSource {
    if !skill.repository_ids.is_empty() {
        return SkillSource::Repository;
    }
    skill
        .copies
        .iter()
        .map(|copy| copy.source)
        .find(|source| *source != SkillSource::Repository)
        .unwrap_or(SkillSource::Repository)
}

/// The skill's plugin, for one that only a plugin holds.
pub(super) fn plugin_of(skill: &CatalogSkill) -> Option<&str> {
    skill.copies.iter().find_map(|copy| copy.plugin.as_deref())
}

const SOURCES: [(SkillSource, &str, &str); 3] = [
    (SkillSource::Repository, "In repositories", ".claude/skills"),
    (SkillSource::Mac, "On this Mac", "~/.claude/skills"),
    (SkillSource::Plugin, "From plugins", ""),
];

/// The names of the repositories that carry `skill`, as far as they are known.
pub(super) fn repository_names<'a>(skill: &CatalogSkill, catalog: &'a Catalog) -> Vec<&'a str> {
    skill
        .repository_ids
        .iter()
        .filter_map(|id| catalog.repository(*id))
        .map(|repository| repository.name.as_str())
        .collect()
}

/// "The copies in apex and monorepo differ".
pub(super) fn differ_label(skill: &CatalogSkill, catalog: &Catalog) -> String {
    let mut places: Vec<String> = Vec::new();
    for copy in &skill.copies {
        let place = match copy.source {
            SkillSource::Repository => copy
                .repository_id
                .and_then(|id| catalog.repository(id))
                .map(|repository| repository.name.clone()),
            SkillSource::Mac => Some("this Mac".to_owned()),
            SkillSource::Plugin => copy.plugin.as_ref().map(|p| format!("the {p} plugin")),
        };
        if let Some(place) = place
            && !places.contains(&place)
        {
            places.push(place);
        }
    }
    match places.split_last() {
        Some((last, rest)) if !rest.is_empty() => {
            format!("The copies in {} and {last} differ", rest.join(", "))
        }
        _ => "Its copies differ".to_owned(),
    }
}

fn attention_of(stats: &SkillUsageStats) -> Option<Attention> {
    let over = |part: u64, percent: u64| part * 100 >= stats.calls * percent;
    if stats.calls < ATTENTION_MIN_CALLS {
        None
    } else if over(stats.outcomes.error, ATTENTION_ERROR_PERCENT) {
        Some(Attention::Errors)
    } else if over(stats.outcomes.abandoned, ATTENTION_ABANDONED_PERCENT) {
        Some(Attention::Abandoned)
    } else {
        None
    }
}

impl Entry<'_> {
    fn calls(&self) -> u64 {
        self.stats.map_or(0, |stats| stats.calls)
    }

    /// A hidden skill is dealt with already.
    fn attention(&self) -> Option<Attention> {
        self.stats
            .filter(|_| !self.skill.hidden_globally)
            .and_then(attention_of)
    }

    fn in_tab(&self, tab: SkillLibraryTab, usage_known: bool) -> bool {
        if tab.needs_usage() && !usage_known {
            return false;
        }
        match tab {
            SkillLibraryTab::All => true,
            SkillLibraryTab::Called => self.calls() > 0,
            SkillLibraryTab::NeverCalled => self.calls() == 0,
            SkillLibraryTab::WorthALook => self.attention().is_some(),
            SkillLibraryTab::Hidden => self.skill.hidden_globally,
        }
    }

    fn matches(&self, filter: &str) -> bool {
        let needle = filter.trim().to_lowercase();
        needle.is_empty()
            || std::iter::once(self.skill.name.as_str())
                .chain(self.skill.description.as_deref())
                .chain(self.repositories.iter().copied())
                .any(|text| text.to_lowercase().contains(&needle))
    }

    fn location(&self) -> String {
        match source_of(self.skill) {
            SkillSource::Repository => {
                let count = self.skill.repository_ids.len();
                if count > 2 || self.repositories.len() < count {
                    count_of(len(count), "repository", "repositories")
                } else {
                    self.repositories.join(", ")
                }
            }
            SkillSource::Mac => "Every repository".to_owned(),
            SkillSource::Plugin => plugin_of(self.skill).unwrap_or("Plugin").to_owned(),
        }
    }

    fn flag(&self) -> Option<SkillFlagView> {
        let flag = |label: String, tone| Some(SkillFlagView { label, tone });
        if self.skill.hidden_globally {
            return flag("Hidden in Settings".to_owned(), Tone::Neutral);
        }
        let share_of = |part: fn(&SkillOutcomeCounts) -> u64| {
            percent(
                self.stats
                    .map_or(0.0, |s| share(part(&s.outcomes), s.calls)),
            )
        };
        match self.attention() {
            Some(Attention::Errors) => {
                flag(format!("{} errors", share_of(|o| o.error)), Tone::Danger)
            }
            Some(Attention::Abandoned) => flag(
                format!("{} abandoned", share_of(|o| o.abandoned)),
                Tone::Warning,
            ),
            // More than two copies may still be only two versions.
            None if self.skill.differs && self.skill.copies.len() == 2 => {
                flag("2 versions".to_owned(), Tone::Neutral)
            }
            None if self.skill.differs => flag("Copies differ".to_owned(), Tone::Neutral),
            None => None,
        }
    }

    fn row(&self, usage: &UsageState<'_>, online: bool, now: i64) -> SkillLibraryRowView {
        let agents: Vec<SkillAgentBadgeView> = self
            .stats
            .iter()
            .flat_map(|stats| &stats.agents)
            .map(|usage| agent_badge(&usage.agent))
            .collect();
        let agents_label = match (usage, self.stats) {
            (UsageState::Known(_), None) => "No agent yet".to_owned(),
            _ => agents
                .iter()
                .map(|agent| agent.label.as_str())
                .collect::<Vec<_>>()
                .join(" and "),
        };
        let calls = match (usage, self.stats) {
            (UsageState::Loading, _) => SkillCallsView::Loading,
            (UsageState::Failed, _) => SkillCallsView::Unavailable {
                message: USAGE_FAILED.to_owned(),
            },
            (UsageState::Known(_), None) => SkillCallsView::Never {
                label: "Never called".to_owned(),
            },
            (UsageState::Known(_), Some(stats)) => SkillCallsView::Called {
                calls: stats.calls.to_string(),
                bar: outcome_bar(&stats.outcomes),
                bar_label: outcome_label(&stats.outcomes),
            },
        };
        let hidden = self.skill.hidden_globally;
        SkillLibraryRowView {
            name: self.skill.name.clone(),
            description: self.skill.description.clone(),
            hidden,
            state_label: state_label(hidden).to_owned(),
            flag: self.flag(),
            location: self.location(),
            agents,
            agents_label,
            calls,
            last_called: self
                .stats
                .map(|stats| compact_ago(now, stats.last_called_at.0))
                .unwrap_or_default(),
            can_hide: online && self.skill.valid_name,
        }
    }
}

pub(super) const fn state_label(hidden: bool) -> &'static str {
    if hidden {
        "Hidden in Settings"
    } else {
        "Shown to agents"
    }
}

pub(super) fn agent_badge(agent: &str) -> SkillAgentBadgeView {
    SkillAgentBadgeView {
        key: agent.to_owned(),
        label: agent_label(agent),
        color_token: provider_color_token(agent).to_owned(),
    }
}

/// "now", "4 m", "2 h", "1 d": [`relative_time`], shortened, so a row never disagrees with the
/// page's "2 h ago".
pub(super) fn compact_ago(now: i64, at: i64) -> String {
    let ago = relative_time(now, at.min(now - 1));
    match ago.strip_suffix(" ago") {
        Some(ago) => ago.replace(" min", " m"),
        None => "now".to_owned(),
    }
}

/// The bar of how calls ended, zero outcomes left out.
pub(super) fn outcome_bar(counts: &SkillOutcomeCounts) -> ProportionBar {
    let segments: Vec<Segment> = OUTCOMES
        .iter()
        .zip(outcome_values(counts))
        .filter(|(_, value)| *value > 0)
        .map(|((key, label, _), value)| Segment {
            key: (*key).to_owned(),
            label: (*label).to_owned(),
            value: value as f64,
        })
        .collect();
    ProportionBar::build(&segments)
}

/// "196 success, 6 error, 4 abandoned, 6 no outcome", zero outcomes left out.
pub(super) fn outcome_label(counts: &SkillOutcomeCounts) -> String {
    OUTCOMES
        .iter()
        .zip(outcome_values(counts))
        .filter(|(_, value)| *value > 0)
        .map(|((_, label, _), value)| format!("{value} {}", label.to_lowercase()))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn outcome_rows(counts: &SkillOutcomeCounts) -> Vec<SkillOutcomeRowView> {
    OUTCOMES
        .iter()
        .zip(outcome_values(counts))
        .map(|((key, label, tone), value)| SkillOutcomeRowView {
            key: (*key).to_owned(),
            label: (*label).to_owned(),
            count: clamp(value),
            share_label: percent(share(value, counts.total())),
            tone: *tone,
        })
        .collect()
}

/// `command` is what the middle row says: "You typed the command".
pub(super) fn path_rows(paths: &SkillPathCounts, command: &str) -> Vec<SkillCountView> {
    [
        ("tool", "The agent picked it", paths.tool),
        ("command", command, paths.command),
        ("subagent", "Inside a subagent", paths.subagent),
    ]
    .into_iter()
    .map(|(key, label, count)| SkillCountView {
        key: key.to_owned(),
        label: label.to_owned(),
        count: clamp(count),
    })
    .collect()
}

/// What is known of the range's usage.
enum UsageState<'a> {
    Loading,
    Failed,
    Known(BTreeMap<&'a str, &'a SkillUsageStats>),
}

impl UsageState<'_> {
    const fn known(&self) -> bool {
        matches!(self, Self::Known(_))
    }
}

fn usage_state(screen: &SkillLibraryScreen) -> UsageState<'_> {
    match screen.usage.good() {
        Some(usage) => UsageState::Known(
            usage
                .skills
                .iter()
                .filter(|stats| stats.calls > 0)
                .map(|stats| (stats.skill.as_str(), stats))
                .collect(),
        ),
        None if screen.usage.error.is_some() => UsageState::Failed,
        None => UsageState::Loading,
    }
}

/// The catalog's skills, each with its calls: the join, by skill name.
fn entries<'a>(
    screen: &'a SkillLibraryScreen,
    usage: &UsageState<'a>,
    catalog: &'a Catalog,
) -> Vec<Entry<'a>> {
    let skills = screen
        .catalog
        .value
        .as_ref()
        .map_or(&[][..], |catalog| catalog.skills.as_slice());
    skills
        .iter()
        .map(|skill| Entry {
            skill,
            stats: match usage {
                UsageState::Known(stats) => stats.get(skill.name.as_str()).copied(),
                UsageState::Loading | UsageState::Failed => None,
            },
            repositories: repository_names(skill, catalog),
        })
        .collect()
}

/// The shown entries in groups, in the order they are drawn: header, path hint, entries.
fn grouped<'a>(
    screen: &SkillLibraryScreen,
    usage: &UsageState<'a>,
    entries: Vec<Entry<'a>>,
) -> Vec<(&'static str, &'static str, Vec<Entry<'a>>)> {
    let choices = &screen.choices;
    let mut shown: Vec<Entry<'a>> = entries
        .into_iter()
        .filter(|e| e.in_tab(choices.tab, usage.known()) && e.matches(&choices.filter))
        .collect();
    let last = |e: &Entry<'_>| e.stats.map_or(i64::MIN, |stats| stats.last_called_at.0);
    shown.sort_by(|a, b| {
        match choices.sort {
            SkillLibrarySort::MostCalled => b.calls().cmp(&a.calls()),
            SkillLibrarySort::LastCalled => last(b).cmp(&last(a)),
            SkillLibrarySort::Name => std::cmp::Ordering::Equal,
        }
        .then_with(|| a.skill.name.cmp(&b.skill.name))
    });
    match choices.group_by {
        SkillLibraryGroupBy::None => vec![("Skills", "", shown)],
        SkillLibraryGroupBy::Source => SOURCES
            .into_iter()
            .map(|(source, label, hint)| {
                let (rows, rest) = std::mem::take(&mut shown)
                    .into_iter()
                    .partition(|e| source_of(e.skill) == source);
                shown = rest;
                (label, hint, rows)
            })
            .collect(),
    }
    .into_iter()
    .filter(|(_, _, rows)| !rows.is_empty())
    .collect()
}

/// How many skills are worth a look, whatever the tab and the filter.
pub(super) fn worth_a_look(screen: &SkillLibraryScreen) -> usize {
    let usage = usage_state(screen);
    let none = Catalog::default();
    entries(screen, &usage, &none)
        .iter()
        .filter(|e| e.attention().is_some())
        .count()
}

fn attention_rows(entries: &[Entry<'_>], catalog: &Catalog) -> Vec<SkillAttentionView> {
    let mut rows: Vec<SkillAttentionView> = entries
        .iter()
        .filter_map(|e| {
            let stats = e.stats?;
            let (count, what, tone) = match e.attention()? {
                Attention::Errors => (stats.outcomes.error, "ended in an error", Tone::Danger),
                Attention::Abandoned => (stats.outcomes.abandoned, "were abandoned", Tone::Warning),
            };
            Some(SkillAttentionView {
                name: e.skill.name.clone(),
                reason: format!("{count} of {} calls {what}", stats.calls),
                tone,
            })
        })
        .collect();
    rows.sort_by_key(|row| row.tone != Tone::Danger);
    rows.extend(
        entries
            .iter()
            .filter(|e| e.skill.differs && !e.skill.hidden_globally && e.attention().is_none())
            .map(|e| SkillAttentionView {
                name: e.skill.name.clone(),
                reason: differ_label(e.skill, catalog),
                tone: Tone::Neutral,
            }),
    );
    rows
}

/// "85% succeeded"; `None` when no call reported an outcome.
fn succeeded(counts: &SkillOutcomeCounts) -> Option<String> {
    (counts.total() > counts.none).then(|| {
        format!(
            "{} succeeded",
            percent(share(counts.success, counts.total()))
        )
    })
}

fn inspector(
    screen: &SkillLibraryScreen,
    usage: &UsageState<'_>,
    entries: &[Entry<'_>],
    catalog: &Catalog,
    now: i64,
) -> SkillLibraryInspectorView {
    let mut outcomes = SkillOutcomeCounts::default();
    let mut paths = SkillPathCounts::default();
    let mut by_agent: BTreeMap<&str, u64> = BTreeMap::new();
    for stats in entries.iter().filter_map(|e| e.stats) {
        outcomes += stats.outcomes;
        paths.tool += stats.paths.tool;
        paths.command += stats.paths.command;
        paths.subagent += stats.paths.subagent;
        for agent in &stats.agents {
            *by_agent.entry(agent.agent.as_str()).or_default() += agent.calls;
        }
    }
    let mut agents: Vec<SkillAgentCountView> = by_agent
        .into_iter()
        .map(|(agent, calls)| SkillAgentCountView {
            agent: agent_badge(agent),
            count: clamp(calls),
        })
        .collect();
    agents.sort_by_key(|agent| std::cmp::Reverse(agent.count));
    let calls: u64 = entries.iter().map(Entry::calls).sum();
    let called = entries.iter().filter(|e| e.calls() > 0).count();
    let days = screen.choices.range.days();
    // Before the catalog, there is nothing to join the usage to.
    let known = usage.known() && screen.catalog.value.is_some();
    SkillLibraryInspectorView {
        calls_heading: format!("Calls, last {days} days"),
        calls: known.then(|| calls.to_string()),
        succeeded: succeeded(&outcomes),
        detail: known.then(|| {
            let total = entries.len();
            let noun = if total == 1 { "skill" } else { "skills" };
            format!("{called} of {total} {noun} called")
        }),
        message: match usage {
            UsageState::Loading => Some("Reading usage\u{2026}".to_owned()),
            UsageState::Failed => Some(USAGE_FAILED.to_owned()),
            UsageState::Known(_) if known && calls == 0 => {
                Some(format!("No calls in the last {days} days"))
            }
            UsageState::Known(_) => None,
        },
        outcomes_heading: "How they ended".to_owned(),
        outcome_bar: (calls > 0).then(|| outcome_bar(&outcomes)),
        outcome_bar_label: outcome_label(&outcomes),
        outcomes: if calls > 0 {
            outcome_rows(&outcomes)
        } else {
            Vec::new()
        },
        paths_heading: "How they were called".to_owned(),
        paths: if calls > 0 {
            path_rows(&paths, "You typed the command")
        } else {
            Vec::new()
        },
        agents,
        attention_heading: "Worth a look".to_owned(),
        attention: attention_rows(entries, catalog),
        notes: screen.notes(now),
    }
}

impl SkillLibraryScreen {
    /// The names of the skills the list shows, in the order it draws them: what a page's previous
    /// and next step along.
    pub(crate) fn ordered_names(&self, catalog: &Catalog) -> Vec<String> {
        let usage = usage_state(self);
        let all = entries(self, &usage, catalog);
        grouped(self, &usage, all)
            .into_iter()
            .flat_map(|(_, _, rows)| rows)
            .map(|e| e.skill.name.clone())
            .collect()
    }

    fn empty_message(&self, usage: &UsageState<'_>) -> Option<String> {
        let choices = &self.choices;
        let Some(catalog) = &self.catalog.value else {
            // The banner says why there is none; offline, the header does.
            return (self.catalog.error.is_none()).then(|| "Reading skills\u{2026}".to_owned());
        };
        Some(if catalog.skills.is_empty() {
            "No skills found".to_owned()
        } else if choices.tab.needs_usage() && matches!(usage, UsageState::Failed) {
            USAGE_FAILED.to_owned()
        } else if choices.tab.needs_usage() && !usage.known() {
            "Reading usage\u{2026}".to_owned()
        } else if !choices.filter.trim().is_empty() {
            format!(
                "No skill matches \u{201c}{}\u{201d}.",
                choices.filter.trim()
            )
        } else {
            match choices.tab {
                SkillLibraryTab::All | SkillLibraryTab::Called => {
                    format!("No calls in the last {} days", choices.range.days())
                }
                SkillLibraryTab::NeverCalled => "Every skill was called.".to_owned(),
                SkillLibraryTab::WorthALook => "Nothing is worth a look.".to_owned(),
                SkillLibraryTab::Hidden => "No skill is hidden.".to_owned(),
            }
        })
    }

    /// The Skills list. `catalog` names the repositories; `now` is the clock, in ms.
    pub(crate) fn list_view(&self, catalog: &Catalog, now: i64) -> SkillLibraryView {
        let usage = usage_state(self);
        let all = entries(self, &usage, catalog);
        let choices = &self.choices;
        let tabs = SkillLibraryTab::ALL
            .into_iter()
            .map(|tab| SkillLibraryTabView {
                tab,
                label: tab.label().to_owned(),
                count: (self.catalog.value.is_some() && (usage.known() || !tab.needs_usage()))
                    .then(|| len(all.iter().filter(|e| e.in_tab(tab, true)).count())),
                tone: tab.tone(),
                selected: tab == choices.tab,
            })
            .collect();
        let inspector = inspector(self, &usage, &all, catalog, now);
        let footer = {
            let sources = SOURCES
                .iter()
                .filter(|(source, ..)| all.iter().any(|e| source_of(e.skill) == *source))
                .count();
            let repositories: BTreeSet<_> =
                all.iter().flat_map(|e| &e.skill.repository_ids).collect();
            [
                count_of(len(all.len()), "skill", "skills"),
                count_of(len(sources), "source", "sources"),
                count_of(len(repositories.len()), "repository", "repositories"),
            ]
            .join(" \u{b7} ")
        };
        let groups: Vec<SkillLibraryGroupView> = grouped(self, &usage, all)
            .into_iter()
            .map(|(label, hint, rows)| SkillLibraryGroupView {
                label: label.to_owned(),
                show_header: choices.group_by != SkillLibraryGroupBy::None,
                count: len(rows.len()),
                path_hint: hint.to_owned(),
                rows: rows
                    .iter()
                    .map(|e| e.row(&usage, self.online, now))
                    .collect(),
            })
            .collect();
        SkillLibraryView {
            range: choices.range,
            ranges: self.ranges(),
            tab: choices.tab,
            tabs,
            filter: choices.filter.clone(),
            filter_label: "Filter skills".to_owned(),
            filter_placeholder: "Filter by name, description or repository".to_owned(),
            group_by: choices.group_by,
            group_label: "Group".to_owned(),
            group_choices: SkillLibraryGroupBy::ALL
                .into_iter()
                .map(|group_by| SkillLibraryGroupChoiceView {
                    group_by,
                    label: group_by.label().to_owned(),
                    selected: group_by == choices.group_by,
                })
                .collect(),
            sort: choices.sort,
            sort_label: "Sort".to_owned(),
            sort_choices: SkillLibrarySort::ALL
                .into_iter()
                .map(|sort| SkillLibrarySortChoiceView {
                    sort,
                    label: sort.label().to_owned(),
                    selected: sort == choices.sort,
                })
                .collect(),
            empty_message: if groups.is_empty() {
                self.empty_message(&usage)
            } else {
                None
            },
            groups,
            banner_tone: if self.catalog.error.is_some() {
                Tone::Danger
            } else {
                Tone::Neutral
            },
            banner: self.catalog.error.clone(),
            loading: self.catalog.loading || self.usage.loading,
            stale: !self.online,
            inspector,
            key_hints: [
                ("J K", "move"),
                ("\u{21b5}", "open"),
                ("H", "hide or show"),
                ("O", "open in editor"),
            ]
            .into_iter()
            .map(|(keys, label)| RepositoryKeyHintView {
                keys: keys.to_owned(),
                label: label.to_owned(),
            })
            .collect(),
            footer,
        }
    }
}
