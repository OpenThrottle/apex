//! A skill's page: its header, the Activity tab (tiles, calls per day, recent calls), the SKILL.md,
//! Files, Calls and Repositories tabs, and the inspector.

use ot_charts::{ProportionBar, percent};
use ot_client::domain::{
    RepositoryId, SkillCallEntry, SkillCallPath, SkillOutcome, SkillUsageDay, SkillUsageStats,
};
use ot_client::{
    CatalogSkill, SKILL_CALLS_DEFAULT, SkillCopy, SkillCopyDifference, SkillFileDifference,
    SkillSource, SkillUsageDetail,
};

use super::list::{
    agent_badge, compact_ago, differ_label, outcome_bar, outcome_label, outcome_rows, path_rows,
    place_of, plugin_of, source_of, state_label,
};
use super::{
    OUTCOMES, SkillAgentBadgeView, SkillCountView, SkillLibraryInput, SkillLibraryScreen,
    SkillRangeChoiceView, clamp, compared_files, len, share,
};
use crate::Tab;
use crate::app::Intent;
use crate::automations::relative_time;
use crate::catalog::Catalog;
use crate::chat_changes::{DiffHunkView, hunk_views};
use crate::common::{OFFLINE_REASON, Tone, count_of};
use crate::properties::PropertyRowView;
use crate::remote::owner_of;
use crate::repository_skills::SkillReaderView;
use crate::route_toolbar::{
    BreadcrumbView, CrumbView, PrimaryActionView, RouteToolbarView, ToolbarActionView,
};
use crate::stepper::StepperView;

/// One of the page's tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SkillPageTab {
    #[default]
    Activity,
    SkillMd,
    Files,
    /// Every call in the range.
    Calls,
    /// Every copy.
    Repositories,
}

impl SkillPageTab {
    /// The tabs in the order they are drawn.
    pub const ALL: [Self; 5] = [
        Self::Activity,
        Self::SkillMd,
        Self::Files,
        Self::Calls,
        Self::Repositories,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Activity => "Activity",
            Self::SkillMd => "SKILL.md",
            Self::Files => "Files",
            Self::Calls => "Calls",
            Self::Repositories => "Repositories",
        }
    }

    /// Whether it draws the skill's files.
    pub(super) const fn reads_files(self) -> bool {
        matches!(self, Self::SkillMd | Self::Files)
    }
}

/// One tab of the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillPageTabView {
    /// What `SetPageTab` takes.
    pub tab: SkillPageTab,
    pub label: String,
    /// The number of files, of calls in the range, or of copies; `None` while not known.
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
    /// "196 of 212"; under Calls, "↑ 18% on the 30 days before" when the daemon knows those.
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
    /// How its plan run ended, when the run was stopped or failed: "In a run that was stopped".
    pub note: Option<String>,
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
    /// "All 212 calls", a link that sends `SetPageTab` with `Calls`; `None` without more than one.
    pub all_calls_label: Option<String>,
    /// Where the numbers come from, and how far back they go.
    pub notes: Vec<String>,
}

/// The Calls tab: every call of the skill in the range, newest first. The list's chips do not
/// narrow it, as they narrow nothing on a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillCallsTabView {
    pub rows: Vec<SkillCallRowView>,
    /// Why there are none: loading, failed, offline, or no calls in the range.
    pub message: Option<String>,
    /// More calls than the rows: a "Show more" button, which sends `ShowMoreCalls`.
    pub show_more_label: Option<String>,
    /// Whether it does anything now.
    pub can_show_more: bool,
    /// The next page is loading: the button shows progress.
    pub loading_more: bool,
    /// What could not be read, beside the rows that were.
    pub error: Option<String>,
    /// Offline: a note above the rows, which are the last ones read.
    pub offline_label: Option<String>,
}

