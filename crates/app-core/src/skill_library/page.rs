//! A skill's page: its header, the Activity tab (tiles, calls per day, recent calls), the SKILL.md
//! and Files tabs, and the inspector.

use ot_charts::{ProportionBar, percent};
use ot_client::domain::{
    SkillCallEntry, SkillCallPath, SkillOutcome, SkillUsageDay, SkillUsageStats,
};
use ot_client::{CatalogSkill, SkillSource};

use super::list::{
    agent_badge, compact_ago, differ_label, outcome_bar, outcome_label, outcome_rows, path_rows,
    plugin_of, source_of, state_label,
};
use super::{
    OUTCOMES, SkillAgentBadgeView, SkillCountView, SkillLibraryInput, SkillLibraryScreen,
    SkillRangeChoiceView, clamp, len, share,
};
use crate::Tab;
use crate::app::Intent;
use crate::catalog::Catalog;
use crate::common::{OFFLINE_REASON, Tone, count_of};
use crate::properties::PropertyRowView;
use crate::remote::owner_of;
use crate::repository_skills::SkillReaderView;
use crate::route_toolbar::{BreadcrumbView, CrumbView, RouteToolbarView, ToolbarActionView};
use crate::scheduled::relative_time;
use crate::stepper::StepperView;

/// One of the page's tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SkillPageTab {
    #[default]
    Activity,
    SkillMd,
    Files,
}

impl SkillPageTab {
    /// The tabs in the order they are drawn.
    pub const ALL: [Self; 3] = [Self::Activity, Self::SkillMd, Self::Files];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Activity => "Activity",
            Self::SkillMd => "SKILL.md",
            Self::Files => "Files",
        }
    }
}

/// One tab of the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillPageTabView {
    /// What `SetPageTab` takes.
    pub tab: SkillPageTab,
    pub label: String,
    /// The number of files, on Files.
    pub count: Option<u32>,
    pub selected: bool,
}

/// One item of the header's meta line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillPageMetaView {
    pub text: String,
    pub tone: Tone,
}

/// One of the four tiles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillTileView {
    /// `calls`, `succeeded`, `sessions` or `lastCalled`.
    pub key: String,
    pub label: String,
    /// "92%"; "—" when not known.
    pub value: String,
    /// "196 of 212".
    pub detail: Option<String>,
    pub tone: Tone,
}

/// One outcome in the chart's legend, with its total.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillLegendView {
    /// As on the bars' segments.
    pub key: String,
    pub label: String,
    pub count: u32,
    pub tone: Tone,
}

/// One part of a day's bar, as fractions of the chart's height.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillDaySegmentView {
    /// `success`, `error`, `abandoned` or `none`.
    pub key: String,
    /// Where it starts above the baseline, `0..=1`.
    pub offset: f64,
    /// `0..=1`.
    pub height: f64,
}

/// One day's bar.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillDayBarView {
    /// "Dec 3".
    pub label: String,
    pub calls: u32,
    /// From the bottom: success, no outcome, abandoned, error; zero ones left out. Empty on a day
    /// with no calls, which draws a thin baseline stub.
    pub segments: Vec<SkillDaySegmentView>,
}

/// Calls per day, by outcome.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillChartView {
    /// "Calls per day".
    pub title: String,
    pub legend: Vec<SkillLegendView>,
    /// Oldest first.
    pub days: Vec<SkillDayBarView>,
    /// The first, middle and last date.
    pub axis_labels: Vec<String>,
    /// "212 calls over 30 days, busiest day 18 calls on December 3".
    pub label: String,
    /// Shown in place of the bars: loading, failed, or no calls.
    pub message: Option<String>,
}

/// One recent call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillCallRowView {
    pub id: String,
    /// `success`, `error`, `abandoned` or `none`.
    pub outcome: String,
    /// "Success", "No outcome".
    pub outcome_label: String,
    pub outcome_tone: Tone,
    /// The plan's or the thread's title, or "Session 4f1c2a90".
    pub title: String,
    /// What the row opens: the plan's run or the thread; `None` for a session apex did not start.
    pub open: Option<Intent>,
    /// The repository's name.
    pub repository: Option<String>,
    pub agent: SkillAgentBadgeView,
    /// "The agent picked it", "Inside a subagent", "You typed /ot-plans".
    pub path_label: String,
    /// "4 m".
    pub called: String,
}

