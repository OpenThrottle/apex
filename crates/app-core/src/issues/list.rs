//! The Issues list's own pieces (OT plan on the Issues UI redesign): the tabs and their counts,
//! the grouping and sort choices, the filter box's tokens, the filter buttons, the key strip,
//! the linked-work column's text and the offline listings the list keeps.
//!
//! Everything a UI would otherwise decide is decided here: which group a row lands in, what the
//! tab count reads (a number, "1,000+" for a lower bound, nothing), which linked item is the most
//! advanced one and what its text and tone are. The screen model is [`super::IssuesScreen`].

use ot_client::domain::{
    ChatState, IssueCount, IssueCounts, IssuePriorityRank, IssueSort, IssueState,
    IssueStateCategory, IssueStateFilter, IssueStateReason, IssueSummary, IssueTrackerKind,
    LinkedThreadPullRequestState, LinkedWork, LinkedWorkEntry, RepositoryId,
};
use serde::{Deserialize, Serialize};

use super::{ASSIGNEE_ME, IssueRowView, IssuesInput};
use crate::common::Tone;
use crate::route_toolbar::UnderlineTabView;

// ----- tabs -----

/// One of the list's four tabs. A tab is a state filter, plus "assigned to me" for its own tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IssueTab {
    #[default]
    Open,
    /// Open issues assigned to the signed-in account.
    Assigned,
    Closed,
    All,
}

impl IssueTab {
    /// The tabs in the order they are drawn.
    pub const ALL: [Self; 4] = [Self::Open, Self::Assigned, Self::Closed, Self::All];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Assigned => "Assigned to me",
            Self::Closed => "Closed",
            Self::All => "All",
        }
    }

    /// The tab's dot: blue for what is open, green for what is done, grey for everything.
    #[must_use]
    pub const fn tone(self) -> Tone {
        match self {
            Self::Open | Self::Assigned => Tone::Active,
            Self::Closed => Tone::Success,
            Self::All => Tone::Neutral,
        }
    }

    /// The state the tab lists.
    #[must_use]
    pub const fn state(self) -> IssueStateFilter {
        match self {
            Self::Open | Self::Assigned => IssueStateFilter::Open,
            Self::Closed => IssueStateFilter::Closed,
            Self::All => IssueStateFilter::All,
        }
    }

    /// The count the daemon reports for this tab.
    #[must_use]
    pub const fn count_of(self, counts: &IssueCounts) -> Option<IssueCount> {
        match self {
            Self::Open => counts.open,
            Self::Assigned => counts.assigned,
            Self::Closed => counts.closed,
            Self::All => counts.all,
        }
    }
}

/// "1,000" for 1000: digits in groups of three.
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// What a tab's count reads: the number, `1,000+` when the tracker stopped counting.
#[must_use]
pub fn count_text(count: IssueCount) -> String {
    let number = thousands(count.count);
    if count.at_least {
        format!("{number}+")
    } else {
        number
    }
}

/// The four tabs, with the counts the daemon reported (none draws no number).
pub(super) fn tab_views(selected: IssueTab, counts: Option<&IssueCounts>) -> Vec<UnderlineTabView> {
    IssueTab::ALL
        .into_iter()
        .map(|tab| {
            let count = counts.and_then(|counts| tab.count_of(counts));
            let mut view = UnderlineTabView::new(
                tab.label(),
                count.map(|c| u32::try_from(c.count).unwrap_or(u32::MAX)),
                tab == selected,
            )
            .with_dot(tab.tone());
            if let Some(count) = count {
                view = view.with_count_label(count_text(count));
            }
            view
        })
        .collect()
}

// ----- grouping and sort -----

/// How the list is grouped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IssueGroupBy {
    #[default]
    Status,
    None,
    Assignee,
    Priority,
}

impl IssueGroupBy {
    pub const ALL: [Self; 4] = [Self::Status, Self::None, Self::Assignee, Self::Priority];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Status => "Status",
            Self::None => "No grouping",
            Self::Assignee => "Assignee",
            Self::Priority => "Priority",
        }
    }
}

/// The sorts a list offers, in menu order.
pub(super) const SORTS: [(IssueSort, &str); 3] = [
    (IssueSort::Updated, "Last updated"),
    (IssueSort::Created, "Newest"),
    (IssueSort::Priority, "Priority"),
];

/// A sort's label.
pub(super) fn sort_label(sort: IssueSort) -> &'static str {
    SORTS
        .iter()
        .find(|(candidate, _)| *candidate == sort)
        .map_or("Last updated", |(_, label)| label)
}

