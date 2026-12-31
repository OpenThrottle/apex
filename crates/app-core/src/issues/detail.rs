//! The open issue's detail (OT plan on the Issues UI redesign, mockups 2 and 3): where it sits in
//! the listing, the rail of that listing, the property rows, the status menu, the work linked to
//! it, the Activity / Comments / Threads panel and the dock under it.
//!
//! Everything a UI would otherwise decide is decided here, so no view branches on the tracker:
//! which property rows exist (from the issue and its tracker's capabilities), what each tracker
//! calls them (Cycle or Sprint, Estimate or Story points), which status the menu marks as
//! current, what the dock's send button does (a comment, a new thread, a message to the most
//! recent thread) and why a control is off.
//!
//! The model is [`super::IssuesScreen`]; the app adds only what it alone knows (the repository's
//! primary checkout, see `app/issues_wiring.rs`).

use ot_client::domain::{
    ChatId, ChatState, CheckoutId, IssueChange, IssueEstimate, IssuePriorityRank, IssueState,
    IssueTrackerKind, LinkedPullRequestState, LinkedThreadPullRequestState, LinkedWork,
    LinkedWorkEntry, UnixMillis,
};

use super::{
    Detail, IssueControlView, IssuePickerKind, IssueStateIcon, IssueTransitionView, IssuesInput,
    IssuesScreen, parse_time, state_text, state_tone, tracker_name, user_names,
};
use crate::Intent;
use crate::automations::relative_time;
use crate::chat_ref::{CopyActionView, pr_label};
use crate::common::{OFFLINE_REASON, Tone, work_label};
use crate::effect::Effect;
use crate::properties::{PropertyPickerView, PropertyRowView};
use crate::rail::{RailGroupView, RailRowView, RailView};
use crate::route_toolbar::{
    BreadcrumbView, CrumbView, PrimaryActionView, RouteToolbarView, ToolbarActionView,
    UnderlineTabView,
};
use crate::stepper::{StepDirection, StepperView};

// ----- the panel's tabs and the dock's modes -----

/// A tab of the Activity panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum IssueActivityTab {
    #[default]
    Activity,
    Comments,
    Threads,
}

impl IssueActivityTab {
    /// The tabs in the order they are drawn.
    pub const ALL: [Self; 3] = [Self::Activity, Self::Comments, Self::Threads];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Activity => "Activity",
            Self::Comments => "Comments",
            Self::Threads => "Threads",
        }
    }
}

/// What the dock's message box does when it is sent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum IssueDockMode {
    /// Post a comment to the tracker.
    #[default]
    Comment,
    /// Message the agent: start a thread with the issue attached, or continue the most recent one.
    Ask,
}

impl IssueDockMode {
    pub const ALL: [Self; 2] = [Self::Comment, Self::Ask];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Comment => "Comment",
            Self::Ask => "Ask the agent",
        }
    }
}

// ----- views -----

/// One row of the status menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueStatusRowView {
    /// What `Transition` takes; empty for the current state, which is not a move.
    pub id: String,
    /// "Close as completed", "Send to review", "In Progress".
    pub label: String,
    /// "Done", "→ In Review", "Current"; empty when there is nothing to add.
    pub hint: String,
    pub icon: IssueStateIcon,
    pub tone: Tone,
    /// The issue is in this state now.
    pub current: bool,
    /// Choosing it asks for the original issue first (Close as duplicate).
    pub asks_for_original: bool,
    pub can_choose: bool,
    pub disabled_reason: Option<String>,
    /// What choosing it sends; `None` for the current state.
    pub input: Option<IssuesInput>,
}

/// The status button and the menu it opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueStatusMenuView {
    /// The button: the tracker's name for the state ("Backlog", "Closed as not planned").
    pub label: String,
    pub icon: IssueStateIcon,
    pub tone: Tone,
    /// The menu's heading: "Move to", "Close issue", "Transitions from In Progress".
    pub title: String,
    /// The shortcut that opens it: "S".
    pub key: String,
    pub rows: Vec<IssueStatusRowView>,
    /// The moves are being read.
    pub loading: bool,
    pub can_open: bool,
    pub disabled_reason: Option<String>,
}

/// A pull request linked to the issue, or to one of its threads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssuePullRequestView {
    /// "#12 Fix the login", or `owner/repo#12`.
    pub label: String,
    /// "Open", "Merged", "Closed".
    pub state_label: String,
    pub tone: Tone,
    pub url: String,
    /// Sends `OpenUrl`.
    pub open: Intent,
}

/// A thread the issue is linked to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueThreadView {
    pub chat_id: String,
    pub title: String,
    /// "Working", "Needs you", "To review", "Idle".
    pub state_label: String,
    pub tone: Tone,
    pub pull_request: Option<IssuePullRequestView>,
    /// "Linked 3 d ago".
    pub linked_label: Option<String>,
    /// The thread the dock's Ask continues.
    pub latest: bool,
    /// Sends `OpenChat`.
    pub open: Intent,
}

/// A plan the issue is linked to, with its progress.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssuePlanView {
    pub plan_id: String,
    pub title: String,
    /// "Plan · Command Center messages · 2/5": the row as one line.
    pub label: String,
    /// "2/5": tasks no more work will happen on, of all of them.
    pub progress_label: String,
    /// "Running", "Done", "Pending".
    pub status_label: String,
    pub tone: Tone,
    /// "Linked 3 d ago".
    pub linked_label: Option<String>,
    /// Sends `OpenPlan`.
    pub open: Intent,
}