/// The Activity tab.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillActivityView {
    /// Calls, Succeeded, Sessions and Last called.
    pub tiles: Vec<SkillTileView>,
    pub chart: SkillChartView,
    /// "Recent calls".
    pub calls_heading: String,
    /// The newest calls in the range, newest first.
    pub calls: Vec<SkillCallRowView>,
    /// Why there are none: loading, failed, or no calls.
    pub calls_message: Option<String>,
    /// Where the numbers come from, and how far back they go.
    pub notes: Vec<String>,
}

/// One place the skill loads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillLocationView {
    /// "OpenThrottle / apex", "Every repository".
    pub label: String,
    /// Whether runs there load it.
    pub shown: bool,
    /// "Shown" or "Hidden".
    pub state_label: String,
}

/// One agent's calls.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillAgentUsageView {
    pub agent: SkillAgentBadgeView,
    pub calls: u32,
    /// "81%".
    pub share_label: String,
    /// As a list row's.
    pub bar: ProportionBar,
    pub bar_label: String,
}

/// One of the skill's files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillFileView {
    pub path: String,
    /// "118 lines"; empty for a file that is not text.
    pub detail: String,
}

/// The page's inspector.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillPageInspectorView {
    /// "Where it loads".
    pub locations_heading: String,
    /// The two-way switch's labels: "Shown" and "Hidden everywhere". It sends `SetHidden`.
    pub shown_label: String,
    pub hidden_label: String,
    pub can_hide: bool,
    /// Why not: offline, or a name that cannot be hidden.
    pub hide_disabled_reason: Option<String>,
    pub locations: Vec<SkillLocationView>,
    /// "The copies in apex and monorepo differ".
    pub differ_note: Option<String>,
    pub agents_heading: String,
    /// Most calls first.
    pub agents: Vec<SkillAgentUsageView>,
    pub paths_heading: String,
    pub paths: Vec<SkillCountView>,
    pub files_heading: String,
    pub files: Vec<SkillFileView>,
    /// "Showing the first 200 files.", when there are more.
    pub files_note: Option<String>,
    pub keys: Vec<PropertyRowView>,
}

/// A skill's page, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillPageView {
    pub name: String,
    pub description: Option<String>,
    pub hidden: bool,
    /// "Shown to agents" or "Hidden in Settings"; empty until the skill is known.
    pub state_label: String,
    pub state_tone: Tone,
    /// "In 2 repositories", "Invoked as /ot-plans", "3 files", "The 2 copies differ".
    pub meta: Vec<SkillPageMetaView>,
    /// Why there is no skill to draw: still reading, or no longer on this Mac.
    pub empty_message: Option<String>,
    pub tab: SkillPageTab,
    pub tabs: Vec<SkillPageTabView>,
    pub ranges: Vec<SkillRangeChoiceView>,
    pub activity: SkillActivityView,
    /// The SKILL.md and Files tabs; `None` on Activity.
    pub reader: Option<SkillReaderView>,
    /// Why one of those tabs has nothing to read.
    pub reader_message: Option<String>,
    pub inspector: SkillPageInspectorView,
    /// "1 of 14" in the list's order.
    pub stepper: Option<StepperView>,
    pub toolbar: RouteToolbarView,
    pub stale: bool,
}

const NONE: &str = "\u{2014}";

/// "December 3" for the daemon's "Dec 3".
fn long_day(label: &str) -> String {
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    match label.split_once(' ') {
        Some((month, day)) if !month.is_empty() => MONTHS
            .iter()
            .find(|long| long.starts_with(month))
            .map_or_else(|| label.to_owned(), |long| format!("{long} {day}")),
        _ => label.to_owned(),
    }
}