/// One entry of the Group menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueGroupChoiceView {
    /// What `SetGroupBy` takes.
    pub group: IssueGroupBy,
    pub label: String,
    pub selected: bool,
}

/// One entry of the Sort menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueSortChoiceView {
    /// What `SetSort` takes.
    pub sort: IssueSort,
    pub label: String,
    pub selected: bool,
}

/// A run of rows under one header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueGroupView {
    /// "In Progress", "Urgent", "octo", "Unassigned".
    pub label: String,
    /// The header is drawn; false when the list is not grouped.
    pub show_header: bool,
    pub tone: Tone,
    /// The rows in this group.
    pub count: u32,
    pub rows: Vec<IssueRowView>,
}

/// The kind of state icon a row draws. Decided here from the tracker's state, so no UI branches
/// on which tracker answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IssueStateIcon {
    Backlog,
    Unstarted,
    Started,
    Review,
    Done,
    Cancelled,
}

impl IssueStateIcon {
    #[must_use]
    pub fn of(state: &IssueState) -> Self {
        let name = state.name.to_lowercase();
        match state.category {
            IssueStateCategory::Open => {
                if name.contains("backlog") || name.contains("triage") {
                    Self::Backlog
                } else {
                    Self::Unstarted
                }
            }
            IssueStateCategory::Started => {
                if name.contains("review") {
                    Self::Review
                } else {
                    Self::Started
                }
            }
            IssueStateCategory::Done => match state.reason {
                Some(IssueStateReason::NotPlanned | IssueStateReason::Duplicate) => Self::Cancelled,
                _ => Self::Done,
            },
            IssueStateCategory::Cancelled => Self::Cancelled,
        }
    }

    /// Where a status group sits: what is moving first, what is finished last.
    const fn order(self) -> u8 {
        match self {
            Self::Started => 0,
            Self::Review => 1,
            Self::Unstarted => 2,
            Self::Backlog => 3,
            Self::Done => 4,
            Self::Cancelled => 5,
        }
    }
}

/// An issue's priority as a row draws it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssuePriorityView {
    /// The tracker's name for it ("Urgent", "Highest").
    pub name: String,
    pub rank: IssuePriorityRank,
}

/// What a rank is called in a group header or a filter button.
pub(super) const fn rank_label(rank: IssuePriorityRank) -> &'static str {
    match rank {
        IssuePriorityRank::Urgent => "Urgent",
        IssuePriorityRank::High => "High",
        IssuePriorityRank::Medium => "Medium",
        IssuePriorityRank::Low => "Low",
        IssuePriorityRank::None => "No priority",
    }
}

/// The word a filter token and the priority filter's picker use for a rank.
pub(super) const fn rank_word(rank: IssuePriorityRank) -> &'static str {
    match rank {
        IssuePriorityRank::Urgent => "urgent",
        IssuePriorityRank::High => "high",
        IssuePriorityRank::Medium => "medium",
        IssuePriorityRank::Low => "low",
        IssuePriorityRank::None => "none",
    }
}

pub(super) fn rank_of_word(word: &str) -> Option<IssuePriorityRank> {
    [
        IssuePriorityRank::Urgent,
        IssuePriorityRank::High,
        IssuePriorityRank::Medium,
        IssuePriorityRank::Low,
        IssuePriorityRank::None,
    ]
    .into_iter()
    .find(|rank| rank_word(*rank).eq_ignore_ascii_case(word))
}

const fn rank_tone(rank: IssuePriorityRank) -> Tone {
    match rank {
        IssuePriorityRank::Urgent => Tone::Danger,
        IssuePriorityRank::High => Tone::Warning,
        _ => Tone::Neutral,
    }
}

