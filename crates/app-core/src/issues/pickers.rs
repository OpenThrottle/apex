//! The Issues screen's pickers, close reasons, type and milestone (OT plan 389a511d): see the
//! module docs of [`super`].
//!
//! Every picker is a [`Picker`] over [`PickerItem`]s built from candidates the tracker lists.
//! The candidates are kept in memory per repository ([`Kept`]); opening a picker shows what is
//! kept and asks the daemon, which answers from its own cache and decides when the tracker is
//! asked again. Only "Refresh" and "Try again" skip that cache. A list that cannot be read and is
//! not kept shows why, with "Try again": an empty picker means the tracker listed nothing.

use std::collections::HashMap;

use ot_client::domain::{
    IssueCapabilities, IssueLabel, IssueMilestone, IssuePermissions, IssuePriority,
    IssuePriorityRank, IssueState, IssueStateReason, IssueSummary, IssueTrackerKind, IssueType,
    IssueUser, RepositoryId, issue_key_from_url,
};

use super::{
    Detail, Gate, IssueStateIcon, IssueTransitionView, IssueWrite, IssuesInput, IssuesScreen,
    rank_label, rank_of_word, rank_word, state_text, state_tone,
};
use crate::client::{ClientFailure, FailureKind};
use crate::common::OFFLINE_REASON;
use crate::effect::Effect;
use crate::picker::{ChipColorView, Picker, PickerItem, PickerView, chip_color};

/// The kinds of candidates a picker lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IssueCandidateKind {
    Labels,
    Users,
    Milestones,
    Types,
    Priorities,
}

/// One answered listing of candidates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IssueCandidates {
    Labels(Vec<IssueLabel>),
    Users(Vec<IssueUser>),
    Milestones(Vec<IssueMilestone>),
    Types(Vec<IssueType>),
    Priorities(Vec<IssuePriority>),
}

/// Which picker: the open issue's, the new-issue sheet's or the list filter's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IssuePickerKind {
    /// The open issue's assignees (one on a tracker that takes one).
    Assignees,
    /// The open issue's labels.
    Labels,
    /// The open issue's type (single, clearable).
    IssueType,
    /// The open issue's milestone (single, clearable).
    Milestone,
    /// The open issue's priority (single, clearable).
    Priority,
    NewIssueAssignees,
    NewIssueLabels,
    /// "Assigned to…" on the list: one person, by login.
    FilterAssignee,
    FilterLabels,
    /// "Priority" on the list's filter bar: one rank.
    FilterPriority,
    /// S on the list: the focused row's status (the moves its tracker offers).
    RowStatus,
    /// A on the list: the focused row's assignees.
    RowAssignees,
    /// L on the list: the focused row's labels.
    RowLabels,
    /// P on the list: the focused row's priority.
    RowPriority,
}

impl IssuePickerKind {
    /// What the picker lists, when it is the tracker's candidates.
    const fn candidates(self) -> Option<IssueCandidateKind> {
        match self {
            Self::Assignees
            | Self::NewIssueAssignees
            | Self::FilterAssignee
            | Self::RowAssignees => Some(IssueCandidateKind::Users),
            Self::Labels | Self::NewIssueLabels | Self::FilterLabels | Self::RowLabels => {
                Some(IssueCandidateKind::Labels)
            }
            Self::IssueType => Some(IssueCandidateKind::Types),
            Self::Milestone => Some(IssueCandidateKind::Milestones),
            Self::RowPriority | Self::Priority => Some(IssueCandidateKind::Priorities),
            Self::FilterPriority | Self::RowStatus => None,
        }
    }

    const fn title(self) -> &'static str {
        match self {
            Self::Assignees
            | Self::NewIssueAssignees
            | Self::FilterAssignee
            | Self::RowAssignees => "Assignees",
            Self::Labels | Self::NewIssueLabels | Self::FilterLabels | Self::RowLabels => "Labels",
            Self::IssueType => "Type",
            Self::Milestone => "Milestone",
            Self::FilterPriority | Self::RowPriority | Self::Priority => "Priority",
            Self::RowStatus => "Status",
        }
    }

    const fn search_placeholder(self) -> &'static str {
        match self {
            Self::Assignees
            | Self::NewIssueAssignees
            | Self::FilterAssignee
            | Self::RowAssignees => "Filter people",
            Self::Labels | Self::NewIssueLabels | Self::FilterLabels | Self::RowLabels => {
                "Filter labels"
            }
            Self::IssueType => "Filter types",
            Self::Milestone => "Filter milestones",
            Self::FilterPriority | Self::RowPriority | Self::Priority => "Filter priorities",
            Self::RowStatus => "Filter statuses",
        }
    }

    /// One of the focused row's pickers on the list.
    pub(super) const fn is_row(self) -> bool {
        matches!(
            self,
            Self::RowStatus | Self::RowAssignees | Self::RowLabels | Self::RowPriority
        )
    }

    /// The open issue's.
    pub(super) const fn is_detail(self) -> bool {
        matches!(
            self,
            Self::Assignees | Self::Labels | Self::IssueType | Self::Milestone | Self::Priority
        )
    }

    pub(super) const fn is_new_issue(self) -> bool {
        matches!(self, Self::NewIssueAssignees | Self::NewIssueLabels)
    }
}

// ----- views -----

/// A person, as a chip or a row draws them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueUserView {
    /// What the tracker assigns by (`@me` for yourself, before the tracker says who that is).
    pub id: String,
    pub login: String,
    pub name: Option<String>,
    pub avatar_url: Option<String>,
}

impl IssueUserView {
    pub(super) fn of(user: &IssueUser) -> Self {
        Self {
            id: user.id.clone(),
            login: user.login.clone(),
            name: user
                .name
                .clone()
                .filter(|n| !n.is_empty() && *n != user.login),
            avatar_url: user.avatar_url.clone().filter(|u| !u.is_empty()),
        }
    }
}

/// A label chip: its colour, with readable text over it chosen from the design tokens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueLabelView {
    pub name: String,
    pub description: Option<String>,
    /// `None` for a label with no colour (Jira's): draw the default chip.
    pub color: Option<ChipColorView>,
}

impl IssueLabelView {
    pub(super) fn of(label: &IssueLabel) -> Self {
        Self {
            name: label.name.clone(),
            description: label.description.clone().filter(|d| !d.is_empty()),
            color: label.color.as_deref().and_then(chip_color),
        }
    }
}

/// The open issue's type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueTypeView {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub color: Option<ChipColorView>,
}

impl IssueTypeView {
    pub(super) fn of(kind: &IssueType) -> Self {
        Self {
            id: kind.id.clone(),
            name: kind.name.clone(),
            description: kind.description.clone().filter(|d| !d.is_empty()),
            color: kind.color.as_deref().and_then(chip_color),
        }
    }
}