fn day_bar(day: &SkillUsageDay, most: u64) -> SkillDayBarView {
    let counts = &day.outcomes;
    let mut offset = 0.0;
    let segments = [
        ("success", counts.success),
        ("none", counts.none),
        ("abandoned", counts.abandoned),
        ("error", counts.error),
    ]
    .into_iter()
    .filter(|(_, value)| *value > 0)
    .map(|(key, value)| {
        let height = share(value, most);
        let segment = SkillDaySegmentView {
            key: key.to_owned(),
            offset,
            height,
        };
        offset += height;
        segment
    })
    .collect();
    SkillDayBarView {
        label: day.label.clone(),
        calls: clamp(day.calls),
        segments,
    }
}

/// The first, middle and last day's label.
fn axis_labels(days: &[SkillUsageDay]) -> Vec<String> {
    let mut at = vec![0, days.len() / 2, days.len().saturating_sub(1)];
    at.dedup();
    at.into_iter()
        .filter_map(|index| days.get(index))
        .map(|day| day.label.clone())
        .collect()
}

fn calls_of(n: u64) -> String {
    count_of(clamp(n), "call", "calls")
}

fn tiles(stats: Option<&SkillUsageStats>, known: bool, now: i64) -> Vec<SkillTileView> {
    let tile =
        |key: &str, label: &str, value: String, detail: Option<String>, tone| SkillTileView {
            key: key.to_owned(),
            label: label.to_owned(),
            value,
            detail,
            tone,
        };
    let number = |value: Option<u64>| match value {
        Some(value) => value.to_string(),
        None if known => "0".to_owned(),
        None => NONE.to_owned(),
    };
    let (succeeded, detail, tone) = match stats {
        Some(stats) if stats.calls > stats.outcomes.none => (
            percent(share(stats.outcomes.success, stats.calls)),
            Some(format!("{} of {}", stats.outcomes.success, stats.calls)),
            Tone::Success,
        ),
        Some(_) => (
            NONE.to_owned(),
            Some("No outcome reported".to_owned()),
            Tone::Neutral,
        ),
        None => (NONE.to_owned(), None, Tone::Neutral),
    };
    let last = match stats {
        Some(stats) => relative_time(now, stats.last_called_at.0.min(now - 1)),
        None if known => "Never".to_owned(),
        None => NONE.to_owned(),
    };
    let calls = number(stats.map(|s| s.calls));
    let sessions = number(stats.map(|s| s.sessions));
    vec![
        tile("calls", "Calls", calls, None, Tone::Neutral),
        tile("succeeded", "Succeeded", succeeded, detail, tone),
        tile("sessions", "Sessions", sessions, None, Tone::Neutral),
        tile("lastCalled", "Last called", last, None, Tone::Neutral),
    ]
}

fn call_row(call: &SkillCallEntry, skill: &str, now: i64) -> SkillCallRowView {
    let key = match call.outcome {
        Some(SkillOutcome::Success) => "success",
        Some(SkillOutcome::Error) => "error",
        Some(SkillOutcome::Abandoned) => "abandoned",
        None => "none",
    };
    let (label, tone) = OUTCOMES
        .iter()
        .find(|(k, ..)| *k == key)
        .map_or(("", Tone::Neutral), |(_, label, tone)| (*label, *tone));
    let (title, open) = match (&call.run, &call.chat) {
        (Some(run), _) => (
            run.plan_title.clone(),
            Some(Intent::OpenRun {
                plan_id: run.plan_id.to_string(),
                run_id: Some(run.id.to_string()),
            }),
        ),
        (None, Some(chat)) => (
            chat.title.clone(),
            Some(Intent::OpenChat {
                chat_id: Some(chat.id.to_string()),
            }),
        ),
        (None, None) => {
            let short: String = call.session_id.chars().take(8).collect();
            (format!("Session {short}"), None)
        }
    };
    SkillCallRowView {
        id: call.id.to_string(),
        outcome: key.to_owned(),
        outcome_label: label.to_owned(),
        outcome_tone: tone,
        title,
        open,
        repository: call.repository.as_ref().and_then(|repository| {
            repository.name.clone().or_else(|| {
                let last = repository.remote.trim_end_matches('/').rsplit('/').next()?;
                Some(last.trim_end_matches(".git").to_owned())
            })
        }),
        agent: agent_badge(&call.agent),
        path_label: match call.path {
            SkillCallPath::Tool => "The agent picked it".to_owned(),
            SkillCallPath::Command => format!("You typed /{skill}"),
            SkillCallPath::Subagent => "Inside a subagent".to_owned(),
        },
        called: compact_ago(now, call.called_at.0),
    }
}