/// Lay `rows` out in groups. The order inside a group is the listing's.
pub(super) fn group_rows(by: IssueGroupBy, rows: Vec<IssueRowView>) -> Vec<IssueGroupView> {
    // (sort key, label, tone) per group, in first-seen order; rows land in the group they name.
    let mut groups: Vec<(u32, String, Tone, Vec<IssueRowView>)> = Vec::new();
    for row in rows {
        let (order, label, tone) = match by {
            IssueGroupBy::None => (0, "Issues".to_owned(), Tone::Neutral),
            IssueGroupBy::Status => (
                u32::from(row.state_icon.order()),
                row.state_label.clone(),
                row.state_tone,
            ),
            IssueGroupBy::Priority => {
                let rank = row
                    .priority
                    .as_ref()
                    .map_or(IssuePriorityRank::None, |p| p.rank);
                (rank as u32, rank_label(rank).to_owned(), rank_tone(rank))
            }
            IssueGroupBy::Assignee => match row.assignees.first() {
                Some(user) => (0, user.login.clone(), Tone::Neutral),
                None => (1, "Unassigned".to_owned(), Tone::Neutral),
            },
        };
        match groups
            .iter_mut()
            .find(|(o, l, ..)| *o == order && *l == label)
        {
            Some((.., rows)) => rows.push(row),
            None => groups.push((order, label, tone, vec![row])),
        }
    }
    match by {
        IssueGroupBy::Assignee => {
            groups.sort_by_key(|a| (a.0, a.1.to_lowercase()));
        }
        // The rest sort by their key, keeping first-seen order between equal ones.
        _ => groups.sort_by_key(|group| group.0),
    }
    let show_header = by != IssueGroupBy::None;
    groups
        .into_iter()
        .map(|(_, label, tone, rows)| IssueGroupView {
            label,
            show_header,
            tone,
            count: u32::try_from(rows.len()).unwrap_or(u32::MAX),
            rows,
        })
        .collect()
}

// ----- filter box -----

/// What the filter box's text means: `label:`, `assignee:` and `priority:` tokens, and the rest
/// as the free-text query.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedFilter {
    pub query: String,
    pub labels: Vec<String>,
    pub assignee: Option<String>,
    pub priority: Option<IssuePriorityRank>,
}

/// Split on spaces, a double-quoted run counting as part of its word (`label:"good first"`).
fn words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// Read the filter box. A token with no value, or an unknown priority, is just text.
#[must_use]
pub fn parse_filter(text: &str) -> ParsedFilter {
    let mut parsed = ParsedFilter::default();
    let mut plain: Vec<String> = Vec::new();
    for word in words(text) {
        let Some((name, value)) = word.split_once(':') else {
            plain.push(word);
            continue;
        };
        let value = value.trim();
        match (name.to_ascii_lowercase().as_str(), value.is_empty()) {
            ("label", false) => parsed.labels.push(value.to_owned()),
            ("assignee", false) => {
                parsed.assignee = Some(
                    if value.eq_ignore_ascii_case("me") || value == ASSIGNEE_ME {
                        ASSIGNEE_ME.to_owned()
                    } else {
                        value.trim_start_matches('@').to_owned()
                    },
                );
            }
            ("priority", false) => match rank_of_word(value) {
                Some(rank) => parsed.priority = Some(rank),
                None => plain.push(word),
            },
            _ => plain.push(word),
        }
    }
    parsed.query = plain.join(" ");
    parsed
}

// ----- filter buttons and the key strip -----

/// Which filter a button stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IssueFilterKind {
    Assignee,
    Label,
    Priority,
    HasThread,
}

/// One of the filter buttons under the tabs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueFilterButtonView {
    pub kind: IssueFilterKind,
    /// "Assignee", "Label", "Priority", "Has a thread".
    pub label: String,
    /// What the filter is set to ("octo", "bug, ci", "Urgent"); none while it is off.
    pub value: Option<String>,
    pub active: bool,
    /// What a click sends: a picker's `OpenPicker`, or the toggle.
    pub input: IssuesInput,
    pub disabled_reason: Option<String>,
}

/// One entry of the key strip under the list: `J K`, "move".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueKeyHintView {
    pub keys: String,
    pub label: String,
}

impl IssueKeyHintView {
    pub(super) fn new(keys: &str, label: &str) -> Self {
        Self {
            keys: keys.to_owned(),
            label: label.to_owned(),
        }
    }
}

// ----- linked work -----

/// The linked-work column: the most advanced thing linked to the issue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedWorkView {
    /// "PR #12 merged", "Thread working".
    pub text: String,
    pub tone: Tone,
    /// "+2" when more is linked than the text names.
    pub more: Option<String>,
}

/// `#12` from a pull request's URL, when its last segment is a number.
fn pull_number(url: &str) -> Option<String> {
    let last = url
        .split(['?', '#'])
        .next()?
        .trim_end_matches('/')
        .rsplit('/')
        .next()?;
    (!last.is_empty() && last.bytes().all(|b| b.is_ascii_digit())).then(|| format!("#{last}"))
}