/// The open issue's milestone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueMilestoneView {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    /// "Due 2027-01-31".
    pub due_label: Option<String>,
}

impl IssueMilestoneView {
    pub(super) fn of(milestone: &IssueMilestone) -> Self {
        Self {
            id: milestone.id.clone(),
            title: milestone.title.clone(),
            description: milestone.description.clone().filter(|d| !d.is_empty()),
            due_label: milestone
                .due_on
                .as_deref()
                .and_then(|due| due.get(..10))
                .map(|date| format!("Due {date}")),
        }
    }
}

/// A button that opens a picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueControlView {
    /// What `OpenPicker` takes.
    pub kind: IssuePickerKind,
    /// "Assignees", "Labels", "Type", "Milestone".
    pub label: String,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
}

/// "Assign yourself".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssignYourselfView {
    /// Sends `AssignYourself`.
    pub label: String,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
}

/// The open picker, as a popover draws it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueChoicePickerView {
    pub kind: IssuePickerKind,
    /// "Assignees".
    pub title: String,
    pub search_placeholder: String,
    /// The rows, the query and the highlight.
    pub picker: PickerView,
    /// The list is read for the first time, or again because the user asked.
    pub loading: bool,
    /// Why the list could not be read: "Could not read the people you can assign: …".
    pub error: Option<String>,
    /// Beside `error`; sends `RefreshPicker`.
    pub retry_label: String,
    /// "Refresh", for a list the tracker is asked for; sends `RefreshPicker`.
    pub refresh_label: Option<String>,
    pub can_refresh: bool,
    /// "Clear" is on offer: a single-select picker with something checked.
    pub can_clear: bool,
    pub clear_label: String,
    /// "Assign yourself", in the assignee pickers while nobody is checked.
    pub assign_yourself: Option<AssignYourselfView>,
    /// Closing does not send what was changed: offline.
    pub apply_disabled_reason: Option<String>,
}

/// The prompt Close as duplicate opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DuplicatePromptView {
    /// "Close as duplicate".
    pub heading: String,
    /// "Original issue".
    pub label: String,
    pub placeholder: String,
    /// As typed: a number, a key or a link.
    pub draft: String,
    /// Why the draft is not an issue (only once something was typed).
    pub error: Option<String>,
    /// The number or key the draft means.
    pub original: Option<String>,
    pub submit_label: String,
    pub cancel_label: String,
    pub can_submit: bool,
    pub submit_disabled_reason: Option<String>,
    pub submitting: bool,
}

// ----- state -----

/// Candidates read so far, and what the screen learned of each repository's tracker.
#[derive(Debug, Default)]
pub(super) struct Kept {
    labels: HashMap<RepositoryId, Vec<IssueLabel>>,
    users: HashMap<RepositoryId, Vec<IssueUser>>,
    milestones: HashMap<RepositoryId, Vec<IssueMilestone>>,
    types: HashMap<RepositoryId, Vec<IssueType>>,
    priorities: HashMap<RepositoryId, Vec<IssuePriority>>,
    /// What a loaded issue said its tracker can do and the viewer may do.
    caps: HashMap<RepositoryId, (IssueCapabilities, IssuePermissions)>,
    /// Reads on their way, and whether the user asked for one.
    loading: HashMap<(RepositoryId, IssueCandidateKind), bool>,
    /// Why the last read failed, where the user should know: nothing was kept, or they asked.
    failures: HashMap<(RepositoryId, IssueCandidateKind), String>,
}

impl Kept {
    pub(super) fn learn(
        &mut self,
        repository_id: RepositoryId,
        capabilities: IssueCapabilities,
        permissions: IssuePermissions,
    ) {
        self.caps.insert(repository_id, (capabilities, permissions));
    }

    fn store(&mut self, repository_id: RepositoryId, candidates: IssueCandidates) {
        match candidates {
            IssueCandidates::Labels(list) => {
                self.labels.insert(repository_id, list);
            }
            IssueCandidates::Users(list) => {
                self.users.insert(repository_id, list);
            }
            IssueCandidates::Milestones(list) => {
                self.milestones.insert(repository_id, list);
            }
            IssueCandidates::Types(list) => {
                self.types.insert(repository_id, list);
            }
            IssueCandidates::Priorities(list) => {
                self.priorities.insert(repository_id, list);
            }
        }
    }

    /// Forget every list: the tracker or its login changed, so they may be another one's.
    pub(super) fn forget_lists(&mut self) {
        *self = Self {
            caps: std::mem::take(&mut self.caps),
            loading: std::mem::take(&mut self.loading),
            ..Self::default()
        };
    }

    fn has(&self, repository_id: RepositoryId, kind: IssueCandidateKind) -> bool {
        match kind {
            IssueCandidateKind::Labels => self.labels.contains_key(&repository_id),
            IssueCandidateKind::Users => self.users.contains_key(&repository_id),
            IssueCandidateKind::Milestones => self.milestones.contains_key(&repository_id),
            IssueCandidateKind::Types => self.types.contains_key(&repository_id),
            IssueCandidateKind::Priorities => self.priorities.contains_key(&repository_id),
        }
    }

    fn labels(&self, repository_id: RepositoryId) -> &[IssueLabel] {
        self.labels.get(&repository_id).map_or(&[], Vec::as_slice)
    }

    fn users(&self, repository_id: RepositoryId) -> &[IssueUser] {
        self.users.get(&repository_id).map_or(&[], Vec::as_slice)
    }

    fn milestones(&self, repository_id: RepositoryId) -> &[IssueMilestone] {
        self.milestones
            .get(&repository_id)
            .map_or(&[], Vec::as_slice)
    }

    fn types(&self, repository_id: RepositoryId) -> &[IssueType] {
        self.types.get(&repository_id).map_or(&[], Vec::as_slice)
    }

    pub(super) fn priorities(&self, repository_id: RepositoryId) -> &[IssuePriority] {
        self.priorities
            .get(&repository_id)
            .map_or(&[], Vec::as_slice)
    }
}

/// The open picker.
#[derive(Debug)]
pub(super) struct OpenPicker {
    pub(super) kind: IssuePickerKind,
    repository_id: RepositoryId,
    /// The row a row picker is on.
    key: Option<String>,
    picker: Picker,
    /// What was checked when it opened: closing sends nothing when this is what is checked.
    original: Vec<String>,
}

/// What an optimistic write replaced.
#[derive(Debug)]
pub(super) struct Undo {
    pub(super) write: IssueWrite,
    pub(super) previous: Previous,
    /// What the error toast's Retry sends; `None` leaves the toast without one.
    pub(super) retry: Option<IssuesInput>,
}

#[derive(Debug)]
pub(super) enum Previous {
    Assignees(Vec<IssueUser>),
    Labels(Vec<IssueLabel>),
    Priority(Option<IssuePriority>),
    State(IssueState),
}