fn locations(skill: &CatalogSkill, catalog: &Catalog) -> Vec<SkillLocationView> {
    let row = |label: String, hidden: bool| SkillLocationView {
        label,
        shown: !hidden,
        state_label: if hidden { "Hidden" } else { "Shown" }.to_owned(),
    };
    let mut rows = Vec::new();
    // A copy of the user's own, which every repository's runs find.
    let everywhere = skill
        .copies
        .iter()
        .any(|c| c.source == SkillSource::Mac || c.repository_id.is_none());
    if everywhere {
        rows.push(row("Every repository".to_owned(), skill.hidden_globally));
    }
    let overridden = |id| {
        skill
            .repository_overrides
            .iter()
            .find(|o| o.repository_id == id)
            .map(|o| o.hidden)
    };
    let mut ids: Vec<_> = skill
        .copies
        .iter()
        .filter_map(|c| c.repository_id)
        .collect();
    ids.extend(skill.repository_overrides.iter().map(|o| o.repository_id));
    let mut seen = Vec::new();
    for id in ids {
        if seen.contains(&id) {
            continue;
        }
        seen.push(id);
        let Some(repository) = catalog.repository(id) else {
            continue;
        };
        let owner = repository.remote_url.as_deref().and_then(owner_of);
        rows.push(row(
            owner.map_or_else(
                || repository.name.clone(),
                |owner| format!("{owner} / {}", repository.name),
            ),
            overridden(id).unwrap_or(skill.hidden_globally),
        ));
    }
    rows
}

fn meta(skill: &CatalogSkill) -> Vec<SkillPageMetaView> {
    let item = |text: String, tone| SkillPageMetaView { text, tone };
    let place = match source_of(skill) {
        SkillSource::Repository => format!(
            "In {}",
            count_of(
                len(skill.repository_ids.len()),
                "repository",
                "repositories"
            )
        ),
        SkillSource::Mac => "On this Mac".to_owned(),
        SkillSource::Plugin => {
            format!(
                "From the {} plugin",
                plugin_of(skill).unwrap_or("installed")
            )
        }
    };
    let mut items = vec![
        item(place, Tone::Neutral),
        item(format!("Invoked as /{}", skill.name), Tone::Neutral),
    ];
    if let Some(copy) = skill.copies.first() {
        items.push(item(
            count_of(len(copy.files.len()), "file", "files"),
            Tone::Neutral,
        ));
    }
    if skill.differs {
        items.push(item(
            format!("The {} copies differ", skill.copies.len()),
            Tone::Warning,
        ));
    }
    items
}

impl SkillLibraryScreen {
    /// What the range says of the page's skill: the page's own read, or until it answers the
    /// list's. `None` when nothing called it, or neither is known.
    fn page_stats(&self, name: &str) -> Option<&SkillUsageStats> {
        let stats = match self.detail.good() {
            Some(detail) => detail.stats.as_ref(),
            None => self
                .usage
                .good()
                .and_then(|usage| usage.skills.iter().find(|stats| stats.skill == name)),
        };
        stats.filter(|stats| stats.calls > 0)
    }