/// One copy of the skill, on the Repositories tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillRepositoryRowView {
    /// The copy's folder: what `RevealCopy`, `OpenCopyInEditor` and `CompareCopies` take.
    pub path: String,
    /// "OpenThrottle / apex", "On this Mac", "The docs plugin".
    pub label: String,
    /// Whether runs there load the skill.
    pub shown: bool,
    /// "Shown" or "Hidden".
    pub state_label: String,
    /// "171 calls" in the range; `None` while not known, or when the copy has no count of its own.
    pub calls: Option<String>,
    /// "14 lines behind", "Differs by 14 lines", "Newest copy", "Same as the newest copy"; `None`
    /// for an only copy.
    pub difference: Option<String>,
    pub difference_tone: Tone,
    /// It differs from the newest copy and can be compared with it now.
    pub can_compare: bool,
    /// What `SetHiddenIn` takes; `None` for a copy that is not a repository's, which has no
    /// switch of its own.
    pub repository_id: Option<String>,
    /// "Hide here" or "Show here": sends `SetHiddenIn` with `hidden` as `shown` is.
    pub toggle_label: Option<String>,
    /// Why it cannot be switched now.
    pub toggle_disabled_reason: Option<String>,
}

/// The Repositories tab: a row per copy of the skill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillRepositoriesView {
    pub rows: Vec<SkillRepositoryRowView>,
    /// "No repository carries this skill", above where it lives instead.
    pub message: Option<String>,
    /// Offline: a note above the rows, which are the last ones read.
    pub offline_label: Option<String>,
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
    /// "171 calls" in the range; `None` while not known.
    pub calls: Option<String>,
}

/// How one copy of the skill differs from the one the others are measured against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillCopyDifferenceView {
    /// The copy's folder: what `CompareCopies` takes.
    pub path: String,
    /// "monorepo's SKILL.md is 14 lines behind apex's."
    pub note: String,
    /// "Compare the copies".
    pub compare_label: String,
    /// Why it cannot be compared now; `None` when it can.
    pub compare_disabled_reason: Option<String>,
}

/// One of the files an open comparison can show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillComparedFileView {
    /// What `CompareFile` takes.
    pub path: String,
    /// "Changed", "Only in apex".
    pub label: String,
    pub selected: bool,
}

/// A copy of the skill compared with another, file by file. `CloseComparison` closes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillCompareView {
    /// "From monorepo's copy to apex's": added lines are only in the second.
    pub heading: String,
    /// `SKILL.md` first.
    pub files: Vec<SkillComparedFileView>,
    /// The file on show.
    pub file: String,
    pub additions: u32,
    pub deletions: u32,
    pub hunks: Vec<DiffHunkView>,
    /// Shown in place of the hunks: loading, failed, or nothing to draw.
    pub message: Option<String>,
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
    /// "The copies in apex and monorepo differ", when that is all that is known.
    pub differ_note: Option<String>,
    /// Each copy that differs from the reference.
    pub differences: Vec<SkillCopyDifferenceView>,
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
    pub calls: SkillCallsTabView,
    pub repositories: SkillRepositoriesView,
    /// The SKILL.md and Files tabs; `None` on another.
    pub reader: Option<SkillReaderView>,
    /// Why one of those tabs has nothing to read.
    pub reader_message: Option<String>,
    pub inspector: SkillPageInspectorView,
    /// The open comparison of two copies, over the tab.
    pub compare: Option<SkillCompareView>,
    /// "1 of 14" in the list's order.
    pub stepper: Option<StepperView>,
    pub toolbar: RouteToolbarView,
    pub stale: bool,
}

const NONE: &str = "\u{2014}";
const NOT_HERE: &str = "This skill is not on this Mac";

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

/// "↑ 18% on the 30 days before": the range's calls against those of the days before it.
fn change_label(calls: u64, before: u64, days: u32) -> Option<String> {
    let period = format!("the {days} days before");
    let percent =
        |change: u64| (change.saturating_mul(100).saturating_add(before / 2) / before).max(1);
    if calls == before {
        (calls > 0).then(|| format!("As many as {period}"))
    } else if before == 0 {
        Some(format!("None in {period}"))
    } else if calls > before {
        Some(format!("\u{2191} {}% on {period}", percent(calls - before)))
    } else {
        Some(format!("\u{2193} {}% on {period}", percent(before - calls)))
    }
}