/// The most advanced linked item, in this order: a pull request merged, one open, a plan, a
/// thread that needs you, a thread working, a thread idle. `None` when nothing is linked.
pub(super) fn linked_work_view(work: &LinkedWork) -> Option<LinkedWorkView> {
    let mut best: Option<(u8, String, Tone)> = None;
    for entry in &work.entries {
        let candidate = match entry {
            LinkedWorkEntry::Plan {
                status,
                completed_tasks,
                total_tasks,
                ..
            } => (
                4,
                format!("Plan \u{b7} {completed_tasks} of {total_tasks} tasks"),
                Tone::of_work(*status),
            ),
            LinkedWorkEntry::Thread {
                pull_request: Some(pr),
                ..
            } => {
                let name =
                    pull_number(&pr.url).map_or_else(|| "PR".to_owned(), |n| format!("PR {n}"));
                match pr.state {
                    LinkedThreadPullRequestState::Merged => {
                        (6, format!("{name} merged"), Tone::Success)
                    }
                    LinkedThreadPullRequestState::Open => (5, format!("{name} open"), Tone::Active),
                }
            }
            LinkedWorkEntry::Thread {
                state,
                pull_request: None,
                ..
            } => match state {
                ChatState::NeedsYou | ChatState::ToReview => {
                    (3, "Thread needs you".to_owned(), Tone::Warning)
                }
                ChatState::Working => (2, "Thread working".to_owned(), Tone::Active),
                ChatState::Idle => (1, "Thread idle".to_owned(), Tone::Neutral),
            },
        };
        // The first of equal rank (the oldest link) wins.
        if best.as_ref().is_none_or(|(rank, ..)| candidate.0 > *rank) {
            best = Some(candidate);
        }
    }
    let (_, text, tone) = best?;
    let more = work.entries.len().checked_sub(1).filter(|n| *n > 0);
    Some(LinkedWorkView {
        text,
        tone,
        more: more.map(|n| format!("+{n}")),
    })
}

// ----- the offline listings -----

/// One listing the cache keeps: a repository's tab, in the sort it was read in, with the counts
/// and linked work read beside it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CachedListing {
    pub repository_id: RepositoryId,
    pub tab: IssueTab,
    pub sort: IssueSort,
    /// When the daemon last answered it (Unix milliseconds): "Synced N min ago".
    pub saved_at: i64,
    pub tracker: IssueTrackerKind,
    pub issues: Vec<IssueSummary>,
    #[serde(default)]
    pub counts: Option<IssueCounts>,
    #[serde(default)]
    pub linked: Vec<LinkedWork>,
}

/// How many listings are kept, most recently read first.
const MAX_LISTINGS: usize = 24;

/// What the offline cache holds of the Issues list.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct IssuesSnapshot {
    pub listings: Vec<CachedListing>,
}

impl IssuesSnapshot {
    pub(super) fn find(
        &self,
        repository_id: RepositoryId,
        tab: IssueTab,
        sort: IssueSort,
    ) -> Option<&CachedListing> {
        self.listings
            .iter()
            .find(|l| l.repository_id == repository_id && l.tab == tab && l.sort == sort)
    }

    pub(super) fn find_mut(
        &mut self,
        repository_id: RepositoryId,
        tab: IssueTab,
        sort: IssueSort,
    ) -> Option<&mut CachedListing> {
        self.listings
            .iter_mut()
            .find(|l| l.repository_id == repository_id && l.tab == tab && l.sort == sort)
    }