    fn chart(&self, stats: Option<&SkillUsageStats>) -> SkillChartView {
        let range_days = self.choices.range.days();
        let days = self
            .detail
            .good()
            .map_or(&[][..], |detail| detail.daily.as_slice());
        let busiest = days
            .iter()
            .rev()
            .max_by_key(|day| day.calls)
            .filter(|day| day.calls > 0);
        let most = busiest.map_or(0, |day| day.calls);
        let total: u64 = days.iter().map(|day| day.calls).sum();
        let message = if self.detail.error.is_some() {
            Some("Usage could not be read".to_owned())
        } else if self.detail.value.is_none() {
            Some("Reading usage\u{2026}".to_owned())
        } else if most == 0 {
            Some(format!("No calls in the last {range_days} days"))
        } else {
            None
        };
        SkillChartView {
            title: "Calls per day".to_owned(),
            legend: stats.map_or_else(Vec::new, |stats| {
                outcome_rows(&stats.outcomes)
                    .into_iter()
                    .map(|row| SkillLegendView {
                        key: row.key,
                        label: row.label,
                        count: row.count,
                        tone: row.tone,
                    })
                    .collect()
            }),
            days: days.iter().map(|day| day_bar(day, most)).collect(),
            axis_labels: axis_labels(days),
            label: busiest.map_or_else(
                || message.clone().unwrap_or_default(),
                |day| {
                    format!(
                        "{} over {range_days} days, busiest day {} on {}",
                        calls_of(total),
                        calls_of(day.calls),
                        long_day(&day.label)
                    )
                },
            ),
            message,
        }
    }

    fn activity(&self, name: &str, now: i64) -> SkillActivityView {
        let stats = self.page_stats(name);
        let known = self.detail.good().is_some() || self.usage.good().is_some();
        let calls: Vec<SkillCallRowView> = self
            .calls
            .good()
            .into_iter()
            .flatten()
            .map(|call| call_row(call, name, now))
            .collect();
        let calls_message = if self.calls.error.is_some() {
            Some("The calls could not be read".to_owned())
        } else if self.calls.value.is_none() {
            Some("Reading calls\u{2026}".to_owned())
        } else if calls.is_empty() {
            Some(format!(
                "No calls in the last {} days",
                self.choices.range.days()
            ))
        } else {
            None
        };
        SkillActivityView {
            tiles: tiles(stats, known, now),
            chart: self.chart(stats),
            calls_heading: "Recent calls".to_owned(),
            calls,
            calls_message,
            notes: self.notes(now),
        }
    }

    fn page_inspector(
        &self,
        name: &str,
        skill: Option<&CatalogSkill>,
        catalog: &Catalog,
    ) -> SkillPageInspectorView {
        let stats = self.page_stats(name);
        let copy = skill.and_then(|skill| skill.copies.first());
        let valid = skill.is_some_and(|skill| skill.valid_name);
        let hide_disabled_reason = if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if skill.is_some() && !valid {
            Some("Its name is not a valid skill name, so it cannot be hidden".to_owned())
        } else {
            None
        };
        SkillPageInspectorView {
            locations_heading: "Where it loads".to_owned(),
            shown_label: "Shown".to_owned(),
            hidden_label: "Hidden everywhere".to_owned(),
            can_hide: self.online && valid,
            hide_disabled_reason,
            locations: skill.map_or_else(Vec::new, |skill| locations(skill, catalog)),
            differ_note: skill
                .filter(|skill| skill.differs)
                .map(|skill| differ_label(skill, catalog)),
            agents_heading: "By agent".to_owned(),
            agents: stats.map_or_else(Vec::new, |stats| {
                stats
                    .agents
                    .iter()
                    .map(|usage| SkillAgentUsageView {
                        agent: agent_badge(&usage.agent),
                        calls: clamp(usage.calls),
                        share_label: percent(share(usage.calls, stats.calls)),
                        bar: outcome_bar(&usage.outcomes),
                        bar_label: outcome_label(&usage.outcomes),
                    })
                    .collect()
            }),
            paths_heading: "How it was called".to_owned(),
            paths: stats.map_or_else(Vec::new, |stats| {
                path_rows(&stats.paths, &format!("You typed /{name}"))
            }),
            files_heading: "Files".to_owned(),
            files: copy.map_or_else(Vec::new, |copy| {
                copy.files
                    .iter()
                    .map(|file| SkillFileView {
                        path: file.path.clone(),
                        detail: file
                            .lines
                            .map_or_else(String::new, |n| count_of(n, "line", "lines")),
                    })
                    .collect()
            }),
            files_note: copy
                .filter(|copy| copy.truncated)
                .map(|copy| format!("Showing the first {} files.", copy.files.len())),
            keys: vec![
                PropertyRowView::shortcut("Previous / next skill", "K / J"),
                PropertyRowView::shortcut("Hide or show", "H"),
                PropertyRowView::shortcut("Open in editor", "O"),
            ],
        }
    }