/// The git branch for the issue, with its copy action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueBranchView {
    pub name: String,
    /// The tracker did not name a branch: this is made from the key and title.
    pub suggested: bool,
    pub copy: CopyActionView,
}

/// "Work in OpenThrottle": every linked plan, thread and pull request, and the branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueWorkView {
    /// "Work in OpenThrottle".
    pub heading: String,
    /// Before the threads, the oldest link first.
    pub plans: Vec<IssuePlanView>,
    /// Most recent first.
    pub threads: Vec<IssueThreadView>,
    /// "None yet".
    pub threads_empty: String,
    pub pull_requests: Vec<IssuePullRequestView>,
    pub pull_requests_empty: String,
    pub branch: Option<IssueBranchView>,
}

/// What an activity row is about, so a UI can pick its icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IssueActivityKind {
    Opened,
    State,
    Label,
    Assignee,
    Other,
    /// OpenThrottle: a thread was linked.
    ThreadLinked,
    /// OpenThrottle: a pull request was opened (or merged).
    PullRequest,
}

/// One row of the Activity tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueActivityRowView {
    pub kind: IssueActivityKind,
    /// The whole sentence: "eton added the label command-center".
    pub text: String,
    /// "22 h ago"; none when the tracker gave no time.
    pub when: Option<String>,
    pub at_ms: Option<i64>,
    /// It happened in OpenThrottle, not on the tracker.
    pub from_openthrottle: bool,
    /// What clicking the row sends, when it leads somewhere (a thread, a pull request).
    pub open: Option<Intent>,
}

/// The Activity / Comments / Threads panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueActivityView {
    /// One per [`kinds`](Self::kinds), with its count.
    pub tabs: Vec<UnderlineTabView>,
    /// What `SetActivityTab` takes for each of `tabs`.
    pub kinds: Vec<IssueActivityTab>,
    pub selected: IssueActivityTab,
    /// The Activity tab's rows, newest first.
    pub rows: Vec<IssueActivityRowView>,
    /// Shown instead of the selected tab's rows when it has none.
    pub empty_message: Option<String>,
}

/// One of the dock's modes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueDockModeView {
    pub mode: IssueDockMode,
    /// "Comment", "Ask the agent".
    pub label: String,
    pub selected: bool,
}

/// The message box under the panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueDockView {
    pub modes: Vec<IssueDockModeView>,
    pub mode: IssueDockMode,
    /// The text of the selected mode.
    pub draft: String,
    pub placeholder: String,
    /// "Comment", "Send".
    pub send_label: String,
    pub can_send: bool,
    pub send_disabled_reason: Option<String>,
    pub sending: bool,
    /// Focus the message box whenever this changes while not 0 (T, R, "Start a thread").
    pub focus: u64,
    /// What sending will do in Ask mode: "Starts a thread with this issue attached", "Continues
    /// Fix the flaky test". `None` in Comment mode.
    pub hint: Option<String>,
    /// Sending to the agent would start a new thread (none is linked yet), which needs the
    /// repository's primary checkout.
    pub starts_thread: bool,
}

// ----- state -----

/// What the detail keeps beyond the issue itself.
#[derive(Debug, Default)]
pub(super) struct DetailPanel {
    pub(super) tab: IssueActivityTab,
    pub(super) dock_mode: IssueDockMode,
    /// The Ask message, as typed.
    pub(super) ask_draft: String,
    pub(super) dock_focus: u64,
    /// The work linked to the issue, once read.
    pub(super) linked: Option<LinkedWork>,
    pub(super) linked_token: u64,
    /// The message to the agent in flight (its token).
    pub(super) asking: Option<u64>,
}

/// A thread entry with the pull request and link time it came with.
struct ThreadRef<'a> {
    chat_id: ChatId,
    title: &'a str,
    state: ChatState,
    pull_request: Option<&'a ot_client::domain::LinkedThreadPullRequest>,
    linked_at: Option<UnixMillis>,
}

fn threads_of(work: &LinkedWork) -> Vec<ThreadRef<'_>> {
    work.entries
        .iter()
        .filter_map(|entry| {
            let LinkedWorkEntry::Thread {
                chat_id,
                title,
                state,
                pull_request,
                linked_at,
            } = entry
            else {
                return None;
            };
            Some(ThreadRef {
                chat_id: *chat_id,
                title,
                state: *state,
                pull_request: pull_request.as_ref(),
                linked_at: *linked_at,
            })
        })
        .collect()
}

/// The index of the thread linked last: the latest link time, else the last one listed.
fn latest_thread(threads: &[ThreadRef<'_>]) -> Option<usize> {
    threads
        .iter()
        .enumerate()
        .max_by_key(|(at, t)| (t.linked_at.map(|t| t.0), *at))
        .map(|(at, _)| at)
}

const fn chat_state_label(state: ChatState) -> &'static str {
    match state {
        ChatState::NeedsYou => "Needs you",
        ChatState::Working => "Working",
        ChatState::ToReview => "To review",
        ChatState::Idle => "Idle",
    }
}

const fn chat_state_tone(state: ChatState) -> Tone {
    match state {
        ChatState::NeedsYou | ChatState::ToReview => Tone::Warning,
        ChatState::Working => Tone::Active,
        ChatState::Idle => Tone::Neutral,
    }
}