fn tiles(
    stats: Option<&SkillUsageStats>,
    known: bool,
    change: Option<String>,
    now: i64,
) -> Vec<SkillTileView> {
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
        tile("calls", "Calls", calls, change, Tone::Neutral),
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
        note: call.note.clone(),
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

/// Whether runs in `repository` do not load the skill.
fn hidden_in(skill: &CatalogSkill, repository: RepositoryId) -> bool {
    skill
        .repository_overrides
        .iter()
        .find(|o| o.repository_id == repository)
        .map_or(skill.hidden_globally, |o| o.hidden)
}

/// "OpenThrottle / apex", whether the repository is named `apex` or `OpenThrottle/apex`.
pub(super) fn repository_label(id: RepositoryId, catalog: &Catalog) -> Option<String> {
    let repository = catalog.repository(id)?;
    let owner = repository.remote_url.as_deref().and_then(owner_of);
    Some(owner.map_or_else(
        || repository.name.clone(),
        |owner| {
            let name = match repository.name.split_once('/') {
                Some((named, rest)) if named.trim().eq_ignore_ascii_case(&owner) => rest.trim(),
                _ => repository.name.as_str(),
            };
            format!("{owner} / {name}")
        },
    ))
}

fn total_calls(detail: &SkillUsageDetail) -> u64 {
    detail.stats.as_ref().map_or(0, |stats| stats.calls)
}

/// The calls in one repository; `None` from an otd that predates the split and sends none of it.
fn calls_in(detail: &SkillUsageDetail, id: RepositoryId) -> Option<u64> {
    if detail.repositories.is_empty() && total_calls(detail) != 0 {
        return None;
    }
    let found = detail
        .repositories
        .iter()
        .find(|usage| usage.repository.as_ref().is_some_and(|r| r.id == id));
    Some(found.map_or(0, |usage| usage.calls))
}

/// How the copy at `path` compares with the newest one, on its row.
fn copy_standing(skill: &CatalogSkill, path: &str) -> Option<(String, Tone)> {
    if skill.copies.len() < 2 {
        return None;
    }
    let Some(differences) = &skill.differences else {
        let (label, tone) = if skill.differs {
            ("The copies differ", Tone::Warning)
        } else {
            ("The copies match", Tone::Neutral)
        };
        return Some((label.to_owned(), tone));
    };
    if differences.reference == path {
        return Some(("Newest copy".to_owned(), Tone::Neutral));
    }
    let copy = differences.copies.iter().find(|copy| copy.path == path)?;
    let files = compared_files(copy);
    if files.is_empty() {
        return Some(("Same as the newest copy".to_owned(), Tone::Neutral));
    }
    let label = match copy.skill_file {
        Some(difference) => {
            let lines = count_of(difference.lines, "line", "lines");
            if copy.older {
                format!("{lines} behind")
            } else {
                format!("Differs by {lines}")
            }
        }
        None => format!("Differs in {}", count_of(len(files.len()), "file", "files")),
    };
    Some((label, Tone::Warning))
}

/// `detail` counts the calls in each.
fn locations(
    skill: &CatalogSkill,
    catalog: &Catalog,
    detail: Option<&SkillUsageDetail>,
) -> Vec<SkillLocationView> {
    let row = |label: String, hidden: bool, calls: Option<u64>| SkillLocationView {
        label,
        shown: !hidden,
        state_label: if hidden { "Hidden" } else { "Shown" }.to_owned(),
        calls: calls.map(calls_of),
    };
    let mut rows = Vec::new();
    // A copy of the user's own, which every repository's runs find.
    let everywhere = skill
        .copies
        .iter()
        .any(|c| c.source == SkillSource::Mac || c.repository_id.is_none());
    if everywhere {
        rows.push(row(
            "Every repository".to_owned(),
            skill.hidden_globally,
            detail.map(total_calls),
        ));
    }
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
        let Some(label) = repository_label(id, catalog) else {
            continue;
        };
        let calls = detail.and_then(|detail| calls_in(detail, id));
        rows.push(row(label, hidden_in(skill, id), calls));
    }
    rows
}