/// "Close as …" moves: the id the view carries, its label and the reason.
const CLOSE_CHOICES: [(&str, &str, IssueStateReason); 3] = [
    (
        "close:completed",
        "Close as completed",
        IssueStateReason::Completed,
    ),
    (
        "close:notPlanned",
        "Close as not planned",
        IssueStateReason::NotPlanned,
    ),
    (
        "close:duplicate",
        "Close as duplicate",
        IssueStateReason::Duplicate,
    ),
];

/// The reason a "Close as …" transition id stands for.
pub(super) fn close_reason_of(id: &str) -> Option<IssueStateReason> {
    CLOSE_CHOICES
        .iter()
        .find(|(choice, ..)| *choice == id)
        .map(|(.., reason)| *reason)
}

/// What a tracker offers when no issue of its has said: the trackers apex has pickers for.
fn default_capabilities(tracker: IssueTrackerKind) -> IssueCapabilities {
    let picker = |multiple_assignees, priority| IssueCapabilities {
        set_assignees: true,
        multiple_assignees,
        set_labels: true,
        priority,
        set_priority: priority,
        ..IssueCapabilities::default()
    };
    match tracker {
        IssueTrackerKind::GitHub => picker(true, false),
        IssueTrackerKind::Linear | IssueTrackerKind::Jira => picker(false, true),
        _ => IssueCapabilities::default(),
    }
}

/// Whoever is signed in, before the tracker says who that is.
fn yourself() -> IssueUser {
    IssueUser {
        id: super::ASSIGNEE_ME.to_owned(),
        login: "You".to_owned(),
        name: None,
        avatar_url: None,
    }
}

fn same_set(a: &[String], b: &[String], single: bool) -> bool {
    if single {
        return a == b;
    }
    a.len() == b.len() && a.iter().all(|id| b.contains(id))
}

/// The number or key a duplicate's original is named by: `42`, `#42`, `ENG-42` or a link to it.
fn parse_original(
    draft: &str,
    own_key: &str,
    tracker: Option<IssueTrackerKind>,
) -> Result<String, &'static str> {
    let draft = draft.trim();
    if draft.is_empty() {
        return Err("Enter the original issue's number or link");
    }
    let key = if draft.contains("://") {
        issue_key_from_url(draft).ok_or("That link is not an issue")?
    } else {
        let key = draft.trim_start_matches('#');
        let forge = tracker.is_none_or(|t| t.forge().is_some());
        if forge && (key.is_empty() || !key.bytes().all(|b| b.is_ascii_digit())) {
            return Err("Enter an issue number like 42 or #42, or paste its link");
        }
        if key.is_empty() || key.contains(char::is_whitespace) {
            return Err("Enter the issue's key, like ENG-42, or paste its link");
        }
        key.to_owned()
    };
    if key.eq_ignore_ascii_case(own_key.trim_start_matches('#')) {
        return Err("An issue cannot be a duplicate of itself");
    }
    Ok(key)
}

impl IssuesScreen {
    // ----- candidates -----

    /// Ask for a kind of candidates, once at a time. `refresh` (the user asked) skips the daemon's
    /// cache, and does not wait for a read that uses it.
    fn load_candidates(
        &mut self,
        repository_id: RepositoryId,
        kind: IssueCandidateKind,
        refresh: bool,
    ) -> Option<Effect> {
        let key = (repository_id, kind);
        let on_its_way = self.kept.loading.get(&key);
        if !self.online || on_its_way.is_some_and(|asked| *asked || !refresh) {
            return None;
        }
        self.kept.loading.insert(key, refresh);
        self.kept.failures.remove(&key);
        Some(Effect::LoadIssueCandidates {
            repository_id,
            kind,
            refresh,
        })
    }

    /// "Refresh" or "Try again" in the open picker.
    fn refresh_picker(&mut self) -> Vec<Effect> {
        let Some((repository_id, kind)) = self
            .picker
            .as_ref()
            .and_then(|open| Some((open.repository_id, open.kind.candidates()?)))
        else {
            return Vec::new();
        };
        self.load_candidates(repository_id, kind, true)
            .into_iter()
            .collect()
    }

    /// After an issue loaded: read the types and milestones, quietly, to know whether those
    /// controls exist.
    pub(super) fn load_quiet_candidates(&mut self, repository_id: RepositoryId) -> Vec<Effect> {
        let Some((caps, _)) = self.kept.caps.get(&repository_id).copied() else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        for (wanted, kind) in [
            (caps.issue_types, IssueCandidateKind::Types),
            (caps.milestones, IssueCandidateKind::Milestones),
        ] {
            if wanted && !self.kept.has(repository_id, kind) {
                effects.extend(self.load_candidates(repository_id, kind, false));
            }
        }
        effects
    }

    pub(super) fn candidates_loaded(
        &mut self,
        repository_id: RepositoryId,
        kind: IssueCandidateKind,
        refresh: bool,
        result: Result<IssueCandidates, ClientFailure>,
    ) -> Vec<Effect> {
        let key = (repository_id, kind);
        // A cached answer that lands while the user's refresh is on its way does not end that.
        if refresh || self.kept.loading.get(&key) != Some(&true) {
            self.kept.loading.remove(&key);
        }
        match result {
            Ok(candidates) => {
                self.kept.store(repository_id, candidates);
                self.kept.failures.remove(&key);
            }
            Err(failure) => {
                // The daemon answers with the people it keeps of this tracker and login whatever
                // the tracker says, so a refusal means those held here are of another one.
                if kind == IssueCandidateKind::Users
                    && !refresh
                    && failure.kind == FailureKind::Invalid
                {
                    self.kept.users.remove(&repository_id);
                }
                if refresh || !self.kept.has(repository_id, kind) {
                    let what = match kind {
                        IssueCandidateKind::Labels => "labels",
                        IssueCandidateKind::Users => "people you can assign",
                        IssueCandidateKind::Milestones => "milestones",
                        IssueCandidateKind::Types => "issue types",
                        IssueCandidateKind::Priorities => "priorities",
                    };
                    let why = failure.message.trim_start_matches("invalid input: ");
                    self.kept
                        .failures
                        .insert(key, format!("Could not read the {what}: {why}"));
                }
            }
        }
        Vec::new()
    }

    // ----- what the tracker and the viewer allow -----

    /// The shown repository's capabilities, and the viewer's permissions when an issue said.
    pub(super) fn repo_caps(&self) -> Option<(IssueCapabilities, Option<IssuePermissions>)> {
        let repository = self.repository?;
        if let Some((caps, perms)) = self.kept.caps.get(&repository) {
            return Some((*caps, Some(*perms)));
        }
        let tracker = self.list.as_ref()?.tracker;
        Some((default_capabilities(tracker), None))
    }