fn open_url(url: &str) -> Intent {
    Intent::OpenUrl {
        url: url.to_owned(),
    }
}

fn thread_pull_request(pr: &ot_client::domain::LinkedThreadPullRequest) -> IssuePullRequestView {
    let (state_label, tone) = match pr.state {
        LinkedThreadPullRequestState::Merged => ("Merged", Tone::Success),
        LinkedThreadPullRequestState::Open => ("Open", Tone::Active),
    };
    IssuePullRequestView {
        label: pr_label(&pr.url),
        state_label: state_label.to_owned(),
        tone,
        url: pr.url.clone(),
        open: open_url(&pr.url),
    }
}

/// The key as a branch name: `42-fix-the-login`.
fn suggested_branch(key: &str, title: &str) -> String {
    let mut slug = String::new();
    for c in title.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
    }
    let slug: String = slug.trim_end_matches('-').chars().take(40).collect();
    let key = key.to_lowercase();
    if slug.is_empty() {
        key
    } else {
        format!("{key}-{}", slug.trim_end_matches('-'))
    }
}

fn estimate_text(estimate: &IssueEstimate) -> String {
    let value = if estimate.value.fract() == 0.0 {
        format!("{:.0}", estimate.value)
    } else {
        format!("{:.1}", estimate.value)
    };
    match estimate.unit.as_deref().filter(|u| !u.is_empty()) {
        Some(unit) => format!("{value} {unit}"),
        None => value,
    }
}

/// Which property rows a tracker draws, in order. A row still needs its capability (or its data)
/// to be there.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Type,
    Assignees,
    Priority,
    Labels,
    /// Only once the issue has labels.
    LabelsIfAny,
    Milestone,
    Development,
    Pinned,
    Project,
    Cycle,
    Estimate,
    Parent,
    /// Only once the issue has a parent.
    ParentIfAny,
}

fn plan(tracker: IssueTrackerKind) -> &'static [Field] {
    use Field::{
        Assignees, Cycle, Development, Estimate, Labels, LabelsIfAny, Milestone, Parent,
        ParentIfAny, Pinned, Priority, Project, Type,
    };
    match tracker {
        IssueTrackerKind::Linear => &[
            Assignees,
            Priority,
            Labels,
            Project,
            Cycle,
            Estimate,
            ParentIfAny,
        ],
        IssueTrackerKind::Jira => &[
            Type,
            Assignees,
            Priority,
            Cycle,
            Estimate,
            Parent,
            LabelsIfAny,
        ],
        _ => &[Type, Assignees, Labels, Milestone, Development, Pinned],
    }
}

const fn priority_tone(rank: IssuePriorityRank) -> Tone {
    match rank {
        IssuePriorityRank::Urgent => Tone::Danger,
        IssuePriorityRank::High => Tone::Warning,
        _ => Tone::Neutral,
    }
}

impl IssuesScreen {
    // ----- where the issue sits -----

    /// The open issue's keys in the order of the listing it came from.
    pub(super) fn listing_keys(&self) -> Vec<String> {
        self.groups()
            .into_iter()
            .flat_map(|group| group.rows)
            .map(|row| row.key)
            .collect()
    }

    /// "4 of 24" with the neighbours either side, along the shown listing.
    pub(super) fn position(&self, detail: &Detail) -> Option<StepperView> {
        let keys = self.listing_keys();
        let at = keys.iter().position(|key| *key == detail.key)?;
        StepperView::around(&keys, at, "K", "J")
    }

    /// The key J or K steps the open issue to (wrapping at both ends).
    #[must_use]
    pub fn step_target(&self, direction: StepDirection) -> Option<String> {
        let position = self.position(self.detail.as_ref()?)?;
        match direction {
            StepDirection::Previous => position.prev_id,
            StepDirection::Next => position.next_id,
        }
    }

    /// The listing's groups as the rail, the open issue selected.
    pub(super) fn rail(&self, detail: &Detail) -> RailView {
        RailView {
            groups: self
                .groups()
                .into_iter()
                .map(|group| RailGroupView {
                    header: group.show_header.then(|| group.label.clone()),
                    note: group.show_header.then(|| group.count.to_string()),
                    rows: group
                        .rows
                        .into_iter()
                        .map(|row| RailRowView {
                            selected: row.key == detail.key,
                            id: row.key,
                            tone: row.state_tone,
                            icon: Some(row.state_icon),
                            key: row.display_key,
                            title: row.title,
                            status: None,
                        })
                        .collect(),
                })
                .collect(),
        }
    }

    // ----- properties -----

    fn property_picker(&self, kind: IssuePickerKind) -> Option<PropertyPickerView> {
        let IssueControlView {
            disabled_reason, ..
        } = self.control(kind)?;
        Some(PropertyPickerView::new(
            Intent::Issues {
                input: IssuesInput::OpenPicker { kind },
            },
            disabled_reason,
        ))
    }