    fn page_toolbar(
        name: &str,
        skill: Option<&CatalogSkill>,
        stepper: Option<&StepperView>,
    ) -> RouteToolbarView {
        let action = |label: &str, input: SkillLibraryInput| {
            let action = ToolbarActionView::new(label, Intent::SkillLibrary { input });
            if skill.is_some() {
                action
            } else {
                action.disabled("This skill is not on this Mac")
            }
        };
        RouteToolbarView {
            breadcrumb: Some(BreadcrumbView::new(
                vec![CrumbView::new(
                    "Skills",
                    Intent::OpenTab { tab: Tab::Skills },
                )],
                name,
            )),
            stepper: stepper.filter(|s| s.can_step()).map(|s| {
                s.toolbar("skill", |direction| Intent::SkillLibrary {
                    input: SkillLibraryInput::Step { direction },
                })
            }),
            secondary: vec![
                action(
                    "Reveal in Finder",
                    SkillLibraryInput::RevealInFinder {
                        name: name.to_owned(),
                    },
                ),
                action(
                    "Open in editor",
                    SkillLibraryInput::OpenInEditor {
                        name: name.to_owned(),
                    },
                ),
            ],
            ..RouteToolbarView::default()
        }
    }

    /// The page of `name`. `catalog` names the repositories; `now` is the clock, in ms.
    pub(crate) fn page_view(&self, name: &str, catalog: &Catalog, now: i64) -> SkillPageView {
        let skill = self.skill(name);
        let hidden = skill.is_some_and(|skill| skill.hidden_globally);
        let tab = self.page_tab;
        let reader = self
            .page
            .as_ref()
            .filter(|page| page.name == name && tab != SkillPageTab::Activity)
            .and_then(|page| page.reader.as_ref())
            .and_then(|reader| {
                let mut view = reader.reader_view()?;
                // The reader says where a repository's skill was read; this one is not from one.
                if skill.is_some_and(|s| source_of(s) != SkillSource::Repository) {
                    view.content.header = view
                        .content
                        .header
                        .replace(" \u{b7} read from the primary checkout", "");
                }
                Some(view)
            });
        let empty_message = if skill.is_some() {
            None
        } else if let Some(error) = &self.catalog.error {
            Some(error.clone())
        } else if self.catalog.value.is_none() || self.catalog.loading {
            Some("Reading skills\u{2026}".to_owned())
        } else {
            Some("This skill is no longer on this Mac".to_owned())
        };
        let names = self.ordered_names(catalog);
        let stepper = names
            .iter()
            .position(|n| n == name)
            .and_then(|at| StepperView::around(&names, at, "K", "J"));
        SkillPageView {
            name: name.to_owned(),
            description: skill.and_then(|skill| skill.description.clone()),
            hidden,
            state_label: if skill.is_some() {
                state_label(hidden).to_owned()
            } else {
                String::new()
            },
            state_tone: if skill.is_some() && !hidden {
                Tone::Success
            } else {
                Tone::Neutral
            },
            meta: skill.map_or_else(Vec::new, meta),
            tab,
            tabs: SkillPageTab::ALL
                .into_iter()
                .map(|t| SkillPageTabView {
                    tab: t,
                    label: t.label().to_owned(),
                    count: skill
                        .and_then(|skill| skill.copies.first())
                        .filter(|_| t == SkillPageTab::Files)
                        .map(|copy| len(copy.files.len())),
                    selected: t == tab,
                })
                .collect(),
            ranges: self.ranges(),
            activity: self.activity(name, now),
            reader_message: (tab != SkillPageTab::Activity
                && reader.is_none()
                && empty_message.is_none())
            .then(|| "Add a repository to read this skill's files".to_owned()),
            reader,
            empty_message,
            inspector: self.page_inspector(name, skill, catalog),
            toolbar: Self::page_toolbar(name, skill, stepper.as_ref()),
            stepper,
            stale: !self.online,
        }
    }
}