    /// Whether `kind`'s control exists and works now.
    pub(super) fn picker_access(&self, kind: IssuePickerKind) -> Gate {
        let blocked = |reason: Option<&'static str>| match reason {
            Some(reason) => Gate::Disabled(reason),
            None if !self.online => Gate::Disabled(OFFLINE_REASON),
            None => Gate::Enabled,
        };
        if kind.is_detail() {
            let Some(detail) = &self.detail else {
                return Gate::Hidden;
            };
            let Some(issue) = &detail.issue else {
                return Gate::Hidden;
            };
            let (caps, perms) = (&issue.capabilities, &issue.permissions);
            let repository = detail.repository_id;
            let allowed = match kind {
                IssuePickerKind::Assignees => caps.set_assignees && perms.can_set_assignees,
                IssuePickerKind::Labels => caps.set_labels && perms.can_set_labels,
                IssuePickerKind::IssueType => {
                    caps.issue_types && !self.kept.types(repository).is_empty()
                }
                IssuePickerKind::Milestone => {
                    caps.milestones && !self.kept.milestones(repository).is_empty()
                }
                IssuePickerKind::Priority => caps.priority && caps.set_priority,
                _ => false,
            };
            if !allowed {
                return Gate::Hidden;
            }
            return blocked(
                (self.online && detail.working.is_some()).then_some("Another change is being made"),
            );
        }
        let Some((caps, perms)) = self.repo_caps() else {
            return Gate::Hidden;
        };
        let (assign, label) = (caps.set_assignees, caps.set_labels);
        match kind {
            IssuePickerKind::NewIssueAssignees | IssuePickerKind::NewIssueLabels => {
                let Some(form) = &self.new_issue else {
                    return Gate::Hidden;
                };
                let allowed = if kind == IssuePickerKind::NewIssueAssignees {
                    assign && perms.is_none_or(|p| p.can_set_assignees)
                } else {
                    label && perms.is_none_or(|p| p.can_set_labels)
                };
                if !allowed {
                    return Gate::Hidden;
                }
                blocked(form.token.is_some().then_some("Creating the issue"))
            }
            IssuePickerKind::FilterAssignee | IssuePickerKind::FilterLabels => {
                let allowed = if kind == IssuePickerKind::FilterAssignee {
                    assign
                } else {
                    label
                };
                if !allowed || self.unavailable.is_some() {
                    return Gate::Hidden;
                }
                blocked(None)
            }
            IssuePickerKind::FilterPriority => {
                if !caps.priority || self.unavailable.is_some() {
                    return Gate::Hidden;
                }
                blocked(None)
            }
            IssuePickerKind::RowStatus
            | IssuePickerKind::RowAssignees
            | IssuePickerKind::RowLabels
            | IssuePickerKind::RowPriority => match self.focused_key() {
                Some(key) => self.row_access(kind, &key),
                None => Gate::Hidden,
            },
            _ => Gate::Hidden,
        }
    }

    /// The button that opens `kind`, where it is on offer.
    pub(super) fn control(&self, kind: IssuePickerKind) -> Option<IssueControlView> {
        let (enabled, disabled_reason) = match self.picker_access(kind) {
            Gate::Hidden => return None,
            Gate::Enabled => (true, None),
            Gate::Disabled(reason) => (false, Some(reason.to_owned())),
        };
        Some(IssueControlView {
            kind,
            label: kind.title().to_owned(),
            enabled,
            disabled_reason,
        })
    }

    /// Whether the open issue is open and its tracker closes with a reason.
    pub(super) fn offers_close_reasons(detail: &Detail) -> bool {
        detail.issue.as_ref().is_some_and(|issue| {
            issue.capabilities.close_reasons && issue.summary.state.category.is_open()
        }) && detail.transitions.iter().any(|t| t.id == "close")
    }

    /// The transition menu: a tracker with close reasons gets three closes in place of one.
    pub(super) fn transition_views(detail: &Detail) -> Vec<IssueTransitionView> {
        let reasons = Self::offers_close_reasons(detail);
        let mut views = Vec::new();
        for transition in &detail.transitions {
            if reasons && transition.id == "close" {
                for (id, label, reason) in CLOSE_CHOICES {
                    let to = IssueState {
                        reason: Some(reason),
                        ..transition.to.clone()
                    };
                    views.push(IssueTransitionView {
                        id: id.to_owned(),
                        label: label.to_owned(),
                        to_label: state_text(&to),
                        to_tone: state_tone(to.category),
                        to_icon: IssueStateIcon::of(&to),
                        asks_for_original: reason == IssueStateReason::Duplicate,
                    });
                }
            } else {
                views.push(IssueTransitionView {
                    id: transition.id.clone(),
                    label: transition.name.clone(),
                    to_label: state_text(&transition.to),
                    to_tone: state_tone(transition.to.category),
                    to_icon: IssueStateIcon::of(&transition.to),
                    asks_for_original: false,
                });
            }
        }
        views
    }

    // ----- the duplicate prompt -----

    pub(super) fn duplicate_view(&self, detail: &Detail) -> Option<DuplicatePromptView> {
        let draft = detail.duplicate.as_ref()?;
        let tracker = detail.summary().map(|s| s.tracker);
        let parsed = parse_original(draft, &detail.key, tracker);
        let blocked = self.duplicate_blocked(detail, &parsed);
        Some(DuplicatePromptView {
            heading: "Close as duplicate".to_owned(),
            label: "Original issue".to_owned(),
            placeholder: "Issue number or link".to_owned(),
            draft: draft.clone(),
            error: match &parsed {
                Err(why) if !draft.trim().is_empty() => Some((*why).to_owned()),
                _ => None,
            },
            original: parsed.as_ref().ok().cloned(),
            submit_label: "Close as duplicate".to_owned(),
            cancel_label: "Cancel".to_owned(),
            can_submit: blocked.is_none(),
            submit_disabled_reason: blocked.map(str::to_owned),
            submitting: detail.transitioning.is_some(),
        })
    }

    fn duplicate_blocked(
        &self,
        detail: &Detail,
        parsed: &Result<String, &'static str>,
    ) -> Option<&'static str> {
        if !self.online {
            Some(OFFLINE_REASON)
        } else if detail.transitioning.is_some() {
            Some("Closing the issue")
        } else if !Self::offers_close_reasons(detail) {
            Some("This issue cannot be closed as a duplicate now")
        } else {
            parsed.as_ref().err().copied()
        }
    }

    fn submit_duplicate(&mut self) -> Vec<Effect> {
        let Some(detail) = &self.detail else {
            return Vec::new();
        };
        let Some(draft) = &detail.duplicate else {
            return Vec::new();
        };
        let parsed = parse_original(draft, &detail.key, detail.summary().map(|s| s.tracker));
        if self.duplicate_blocked(detail, &parsed).is_some() {
            return Vec::new();
        }
        let Ok(original) = parsed else {
            return Vec::new();
        };
        let Some(detail) = &mut self.detail else {
            return Vec::new();
        };
        detail.transitioning = Some("close:duplicate".to_owned());
        let (repository_id, key) = (detail.repository_id, detail.key.clone());
        let to = detail
            .transitions
            .iter()
            .find(|t| t.id == "close")
            .map(|t| IssueState {
                reason: Some(IssueStateReason::Duplicate),
                ..t.to.clone()
            });
        self.show_state_at_once(
            repository_id,
            &key,
            to,
            IssuesInput::Transition {
                transition_id: "close:duplicate".to_owned(),
            },
        );
        vec![Effect::TransitionIssue {
            repository_id,
            key,
            transition: "close".to_owned(),
            reason: Some(IssueStateReason::Duplicate),
            duplicate_of: Some(original),
        }]
    }

    // ----- inputs -----

    pub(super) fn picker_input(&mut self, input: IssuesInput) -> Vec<Effect> {
        match input {
            IssuesInput::OpenPicker { kind } => self.open_picker(kind),
            IssuesInput::SetPickerQuery { text } => {
                if let Some(open) = &mut self.picker {
                    open.picker.set_query(text);
                }
                Vec::new()
            }
            IssuesInput::MovePickerHighlight { delta } => {
                self.with_picker(|picker, items| picker.move_highlight(items, delta));
                Vec::new()
            }
            IssuesInput::TogglePickerRow { id } => {
                self.with_picker(|picker, items| picker.toggle(items, &id, None));
                Vec::new()
            }
            IssuesInput::TogglePickerHighlighted => {
                self.with_picker(|picker, items| picker.toggle_highlighted(items, None));
                Vec::new()
            }
            IssuesInput::ClearPicker => {
                if let Some(open) = &mut self.picker {
                    open.picker.clear();
                }
                Vec::new()
            }
            IssuesInput::ClosePicker => self.close_picker(),
            IssuesInput::RefreshPicker => self.refresh_picker(),
            IssuesInput::AssignYourself => self.assign_yourself(),
            IssuesInput::SetDuplicateDraft { text } => {
                if let Some(detail) = &mut self.detail
                    && let Some(draft) = &mut detail.duplicate
                {
                    *draft = text;
                }
                Vec::new()
            }
            IssuesInput::SubmitDuplicate => self.submit_duplicate(),
            IssuesInput::CancelDuplicate => {
                if let Some(detail) = &mut self.detail
                    && detail.transitioning.is_none()
                {
                    detail.duplicate = None;
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// Run `f` on the open picker and the rows it is over.
    fn with_picker<R>(&mut self, f: impl FnOnce(&mut Picker, &[PickerItem]) -> R) -> Option<R> {
        let mut open = self.picker.take()?;
        let items = self.picker_items(&open);
        let result = f(&mut open.picker, &items);
        self.picker = Some(open);
        Some(result)
    }

    /// The open issue's pickers close with it.
    pub(super) fn drop_detail_picker(&mut self) {
        if self.picker.as_ref().is_some_and(|p| p.kind.is_detail()) {
            self.picker = None;
        }
    }

    /// Whether `kind` picks one row: a tracker that takes one assignee, a person to filter by,
    /// a type, a milestone.
    fn is_single(&self, kind: IssuePickerKind) -> bool {
        match kind {
            IssuePickerKind::FilterAssignee
            | IssuePickerKind::IssueType
            | IssuePickerKind::Milestone
            | IssuePickerKind::Priority
            | IssuePickerKind::FilterPriority
            | IssuePickerKind::RowStatus
            | IssuePickerKind::RowPriority => true,
            IssuePickerKind::Labels
            | IssuePickerKind::NewIssueLabels
            | IssuePickerKind::FilterLabels
            | IssuePickerKind::RowLabels => false,
            IssuePickerKind::Assignees => self
                .detail
                .as_ref()
                .and_then(|d| d.issue.as_ref())
                .is_none_or(|i| !i.capabilities.multiple_assignees),
            IssuePickerKind::NewIssueAssignees | IssuePickerKind::RowAssignees => self
                .repo_caps()
                .is_none_or(|(caps, _)| !caps.multiple_assignees),
        }
    }

    /// The ids checked now for `kind`.
    fn current_ids(&self, kind: IssuePickerKind) -> Vec<String> {
        let summary = self.detail.as_ref().and_then(Detail::summary);
        let issue = self.detail.as_ref().and_then(|d| d.issue.as_ref());
        match kind {
            IssuePickerKind::Assignees => summary
                .map(|s| s.assignees.iter().map(|u| u.id.clone()).collect())
                .unwrap_or_default(),
            IssuePickerKind::Labels => summary
                .map(|s| s.labels.iter().map(|l| l.name.clone()).collect())
                .unwrap_or_default(),
            IssuePickerKind::IssueType => issue
                .and_then(|i| i.issue_type.as_ref())
                .map(|t| vec![t.id.clone()])
                .unwrap_or_default(),
            IssuePickerKind::Milestone => issue
                .and_then(|i| i.milestone.as_ref())
                .map(|m| vec![m.id.clone()])
                .unwrap_or_default(),
            IssuePickerKind::Priority => summary
                .and_then(|s| s.priority.as_ref())
                .filter(|p| !p.id.is_empty())
                .map(|p| vec![p.id.clone()])
                .unwrap_or_default(),
            IssuePickerKind::NewIssueAssignees => self
                .new_issue
                .as_ref()
                .map(|f| f.assignees.clone())
                .unwrap_or_default(),
            IssuePickerKind::NewIssueLabels => self
                .new_issue
                .as_ref()
                .map(|f| f.labels.clone())
                .unwrap_or_default(),
            IssuePickerKind::FilterAssignee => {
                if self.assignee_mode == super::IssueAssigneeMode::Someone
                    && !self.assignee.is_empty()
                {
                    vec![self.assignee.clone()]
                } else {
                    Vec::new()
                }
            }
            IssuePickerKind::FilterLabels => self.labels.clone(),
            IssuePickerKind::FilterPriority => self
                .priority
                .map(|rank| vec![rank_word(rank).to_owned()])
                .unwrap_or_default(),
            IssuePickerKind::RowStatus => Vec::new(),
            IssuePickerKind::RowAssignees => self
                .focused_summary()
                .map(|s| s.assignees.iter().map(|u| u.id.clone()).collect())
                .unwrap_or_default(),
            IssuePickerKind::RowLabels => self
                .focused_summary()
                .map(|s| s.labels.iter().map(|l| l.name.clone()).collect())
                .unwrap_or_default(),
            IssuePickerKind::RowPriority => self
                .focused_summary()
                .and_then(|s| s.priority.as_ref())
                .filter(|p| !p.id.is_empty())
                .map(|p| vec![p.id.clone()])
                .unwrap_or_default(),
        }
    }

    /// The summary of the focused row.
    pub(super) fn focused_summary(&self) -> Option<&IssueSummary> {
        let key = self.focus.as_deref()?;
        self.list.as_ref()?.issues.iter().find(|i| i.key == key)
    }

    fn open_picker(&mut self, kind: IssuePickerKind) -> Vec<Effect> {
        if self.picker_access(kind) != Gate::Enabled {
            return Vec::new();
        }
        let repository_id = if kind.is_detail() {
            self.detail.as_ref().map(|d| d.repository_id)
        } else {
            self.repository
        };
        let Some(repository_id) = repository_id else {
            return Vec::new();
        };
        // Another picker, left open, applies first.
        let mut effects = self.close_picker();
        let row = kind.is_row().then(|| self.focused_key()).flatten();
        if kind.is_row() && row.is_none() {
            return effects;
        }
        let checked = self.current_ids(kind);
        let picker = if self.is_single(kind) {
            Picker::single()
        } else {
            Picker::multi()
        }
        .with_checked(checked.clone());
        self.picker = Some(OpenPicker {
            kind,
            repository_id,
            key: row.clone(),
            picker,
            original: checked,
        });
        if let Some(candidates) = kind.candidates() {
            effects.extend(self.load_candidates(repository_id, candidates, false));
        }
        if kind == IssuePickerKind::RowStatus
            && let Some(key) = row
        {
            effects.extend(self.load_row_moves(&key));
        }
        effects
    }

    /// The rows of an open picker.
    fn picker_items(&self, open: &OpenPicker) -> Vec<PickerItem> {
        let repository = open.repository_id;
        let summary = if open.kind.is_row() {
            open.key
                .as_deref()
                .and_then(|key| self.list.as_ref()?.issues.iter().find(|i| i.key == key))
        } else {
            self.detail.as_ref().and_then(Detail::summary)
        };
        match open.kind {
            IssuePickerKind::Assignees
            | IssuePickerKind::NewIssueAssignees
            | IssuePickerKind::RowAssignees => {
                let mut items: Vec<PickerItem> =
                    self.kept.users(repository).iter().map(user_item).collect();
                // Someone assigned who the tracker did not list stays a row, so unchecking works.
                if matches!(
                    open.kind,
                    IssuePickerKind::Assignees | IssuePickerKind::RowAssignees
                ) {
                    for user in summary.iter().flat_map(|s| &s.assignees) {
                        if !items.iter().any(|i| i.id == user.id) {
                            items.push(user_item(user));
                        }
                    }
                }
                items
            }
            IssuePickerKind::FilterAssignee => self
                .kept
                .users(repository)
                .iter()
                .map(|user| {
                    let mut item = user_item(user);
                    item.id = user.login.clone();
                    item
                })
                .collect(),
            IssuePickerKind::Labels
            | IssuePickerKind::NewIssueLabels
            | IssuePickerKind::FilterLabels
            | IssuePickerKind::RowLabels => {
                let mut items: Vec<PickerItem> = self
                    .kept
                    .labels(repository)
                    .iter()
                    .map(label_item)
                    .collect();
                if matches!(
                    open.kind,
                    IssuePickerKind::Labels | IssuePickerKind::RowLabels
                ) {
                    for label in summary.iter().flat_map(|s| &s.labels) {
                        if !items.iter().any(|i| i.id == label.name) {
                            items.push(label_item(label));
                        }
                    }
                }
                items
            }
            IssuePickerKind::FilterPriority => [
                IssuePriorityRank::Urgent,
                IssuePriorityRank::High,
                IssuePriorityRank::Medium,
                IssuePriorityRank::Low,
                IssuePriorityRank::None,
            ]
            .into_iter()
            .map(|rank| PickerItem::new(rank_word(rank).to_owned(), rank_label(rank).to_owned()))
            .collect(),
            IssuePickerKind::RowPriority | IssuePickerKind::Priority => self
                .kept
                .priorities(repository)
                .iter()
                .map(|p| PickerItem::new(p.id.clone(), p.name.clone()))
                .collect(),
            IssuePickerKind::RowStatus => open.key.as_deref().map_or_else(Vec::new, |key| {
                self.row_moves_for(key)
                    .0
                    .iter()
                    .map(|t| {
                        PickerItem::new(t.id.clone(), t.name.clone())
                            .subtitle(Some(state_text(&t.to)))
                    })
                    .collect()
            }),
            IssuePickerKind::IssueType => self
                .kept
                .types(repository)
                .iter()
                .map(|kind| {
                    PickerItem::new(kind.id.clone(), kind.name.clone())
                        .subtitle(kind.description.clone())
                        .color(kind.color.clone())
                })
                .collect(),
            IssuePickerKind::Milestone => self
                .kept
                .milestones(repository)
                .iter()
                .map(|m| {
                    let due = m
                        .due_on
                        .as_deref()
                        .and_then(|due| due.get(..10))
                        .map(|date| format!("Due {date}"));
                    PickerItem::new(m.id.clone(), m.title.clone())
                        .subtitle(m.description.clone().or(due))
                })
                .collect(),
        }
    }

    // ----- closing: apply what changed -----

    fn close_picker(&mut self) -> Vec<Effect> {
        let Some(open) = self.picker.take() else {
            return Vec::new();
        };
        let now = open.picker.checked().to_vec();
        if same_set(&now, &open.original, open.picker.is_single()) {
            return Vec::new();
        }
        match open.kind {
            IssuePickerKind::Assignees => self.write_assignees(now),
            IssuePickerKind::Labels => self.write_labels(now),
            IssuePickerKind::IssueType => self.write_waiting(
                IssuePickerKind::IssueType,
                IssueWrite::SetType {
                    type_id: now.first().cloned(),
                },
            ),
            IssuePickerKind::Milestone => self.write_waiting(
                IssuePickerKind::Milestone,
                IssueWrite::SetMilestone {
                    milestone_id: now.first().cloned(),
                },
            ),
            IssuePickerKind::Priority => self.write_priority(now.first().cloned()),
            IssuePickerKind::NewIssueAssignees => {
                if let Some(form) = &mut self.new_issue {
                    form.assignees = now;
                }
                Vec::new()
            }
            IssuePickerKind::NewIssueLabels => {
                if let Some(form) = &mut self.new_issue {
                    form.labels = now;
                }
                Vec::new()
            }
            IssuePickerKind::FilterAssignee => {
                match now.into_iter().next() {
                    Some(login) => {
                        self.assignee = login;
                        self.assignee_mode = super::IssueAssigneeMode::Someone;
                    }
                    None => {
                        self.assignee.clear();
                        self.assignee_mode = super::IssueAssigneeMode::Anyone;
                    }
                }
                self.filter_changed()
            }
            IssuePickerKind::FilterLabels => {
                self.labels = now;
                self.filter_changed()
            }
            IssuePickerKind::FilterPriority => {
                self.priority = now.first().and_then(|word| rank_of_word(word));
                self.filter_changed()
            }
            IssuePickerKind::RowAssignees => match open.key {
                Some(key) => self.set_row_assignees(&key, now),
                None => Vec::new(),
            },
            IssuePickerKind::RowLabels => match open.key {
                Some(key) => self.set_row_labels(&key, now),
                None => Vec::new(),
            },
            IssuePickerKind::RowPriority => match open.key {
                Some(key) => self.set_row_priority(&key, now.first().cloned()),
                None => Vec::new(),
            },
            IssuePickerKind::RowStatus => match (open.key, now.first()) {
                (Some(key), Some(id)) => self.set_row_status(&key, id),
                _ => Vec::new(),
            },
        }
    }

    /// Change `f` in the open issue's summary and in its list row.
    pub(super) fn change_summary(
        &mut self,
        repository_id: RepositoryId,
        key: &str,
        f: impl Fn(&mut IssueSummary),
    ) {
        if let Some(detail) = self
            .detail
            .as_mut()
            .filter(|d| d.repository_id == repository_id && d.key == key)
        {
            match (&mut detail.issue, &mut detail.summary) {
                (Some(issue), _) => f(&mut issue.summary),
                (None, Some(summary)) => f(summary),
                (None, None) => {}
            }
        }
        if Some(repository_id) == self.repository
            && let Some(row) = self
                .list
                .as_mut()
                .and_then(|l| l.issues.iter_mut().find(|i| i.key == key))
        {
            f(row);
            self.cache_listing(None);
        }
    }

    /// Put back what an optimistic write replaced.
    pub(super) fn undo(&mut self, repository_id: RepositoryId, key: &str, previous: Previous) {
        match previous {
            Previous::Priority(priority) => {
                self.change_summary(repository_id, key, |s| s.priority.clone_from(&priority));
            }
            Previous::State(state) => {
                self.change_summary(repository_id, key, |s| s.state.clone_from(&state));
            }
            Previous::Assignees(users) => {
                self.change_summary(repository_id, key, |s| s.assignees.clone_from(&users));
            }
            Previous::Labels(labels) => {
                self.change_summary(repository_id, key, |s| s.labels.clone_from(&labels));
            }
        }
    }

    /// The assignees `ids` name, as the chips show them until the tracker answers.
    pub(super) fn users_named(
        &self,
        repository_id: RepositoryId,
        ids: &[String],
    ) -> Vec<IssueUser> {
        ids.iter()
            .map(|id| {
                self.kept
                    .users(repository_id)
                    .iter()
                    .chain(
                        self.detail
                            .as_ref()
                            .and_then(Detail::summary)
                            .iter()
                            .flat_map(|s| &s.assignees),
                    )
                    .chain(
                        self.list
                            .iter()
                            .flat_map(|l| &l.issues)
                            .flat_map(|s| &s.assignees),
                    )
                    .find(|user| user.id == *id)
                    .cloned()
                    .unwrap_or_else(|| {
                        if id == super::ASSIGNEE_ME {
                            yourself()
                        } else {
                            IssueUser::named(id.clone())
                        }
                    })
            })
            .collect()
    }

    pub(super) fn labels_named(
        &self,
        repository_id: RepositoryId,
        names: &[String],
    ) -> Vec<IssueLabel> {
        names
            .iter()
            .map(|name| {
                self.kept
                    .labels(repository_id)
                    .iter()
                    .find(|label| label.name.eq_ignore_ascii_case(name))
                    .cloned()
                    .unwrap_or_else(|| IssueLabel::named(name.clone()))
            })
            .collect()
    }

    /// Replace the assignees: shown at once, sent as one write, put back if refused.
    fn write_assignees(&mut self, ids: Vec<String>) -> Vec<Effect> {
        if self.picker_access(IssuePickerKind::Assignees) != Gate::Enabled {
            return Vec::new();
        }
        let Some(detail) = &self.detail else {
            return Vec::new();
        };
        let (repository_id, key) = (detail.repository_id, detail.key.clone());
        let previous = detail
            .summary()
            .map(|s| s.assignees.clone())
            .unwrap_or_default();
        let users = self.users_named(repository_id, &ids);
        let write = IssueWrite::SetAssignees { assignees: ids };
        self.change_summary(repository_id, &key, |s| s.assignees.clone_from(&users));
        if let Some(detail) = &mut self.detail {
            detail.undo = Some(Undo {
                write: write.clone(),
                previous: Previous::Assignees(previous),
                retry: None,
            });
        }
        self.start_write(write)
    }

    fn write_labels(&mut self, names: Vec<String>) -> Vec<Effect> {
        if self.picker_access(IssuePickerKind::Labels) != Gate::Enabled {
            return Vec::new();
        }
        let Some(detail) = &self.detail else {
            return Vec::new();
        };
        let (repository_id, key) = (detail.repository_id, detail.key.clone());
        let previous = detail
            .summary()
            .map(|s| s.labels.clone())
            .unwrap_or_default();
        let labels = self.labels_named(repository_id, &names);
        let write = IssueWrite::SetLabels { labels: names };
        self.change_summary(repository_id, &key, |s| s.labels.clone_from(&labels));
        if let Some(detail) = &mut self.detail {
            detail.undo = Some(Undo {
                write: write.clone(),
                previous: Previous::Labels(previous),
                retry: None,
            });
        }
        self.start_write(write)
    }

    /// Set (or clear) the open issue's priority: shown at once, sent as one write, put back with
    /// an error toast and Retry if the tracker refuses.
    pub(super) fn write_priority(&mut self, priority_id: Option<String>) -> Vec<Effect> {
        if self.picker_access(IssuePickerKind::Priority) != Gate::Enabled {
            return Vec::new();
        }
        let Some(detail) = &self.detail else {
            return Vec::new();
        };
        let (repository_id, key) = (detail.repository_id, detail.key.clone());
        let chosen: Option<IssuePriority> = match &priority_id {
            Some(id) => match self
                .kept
                .priorities(repository_id)
                .iter()
                .find(|p| p.id == *id)
            {
                Some(priority) => Some(priority.clone()),
                None => return Vec::new(),
            },
            None => None,
        };
        let previous = detail.summary().and_then(|s| s.priority.clone());
        let write = IssueWrite::SetPriority {
            priority_id: priority_id.clone(),
        };
        self.change_summary(repository_id, &key, |s| s.priority.clone_from(&chosen));
        if let Some(detail) = &mut self.detail {
            detail.undo = Some(Undo {
                write: write.clone(),
                previous: Previous::Priority(previous),
                retry: Some(IssuesInput::SetIssuePriority { priority_id }),
            });
        }
        self.start_write(write)
    }

    /// A write that waits for the tracker: nothing changes until it answers.
    fn write_waiting(&mut self, kind: IssuePickerKind, write: IssueWrite) -> Vec<Effect> {
        if self.picker_access(kind) != Gate::Enabled {
            return Vec::new();
        }
        self.start_write(write)
    }

    fn assign_yourself(&mut self) -> Vec<Effect> {
        match self.picker.as_ref().map(|open| open.kind) {
            Some(
                kind @ (IssuePickerKind::Assignees
                | IssuePickerKind::NewIssueAssignees
                | IssuePickerKind::RowAssignees),
            ) => {
                if let Some(open) = &mut self.picker {
                    let mut ids: Vec<String> = if open.picker.is_single() {
                        Vec::new()
                    } else {
                        open.picker.checked().to_vec()
                    };
                    if !ids.iter().any(|id| id == super::ASSIGNEE_ME) {
                        ids.push(super::ASSIGNEE_ME.to_owned());
                    }
                    open.picker.set_checked(ids);
                }
                if matches!(
                    kind,
                    IssuePickerKind::Assignees | IssuePickerKind::RowAssignees
                ) {
                    return self.close_picker();
                }
                Vec::new()
            }
            Some(_) => Vec::new(),
            None => {
                let nobody = self
                    .detail
                    .as_ref()
                    .and_then(Detail::summary)
                    .is_some_and(|s| s.assignees.is_empty());
                if nobody {
                    self.write_assignees(vec![super::ASSIGNEE_ME.to_owned()])
                } else {
                    Vec::new()
                }
            }
        }
    }

    // ----- views -----

    pub(super) fn assign_yourself_view(&self, detail: &Detail) -> Option<AssignYourselfView> {
        let nobody = detail.summary().is_some_and(|s| s.assignees.is_empty());
        if !nobody {
            return None;
        }
        let (enabled, disabled_reason) = match self.picker_access(IssuePickerKind::Assignees) {
            Gate::Hidden => return None,
            Gate::Enabled => (true, None),
            Gate::Disabled(reason) => (false, Some(reason.to_owned())),
        };
        Some(AssignYourselfView {
            label: "Assign yourself".to_owned(),
            enabled,
            disabled_reason,
        })
    }

    pub(super) fn picker_view(&self) -> Option<IssueChoicePickerView> {
        let open = self.picker.as_ref()?;
        let access = self.picker_access(open.kind);
        if access == Gate::Hidden {
            return None;
        }
        let items = self.picker_items(open);
        let list = open
            .kind
            .candidates()
            .map(|kind| (open.repository_id, kind));
        let held = list.is_none_or(|(repository_id, kind)| self.kept.has(repository_id, kind));
        let error = list.and_then(|list| self.kept.failures.get(&list).cloned());
        let loading = match (list, open.key.as_deref()) {
            // A read behind the list on screen does not show.
            (Some(list), _) => self
                .kept
                .loading
                .get(&list)
                .is_some_and(|asked| *asked || !held),
            (None, Some(key)) if open.kind == IssuePickerKind::RowStatus => {
                self.row_moves_for(key).1
            }
            (None, _) => false,
        };
        let mut picker = open.picker.view(&items);
        // Without the list, no row does not mean there is nobody: it is on its way or `error` says why.
        if !held {
            picker.empty_message = picker
                .empty_message
                .filter(|_| !loading && error.is_none())
                .map(|message| {
                    if self.online {
                        message
                    } else {
                        OFFLINE_REASON.to_owned()
                    }
                });
        }
        let assignable = matches!(
            open.kind,
            IssuePickerKind::Assignees
                | IssuePickerKind::NewIssueAssignees
                | IssuePickerKind::RowAssignees
        );
        Some(IssueChoicePickerView {
            kind: open.kind,
            title: open.kind.title().to_owned(),
            search_placeholder: open.kind.search_placeholder().to_owned(),
            picker,
            loading,
            error,
            retry_label: "Try again".to_owned(),
            refresh_label: list.is_some().then(|| "Refresh".to_owned()),
            can_refresh: self.online && !loading,
            can_clear: open.picker.is_single() && !open.picker.checked().is_empty(),
            clear_label: "Clear".to_owned(),
            assign_yourself: (assignable && open.picker.checked().is_empty()).then(|| {
                let (enabled, disabled_reason) = match access {
                    Gate::Disabled(reason) => (false, Some(reason.to_owned())),
                    _ => (true, None),
                };
                AssignYourselfView {
                    label: "Assign yourself".to_owned(),
                    enabled,
                    disabled_reason,
                }
            }),
            apply_disabled_reason: (!self.online && open.kind.is_detail())
                .then(|| OFFLINE_REASON.to_owned()),
        })
    }

    /// Chips for the ids picked in the new-issue sheet.
    pub(super) fn user_views(
        &self,
        repository: Option<RepositoryId>,
        ids: &[String],
    ) -> Vec<IssueUserView> {
        ids.iter()
            .map(|id| {
                repository
                    .and_then(|r| self.kept.users(r).iter().find(|u| u.id == *id))
                    .map_or_else(
                        || {
                            IssueUserView::of(&if id == super::ASSIGNEE_ME {
                                yourself()
                            } else {
                                IssueUser::named(id.clone())
                            })
                        },
                        IssueUserView::of,
                    )
            })
            .collect()
    }

    /// Chips for label names, with the colours the tracker gave them where they were read.
    pub(super) fn label_views(
        &self,
        repository: Option<RepositoryId>,
        names: &[String],
    ) -> Vec<IssueLabelView> {
        names
            .iter()
            .map(|name| {
                let kept = repository.and_then(|r| {
                    self.kept
                        .labels(r)
                        .iter()
                        .find(|l| l.name.eq_ignore_ascii_case(name))
                });
                IssueLabelView::of(
                    &kept
                        .cloned()
                        .unwrap_or_else(|| IssueLabel::named(name.clone())),
                )
            })
            .collect()
    }

    /// The person the list is filtered to.
    pub(super) fn filter_user_view(&self) -> IssueUserView {
        let kept = self
            .repository
            .and_then(|r| self.kept.users(r).iter().find(|u| u.login == self.assignee));
        IssueUserView::of(
            &kept
                .cloned()
                .unwrap_or_else(|| IssueUser::named(self.assignee.clone())),
        )
    }
}

fn user_item(user: &IssueUser) -> PickerItem {
    PickerItem::new(user.id.clone(), user.login.clone())
        .subtitle(user.name.clone().filter(|name| *name != user.login))
        .avatar(user.avatar_url.clone())
}

fn label_item(label: &IssueLabel) -> PickerItem {
    PickerItem::new(label.name.clone(), label.name.clone())
        .subtitle(label.description.clone())
        .color(label.color.clone())
}