    /// The inspector's rows, from the issue and what its tracker can do.
    pub(super) fn properties(&self, detail: &Detail) -> Vec<PropertyRowView> {
        let Some(summary) = detail.summary() else {
            return Vec::new();
        };
        let caps = detail.issue.as_ref().map_or_else(
            || self.repo_caps().map(|(caps, _)| caps).unwrap_or_default(),
            |issue| issue.capabilities,
        );
        let issue = detail.issue.as_ref();
        let tracker = summary.tracker;
        let mut rows = vec![
            PropertyRowView::new("Status", state_text(&summary.state))
                .with_tone(state_tone(summary.state.category))
                .with_key("S"),
        ];
        for field in plan(tracker) {
            let row = match field {
                Field::Type => {
                    let kind = issue.and_then(|i| i.issue_type.as_ref());
                    (caps.issue_types || kind.is_some()).then(|| {
                        PropertyRowView::or_none("Type", kind.map(|k| k.name.as_str()))
                            .with_picker(self.property_picker(IssuePickerKind::IssueType))
                    })
                }
                Field::Assignees => Some(
                    PropertyRowView::or_none(
                        if caps.multiple_assignees {
                            "Assignees"
                        } else {
                            "Assignee"
                        },
                        Some(user_names(&summary.assignees).join(", ")).as_deref(),
                    )
                    .with_key("A")
                    .with_picker(self.property_picker(IssuePickerKind::Assignees)),
                ),
                Field::Priority => caps.priority.then(|| {
                    let shown = summary
                        .priority
                        .as_ref()
                        .filter(|p| p.rank != IssuePriorityRank::None);
                    let mut row =
                        PropertyRowView::or_none("Priority", shown.map(|p| p.name.as_str()))
                            .with_key("P")
                            .with_picker(self.property_picker(IssuePickerKind::Priority));
                    if let Some(p) = shown {
                        row = row.with_tone(priority_tone(p.rank));
                    }
                    row
                }),
                Field::Labels | Field::LabelsIfAny => {
                    let any = !summary.labels.is_empty();
                    let wanted = if *field == Field::Labels {
                        caps.set_labels || any
                    } else {
                        any
                    };
                    wanted.then(|| {
                        let names: Vec<&str> =
                            summary.labels.iter().map(|l| l.name.as_str()).collect();
                        PropertyRowView::or_none("Labels", Some(names.join(", ").as_str()))
                            .with_key("L")
                            .with_picker(self.property_picker(IssuePickerKind::Labels))
                    })
                }
                Field::Milestone => caps.milestones.then(|| {
                    let value = issue.and_then(|i| i.milestone.as_ref()).map(|m| {
                        match m.due_on.as_deref().and_then(|due| due.get(..10)) {
                            Some(date) => format!("{} \u{b7} due {date}", m.title),
                            None => m.title.clone(),
                        }
                    });
                    PropertyRowView::or_none("Milestone", value.as_deref())
                        .with_picker(self.property_picker(IssuePickerKind::Milestone))
                }),
                Field::Development => {
                    let count = issue.map_or(0, |i| i.linked_pull_requests.len());
                    Some(if count == 0 {
                        PropertyRowView::none("Development")
                    } else {
                        PropertyRowView::new(
                            "Development",
                            format!(
                                "{count} pull request{} linked",
                                if count == 1 { "" } else { "s" }
                            ),
                        )
                        .with_tone(Tone::Success)
                    })
                }
                Field::Pinned => caps.pin.then(|| {
                    if issue.is_some_and(|i| i.pinned) {
                        PropertyRowView::new("Pinned", "Yes")
                    } else {
                        let mut row = PropertyRowView::new("Pinned", "No");
                        row.muted = true;
                        row
                    }
                }),
                Field::Project => caps
                    .project
                    .then(|| PropertyRowView::or_none("Project", summary.project.as_deref())),
                Field::Cycle => caps.cycle.then(|| {
                    let label = if tracker == IssueTrackerKind::Jira {
                        "Sprint"
                    } else {
                        "Cycle"
                    };
                    let value = summary.cycle.as_ref().map(|cycle| {
                        match self.days_left(cycle.ends_at.as_deref()) {
                            Some(left) => format!("{} \u{b7} {left}", cycle.name),
                            None => cycle.name.clone(),
                        }
                    });
                    PropertyRowView::or_none(label, value.as_deref())
                }),
                Field::Estimate => caps.estimate.then(|| {
                    let label = if tracker == IssueTrackerKind::Jira {
                        "Story points"
                    } else {
                        "Estimate"
                    };
                    let value = summary.estimate.as_ref().map(estimate_text);
                    PropertyRowView::or_none(label, value.as_deref())
                }),
                Field::Parent | Field::ParentIfAny => {
                    let wanted =
                        caps.parent && (*field == Field::Parent || summary.parent.is_some());
                    wanted.then(|| match &summary.parent {
                        Some(parent) => PropertyRowView::new(
                            "Parent",
                            format!("{} {}", parent.key, parent.title),
                        )
                        .with_link(Intent::Issues {
                            input: IssuesInput::OpenIssue {
                                key: parent.key.clone(),
                            },
                        }),
                        None => PropertyRowView::none("Parent"),
                    })
                }
            };
            rows.extend(row);
        }
        rows
    }

    /// "6 days left", "Ends today", "Ended".
    fn days_left(&self, ends_at: Option<&str>) -> Option<String> {
        const DAY: i64 = 86_400_000;
        let end = parse_time(ends_at?)?;
        let left = end - self.clock.now_ms();
        Some(if left <= -DAY {
            "Ended".to_owned()
        } else if left <= 0 {
            "Ends today".to_owned()
        } else {
            let days = (left + DAY - 1) / DAY;
            format!("{days} day{} left", if days == 1 { "" } else { "s" })
        })
    }