    /// Keep `listing` first, replacing the one for the same repository, tab and sort.
    pub(super) fn put(&mut self, listing: CachedListing) {
        self.listings.retain(|l| {
            !(l.repository_id == listing.repository_id
                && l.tab == listing.tab
                && l.sort == listing.sort)
        });
        self.listings.insert(0, listing);
        self.listings.truncate(MAX_LISTINGS);
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{ChatId, LinkedThreadPullRequest};

    use super::*;

    fn thread(
        state: ChatState,
        pr: Option<(&str, LinkedThreadPullRequestState)>,
    ) -> LinkedWorkEntry {
        LinkedWorkEntry::Thread {
            chat_id: ChatId::new_v7(),
            title: "t".to_owned(),
            state,
            pull_request: pr.map(|(url, state)| LinkedThreadPullRequest {
                url: url.to_owned(),
                state,
                opened_at: None,
            }),
            linked_at: None,
        }
    }

    fn work(entries: Vec<LinkedWorkEntry>) -> LinkedWork {
        LinkedWork {
            key: "1".to_owned(),
            entries,
        }
    }

    #[test]
    fn counts_read_as_a_number_a_lower_bound_or_nothing() {
        assert_eq!(count_text(IssueCount::exact(42)), "42");
        assert_eq!(count_text(IssueCount::exact(1234)), "1,234");
        assert_eq!(
            count_text(IssueCount {
                count: 1000,
                at_least: true
            }),
            "1,000+"
        );
        let counts = IssueCounts {
            open: Some(IssueCount::exact(3)),
            assigned: Some(IssueCount {
                count: 1000,
                at_least: true,
            }),
            ..IssueCounts::default()
        };
        let tabs = tab_views(IssueTab::Open, Some(&counts));
        let labels: Vec<_> = tabs.iter().map(|t| t.count_label.as_deref()).collect();
        assert_eq!(labels, [Some("3"), Some("1,000+"), None, None]);
        assert!(tabs[0].selected && !tabs[1].selected);
        assert!(
            tab_views(IssueTab::All, None)
                .iter()
                .all(|t| t.count.is_none() && t.count_label.is_none())
        );
    }

    #[test]
    fn the_filter_box_reads_its_tokens_and_leaves_the_rest_as_the_query() {
        let parsed = parse_filter(
            r#"label:bug plan label:"good first issue" assignee:@octo priority:High list"#,
        );
        assert_eq!(parsed.labels, ["bug", "good first issue"]);
        assert_eq!(parsed.assignee.as_deref(), Some("octo"));
        assert_eq!(parsed.priority, Some(IssuePriorityRank::High));
        assert_eq!(parsed.query, "plan list");
        assert_eq!(parse_filter("assignee:me").assignee.as_deref(), Some("@me"));
        // A token with nothing after it, or an unknown priority, is only text.
        let parsed = parse_filter("label: priority:soon http://x");
        assert!(parsed.labels.is_empty() && parsed.priority.is_none());
        assert_eq!(parsed.query, "label: priority:soon http://x");
    }

    #[test]
    fn the_most_advanced_linked_item_wins_and_the_rest_count_as_more() {
        let merged = (
            "https://github.com/o/r/pull/12",
            LinkedThreadPullRequestState::Merged,
        );
        let open = (
            "https://github.com/o/r/pull/13",
            LinkedThreadPullRequestState::Open,
        );
        let view = |entries| linked_work_view(&work(entries));
        assert_eq!(view(Vec::new()), None);
        let v = view(vec![
            thread(ChatState::Idle, None),
            thread(ChatState::Working, None),
            thread(ChatState::NeedsYou, None),
        ])
        .expect("linked");
        assert_eq!(
            (v.text.as_str(), v.tone, v.more.as_deref()),
            ("Thread needs you", Tone::Warning, Some("+2"))
        );
        let v = view(vec![thread(ChatState::ToReview, None)]).expect("linked");
        assert_eq!((v.text.as_str(), v.more), ("Thread needs you", None));
        let v = view(vec![
            thread(ChatState::Working, None),
            thread(ChatState::Idle, None),
        ])
        .expect("linked");
        assert_eq!(v.text, "Thread working");
        let v = view(vec![
            thread(ChatState::NeedsYou, Some(open)),
            thread(ChatState::Idle, Some(merged)),
        ])
        .expect("linked");
        assert_eq!(
            (v.text.as_str(), v.tone, v.more.as_deref()),
            ("PR #12 merged", Tone::Success, Some("+1"))
        );
        let v = view(vec![thread(ChatState::Idle, Some(open))]).expect("linked");
        assert_eq!((v.text.as_str(), v.tone), ("PR #13 open", Tone::Active));
        let v = view(vec![thread(
            ChatState::Idle,
            Some(("https://example.com/mr", LinkedThreadPullRequestState::Open)),
        )])
        .expect("linked");
        assert_eq!(v.text, "PR open");
    }

    #[test]
    fn a_state_picks_its_icon() {
        let state = |name: &str, category, reason| IssueState {
            name: name.to_owned(),
            category,
            reason,
        };
        let icon = |s| IssueStateIcon::of(&s);
        assert_eq!(
            icon(state("Backlog", IssueStateCategory::Open, None)),
            IssueStateIcon::Backlog
        );
        assert_eq!(
            icon(state("Todo", IssueStateCategory::Open, None)),
            IssueStateIcon::Unstarted
        );
        assert_eq!(
            icon(state("In Review", IssueStateCategory::Started, None)),
            IssueStateIcon::Review
        );
        assert_eq!(
            icon(state("In Progress", IssueStateCategory::Started, None)),
            IssueStateIcon::Started
        );
        assert_eq!(
            icon(state("Closed", IssueStateCategory::Done, None)),
            IssueStateIcon::Done
        );
        assert_eq!(
            icon(state(
                "Closed",
                IssueStateCategory::Done,
                Some(IssueStateReason::NotPlanned)
            )),
            IssueStateIcon::Cancelled
        );
        assert_eq!(
            icon(state("Canceled", IssueStateCategory::Cancelled, None)),
            IssueStateIcon::Cancelled
        );
    }
}