/// Where the copy at `path` is, in a sentence. Copies in one place are told apart by their folder.
fn copy_place(skill: &CatalogSkill, path: &str, catalog: &Catalog) -> String {
    let Some(copy) = skill.copies.iter().find(|copy| copy.path == path) else {
        return path.to_owned();
    };
    let Some(place) = place_of(copy, catalog) else {
        return path.to_owned();
    };
    let same = |other: &SkillCopy| place_of(other, catalog).as_ref() == Some(&place);
    if skill.copies.iter().filter(|other| same(other)).count() < 2 {
        return place;
    }
    // ".claude/skills" of "/Users/me/.claude/skills/ot-plans".
    let mut folders = path.trim_end_matches('/').rsplit('/').skip(1).take(2);
    match (folders.next(), folders.next()) {
        (Some(last), Some(first)) => format!("{place} ({first}/{last})"),
        _ => place,
    }
}

/// "this Mac" at the start of a sentence; a repository keeps its name as it is.
fn sentence(text: &str) -> String {
    match text.strip_prefix("th") {
        Some(rest) if text.starts_with("this Mac") || text.starts_with("the ") => {
            format!("Th{rest}")
        }
        _ => text.to_owned(),
    }
}

/// "monorepo's SKILL.md is 14 lines behind apex's.": "behind" only when the copy is older.
fn difference_note(copy: &SkillCopyDifference, place: &str, reference: &str) -> String {
    let place = sentence(place);
    match copy.skill_file {
        Some(difference) => {
            let lines = count_of(difference.lines, "line", "lines");
            if copy.older {
                format!("{place}'s SKILL.md is {lines} behind {reference}'s.")
            } else {
                format!("{place}'s SKILL.md differs from {reference}'s by {lines}.")
            }
        }
        None => format!(
            "{place}'s copy differs from {reference}'s in {}.",
            count_of(len(compared_files(copy).len()), "file", "files")
        ),
    }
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
    /// The list's usage, unless its chips narrow it: a page counts every call.
    fn list_usage(&self) -> Option<&ot_client::SkillUsageSummary> {
        self.usage.good().filter(|_| !self.choices.narrowed.any())
    }

    /// The change on the days before the range; `None` when the daemon does not know those.
    fn change(&self) -> Option<String> {
        let detail = self.detail.good()?;
        let calls = detail.stats.as_ref().map_or(0, |stats| stats.calls);
        change_label(calls, detail.previous_calls?, self.choices.range.days())
    }

    /// The repository a thread with the skill starts in: the first unarchived one that carries
    /// it, or for a skill that every repository's runs find, `current`, else any. Otherwise why
    /// none can. `can_start` says whether a thread can start in one.
    pub(crate) fn thread_repository(
        &self,
        name: &str,
        catalog: &Catalog,
        current: Option<RepositoryId>,
        can_start: impl Fn(RepositoryId) -> bool,
    ) -> Result<RepositoryId, String> {
        let Some(skill) = self.skill(name) else {
            return Err(NOT_HERE.to_owned());
        };
        if name.contains(char::is_whitespace) {
            return Err("Its name has a space, so it cannot be typed as a command".to_owned());
        }
        let everywhere = skill.copies.iter().any(|copy| copy.repository_id.is_none());
        let mut candidates = skill.repository_ids.clone();
        // A plugin that is installed for one repository.
        candidates.extend(skill.copies.iter().filter_map(|copy| copy.repository_id));
        if everywhere {
            candidates.extend(current);
            candidates.extend(catalog.repositories().iter().map(|r| r.id));
        }
        candidates.retain(|id| {
            catalog
                .repository(*id)
                .is_some_and(|r| r.archived_at.is_none())
                && can_start(*id)
        });
        if candidates.is_empty() {
            return Err(if everywhere {
                "Add a repository to start a thread in"
            } else {
                "No repository that carries it can start a thread"
            }
            .to_owned());
        }
        candidates
            .into_iter()
            .find(|id| !hidden_in(skill, *id))
            .ok_or_else(|| "It is hidden, so a thread cannot run it".to_owned())
    }

    /// What differs between the skill's copies, a sentence per copy.
    fn differences(&self, skill: &CatalogSkill, catalog: &Catalog) -> Vec<SkillCopyDifferenceView> {
        let Some(differences) = &skill.differences else {
            return Vec::new();
        };
        let reference = copy_place(skill, &differences.reference, catalog);
        differences
            .copies
            .iter()
            .filter(|copy| !compared_files(copy).is_empty())
            .map(|copy| SkillCopyDifferenceView {
                path: copy.path.clone(),
                note: difference_note(copy, &copy_place(skill, &copy.path, catalog), &reference),
                compare_label: "Compare the copies".to_owned(),
                compare_disabled_reason: (!self.online).then(|| OFFLINE_REASON.to_owned()),
            })
            .collect()
    }

    /// The open comparison.
    fn compare_view(&self, skill: &CatalogSkill, catalog: &Catalog) -> Option<SkillCompareView> {
        let page = self.page.as_ref().filter(|page| page.name == skill.name)?;
        let comparing = page.comparing.as_ref()?;
        let (differences, copy) = self.difference(&comparing.copy)?;
        let reference = copy_place(skill, &differences.reference, catalog);
        let place = copy_place(skill, &copy.path, catalog);
        let (only_reference, only_copy) =
            (format!("Only in {reference}"), format!("Only in {place}"));
        let files = [
            (&copy.differing, "Changed"),
            (&copy.missing, only_reference.as_str()),
            (&copy.extra, only_copy.as_str()),
        ]
        .into_iter()
        .flat_map(|(files, label)| files.iter().map(move |file| (file, label)))
        .map(|(file, label)| SkillComparedFileView {
            path: file.clone(),
            label: label.to_owned(),
            selected: *file == comparing.file,
        })
        .collect();
        let mut view = SkillCompareView {
            heading: format!("From {place}'s copy to {reference}'s"),
            files,
            file: comparing.file.clone(),
            additions: 0,
            deletions: 0,
            hunks: Vec::new(),
            message: None,
        };
        let message = match self.comparison.good().map(|answer| &answer.difference) {
            Some(SkillFileDifference::Lines {
                additions,
                deletions,
                hunks,
            }) => {
                view.additions = *additions;
                view.deletions = *deletions;
                view.hunks = hunk_views(hunks, None);
                None
            }
            Some(SkillFileDifference::Same) => Some("This file is the same in both now"),
            Some(SkillFileDifference::TooLarge) => Some("This file is too large to compare"),
            Some(SkillFileDifference::NotPreviewable) => {
                Some("This file is not text, so it cannot be compared")
            }
            None if self.comparison.error.is_some() => Some("The copies could not be compared"),
            None if !self.online => Some(OFFLINE_REASON),
            None => Some("Comparing the copies\u{2026}"),
        };
        view.message = message.map(str::to_owned);
        Some(view)
    }

    /// What the range says of the page's skill: the page's own read, or until it answers the
    /// list's. `None` when nothing called it, or neither is known.
    fn page_stats(&self, name: &str) -> Option<&SkillUsageStats> {
        let stats = match self.detail.good() {
            Some(detail) => detail.stats.as_ref(),
            None => self
                .list_usage()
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
            Some(self.no_calls(None))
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
        let known = self.calls_known(stats);
        let calls: Vec<SkillCallRowView> = self
            .calls
            .good()
            .map_or(&[][..], |page| page.items.as_slice())
            .iter()
            .take(SKILL_CALLS_DEFAULT as usize)
            .map(|call| call_row(call, name, now))
            .collect();
        let calls_message = if self.calls.error.is_some() {
            Some("The calls could not be read".to_owned())
        } else if self.calls.value.is_none() {
            Some("Reading calls\u{2026}".to_owned())
        } else if calls.is_empty() {
            Some(self.no_calls(None))
        } else {
            None
        };
        SkillActivityView {
            tiles: tiles(stats, known, self.change(), now),
            chart: self.chart(stats),
            calls_heading: "Recent calls".to_owned(),
            calls,
            calls_message,
            all_calls_label: self
                .page_calls(name)
                .filter(|calls| *calls > 1)
                .map(|calls| format!("All {calls} calls")),
            notes: self.notes(now),
        }
    }

    /// Whether the range's calls of the page's skill, `stats`, are known: read, and not missing
    /// because no history is.
    fn calls_known(&self, stats: Option<&SkillUsageStats>) -> bool {
        (self.detail.good().is_some() || self.list_usage().is_some())
            && (stats.is_some() || !self.history_off(None))
    }

    /// How many calls the range has of the page's skill, once that is known.
    fn page_calls(&self, name: &str) -> Option<u64> {
        let stats = self.page_stats(name);
        self.calls_known(stats)
            .then(|| stats.map_or(0, |stats| stats.calls))
    }

    fn calls_tab(&self, name: &str, now: i64) -> SkillCallsTabView {
        let page = self.calls.value.as_ref();
        let rows: Vec<SkillCallRowView> = page
            .map_or(&[][..], |page| page.items.as_slice())
            .iter()
            .map(|call| call_row(call, name, now))
            .collect();
        let failed = self.online && self.calls.error.is_some();
        let message = if !rows.is_empty() {
            None
        } else if failed {
            Some("The calls could not be read".to_owned())
        } else if page.is_some() {
            Some(self.no_calls(None))
        } else if self.online {
            Some("Reading calls\u{2026}".to_owned())
        } else {
            Some("Offline: the calls load once the daemon is back".to_owned())
        };
        let error = if rows.is_empty() || !self.online {
            None
        } else if failed {
            Some("The calls could not be read again")
        } else if self.more_calls.failed {
            Some("More calls could not be read")
        } else {
            None
        };
        let more = page.is_some_and(|page| page.next.is_some());
        SkillCallsTabView {
            message,
            show_more_label: more.then(|| "Show more".to_owned()),
            can_show_more: more && self.online && !self.calls.loading && !self.more_calls.loading,
            loading_more: self.more_calls.loading,
            error: error.map(str::to_owned),
            offline_label: (!self.online && page.is_some())
                .then(|| "Offline: these calls may be out of date".to_owned()),
            rows,
        }
    }

    fn repositories_tab(
        &self,
        skill: Option<&CatalogSkill>,
        catalog: &Catalog,
    ) -> SkillRepositoriesView {
        let rows: Vec<SkillRepositoryRowView> = skill
            .into_iter()
            .flat_map(|skill| {
                skill
                    .copies
                    .iter()
                    .map(move |copy| self.copy_row(skill, copy, catalog))
            })
            .collect();
        SkillRepositoriesView {
            message: skill
                .filter(|skill| skill.repository_ids.is_empty())
                .map(|_| "No repository carries this skill".to_owned()),
            offline_label: (!self.online && !rows.is_empty())
                .then(|| "Offline: this may be out of date".to_owned()),
            rows,
        }
    }

    fn copy_row(
        &self,
        skill: &CatalogSkill,
        copy: &SkillCopy,
        catalog: &Catalog,
    ) -> SkillRepositoryRowView {
        let own = copy
            .repository_id
            .filter(|_| copy.source == SkillSource::Repository);
        let label = match copy.source {
            SkillSource::Repository => own.and_then(|id| repository_label(id, catalog)),
            SkillSource::Mac => Some("On this Mac".to_owned()),
            SkillSource::Plugin => Some(sentence(
                &place_of(copy, catalog).unwrap_or_else(|| "From a plugin".to_owned()),
            )),
        }
        .unwrap_or_else(|| copy.path.clone());
        // A plugin may be installed for one repository.
        let hidden = copy
            .repository_id
            .map_or(skill.hidden_globally, |id| hidden_in(skill, id));
        let detail = self.detail.good();
        let calls = match copy.repository_id {
            Some(id) => detail.and_then(|detail| calls_in(detail, id)),
            // Which copy a call loaded is not known, so only a skill no repository has says this.
            None => detail
                .filter(|_| skill.copies.iter().all(|c| c.repository_id.is_none()))
                .map(total_calls),
        };
        let (difference, difference_tone) = match copy_standing(skill, &copy.path) {
            Some((label, tone)) => (Some(label), tone),
            None => (None, Tone::Neutral),
        };
        let differs = skill.differences.as_ref().is_some_and(|differences| {
            let mut copies = differences.copies.iter();
            copies.any(|c| c.path == copy.path && !compared_files(c).is_empty())
        });
        SkillRepositoryRowView {
            path: copy.path.clone(),
            label,
            shown: !hidden,
            state_label: if hidden { "Hidden" } else { "Shown" }.to_owned(),
            calls: calls.map(calls_of),
            difference,
            difference_tone,
            can_compare: differs && self.online,
            repository_id: own.map(|id| id.to_string()),
            toggle_label: own.map(|_| if hidden { "Show here" } else { "Hide here" }.to_owned()),
            toggle_disabled_reason: own.and_then(|_| self.hide_disabled_reason(Some(skill))),
        }
    }

    /// Why the skill cannot be hidden or shown now.
    fn hide_disabled_reason(&self, skill: Option<&CatalogSkill>) -> Option<String> {
        if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if skill.is_some_and(|skill| !skill.valid_name) {
            Some("Its name is not a valid skill name, so it cannot be hidden".to_owned())
        } else {
            None
        }
    }

    fn tab_count(
        &self,
        tab: SkillPageTab,
        name: &str,
        skill: Option<&CatalogSkill>,
    ) -> Option<u32> {
        match tab {
            SkillPageTab::Activity | SkillPageTab::SkillMd => None,
            SkillPageTab::Files => Some(len(skill?.copies.first()?.files.len())),
            SkillPageTab::Calls => self.page_calls(name).map(clamp),
            SkillPageTab::Repositories => Some(len(skill?.copies.len())),
        }
    }

    fn page_inspector(
        &self,
        name: &str,
        skill: Option<&CatalogSkill>,
        catalog: &Catalog,
    ) -> SkillPageInspectorView {
        let stats = self.page_stats(name);
        let differences = skill.map_or_else(Vec::new, |skill| self.differences(skill, catalog));
        let copy = skill.and_then(|skill| skill.copies.first());
        let valid = skill.is_some_and(|skill| skill.valid_name);
        SkillPageInspectorView {
            locations_heading: "Where it loads".to_owned(),
            shown_label: "Shown".to_owned(),
            hidden_label: "Hidden everywhere".to_owned(),
            can_hide: self.online && valid,
            hide_disabled_reason: self.hide_disabled_reason(skill),
            locations: skill.map_or_else(Vec::new, |skill| {
                locations(skill, catalog, self.detail.good())
            }),
            differ_note: skill
                .filter(|skill| skill.differs && differences.is_empty())
                .map(|skill| differ_label(skill, catalog)),
            differences,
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
        thread: &Result<RepositoryId, String>,
    ) -> RouteToolbarView {
        let mut start = ToolbarActionView::new(
            "Start a thread with it",
            Intent::SkillLibrary {
                input: SkillLibraryInput::StartThread {
                    name: name.to_owned(),
                },
            },
        );
        if let Err(reason) = thread {
            start = start.disabled(reason.clone());
        }
        let action = |label: &str, input: SkillLibraryInput| {
            let action = ToolbarActionView::new(label, Intent::SkillLibrary { input });
            if skill.is_some() {
                action
            } else {
                action.disabled(NOT_HERE)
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
            primary: Some(PrimaryActionView::new(start)),
            ..RouteToolbarView::default()
        }
    }

    /// The page of `name`. `catalog` names the repositories; `thread` is where a thread with the
    /// skill would start (see [`Self::thread_repository`]); `now` is the clock, in ms.
    pub(crate) fn page_view(
        &self,
        name: &str,
        catalog: &Catalog,
        thread: &Result<RepositoryId, String>,
        now: i64,
    ) -> SkillPageView {
        let skill = self.skill(name);
        let hidden = skill.is_some_and(|skill| skill.hidden_globally);
        let tab = self.page_tab;
        let reader = self
            .page
            .as_ref()
            .filter(|page| page.name == name && tab.reads_files())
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
                    count: self.tab_count(t, name, skill),
                    selected: t == tab,
                })
                .collect(),
            ranges: self.ranges(),
            activity: self.activity(name, now),
            calls: self.calls_tab(name, now),
            repositories: self.repositories_tab(skill, catalog),
            reader_message: (tab.reads_files() && reader.is_none() && empty_message.is_none())
                .then(|| "Add a repository to read this skill's files".to_owned()),
            reader,
            empty_message,
            inspector: self.page_inspector(name, skill, catalog),
            toolbar: Self::page_toolbar(name, skill, stepper.as_ref(), thread),
            compare: skill.and_then(|skill| self.compare_view(skill, catalog)),
            stepper,
            stale: !self.online,
        }
    }
}