    /// The inspector's key hints: stepping, commenting, starting a thread, going back.
    pub(super) fn key_rows(&self, position: Option<&StepperView>) -> Vec<PropertyRowView> {
        let mut rows = position.map_or_else(
            || {
                vec![
                    PropertyRowView::shortcut("Previous issue", "K"),
                    PropertyRowView::shortcut("Next issue", "J"),
                ]
            },
            |p| p.key_rows("issue"),
        );
        rows.push(PropertyRowView::shortcut("Comment", "R"));
        rows.push(PropertyRowView::shortcut("Start a thread", "T"));
        rows.push(PropertyRowView::shortcut("Back to the list", "Esc"));
        rows
    }

    // ----- the status menu -----

    pub(super) fn status_menu(&self, detail: &Detail) -> IssueStatusMenuView {
        let summary = detail.summary();
        let state = summary.map_or_else(IssueState::open, |s| s.state.clone());
        let tracker = summary.map(|s| s.tracker);
        let blocked = self.transition_blocked(detail);
        let reason = blocked.map(str::to_owned);
        let moves = Self::transition_views(detail);
        let current = IssueStatusRowView {
            id: String::new(),
            // A forge's open issue is kept open; every other state is named.
            label: if tracker.is_some_and(|t| t.forge().is_some()) && state.category.is_open() {
                "Keep open".to_owned()
            } else {
                state_text(&state)
            },
            hint: "Current".to_owned(),
            icon: IssueStateIcon::of(&state),
            tone: state_tone(state.category),
            current: true,
            asks_for_original: false,
            can_choose: false,
            disabled_reason: Some("This is the issue's state now".to_owned()),
            input: None,
        };
        let forge = tracker.is_some_and(|t| t.forge().is_some());
        let mut rows: Vec<IssueStatusRowView> =
            moves.iter().map(|m| status_row(m, &reason)).collect();
        // A forge lists what closing means, then keeping it open; a workflow lists its states in
        // order with the current one among them.
        if forge {
            rows.push(current);
        } else {
            rows.insert(0, current);
        }
        IssueStatusMenuView {
            label: state_text(&state),
            icon: IssueStateIcon::of(&state),
            tone: state_tone(state.category),
            title: match tracker {
                Some(t) if t.forge().is_some() => {
                    if state.category.is_open() {
                        "Close issue".to_owned()
                    } else {
                        "Reopen issue".to_owned()
                    }
                }
                Some(IssueTrackerKind::Jira) => {
                    format!("Transitions from {}", state_text(&state))
                }
                _ => "Move to".to_owned(),
            },
            key: "S".to_owned(),
            rows,
            loading: detail.transitions_loading,
            can_open: reason.is_none(),
            disabled_reason: reason,
        }
    }

    // ----- work, activity -----

    fn linked_of<'a>(&'a self, detail: &'a Detail) -> Option<&'a LinkedWork> {
        detail
            .panel
            .linked
            .as_ref()
            .or_else(|| self.linked.get(&detail.key))
    }

    pub(super) fn work_view(&self, detail: &Detail) -> IssueWorkView {
        let threads = self.thread_views(detail);
        let mut pull_requests: Vec<IssuePullRequestView> = Vec::new();
        for issue_pr in detail.issue.iter().flat_map(|i| &i.linked_pull_requests) {
            let (state_label, tone) = match issue_pr.state {
                LinkedPullRequestState::Open => ("Open", Tone::Active),
                LinkedPullRequestState::Merged => ("Merged", Tone::Success),
                LinkedPullRequestState::Closed => ("Closed", Tone::Danger),
            };
            pull_requests.push(IssuePullRequestView {
                label: format!(
                    "#{} {}",
                    issue_pr.number.trim_start_matches('#'),
                    issue_pr.title
                ),
                state_label: state_label.to_owned(),
                tone,
                url: issue_pr.url.clone(),
                open: open_url(&issue_pr.url),
            });
        }
        for pr in threads.iter().filter_map(|t| t.pull_request.clone()) {
            if !pull_requests.iter().any(|known| known.url == pr.url) {
                pull_requests.push(pr);
            }
        }
        let branch = detail.issue.as_ref().map(|issue| {
            let (name, suggested) = match issue.branch_name.as_deref().filter(|b| !b.is_empty()) {
                Some(name) => (name.to_owned(), false),
                None => (
                    suggested_branch(&issue.summary.key, &issue.summary.title),
                    true,
                ),
            };
            IssueBranchView {
                copy: CopyActionView {
                    label: "Copy branch".to_owned(),
                    text: name.clone(),
                    toast_label: "branch name".to_owned(),
                },
                name,
                suggested,
            }
        });
        IssueWorkView {
            heading: "Work in OpenThrottle".to_owned(),
            plans: self.plan_views(detail),
            threads,
            threads_empty: "None yet".to_owned(),
            pull_requests,
            pull_requests_empty: "None yet".to_owned(),
            branch,
        }
    }

    /// The linked plans, in the order linked work lists them (the oldest link first).
    fn plan_views(&self, detail: &Detail) -> Vec<IssuePlanView> {
        let Some(work) = self.linked_of(detail) else {
            return Vec::new();
        };
        work.entries
            .iter()
            .filter_map(|entry| {
                let LinkedWorkEntry::Plan {
                    plan_id,
                    title,
                    status,
                    completed_tasks,
                    total_tasks,
                    linked_at,
                } = entry
                else {
                    return None;
                };
                let progress_label = format!("{completed_tasks}/{total_tasks}");
                Some(IssuePlanView {
                    plan_id: plan_id.to_string(),
                    title: title.clone(),
                    label: format!("Plan \u{b7} {title} \u{b7} {progress_label}"),
                    progress_label,
                    status_label: work_label(*status).to_owned(),
                    tone: Tone::of_work(*status),
                    linked_label: linked_at.map(|linked| {
                        format!("Linked {}", relative_time(self.clock.now_ms(), linked.0))
                    }),
                    open: Intent::OpenPlan {
                        plan_id: plan_id.to_string(),
                    },
                })
            })
            .collect()
    }

    /// The linked threads, most recent first.
    fn thread_views(&self, detail: &Detail) -> Vec<IssueThreadView> {
        let Some(work) = self.linked_of(detail) else {
            return Vec::new();
        };
        let threads = threads_of(work);
        let latest = latest_thread(&threads);
        let mut order: Vec<usize> = (0..threads.len()).collect();
        order.sort_by_key(|at| std::cmp::Reverse((threads[*at].linked_at.map(|t| t.0), *at)));
        order
            .into_iter()
            .map(|at| {
                let t = &threads[at];
                IssueThreadView {
                    chat_id: t.chat_id.to_string(),
                    title: t.title.to_owned(),
                    state_label: chat_state_label(t.state).to_owned(),
                    tone: chat_state_tone(t.state),
                    pull_request: t.pull_request.map(thread_pull_request),
                    linked_label: t.linked_at.map(|linked| {
                        format!("Linked {}", relative_time(self.clock.now_ms(), linked.0))
                    }),
                    latest: latest == Some(at),
                    open: Intent::OpenChat {
                        chat_id: Some(t.chat_id.to_string()),
                    },
                }
            })
            .collect()
    }

    /// The tracker's history and OpenThrottle's own events, newest first.
    fn activity_rows(&self, detail: &Detail) -> Vec<IssueActivityRowView> {
        let now = self.clock.now_ms();
        let when = |at: Option<i64>| at.map(|at| relative_time(now, at));
        // Oldest first, then reversed: rows with no time (or the same one) keep the order they came in.
        let mut rows: Vec<IssueActivityRowView> = Vec::new();
        for entry in detail.issue.iter().flat_map(|i| &i.activity) {
            let actor = entry.actor.as_deref().unwrap_or("Someone");
            let (kind, text) = match &entry.change {
                IssueChange::Opened => (
                    IssueActivityKind::Opened,
                    format!("{actor} opened this issue"),
                ),
                IssueChange::StateChanged { from, to } => (
                    IssueActivityKind::State,
                    match from {
                        Some(from) => format!("{actor} moved this from {from} to {to}"),
                        None => format!("{actor} moved this to {to}"),
                    },
                ),
                IssueChange::LabelAdded { label } => (
                    IssueActivityKind::Label,
                    format!("{actor} added the label {label}"),
                ),
                IssueChange::LabelRemoved { label } => (
                    IssueActivityKind::Label,
                    format!("{actor} removed the label {label}"),
                ),
                IssueChange::AssigneeAdded { assignee } => (
                    IssueActivityKind::Assignee,
                    format!("{actor} assigned {assignee}"),
                ),
                IssueChange::AssigneeRemoved { assignee } => (
                    IssueActivityKind::Assignee,
                    format!("{actor} unassigned {assignee}"),
                ),
                IssueChange::Other { text } => {
                    (IssueActivityKind::Other, format!("{actor} {text}"))
                }
            };
            let at_ms = entry.at.as_deref().and_then(parse_time);
            rows.push(IssueActivityRowView {
                kind,
                text,
                when: when(at_ms),
                at_ms,
                from_openthrottle: false,
                open: None,
            });
        }
        if let Some(work) = self.linked_of(detail) {
            for t in threads_of(work) {
                let at_ms = t.linked_at.map(|t| t.0);
                rows.push(IssueActivityRowView {
                    kind: IssueActivityKind::ThreadLinked,
                    text: format!("You linked the thread {}", t.title),
                    when: when(at_ms),
                    at_ms,
                    from_openthrottle: true,
                    open: Some(Intent::OpenChat {
                        chat_id: Some(t.chat_id.to_string()),
                    }),
                });
                if let Some(pr) = t.pull_request {
                    let at_ms = pr.opened_at.map(|t| t.0);
                    let merged = pr.state == LinkedThreadPullRequestState::Merged;
                    rows.push(IssueActivityRowView {
                        kind: IssueActivityKind::PullRequest,
                        text: format!(
                            "Pull request {} {}",
                            pr_label(&pr.url),
                            if merged { "merged" } else { "opened" }
                        ),
                        when: when(at_ms),
                        at_ms,
                        from_openthrottle: true,
                        open: Some(open_url(&pr.url)),
                    });
                }
            }
        }
        // A stable sort by time: what has none sorts as the oldest.
        rows.sort_by_key(|row| row.at_ms.unwrap_or(i64::MIN));
        rows.reverse();
        rows
    }

    pub(super) fn activity_view(&self, detail: &Detail) -> IssueActivityView {
        let rows = self.activity_rows(detail);
        let comments = detail.issue.as_ref().map_or(0, |i| i.comments.len());
        let threads = self.linked_of(detail).map_or(0, |w| w.entries.len());
        let count = |n: usize| Some(u32::try_from(n).unwrap_or(u32::MAX));
        let selected = detail.panel.tab;
        let loaded = detail.issue.is_some();
        let empty = match selected {
            IssueActivityTab::Activity => rows.is_empty().then_some("No activity yet."),
            IssueActivityTab::Comments => (loaded && comments == 0).then_some("No comments yet."),
            IssueActivityTab::Threads => {
                (threads == 0).then_some("No thread is linked to this issue yet.")
            }
        };
        IssueActivityView {
            tabs: vec![
                UnderlineTabView::new(
                    IssueActivityTab::Activity.label(),
                    count(rows.len()),
                    selected == IssueActivityTab::Activity,
                ),
                UnderlineTabView::new(
                    IssueActivityTab::Comments.label(),
                    count(comments),
                    selected == IssueActivityTab::Comments,
                ),
                UnderlineTabView::new(
                    IssueActivityTab::Threads.label(),
                    count(threads),
                    selected == IssueActivityTab::Threads,
                ),
            ],
            kinds: IssueActivityTab::ALL.to_vec(),
            selected,
            rows,
            empty_message: empty.map(str::to_owned),
        }
    }

    // ----- the dock -----

    /// Why the Ask message cannot be sent now.
    fn ask_blocked(&self, detail: &Detail) -> Option<&'static str> {
        if !self.online {
            Some(OFFLINE_REASON)
        } else if detail.panel.asking.is_some() {
            Some("Sending the message")
        } else if self.linked_of(detail).is_none() {
            Some("Reading this issue's threads")
        } else if detail.panel.ask_draft.trim().is_empty() {
            Some("Write a message first")
        } else {
            None
        }
    }

    pub(super) fn dock_view(&self, detail: &Detail) -> IssueDockView {
        let mode = detail.panel.dock_mode;
        let latest = self.linked_of(detail).and_then(|work| {
            let threads = threads_of(work);
            latest_thread(&threads).map(|at| threads[at].title.to_owned())
        });
        let known = self.linked_of(detail).is_some();
        let (draft, placeholder, send_label, blocked, hint) = match mode {
            IssueDockMode::Comment => (
                detail.draft.clone(),
                "Leave a comment".to_owned(),
                "Comment".to_owned(),
                self.comment_blocked(detail),
                None,
            ),
            IssueDockMode::Ask => (
                detail.panel.ask_draft.clone(),
                "Ask the agent".to_owned(),
                "Send".to_owned(),
                self.ask_blocked(detail),
                known.then(|| match &latest {
                    Some(title) => format!("Continues {title}"),
                    None => "Starts a thread with this issue attached".to_owned(),
                }),
            ),
        };
        IssueDockView {
            modes: IssueDockMode::ALL
                .into_iter()
                .map(|m| IssueDockModeView {
                    mode: m,
                    label: m.label().to_owned(),
                    selected: m == mode,
                })
                .collect(),
            mode,
            draft,
            placeholder,
            send_label,
            can_send: blocked.is_none(),
            send_disabled_reason: blocked.map(str::to_owned),
            sending: match mode {
                IssueDockMode::Comment => detail.sending,
                IssueDockMode::Ask => detail.panel.asking.is_some(),
            },
            focus: detail.panel.dock_focus,
            hint,
            starts_thread: known && latest.is_none(),
        }
    }

    /// Send the dock's message. A comment goes to the tracker; an Ask continues the most recent
    /// linked thread, or starts one on `checkout` with the issue attached. The effect is `None`
    /// while it cannot be sent (and says why in the view).
    pub(crate) fn submit_dock(&mut self, checkout: Option<CheckoutId>) -> Vec<Effect> {
        let Some(detail) = &self.detail else {
            return Vec::new();
        };
        if detail.panel.dock_mode == IssueDockMode::Comment {
            return self.submit_comment();
        }
        if self.ask_blocked(detail).is_some() {
            return Vec::new();
        }
        let target = self.linked_of(detail).and_then(|work| {
            let threads = threads_of(work);
            latest_thread(&threads).map(|at| threads[at].chat_id)
        });
        if target.is_none() && checkout.is_none() {
            return self
                .link_refused("This repository has no primary checkout to start a thread in");
        }
        let token = super::token_after(&mut self.next_token);
        let Some(detail) = &mut self.detail else {
            return Vec::new();
        };
        detail.panel.asking = Some(token);
        vec![Effect::AskAgentAboutIssue {
            token,
            chat_id: target,
            checkout_id: checkout,
            key: detail.key.clone(),
            prompt: detail.panel.ask_draft.trim().to_owned(),
        }]
    }

    /// The agent was asked: it shows under Threads, and the issue's links are read again.
    pub(super) fn asked(
        &mut self,
        token: u64,
        result: Result<super::LinkedChat, crate::client::ClientFailure>,
    ) -> Vec<Effect> {
        let Some(detail) = self
            .detail
            .as_mut()
            .filter(|d| d.panel.asking == Some(token))
        else {
            return Vec::new();
        };
        detail.panel.asking = None;
        let (repository_id, key) = (detail.repository_id, detail.key.clone());
        match result {
            Ok(_) => {
                detail.panel.ask_draft.clear();
                detail.panel.tab = IssueActivityTab::Threads;
                if !self.online {
                    return Vec::new();
                }
                let token = super::token_after(&mut self.next_token);
                if let Some(detail) = &mut self.detail {
                    detail.panel.linked_token = token;
                }
                vec![Effect::LoadIssueLinkedWork {
                    token,
                    repository_id,
                    keys: vec![key],
                }]
            }
            Err(failure) => crate::toasts::Toast::action_failed_retry(
                "Could not message the agent",
                &failure,
                Intent::Issues {
                    input: IssuesInput::SubmitDock,
                },
                crate::toasts::RetryTarget::Issues(repository_id),
            ),
        }
    }

    /// The work linked to the open issue arrived.
    pub(super) fn detail_linked(&mut self, token: u64, work: Option<LinkedWork>) -> bool {
        let Some(detail) = self
            .detail
            .as_mut()
            .filter(|d| d.panel.linked_token == token)
        else {
            return false;
        };
        if let Some(work) = work {
            self.linked.insert(work.key.clone(), work.clone());
            detail.panel.linked = Some(work);
        }
        true
    }

    // ----- inputs -----

    /// The detail's own inputs. `None` for one that is not.
    pub(super) fn detail_input(&mut self, input: IssuesInput) -> Option<Vec<Effect>> {
        match input {
            IssuesInput::SetActivityTab { tab } => {
                if let Some(detail) = &mut self.detail {
                    detail.panel.tab = tab;
                }
            }
            IssuesInput::SetDockMode { mode } => {
                if let Some(detail) = &mut self.detail {
                    detail.panel.dock_mode = mode;
                    detail.panel.dock_focus += 1;
                }
            }
            // "Start a thread": the Ask mode with the message box focused.
            IssuesInput::StartThread => {
                if let Some(detail) = &mut self.detail {
                    detail.panel.dock_mode = IssueDockMode::Ask;
                    detail.panel.dock_focus += 1;
                }
            }
            IssuesInput::SetDockDraft { text } => {
                if let Some(detail) = &mut self.detail {
                    match detail.panel.dock_mode {
                        IssueDockMode::Comment => detail.draft = text,
                        IssueDockMode::Ask => detail.panel.ask_draft = text,
                    }
                }
            }
            IssuesInput::SubmitDock => return Some(self.submit_dock(None)),
            IssuesInput::SetIssuePriority { priority_id } => {
                return Some(self.write_priority(priority_id));
            }
            // The app's: it pops the screen or opens the neighbour.
            IssuesInput::CloseDetail | IssuesInput::StepIssue { .. } => {}
            _ => return None,
        }
        Some(Vec::new())
    }

    // ----- the title bar -----

    /// The detail's title bar: the way back, the stepper, copy and open, "Start a thread".
    pub(super) fn detail_toolbar(
        &self,
        detail: &Detail,
        position: Option<&StepperView>,
        repository_name: &str,
    ) -> RouteToolbarView {
        let send = |input| Intent::Issues { input };
        let summary = detail.summary();
        let back = send(IssuesInput::CloseDetail);
        let mut secondary = Vec::new();
        if let Some(summary) = summary.filter(|s| !s.url.is_empty()) {
            secondary.push(ToolbarActionView::new(
                "Copy link",
                Intent::CopyText {
                    text: summary.url.clone(),
                    label: "link".to_owned(),
                },
            ));
            secondary.push(ToolbarActionView::new(
                format!("Open in {}", tracker_name(summary.tracker)),
                open_url(&summary.url),
            ));
        }
        let mut start = ToolbarActionView::new("Start a thread", send(IssuesInput::StartThread));
        if !self.online {
            start = start.disabled(OFFLINE_REASON);
        } else if detail.issue.is_none() {
            start = start.disabled("Waiting for the issue to load");
        }
        RouteToolbarView {
            breadcrumb: Some(BreadcrumbView::new(
                vec![
                    CrumbView::new("Issues", back.clone()),
                    CrumbView::new(repository_name, back),
                ],
                summary.map_or_else(|| detail.key.clone(), super::IssueSummary::display_key),
            )),
            stepper: position.map(|p| {
                p.toolbar("issue", |direction| {
                    send(IssuesInput::StepIssue { direction })
                })
            }),
            secondary,
            primary: Some(PrimaryActionView::new(start)),
            ..RouteToolbarView::default()
        }
    }
}

/// A transition as a menu row.
fn status_row(m: &IssueTransitionView, blocked: &Option<String>) -> IssueStatusRowView {
    let hint = match m.id.as_str() {
        "close:completed" => "Done".to_owned(),
        "close:notPlanned" => "Won\u{2019}t fix, stale".to_owned(),
        _ if m.asks_for_original => "Asks for the original".to_owned(),
        _ if m.to_label != m.label => format!("\u{2192} {}", m.to_label),
        _ => String::new(),
    };
    IssueStatusRowView {
        id: m.id.clone(),
        label: m.label.clone(),
        hint,
        icon: m.to_icon,
        tone: m.to_tone,
        current: false,
        asks_for_original: m.asks_for_original,
        can_choose: blocked.is_none(),
        disabled_reason: blocked.clone(),
        input: Some(IssuesInput::Transition {
            transition_id: m.id.clone(),
        }),
    }
}
