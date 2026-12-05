//! The Issues browser (OT plan 01a2344c): one repository's issues from the tracker it is bound
//! to (its forge's, Linear or Jira), filtered by state, assignee, label and text; an issue's
//! detail with its body, comments, a comment composer and the tracker's own transitions; and a
//! "New issue" sheet.
//!
//! **Where it lives.** [`IssuesScreen`] is the model behind the Issues tab. The list is
//! `Route::Issues`; opening an issue pushes `Route::Issue`, whose view is the same
//! [`IssuesView`] with [`IssuesView::detail`] set, so a wide layout draws the list beside the
//! detail and a narrow one draws the detail alone. Back closes the detail.
//!
//! **Repository.** The picker lists the catalog's repositories; the first one is shown until
//! another is picked, and "Issues" on a repository's screen opens the tab on that one.
//!
//! **Answers.** Every call carries a token, so an answer for an older filter, repository or
//! issue is dropped (the effect architecture's cancellation). A tracker that cannot be read
//! answers `INVALID` with what to do ("Linear is not connected: …"): that is shown as the
//! [`IssuesView::unavailable`] banner, with an action that opens Settings > Issues. A repository
//! whose checkout cannot be used answers `Conflict::CheckoutUnusable`: the same banner, in plain
//! words naming the repository and the folder, with an action that opens the repository instead,
//! since settings cannot fix it.
//!
//! **Writes.** Nothing is applied optimistically: a transition, a comment or a new issue shows
//! once the tracker has answered with it, and then updates both the detail and the list row.

use ot_client::domain::{
    Chat, ChatId, Issue, IssueComment, IssueFilter, IssueStateCategory, IssueStateFilter,
    IssueSummary, IssueTrackerKind, IssueTransition, NewIssue, RepositoryId, SettingsScope,
};
use ot_client::{CheckoutProblem, Conflict, IssueList};
use ot_markdown::Document;

use crate::catalog::Catalog;
use crate::client::{ClientFailure, FailureKind};
use crate::common::{Clock, OFFLINE_REASON, Tone};
use crate::effect::Effect;
use crate::scheduled::relative_time;
use crate::worktree_settings::{WorktreeScopeGroupView, scope_picker};

/// What "Assigned to me" sends: the signed-in account, on every tracker.
pub const ASSIGNEE_ME: &str = "@me";

/// Who the list is filtered to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IssueAssigneeMode {
    /// Every issue, assigned or not.
    #[default]
    Anyone,
    /// Issues assigned to the signed-in account (`@me`).
    Me,
    /// Issues assigned to the login typed in the assignee box.
    Someone,
}

/// What the user can do on the Issues screen. A UI sends these through `Intent::Issues`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IssuesInput {
    /// The repository picker (a [`IssuesView::repository_groups`] option's id).
    SelectRepository {
        repository_id: String,
    },
    /// Open, Closed or All.
    SetState {
        state: IssueStateFilter,
    },
    SetAssigneeMode {
        mode: IssueAssigneeMode,
    },
    /// The assignee box was committed (Return or blur); it applies while the mode is Someone.
    AssigneeCommitted {
        text: String,
    },
    /// The label box was committed. Empty shows every label.
    LabelCommitted {
        text: String,
    },
    /// The search box was committed. Empty matches every issue.
    QueryCommitted {
        text: String,
    },
    /// "Clear filters": open issues, anyone, no label, no text.
    ClearFilters,
    /// Read the list again (and the open issue).
    Refresh,
    /// A row was picked: open its detail (pushes the issue's screen).
    OpenIssue {
        key: String,
    },
    /// The comment composer changed.
    SetCommentDraft {
        text: String,
    },
    /// "Comment": send the composer's text. Blank is refused.
    SubmitComment,
    /// One of the transition menu's moves (a [`IssueTransitionView::id`]).
    Transition {
        transition_id: String,
    },
    /// "New issue": open the sheet.
    StartNewIssue,
    SetNewIssueTitle {
        text: String,
    },
    SetNewIssueBody {
        text: String,
    },
    /// Comma-separated labels.
    SetNewIssueLabels {
        text: String,
    },
    /// "Create issue".
    SubmitNewIssue,
    /// "Cancel", Escape or the sheet dismissed.
    CancelNewIssue,
    /// The unavailable banner's action: Settings > Issues, scoped to the shown repository.
    OpenSettings,
    /// The unavailable banner's action when the checkout is the problem: open the shown
    /// repository's screen, where its checkouts are.
    OpenRepository,
    /// The open issue's "Link to chat" menu: link it to one of
    /// [`IssueDetailView::link_chat_choices`] (its `chat_id`).
    LinkToChat {
        chat_id: String,
    },
    /// The menu's "New chat": create a chat on the repository's primary checkout, link the issue
    /// to it, and open it.
    LinkToNewChat,
}

/// The chat an issue was linked to from the browser.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedChat {
    pub chat_id: ChatId,
    /// The chat made for it ("New chat"), which the app then opens.
    pub created: Option<Box<Chat>>,
}

/// What can happen to the Issues screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Input(IssuesInput),
    /// `issues.list` answered.
    Listed {
        token: u64,
        repository_id: RepositoryId,
        result: Result<IssueList, ClientFailure>,
    },
    /// `issues.get` answered for the open issue.
    IssueLoaded {
        token: u64,
        result: Result<Issue, ClientFailure>,
    },
    /// `issues.transitions` answered for the open issue.
    TransitionsLoaded {
        token: u64,
        result: Result<Vec<IssueTransition>, ClientFailure>,
    },
    Commented {
        repository_id: RepositoryId,
        key: String,
        result: Result<IssueComment, ClientFailure>,
    },
    Transitioned {
        repository_id: RepositoryId,
        key: String,
        result: Result<IssueSummary, ClientFailure>,
    },
    Created {
        token: u64,
        repository_id: RepositoryId,
        result: Result<IssueSummary, ClientFailure>,
    },
    /// The open issue was linked to a chat (`token` echoes the link), or not.
    LinkedToChat {
        token: u64,
        result: Result<LinkedChat, ClientFailure>,
    },
}

/// A chat the open issue can be linked to: one of the "Link to chat" menu's entries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkChatChoiceView {
    /// What `LinkToChat` takes.
    pub chat_id: String,
    pub title: String,
}

/// One of the Open / Closed / All chips.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueStateChoiceView {
    pub state: IssueStateFilter,
    pub label: String,
    pub selected: bool,
}

/// One of the Anyone / Assigned to me / Someone choices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueAssigneeChoiceView {
    pub mode: IssueAssigneeMode,
    pub label: String,
    pub selected: bool,
}

/// One issue in the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueRowView {
    /// The tracker's key (`42`, `ENG-42`): what `OpenIssue` takes.
    pub key: String,
    /// `#42` on a forge, `ENG-42` otherwise.
    pub display_key: String,
    pub title: String,
    /// The tracker's name for the state ("Open", "In Progress").
    pub state_label: String,
    pub state_tone: Tone,
    pub assignees: Vec<String>,
    /// "octo, mona"; none when nobody is assigned.
    pub assignees_label: Option<String>,
    pub labels: Vec<String>,
    /// "Updated 2 h ago".
    pub updated_label: Option<String>,
    /// The issue's page on the tracker.
    pub url: String,
    /// It is the issue open in the detail.
    pub selected: bool,
}

/// One move of the transition menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueTransitionView {
    /// What `Transition` takes.
    pub id: String,
    /// "Close", "Move to In Progress".
    pub label: String,
    /// The state it lands in.
    pub to_label: String,
    pub to_tone: Tone,
}

/// A comment on the open issue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueCommentView {
    /// "mona", or "Someone" when the tracker does not say.
    pub author: String,
    /// The comment, parsed: render it like any other Markdown.
    pub body: Document,
    /// The raw Markdown, for copying.
    pub body_text: String,
    /// "2 h ago".
    pub created_label: Option<String>,
}

/// The open issue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueDetailView {
    pub key: String,
    pub display_key: String,
    pub title: String,
    pub state_label: String,
    pub state_tone: Tone,
    pub assignees: Vec<String>,
    /// "Assigned to octo, mona", or "Nobody assigned".
    pub assignees_label: String,
    pub labels: Vec<String>,
    pub url: String,
    /// "Open in GitHub": opens `url` in the browser.
    pub open_label: String,
    /// "Opened by mona 3 d ago".
    pub byline: Option<String>,
    /// The body, parsed; `None` while it loads or when it is empty.
    pub body: Option<Document>,
    /// The raw Markdown, for copying.
    pub body_text: String,
    /// "No description." once loaded with an empty body.
    pub body_empty_message: Option<String>,
    /// The body and comments are being read.
    pub loading: bool,
    /// Why the issue could not be read.
    pub error: Option<String>,
    /// "Comments".
    pub comments_heading: String,
    /// Oldest first.
    pub comments: Vec<IssueCommentView>,
    /// "No comments yet." once loaded with none.
    pub comments_empty_message: Option<String>,
    /// The transition menu's button: "Move to…" ("Close or reopen" on a forge).
    pub transitions_label: String,
    pub transitions: Vec<IssueTransitionView>,
    pub transitions_loading: bool,
    /// Whether the menu works now; `transition_disabled_reason` says why not.
    pub can_transition: bool,
    pub transition_disabled_reason: Option<String>,
    /// The id of the move being made.
    pub transitioning: Option<String>,
    /// Why the last move, or reading the moves, failed.
    pub transition_error: Option<String>,
    /// The composer's text, as last sent with `SetCommentDraft`.
    pub comment_draft: String,
    /// "Leave a comment".
    pub comment_placeholder: String,
    /// "Comment".
    pub comment_label: String,
    /// The composer's button follows this: not blank, not sending, online, loaded.
    pub can_comment: bool,
    pub comment_disabled_reason: Option<String>,
    pub comment_sending: bool,
    pub comment_error: Option<String>,
    /// The "Link to chat" menu's button.
    pub link_chat_label: String,
    /// The most recent chats (not archived) working in this issue's repository, newest first,
    /// at most [`LINK_CHAT_CHOICES_MAX`]: each sends `LinkToChat`.
    pub link_chat_choices: Vec<LinkChatChoiceView>,
    /// The menu's last entry, "New chat": sends `LinkToNewChat`.
    pub link_new_chat_label: String,
    /// The menu works now (online, nothing in flight); `link_chat_disabled_reason` says why not.
    pub can_link_chat: bool,
    pub link_chat_disabled_reason: Option<String>,
    /// "New chat" works: the menu does, and the repository has a primary checkout to start in.
    pub can_link_new_chat: bool,
    pub link_new_chat_disabled_reason: Option<String>,
    /// A link is in flight.
    pub linking_chat: bool,
    /// "Linked to Fix the flaky test" after a link went through.
    pub link_chat_status: Option<String>,
    /// Why the last link failed.
    pub link_chat_error: Option<String>,
}

/// How many chats the "Link to chat" menu offers.
pub const LINK_CHAT_CHOICES_MAX: usize = 8;

/// The "New issue" sheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewIssueSheetView {
    /// "New issue in apex".
    pub heading: String,
    pub title_label: String,
    pub title: String,
    pub title_placeholder: String,
    pub body_label: String,
    pub body: String,
    pub body_placeholder: String,
    pub labels_label: String,
    /// Comma-separated, as typed.
    pub labels: String,
    pub labels_placeholder: String,
    /// "Create issue".
    pub submit_label: String,
    pub cancel_label: String,
    /// The title is not blank, nothing is in flight, and the daemon is reachable.
    pub can_submit: bool,
    pub submitting: bool,
    pub error: Option<String>,
}

/// The tracker cannot be read: a banner with the daemon's reason and a way to fix it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssuesUnavailableView {
    /// The daemon's reason ("Linear is not connected: add an API key in Issues settings"), or,
    /// for a checkout that cannot be used, a sentence naming the repository and the folder.
    pub message: String,
    /// "Open Issues settings" or "Open repository".
    pub action_label: String,
    /// What the button sends as `Issues { input }`: `OpenSettings` or `OpenRepository`.
    pub action: IssuesInput,
}

/// The Issues screen, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssuesView {
    /// "Issues".
    pub title: String,
    /// "Repository", before the picker.
    pub repository_label: String,
    /// The picker's options, grouped by project like Settings' scope picker. Each option's
    /// `repository_id` is what `SelectRepository` takes; there is no "All repositories".
    pub repository_groups: Vec<WorktreeScopeGroupView>,
    pub repository_id: Option<String>,
    /// The picked repository's name, or "Choose a repository".
    pub repository_name: String,
    pub can_pick_repository: bool,
    /// "GitHub issues", once a listing has said which tracker answered.
    pub tracker_label: Option<String>,
    pub state_choices: Vec<IssueStateChoiceView>,
    pub assignee_choices: Vec<IssueAssigneeChoiceView>,
    /// The assignee box is shown (the mode is Someone).
    pub show_assignee_text: bool,
    pub assignee_text: String,
    pub assignee_placeholder: String,
    pub label_text: String,
    pub label_placeholder: String,
    pub query: String,
    pub query_placeholder: String,
    /// Any filter differs from the default.
    pub can_clear_filters: bool,
    pub clear_filters_label: String,
    pub rows: Vec<IssueRowView>,
    /// A listing is in flight (rows may be the previous filter's).
    pub loading: bool,
    /// A listing for the shown repository and filter has arrived.
    pub loaded: bool,
    /// Shown instead of rows: no repository, or nothing matched.
    pub empty_message: Option<String>,
    pub unavailable: Option<IssuesUnavailableView>,
    /// What went wrong that is not the tracker's binding.
    pub error: Option<String>,
    /// The daemon is unreachable: what is shown is saved data. Loading is `loading`, never this.
    pub stale: bool,
    pub refresh_label: String,
    pub can_refresh: bool,
    /// "New issue".
    pub new_issue_label: String,
    pub can_create: bool,
    pub create_disabled_reason: Option<String>,
    /// The sheet, while it is open.
    pub new_issue: Option<NewIssueSheetView>,
    /// The open issue, while its screen is on top.
    pub detail: Option<IssueDetailView>,
}

/// Why the list cannot be read, and so what fixes it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Unavailable {
    message: String,
    cause: UnavailableCause,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum UnavailableCause {
    /// The tracker is not bound or not signed in: Issues settings fix it.
    Tracker,
    /// The repository's checkout cannot be used: its own screen is where to look. Carries why
    /// "New issue" is off.
    Checkout { disabled_reason: &'static str },
}

impl Unavailable {
    fn of(failure: ClientFailure) -> Self {
        if let Some(Conflict::CheckoutUnusable { problem, .. }) = failure.conflict.as_deref() {
            let disabled_reason = match problem {
                CheckoutProblem::NoPrimary => "Add a checkout for this repository first",
                CheckoutProblem::Missing => "The repository's checkout folder is missing",
                CheckoutProblem::NotGit => "The repository's checkout is not a git repository",
                CheckoutProblem::OriginMismatch { .. } => {
                    "The repository's checkout belongs to another repository"
                }
            };
            return Self {
                message: failure.message,
                cause: UnavailableCause::Checkout { disabled_reason },
            };
        }
        // `INVALID` arrives as "invalid input: <why>"; the why is the sentence for people.
        let message = failure
            .message
            .strip_prefix("invalid input: ")
            .map_or(failure.message.as_str(), str::trim)
            .to_owned();
        Self {
            message,
            cause: UnavailableCause::Tracker,
        }
    }

    fn view(&self) -> IssuesUnavailableView {
        let (action_label, action) = match self.cause {
            UnavailableCause::Tracker => ("Open Issues settings", IssuesInput::OpenSettings),
            UnavailableCause::Checkout { .. } => ("Open repository", IssuesInput::OpenRepository),
        };
        IssuesUnavailableView {
            message: self.message.clone(),
            action_label: action_label.to_owned(),
            action,
        }
    }
}

#[derive(Debug)]
struct Detail {
    repository_id: RepositoryId,
    key: String,
    token: u64,
    /// What the list knew, until the issue itself arrives.
    summary: Option<IssueSummary>,
    issue: Option<Issue>,
    loading: bool,
    error: Option<String>,
    transitions: Vec<IssueTransition>,
    transitions_loading: bool,
    transitioning: Option<String>,
    transition_error: Option<String>,
    draft: String,
    sending: bool,
    comment_error: Option<String>,
    /// The link to a chat in flight: its token and the chat's title.
    linking: Option<(u64, String)>,
    /// The title of the chat the issue was last linked to.
    linked_to: Option<String>,
    link_error: Option<String>,
}

impl Detail {
    fn summary(&self) -> Option<&IssueSummary> {
        self.issue
            .as_ref()
            .map(|i| &i.summary)
            .or(self.summary.as_ref())
    }
}

#[derive(Debug, Default)]
struct NewIssueForm {
    title: String,
    body: String,
    labels: String,
    token: Option<u64>,
    error: Option<String>,
}

/// The Issues screen's model.
#[derive(Debug)]
pub struct IssuesScreen {
    online: bool,
    clock: Clock,
    catalog: Catalog,
    /// The screen has been opened: catalog changes may pick a repository and load it.
    opened: bool,
    repository: Option<RepositoryId>,
    state: IssueStateFilter,
    assignee_mode: IssueAssigneeMode,
    assignee: String,
    label: String,
    query: String,
    next_token: u64,
    list_token: u64,
    loading: bool,
    /// The rows for `listed_for`; kept on screen while the next listing loads.
    list: Option<IssueList>,
    /// The repository and filter `list` (or `unavailable`) answers.
    listed_for: Option<(RepositoryId, IssueFilter)>,
    unavailable: Option<Unavailable>,
    error: Option<String>,
    detail: Option<Detail>,
    new_issue: Option<NewIssueForm>,
}

impl Default for IssuesScreen {
    fn default() -> Self {
        Self::new(Clock::system())
    }
}

fn token_after(next: &mut u64) -> u64 {
    *next += 1;
    *next
}

/// A state's tone: open is green, started is blue, finished and cancelled are quiet.
#[must_use]
pub const fn state_tone(category: IssueStateCategory) -> Tone {
    match category {
        IssueStateCategory::Open => Tone::Success,
        IssueStateCategory::Started => Tone::Active,
        IssueStateCategory::Done | IssueStateCategory::Cancelled => Tone::Neutral,
    }
}

/// Unix milliseconds of an RFC 3339 time (`2026-12-03T10:00:00Z`, with optional fraction and
/// offset), as trackers write them.
fn parse_time(text: &str) -> Option<i64> {
    let text = text.trim();
    let number = |range: std::ops::Range<usize>| -> Option<i64> {
        text.get(range).and_then(|t| t.parse::<i64>().ok())
    };
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    let rest = text.get(19..)?;
    let rest = rest
        .strip_prefix('.')
        .map_or(rest, |r| r.trim_start_matches(|c: char| c.is_ascii_digit()));
    let offset = match rest {
        "" | "Z" | "z" => 0,
        _ => {
            let sign = match rest.chars().next()? {
                '+' => 1,
                '-' => -1,
                _ => return None,
            };
            let hours = rest.get(1..3)?.parse::<i64>().ok()?;
            let minutes = rest.get(4..6)?.parse::<i64>().ok()?;
            sign * (hours * 60 + minutes) * 60
        }
    };
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let year_of_era = y - era * 400;
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second - offset;
    Some(seconds * 1000)
}

fn tracker_name(kind: IssueTrackerKind) -> &'static str {
    kind.display_name()
}

fn split_labels(text: &str) -> Vec<String> {
    let mut labels: Vec<String> = Vec::new();
    for label in text.split(',').map(str::trim).filter(|l| !l.is_empty()) {
        if !labels.iter().any(|l| l.eq_ignore_ascii_case(label)) {
            labels.push(label.to_owned());
        }
    }
    labels
}

impl IssuesScreen {
    #[must_use]
    pub fn new(clock: Clock) -> Self {
        Self {
            online: false,
            clock,
            catalog: Catalog::default(),
            opened: false,
            repository: None,
            state: IssueStateFilter::Open,
            assignee_mode: IssueAssigneeMode::Anyone,
            assignee: String::new(),
            label: String::new(),
            query: String::new(),
            next_token: 0,
            list_token: 0,
            loading: false,
            list: None,
            listed_for: None,
            unavailable: None,
            error: None,
            detail: None,
            new_issue: None,
        }
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            if let Some(detail) = &mut self.detail {
                detail.loading = false;
                detail.transitions_loading = false;
                detail.transitioning = None;
                detail.sending = false;
                detail.linking = None;
            }
            if let Some(form) = &mut self.new_issue {
                form.token = None;
            }
        }
    }

    /// The repository shown, if any.
    #[must_use]
    pub fn repository_id(&self) -> Option<RepositoryId> {
        self.repository
    }

    /// The projects and repositories changed. A shown repository that no longer exists gives way
    /// to the first one; with none shown yet, the first one is shown.
    pub(crate) fn set_catalog(&mut self, catalog: &Catalog) -> Vec<Effect> {
        self.catalog = catalog.clone();
        if catalog.is_stale() {
            return Vec::new();
        }
        let gone = self
            .repository
            .is_some_and(|id| catalog.repository(id).is_none());
        if gone {
            self.repository = None;
            self.clear_repository();
        }
        if self.repository.is_none() && self.opened {
            return self.pick_default();
        }
        Vec::new()
    }

    fn first_repository(&self) -> Option<RepositoryId> {
        let repositories = self.catalog.repositories();
        repositories
            .iter()
            .find(|r| r.archived_at.is_none())
            .or_else(|| repositories.first())
            .map(|r| r.id)
    }

    fn pick_default(&mut self) -> Vec<Effect> {
        match self.first_repository() {
            Some(id) => self.show_repository(id),
            None => Vec::new(),
        }
    }

    fn clear_repository(&mut self) {
        self.list = None;
        self.listed_for = None;
        self.unavailable = None;
        self.error = None;
        self.loading = false;
        self.detail = None;
        self.new_issue = None;
    }

    /// The list came on screen (the tab, or Back from an issue): show the picked repository,
    /// else the first, and read it unless it is already read for this filter.
    pub(crate) fn opened(&mut self) -> Vec<Effect> {
        self.opened = true;
        self.detail = None;
        let Some(id) = self.repository else {
            return self.pick_default();
        };
        if self.listed_for.as_ref() == Some(&(id, self.filter())) || self.loading {
            return Vec::new();
        }
        self.load()
    }

    /// "Issues" on a repository's screen: show that repository.
    pub(crate) fn open_repository(&mut self, id: RepositoryId) -> Vec<Effect> {
        self.opened = true;
        self.detail = None;
        if self.repository == Some(id) && self.listed_for.as_ref() == Some(&(id, self.filter())) {
            return Vec::new();
        }
        self.show_repository(id)
    }

    fn show_repository(&mut self, id: RepositoryId) -> Vec<Effect> {
        if self.repository != Some(id) {
            self.clear_repository();
        }
        self.repository = Some(id);
        self.load()
    }

    /// The filter the list is read with.
    #[must_use]
    pub fn filter(&self) -> IssueFilter {
        let assignee = match self.assignee_mode {
            IssueAssigneeMode::Anyone => None,
            IssueAssigneeMode::Me => Some(ASSIGNEE_ME.to_owned()),
            IssueAssigneeMode::Someone => {
                Some(self.assignee.trim().to_owned()).filter(|a| !a.is_empty())
            }
        };
        IssueFilter {
            state: self.state,
            assignee,
            labels: split_labels(&self.label),
            query: self.query.trim().to_owned(),
            ..IssueFilter::default()
        }
    }

    fn load(&mut self) -> Vec<Effect> {
        let Some(repository_id) = self.repository else {
            return Vec::new();
        };
        if !self.online {
            return Vec::new();
        }
        self.list_token = token_after(&mut self.next_token);
        self.loading = true;
        self.error = None;
        vec![Effect::LoadIssues {
            token: self.list_token,
            repository_id,
            filter: self.filter(),
        }]
    }

    /// Show issue `key` of the shown repository (its screen was pushed).
    pub(crate) fn show_issue(&mut self, repository_id: RepositoryId, key: &str) -> Vec<Effect> {
        self.opened = true;
        let mut effects = Vec::new();
        if self.repository != Some(repository_id) {
            effects.extend(self.show_repository(repository_id));
        }
        if self
            .detail
            .as_ref()
            .is_some_and(|d| d.repository_id == repository_id && d.key == key)
        {
            return effects;
        }
        let summary = self
            .list
            .as_ref()
            .and_then(|l| l.issues.iter().find(|i| i.key == key))
            .cloned();
        let token = token_after(&mut self.next_token);
        self.detail = Some(Detail {
            repository_id,
            key: key.to_owned(),
            token,
            summary,
            issue: None,
            loading: false,
            error: None,
            transitions: Vec::new(),
            transitions_loading: false,
            transitioning: None,
            transition_error: None,
            draft: String::new(),
            sending: false,
            comment_error: None,
            linking: None,
            linked_to: None,
            link_error: None,
        });
        effects.extend(self.load_detail());
        effects
    }

    fn load_detail(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        let Some(detail) = &mut self.detail else {
            return Vec::new();
        };
        detail.loading = true;
        detail.transitions_loading = true;
        detail.error = None;
        vec![
            Effect::LoadIssue {
                token: detail.token,
                repository_id: detail.repository_id,
                key: detail.key.clone(),
            },
            Effect::LoadIssueTransitions {
                token: detail.token,
                repository_id: detail.repository_id,
                key: detail.key.clone(),
            },
        ]
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Input(input) => self.input(input),
            Event::Listed {
                token,
                repository_id,
                result,
            } => {
                if token != self.list_token || Some(repository_id) != self.repository {
                    return Vec::new();
                }
                self.loading = false;
                match result {
                    Ok(list) => {
                        self.list = Some(list);
                        self.listed_for = Some((repository_id, self.filter()));
                        self.unavailable = None;
                        self.error = None;
                    }
                    Err(failure) => match failure.kind {
                        FailureKind::Invalid => {
                            self.list = None;
                            self.listed_for = Some((repository_id, self.filter()));
                            self.unavailable = Some(Unavailable::of(failure));
                            self.error = None;
                        }
                        FailureKind::Conflict
                            if matches!(
                                failure.conflict.as_deref(),
                                Some(Conflict::CheckoutUnusable { .. })
                            ) =>
                        {
                            self.list = None;
                            self.listed_for = Some((repository_id, self.filter()));
                            self.unavailable = Some(Unavailable::of(failure));
                            self.error = None;
                        }
                        FailureKind::NotFound => {
                            self.list = None;
                            self.listed_for = None;
                            self.error = Some(
                                "This repository is no longer registered with the daemon"
                                    .to_owned(),
                            );
                        }
                        _ => self.error = failure.display(),
                    },
                }
                Vec::new()
            }
            Event::IssueLoaded { token, result } => {
                let Some(detail) = self.detail.as_mut().filter(|d| d.token == token) else {
                    return Vec::new();
                };
                detail.loading = false;
                match result {
                    Ok(issue) => {
                        let summary = issue.summary.clone();
                        detail.issue = Some(issue);
                        detail.error = None;
                        self.replace_row(&summary);
                    }
                    Err(failure) => {
                        if let Some(message) = failure.display() {
                            detail.error = Some(message);
                        }
                    }
                }
                Vec::new()
            }
            Event::TransitionsLoaded { token, result } => {
                let Some(detail) = self.detail.as_mut().filter(|d| d.token == token) else {
                    return Vec::new();
                };
                detail.transitions_loading = false;
                match result {
                    Ok(transitions) => {
                        detail.transitions = transitions;
                        detail.transition_error = None;
                    }
                    Err(failure) => detail.transition_error = failure.display(),
                }
                Vec::new()
            }
            Event::Commented {
                repository_id,
                key,
                result,
            } => {
                let Some(detail) = self
                    .detail
                    .as_mut()
                    .filter(|d| d.repository_id == repository_id && d.key == key)
                else {
                    return Vec::new();
                };
                detail.sending = false;
                match result {
                    Ok(comment) => {
                        detail.draft.clear();
                        detail.comment_error = None;
                        if let Some(issue) = &mut detail.issue {
                            issue.comments.push(comment);
                        }
                    }
                    Err(failure) => detail.comment_error = failure.display(),
                }
                Vec::new()
            }
            Event::Transitioned {
                repository_id,
                key,
                result,
            } => self.transitioned(repository_id, &key, result),
            Event::LinkedToChat { token, result } => {
                let Some(detail) = self
                    .detail
                    .as_mut()
                    .filter(|d| d.linking.as_ref().is_some_and(|(t, _)| *t == token))
                else {
                    return Vec::new();
                };
                let title = detail.linking.take().map(|(_, title)| title);
                match result {
                    Ok(_) => {
                        detail.linked_to = title;
                        detail.link_error = None;
                    }
                    Err(failure) => {
                        detail.link_error = Some(failure.message);
                    }
                }
                Vec::new()
            }
            Event::Created {
                token,
                repository_id,
                result,
            } => {
                let Some(form) = self.new_issue.as_mut().filter(|f| f.token == Some(token)) else {
                    return Vec::new();
                };
                form.token = None;
                match result {
                    Ok(summary) => {
                        self.new_issue = None;
                        if Some(repository_id) == self.repository
                            && let Some(list) = &mut self.list
                        {
                            list.issues.retain(|i| i.key != summary.key);
                            list.issues.insert(0, summary);
                        }
                    }
                    Err(failure) => form.error = failure.display(),
                }
                Vec::new()
            }
        }
    }

    fn transitioned(
        &mut self,
        repository_id: RepositoryId,
        key: &str,
        result: Result<IssueSummary, ClientFailure>,
    ) -> Vec<Effect> {
        let open = self
            .detail
            .as_ref()
            .is_some_and(|d| d.repository_id == repository_id && d.key == key);
        match result {
            Ok(summary) => {
                if Some(repository_id) == self.repository {
                    self.replace_row(&summary);
                }
                if !open {
                    return Vec::new();
                }
                let online = self.online;
                let Some(detail) = self.detail.as_mut() else {
                    return Vec::new();
                };
                detail.transitioning = None;
                detail.transition_error = None;
                match &mut detail.issue {
                    Some(issue) => issue.summary = summary,
                    None => detail.summary = Some(summary),
                }
                // The new state has moves of its own.
                if !online {
                    return Vec::new();
                }
                detail.transitions_loading = true;
                vec![Effect::LoadIssueTransitions {
                    token: detail.token,
                    repository_id,
                    key: detail.key.clone(),
                }]
            }
            Err(failure) => {
                if let Some(detail) = self.detail.as_mut().filter(|_| open) {
                    detail.transitioning = None;
                    detail.transition_error = failure.display();
                }
                Vec::new()
            }
        }
    }

    /// Put the tracker's newer copy of an issue in its list row, where it is listed.
    fn replace_row(&mut self, summary: &IssueSummary) {
        if let Some(row) = self
            .list
            .as_mut()
            .and_then(|l| l.issues.iter_mut().find(|i| i.key == summary.key))
        {
            *row = summary.clone();
        }
    }

    fn filter_changed(&mut self) -> Vec<Effect> {
        if self.repository.is_none() {
            return Vec::new();
        }
        if self.listed_for.as_ref().map(|(_, f)| f) == Some(&self.filter()) && !self.loading {
            return Vec::new();
        }
        self.load()
    }

    fn input(&mut self, input: IssuesInput) -> Vec<Effect> {
        match input {
            IssuesInput::SelectRepository { repository_id } => {
                match repository_id.parse::<RepositoryId>() {
                    Ok(id) if self.catalog.repository(id).is_some() => {
                        if self.repository == Some(id) {
                            return Vec::new();
                        }
                        self.show_repository(id)
                    }
                    _ => Vec::new(),
                }
            }
            IssuesInput::SetState { state } => {
                if self.state == state {
                    return Vec::new();
                }
                self.state = state;
                self.filter_changed()
            }
            IssuesInput::SetAssigneeMode { mode } => {
                if self.assignee_mode == mode {
                    return Vec::new();
                }
                self.assignee_mode = mode;
                self.filter_changed()
            }
            IssuesInput::AssigneeCommitted { text } => {
                self.assignee = text.trim().to_owned();
                if !self.assignee.is_empty() {
                    self.assignee_mode = IssueAssigneeMode::Someone;
                }
                self.filter_changed()
            }
            IssuesInput::LabelCommitted { text } => {
                self.label = text.trim().to_owned();
                self.filter_changed()
            }
            IssuesInput::QueryCommitted { text } => {
                self.query = text.trim().to_owned();
                self.filter_changed()
            }
            IssuesInput::ClearFilters => {
                self.state = IssueStateFilter::Open;
                self.assignee_mode = IssueAssigneeMode::Anyone;
                self.assignee.clear();
                self.label.clear();
                self.query.clear();
                self.filter_changed()
            }
            IssuesInput::Refresh => {
                let mut effects = self.load();
                if let Some(detail) = &mut self.detail {
                    detail.token = token_after(&mut self.next_token);
                    effects.extend(self.load_detail());
                }
                effects
            }
            // Navigation: the app pushes the issue's screen and calls `show_issue`, or opens
            // Settings.
            IssuesInput::OpenIssue { .. }
            | IssuesInput::OpenSettings
            | IssuesInput::OpenRepository
            | IssuesInput::LinkToChat { .. }
            | IssuesInput::LinkToNewChat => Vec::new(),
            IssuesInput::SetCommentDraft { text } => {
                if let Some(detail) = &mut self.detail {
                    detail.draft = text;
                    detail.comment_error = None;
                }
                Vec::new()
            }
            IssuesInput::SubmitComment => self.submit_comment(),
            IssuesInput::Transition { transition_id } => self.transition(&transition_id),
            IssuesInput::StartNewIssue => {
                if self.can_create().is_ok() && self.new_issue.is_none() {
                    self.new_issue = Some(NewIssueForm::default());
                }
                Vec::new()
            }
            IssuesInput::SetNewIssueTitle { text } => {
                if let Some(form) = &mut self.new_issue {
                    form.title = text;
                    form.error = None;
                }
                Vec::new()
            }
            IssuesInput::SetNewIssueBody { text } => {
                if let Some(form) = &mut self.new_issue {
                    form.body = text;
                }
                Vec::new()
            }
            IssuesInput::SetNewIssueLabels { text } => {
                if let Some(form) = &mut self.new_issue {
                    form.labels = text;
                }
                Vec::new()
            }
            IssuesInput::SubmitNewIssue => self.submit_new_issue(),
            IssuesInput::CancelNewIssue => {
                self.new_issue = None;
                Vec::new()
            }
        }
    }

    fn comment_blocked(&self, detail: &Detail) -> Option<&'static str> {
        if !self.online {
            Some(OFFLINE_REASON)
        } else if detail.issue.is_none() {
            Some("Waiting for the issue to load")
        } else if detail.sending {
            Some("Sending the comment")
        } else if detail.draft.trim().is_empty() {
            Some("Write a comment first")
        } else {
            None
        }
    }

    fn submit_comment(&mut self) -> Vec<Effect> {
        let Some(detail) = &self.detail else {
            return Vec::new();
        };
        if self.comment_blocked(detail).is_some() {
            return Vec::new();
        }
        let Some(detail) = &mut self.detail else {
            return Vec::new();
        };
        detail.sending = true;
        detail.comment_error = None;
        vec![Effect::CommentOnIssue {
            repository_id: detail.repository_id,
            key: detail.key.clone(),
            body: detail.draft.trim().to_owned(),
        }]
    }

    fn transition_blocked(&self, detail: &Detail) -> Option<&'static str> {
        if !self.online {
            Some(OFFLINE_REASON)
        } else if detail.transitioning.is_some() {
            Some("Moving the issue")
        } else if detail.transitions_loading {
            Some("Reading the moves this issue can make")
        } else if detail.transitions.is_empty() {
            Some("The tracker offers no moves for this issue")
        } else {
            None
        }
    }

    fn transition(&mut self, id: &str) -> Vec<Effect> {
        let Some(detail) = &self.detail else {
            return Vec::new();
        };
        if self.transition_blocked(detail).is_some()
            || !detail.transitions.iter().any(|t| t.id == id)
        {
            return Vec::new();
        }
        let Some(detail) = &mut self.detail else {
            return Vec::new();
        };
        detail.transitioning = Some(id.to_owned());
        detail.transition_error = None;
        vec![Effect::TransitionIssue {
            repository_id: detail.repository_id,
            key: detail.key.clone(),
            transition: id.to_owned(),
        }]
    }

    fn can_create(&self) -> Result<RepositoryId, &'static str> {
        if !self.online {
            return Err(OFFLINE_REASON);
        }
        let Some(id) = self.repository else {
            return Err("Choose a repository first");
        };
        if let Some(unavailable) = &self.unavailable {
            return Err(match unavailable.cause {
                UnavailableCause::Tracker => "Connect the issue tracker first",
                UnavailableCause::Checkout { disabled_reason } => disabled_reason,
            });
        }
        if self.list.is_none() {
            return Err("Waiting for the issue tracker");
        }
        Ok(id)
    }

    fn submit_new_issue(&mut self) -> Vec<Effect> {
        let Ok(repository_id) = self.can_create() else {
            return Vec::new();
        };
        let token = token_after(&mut self.next_token);
        let Some(form) = &mut self.new_issue else {
            return Vec::new();
        };
        let title = form.title.trim();
        if title.is_empty() || form.token.is_some() {
            return Vec::new();
        }
        form.token = Some(token);
        form.error = None;
        vec![Effect::CreateIssue {
            token,
            repository_id,
            issue: NewIssue {
                title: title.to_owned(),
                body: form.body.trim().to_owned(),
                labels: split_labels(&form.labels),
                assignees: Vec::new(),
            },
        }]
    }

    /// The open issue, as its repository and key.
    #[must_use]
    pub fn open_issue(&self) -> Option<(RepositoryId, String)> {
        self.detail
            .as_ref()
            .map(|d| (d.repository_id, d.key.clone()))
    }

    fn link_blocked(&self, detail: &Detail) -> Option<&'static str> {
        if !self.online {
            Some(OFFLINE_REASON)
        } else if detail.linking.is_some() {
            Some("Linking the issue")
        } else {
            None
        }
    }

    /// Start linking the open issue to the chat called `title`: its token, repository and key,
    /// or `None` when the menu does not work now.
    pub(crate) fn start_link(&mut self, title: String) -> Option<(u64, RepositoryId, String)> {
        let detail = self.detail.as_ref()?;
        if self.link_blocked(detail).is_some() {
            return None;
        }
        let token = token_after(&mut self.next_token);
        let detail = self.detail.as_mut()?;
        detail.linking = Some((token, title));
        detail.link_error = None;
        detail.linked_to = None;
        Some((token, detail.repository_id, detail.key.clone()))
    }

    /// Show why a link could not start (no primary checkout, say).
    pub(crate) fn link_refused(&mut self, why: &str) {
        if let Some(detail) = &mut self.detail {
            detail.link_error = Some(why.to_owned());
        }
    }

    // ----- view -----

    fn ago(&self, at: Option<&str>) -> Option<String> {
        let at = parse_time(at?)?;
        Some(relative_time(self.clock.now_ms(), at))
    }

    fn row_view(&self, summary: &IssueSummary) -> IssueRowView {
        IssueRowView {
            key: summary.key.clone(),
            display_key: summary.display_key(),
            title: summary.title.clone(),
            state_label: summary.state.name.clone(),
            state_tone: state_tone(summary.state.category),
            assignees: summary.assignees.clone(),
            assignees_label: (!summary.assignees.is_empty()).then(|| summary.assignees.join(", ")),
            labels: summary.labels.clone(),
            updated_label: self
                .ago(summary.updated_at.as_deref())
                .map(|ago| format!("Updated {ago}")),
            url: summary.url.clone(),
            selected: self.detail.as_ref().is_some_and(|d| d.key == summary.key),
        }
    }

    fn detail_view(&self, detail: &Detail) -> IssueDetailView {
        let summary = detail.summary();
        let tracker = summary.map(|s| s.tracker);
        let loaded = detail.issue.is_some();
        let body_text = detail
            .issue
            .as_ref()
            .map(|i| i.body.trim().to_owned())
            .unwrap_or_default();
        let comments: Vec<IssueCommentView> = detail
            .issue
            .iter()
            .flat_map(|i| &i.comments)
            .map(|c| IssueCommentView {
                author: c.author.clone().unwrap_or_else(|| "Someone".to_owned()),
                body: ot_markdown::parse(&c.body),
                body_text: c.body.clone(),
                created_label: self.ago(c.created_at.as_deref()),
            })
            .collect();
        let assignees = summary.map(|s| s.assignees.clone()).unwrap_or_default();
        let comment_disabled_reason = self.comment_blocked(detail).map(str::to_owned);
        let transition_disabled_reason = self.transition_blocked(detail).map(str::to_owned);
        let link_disabled_reason = self.link_blocked(detail).map(str::to_owned);
        IssueDetailView {
            key: detail.key.clone(),
            display_key: summary.map_or_else(|| detail.key.clone(), IssueSummary::display_key),
            title: summary.map(|s| s.title.clone()).unwrap_or_default(),
            state_label: summary.map(|s| s.state.name.clone()).unwrap_or_default(),
            state_tone: summary.map_or(Tone::Neutral, |s| state_tone(s.state.category)),
            assignees_label: if assignees.is_empty() {
                "Nobody assigned".to_owned()
            } else {
                format!("Assigned to {}", assignees.join(", "))
            },
            assignees,
            labels: summary.map(|s| s.labels.clone()).unwrap_or_default(),
            url: summary.map(|s| s.url.clone()).unwrap_or_default(),
            open_label: tracker.map_or_else(
                || "Open in browser".to_owned(),
                |t| format!("Open in {}", tracker_name(t)),
            ),
            byline: detail.issue.as_ref().and_then(|i| {
                let author = i.author.as_deref()?;
                Some(match self.ago(i.created_at.as_deref()) {
                    Some(ago) => format!("Opened by {author} {ago}"),
                    None => format!("Opened by {author}"),
                })
            }),
            body: (!body_text.is_empty()).then(|| ot_markdown::parse(&body_text)),
            body_empty_message: (loaded && body_text.is_empty())
                .then(|| "No description.".to_owned()),
            body_text,
            loading: detail.loading,
            error: detail.error.clone(),
            comments_heading: "Comments".to_owned(),
            comments_empty_message: (loaded && comments.is_empty())
                .then(|| "No comments yet.".to_owned()),
            comments,
            transitions_label: if tracker.is_some_and(|t| t.forge().is_some()) {
                "Close or reopen".to_owned()
            } else {
                "Move to…".to_owned()
            },
            transitions: detail
                .transitions
                .iter()
                .map(|t| IssueTransitionView {
                    id: t.id.clone(),
                    label: t.name.clone(),
                    to_label: t.to.name.clone(),
                    to_tone: state_tone(t.to.category),
                })
                .collect(),
            transitions_loading: detail.transitions_loading,
            can_transition: transition_disabled_reason.is_none(),
            transition_disabled_reason,
            transitioning: detail.transitioning.clone(),
            transition_error: detail.transition_error.clone(),
            comment_draft: detail.draft.clone(),
            comment_placeholder: "Leave a comment".to_owned(),
            comment_label: "Comment".to_owned(),
            can_comment: comment_disabled_reason.is_none(),
            comment_disabled_reason,
            comment_sending: detail.sending,
            comment_error: detail.comment_error.clone(),
            link_chat_label: "Link to chat".to_owned(),
            // The app fills the chats in: they are the chat list's.
            link_chat_choices: Vec::new(),
            link_new_chat_label: "New chat".to_owned(),
            can_link_chat: link_disabled_reason.is_none(),
            link_new_chat_disabled_reason: link_disabled_reason.clone(),
            can_link_new_chat: link_disabled_reason.is_none(),
            link_chat_disabled_reason: link_disabled_reason,
            linking_chat: detail.linking.is_some(),
            link_chat_status: detail
                .linked_to
                .as_ref()
                .map(|title| format!("Linked to {title}")),
            link_chat_error: detail.link_error.clone(),
        }
    }

    #[must_use]
    pub fn view(&self) -> IssuesView {
        let (repository_groups, _) = match self.repository {
            Some(id) => scope_picker(&self.catalog, SettingsScope::Repository(id)),
            None => scope_picker(&self.catalog, SettingsScope::Global),
        };
        // Issues are always one repository's: drop "All repositories".
        let repository_groups: Vec<_> = repository_groups
            .into_iter()
            .map(|mut group| {
                group.options.retain(|o| o.repository_id.is_some());
                group
            })
            .filter(|group| !group.options.is_empty())
            .collect();
        let repository_name = self
            .repository
            .and_then(|id| self.catalog.repository(id))
            .map_or_else(|| "Choose a repository".to_owned(), |r| r.name.clone());
        let filter = self.filter();
        let loaded = self.repository.is_some()
            && self.listed_for.as_ref().map(|(id, f)| (Some(*id), f))
                == Some((self.repository, &filter));
        let rows: Vec<IssueRowView> = self
            .list
            .iter()
            .flat_map(|l| &l.issues)
            .map(|s| self.row_view(s))
            .collect();
        let filtered = filter != IssueFilter::default();
        let empty_message = if self.repository.is_none() {
            Some(if self.catalog.repositories().is_empty() {
                "Add a repository to see its issues.".to_owned()
            } else {
                "Choose a repository to see its issues.".to_owned()
            })
        } else if loaded && self.list.is_some() && rows.is_empty() {
            Some(if filtered {
                "No issues match these filters.".to_owned()
            } else {
                "No open issues.".to_owned()
            })
        } else {
            None
        };
        let create = self.can_create();
        let new_issue = self.new_issue.as_ref().map(|form| NewIssueSheetView {
            heading: format!("New issue in {repository_name}"),
            title_label: "Title".to_owned(),
            title: form.title.clone(),
            title_placeholder: "What needs doing?".to_owned(),
            body_label: "Description".to_owned(),
            body: form.body.clone(),
            body_placeholder: "Add more detail. Markdown works.".to_owned(),
            labels_label: "Labels".to_owned(),
            labels: form.labels.clone(),
            labels_placeholder: "bug, ui".to_owned(),
            submit_label: "Create issue".to_owned(),
            cancel_label: "Cancel".to_owned(),
            can_submit: create.is_ok() && form.token.is_none() && !form.title.trim().is_empty(),
            submitting: form.token.is_some(),
            error: form.error.clone(),
        });
        IssuesView {
            title: "Issues".to_owned(),
            repository_label: "Repository".to_owned(),
            repository_groups,
            repository_id: self.repository.map(|id| id.to_string()),
            repository_name,
            can_pick_repository: !self.catalog.repositories().is_empty(),
            tracker_label: self
                .list
                .as_ref()
                .map(|l| format!("{} issues", tracker_name(l.tracker))),
            state_choices: [
                (IssueStateFilter::Open, "Open"),
                (IssueStateFilter::Closed, "Closed"),
                (IssueStateFilter::All, "All"),
            ]
            .into_iter()
            .map(|(state, label)| IssueStateChoiceView {
                state,
                label: label.to_owned(),
                selected: self.state == state,
            })
            .collect(),
            assignee_choices: [
                (IssueAssigneeMode::Anyone, "Anyone"),
                (IssueAssigneeMode::Me, "Assigned to me"),
                (IssueAssigneeMode::Someone, "Assigned to…"),
            ]
            .into_iter()
            .map(|(mode, label)| IssueAssigneeChoiceView {
                mode,
                label: label.to_owned(),
                selected: self.assignee_mode == mode,
            })
            .collect(),
            show_assignee_text: self.assignee_mode == IssueAssigneeMode::Someone,
            assignee_text: self.assignee.clone(),
            assignee_placeholder: "Login or name".to_owned(),
            label_text: self.label.clone(),
            label_placeholder: "Label".to_owned(),
            query: self.query.clone(),
            query_placeholder: "Search issues".to_owned(),
            can_clear_filters: filtered,
            clear_filters_label: "Clear filters".to_owned(),
            rows,
            loading: self.loading,
            loaded,
            empty_message,
            unavailable: self.unavailable.as_ref().map(Unavailable::view),
            error: self.error.clone(),
            stale: !self.online,
            refresh_label: "Refresh".to_owned(),
            can_refresh: self.online && self.repository.is_some() && !self.loading,
            new_issue_label: "New issue".to_owned(),
            can_create: create.is_ok() && self.new_issue.is_none(),
            create_disabled_reason: create.err().map(str::to_owned),
            new_issue,
            detail: self.detail.as_ref().map(|d| self.detail_view(d)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use ot_client::domain::{IssueStateFilter, Repository, SettingKey, UnixMillis};
    use serde_json::json;

    use super::*;
    use crate::memory::MemoryDaemon;

    struct Rig {
        daemon: MemoryDaemon,
        screen: IssuesScreen,
        asked: Vec<Effect>,
        apex: RepositoryId,
        site: RepositoryId,
    }

    impl Rig {
        fn new() -> Self {
            let daemon = MemoryDaemon::empty();
            let apex = daemon.add_repository("apex", Some("git@github.com:OpenThrottle/apex.git"));
            let site = daemon.add_repository("site", None);
            let repository = |id, name: &str| Repository {
                id,
                name: name.to_owned(),
                remote_url: None,
                default_branch: None,
                created_at: UnixMillis(1),
                updated_at: UnixMillis(1),
                archived_at: None,
            };
            let mut catalog = Catalog::default();
            catalog.update(crate::catalog::Event::Loaded {
                projects: Vec::new(),
                repositories: vec![repository(apex, "apex"), repository(site, "site")],
            });
            let mut screen = IssuesScreen::new(Clock::system());
            screen.set_online(true);
            let effects = screen.set_catalog(&catalog);
            assert!(effects.is_empty(), "nothing loads before the screen opens");
            let mut rig = Self {
                daemon,
                screen,
                asked: Vec::new(),
                apex,
                site,
            };
            let effects = rig.screen.opened();
            rig.run(effects);
            rig
        }

        fn input(&mut self, input: IssuesInput) {
            let effects = self.screen.update(Event::Input(input));
            self.run(effects);
        }

        fn run(&mut self, effects: Vec<Effect>) {
            let mut queue = VecDeque::from(effects);
            while let Some(effect) = queue.pop_front() {
                self.asked.push(effect.clone());
                let d = &self.daemon;
                let event = match effect {
                    Effect::LoadIssues {
                        token,
                        repository_id,
                        filter,
                    } => Event::Listed {
                        token,
                        repository_id,
                        result: d.issues_list_now(repository_id, &filter),
                    },
                    Effect::LoadIssue {
                        token,
                        repository_id,
                        key,
                    } => Event::IssueLoaded {
                        token,
                        result: d.issues_get_now(repository_id, &key),
                    },
                    Effect::LoadIssueTransitions {
                        token,
                        repository_id,
                        key,
                    } => Event::TransitionsLoaded {
                        token,
                        result: d.issues_transitions_now(repository_id, &key),
                    },
                    Effect::CommentOnIssue {
                        repository_id,
                        key,
                        body,
                    } => Event::Commented {
                        result: d.issues_comment_now(repository_id, &key, &body),
                        repository_id,
                        key,
                    },
                    Effect::TransitionIssue {
                        repository_id,
                        key,
                        transition,
                    } => Event::Transitioned {
                        result: d.issues_transition_now(repository_id, &key, &transition),
                        repository_id,
                        key,
                    },
                    Effect::CreateIssue {
                        token,
                        repository_id,
                        issue,
                    } => Event::Created {
                        token,
                        repository_id,
                        result: d.issues_create_now(repository_id, issue),
                    },
                    other => panic!("unexpected effect {other:?}"),
                };
                queue.extend(self.screen.update(event));
            }
        }

        fn loads(&self) -> Vec<&IssueFilter> {
            self.asked
                .iter()
                .filter_map(|e| match e {
                    Effect::LoadIssues { filter, .. } => Some(filter),
                    _ => None,
                })
                .collect()
        }

        fn open(&mut self, key: &str) {
            let effects = self.screen.show_issue(self.apex, key);
            self.run(effects);
        }
    }

    #[test]
    fn opening_shows_the_first_repository_and_its_open_issues() {
        let rig = Rig::new();
        let view = rig.screen.view();
        assert_eq!(view.repository_name, "apex");
        assert_eq!(view.repository_id, Some(rig.apex.to_string()));
        assert_eq!(view.tracker_label.as_deref(), Some("GitHub issues"));
        assert!(view.loaded && !view.loading && view.unavailable.is_none());
        assert_eq!(view.rows.len(), 4);
        assert_eq!(view.rows[0].display_key, "#106");
        assert_eq!(view.rows[0].state_tone, Tone::Success);
        assert_eq!(view.rows[0].assignees_label.as_deref(), Some("octo"));
        assert!(
            view.rows[0]
                .updated_label
                .as_deref()
                .is_some_and(|l| l.starts_with("Updated ") && l.ends_with(" ago"))
        );
        let options: Vec<_> = view
            .repository_groups
            .iter()
            .flat_map(|g| &g.options)
            .map(|o| o.label.as_str())
            .collect();
        assert_eq!(options, ["apex", "site"], "no All repositories");
        assert!(view.can_create);
        // Opening again with the same filter reads nothing.
        let before = rig.daemon.issue_lists();
        let mut rig = rig;
        let effects = rig.screen.opened();
        assert!(effects.is_empty());
        assert_eq!(rig.daemon.issue_lists(), before);
    }

    #[test]
    fn a_load_in_flight_is_loading_not_stale_and_offline_is_stale_not_loading() {
        let mut rig = Rig::new();
        // Ask for another filter and do not answer: the list is loading, and nothing is wrong.
        let effects = rig.screen.update(Event::Input(IssuesInput::SetState {
            state: IssueStateFilter::Closed,
        }));
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadIssues { .. }))
        );
        let view = rig.screen.view();
        assert!(view.loading, "the spinner shows");
        assert!(!view.stale, "a load in flight is no warning");
        assert!(view.error.is_none());

        // The daemon going away is what makes it stale; the rows stay.
        rig.screen.set_online(false);
        let view = rig.screen.view();
        assert!(view.stale && !view.rows.is_empty());
    }

    #[test]
    fn filter_changes_refetch_with_the_new_filter() {
        let mut rig = Rig::new();
        rig.asked.clear();
        rig.input(IssuesInput::SetState {
            state: IssueStateFilter::Closed,
        });
        assert_eq!(rig.screen.view().rows.len(), 2);
        rig.input(IssuesInput::SetState {
            state: IssueStateFilter::All,
        });
        rig.input(IssuesInput::SetAssigneeMode {
            mode: IssueAssigneeMode::Me,
        });
        assert_eq!(rig.screen.view().rows.len(), 2);
        rig.input(IssuesInput::LabelCommitted {
            text: "performance".to_owned(),
        });
        rig.input(IssuesInput::QueryCommitted {
            text: "plan list".to_owned(),
        });
        let view = rig.screen.view();
        assert_eq!(view.rows.len(), 1);
        assert_eq!(
            view.rows[0].title,
            "Speed up the plan list on large workspaces"
        );
        let loads = rig.loads();
        assert_eq!(loads.len(), 5);
        assert_eq!(loads[0].state, IssueStateFilter::Closed);
        assert_eq!(loads[2].assignee.as_deref(), Some(ASSIGNEE_ME));
        assert_eq!(loads[3].labels, vec!["performance".to_owned()]);
        assert_eq!(loads[4].query, "plan list");

        // Someone else, by login.
        rig.input(IssuesInput::ClearFilters);
        rig.input(IssuesInput::AssigneeCommitted {
            text: "mona".to_owned(),
        });
        let view = rig.screen.view();
        assert!(view.show_assignee_text && view.can_clear_filters);
        assert_eq!(view.rows.len(), 1);

        // Committing the same text again reads nothing.
        rig.asked.clear();
        rig.input(IssuesInput::AssigneeCommitted {
            text: "mona ".to_owned(),
        });
        assert!(rig.asked.is_empty());

        // Nothing matches: a message instead of rows.
        rig.input(IssuesInput::QueryCommitted {
            text: "zebra".to_owned(),
        });
        assert_eq!(
            rig.screen.view().empty_message.as_deref(),
            Some("No issues match these filters.")
        );
    }

    #[test]
    fn a_stale_listing_is_dropped() {
        let mut rig = Rig::new();
        let first = rig.screen.update(Event::Input(IssuesInput::SetState {
            state: IssueStateFilter::Closed,
        }));
        let second = rig.screen.update(Event::Input(IssuesInput::SetState {
            state: IssueStateFilter::All,
        }));
        // The newer answer lands first; the older one must not overwrite it.
        rig.run(second);
        assert_eq!(rig.screen.view().rows.len(), 6);
        rig.run(first);
        assert_eq!(rig.screen.view().rows.len(), 6);
    }

    #[test]
    fn an_unavailable_tracker_shows_the_reason_with_a_way_to_settings() -> Result<(), ClientFailure>
    {
        let mut rig = Rig::new();
        rig.daemon.set_setting_now(
            SettingsScope::Repository(rig.apex),
            SettingKey::IssuesTracker,
            &json!("linear"),
        )?;
        rig.daemon.set_setting_now(
            SettingsScope::Repository(rig.apex),
            SettingKey::IssuesLinearTeam,
            &json!("ENG"),
        )?;
        rig.input(IssuesInput::Refresh);
        let view = rig.screen.view();
        let banner = view.unavailable.expect("a banner");
        assert_eq!(
            banner.message,
            "Linear is not connected: add an API key in Issues settings"
        );
        assert_eq!(banner.action_label, "Open Issues settings");
        assert!(view.rows.is_empty() && view.error.is_none());
        assert!(!view.can_create);
        assert_eq!(
            view.create_disabled_reason.as_deref(),
            Some("Connect the issue tracker first")
        );

        // A repository with no remote says so too.
        rig.input(IssuesInput::SelectRepository {
            repository_id: rig.site.to_string(),
        });
        let banner = rig.screen.view().unavailable.expect("a banner");
        assert!(banner.message.starts_with("Repository site has no remote"));
        Ok(())
    }

    /// The list for the shown repository, answered with `failure`.
    fn list_fails(rig: &mut Rig, failure: ClientFailure) {
        let effects = rig.screen.update(Event::Input(IssuesInput::Refresh));
        let Some(Effect::LoadIssues {
            token,
            repository_id,
            ..
        }) = effects.into_iter().next()
        else {
            panic!("a refresh reads the list");
        };
        rig.screen.update(Event::Listed {
            token,
            repository_id,
            result: Err(failure),
        });
    }

    #[test]
    fn a_checkout_that_is_not_a_git_repository_says_so_and_opens_the_repository() {
        let mut rig = Rig::new();
        let conflict = Conflict::CheckoutUnusable {
            repository_id: rig.apex,
            repository_name: "OpenThrottle/monorepo".to_owned(),
            path: Some("/Users/matt/Development/openthrottle".to_owned()),
            problem: CheckoutProblem::NotGit,
        };
        list_fails(&mut rig, ClientFailure::conflict(conflict));
        let view = rig.screen.view();
        let banner = view.unavailable.expect("a banner");
        assert_eq!(
            banner.message,
            "The checkout for OpenThrottle/monorepo at /Users/matt/Development/openthrottle \
             isn't a git repository."
        );
        assert_eq!(banner.action_label, "Open repository");
        assert_eq!(banner.action, IssuesInput::OpenRepository);
        assert!(view.error.is_none() && view.rows.is_empty());
        assert!(!view.can_create);
        assert_eq!(
            view.create_disabled_reason.as_deref(),
            Some("The repository's checkout is not a git repository")
        );
    }

    #[test]
    fn a_tracker_refusal_loses_its_invalid_input_prefix_and_keeps_the_settings_action() {
        let mut rig = Rig::new();
        list_fails(
            &mut rig,
            ClientFailure::new(
                FailureKind::Invalid,
                "invalid input: Linear is not connected: add an API key in Issues settings",
            ),
        );
        let banner = rig.screen.view().unavailable.expect("a banner");
        assert_eq!(
            banner.message,
            "Linear is not connected: add an API key in Issues settings"
        );
        assert_eq!(banner.action, IssuesInput::OpenSettings);
        assert_eq!(banner.action_label, "Open Issues settings");
    }

    #[test]
    fn each_checkout_problem_reads_as_a_sentence_naming_the_repository() {
        let say = |path: Option<&str>, problem| {
            crate::common::conflict_message(&Conflict::CheckoutUnusable {
                repository_id: RepositoryId::new_v7(),
                repository_name: "acme/app".to_owned(),
                path: path.map(str::to_owned),
                problem,
            })
        };
        assert_eq!(
            say(None, CheckoutProblem::NoPrimary),
            "acme/app has no checkout on this Mac. Add a folder to the repository to use it."
        );
        assert_eq!(
            say(Some("/x"), CheckoutProblem::Missing),
            "The checkout for acme/app at /x is missing from this Mac."
        );
        assert_eq!(
            say(
                Some("/x"),
                CheckoutProblem::OriginMismatch {
                    origin: "git@github.com:a/b.git".to_owned(),
                    remote: "https://github.com/c/d".to_owned()
                }
            ),
            "The checkout for acme/app at /x points at git@github.com:a/b.git, not https://github.com/c/d."
        );
    }

    #[test]
    fn a_transition_updates_the_detail_and_the_row() {
        let mut rig = Rig::new();
        rig.open("106");
        let detail = rig.screen.view().detail.expect("a detail");
        assert_eq!(detail.display_key, "#106");
        assert_eq!(detail.state_label, "Open");
        assert!(!detail.loading);
        assert!(detail.body.is_some());
        assert_eq!(detail.comments.len(), 2);
        assert_eq!(detail.open_label, "Open in GitHub");
        assert_eq!(detail.transitions_label, "Close or reopen");
        assert_eq!(detail.transitions.len(), 1);
        assert_eq!(detail.transitions[0].id, "close");
        assert!(detail.can_transition);
        assert!(rig.screen.view().rows[0].selected);

        rig.asked.clear();
        rig.input(IssuesInput::Transition {
            transition_id: "close".to_owned(),
        });
        let view = rig.screen.view();
        let detail = view.detail.expect("a detail");
        assert_eq!(detail.state_label, "Closed");
        assert_eq!(detail.state_tone, Tone::Neutral);
        assert_eq!(
            detail.transitions[0].id, "reopen",
            "the moves were read again"
        );
        let row = view.rows.iter().find(|r| r.key == "106").expect("row");
        assert_eq!(row.state_label, "Closed");
        assert!(
            rig.asked
                .iter()
                .any(|e| matches!(e, Effect::LoadIssueTransitions { .. }))
        );

        // A move that is not on the menu asks for nothing.
        rig.asked.clear();
        rig.input(IssuesInput::Transition {
            transition_id: "close".to_owned(),
        });
        assert!(rig.asked.is_empty());
    }

    #[test]
    fn a_comment_appends_and_a_blank_one_is_refused() {
        let mut rig = Rig::new();
        rig.open("106");
        rig.asked.clear();
        rig.input(IssuesInput::SetCommentDraft {
            text: "   ".to_owned(),
        });
        let detail = rig.screen.view().detail.expect("a detail");
        assert!(!detail.can_comment);
        assert_eq!(
            detail.comment_disabled_reason.as_deref(),
            Some("Write a comment first")
        );
        rig.input(IssuesInput::SubmitComment);
        assert!(rig.asked.is_empty(), "a blank comment is never sent");

        rig.input(IssuesInput::SetCommentDraft {
            text: "Fixed in **#107**".to_owned(),
        });
        assert!(rig.screen.view().detail.expect("a detail").can_comment);
        // While it is in flight the button is off.
        let effects = rig.screen.update(Event::Input(IssuesInput::SubmitComment));
        let detail = rig.screen.view().detail.expect("a detail");
        assert!(detail.comment_sending && !detail.can_comment);
        assert!(
            rig.screen
                .update(Event::Input(IssuesInput::SubmitComment))
                .is_empty()
        );
        rig.run(effects);
        let detail = rig.screen.view().detail.expect("a detail");
        assert_eq!(detail.comments.len(), 3);
        assert_eq!(detail.comments[2].author, "octo");
        assert_eq!(detail.comments[2].body_text, "Fixed in **#107**");
        assert!(detail.comment_draft.is_empty() && !detail.comment_sending);
    }

    #[test]
    fn a_new_issue_appears_at_the_top_of_the_list() {
        let mut rig = Rig::new();
        rig.input(IssuesInput::StartNewIssue);
        let sheet = rig.screen.view().new_issue.expect("a sheet");
        assert_eq!(sheet.heading, "New issue in apex");
        assert!(!sheet.can_submit, "a title is needed");
        rig.asked.clear();
        rig.input(IssuesInput::SubmitNewIssue);
        assert!(rig.asked.is_empty());

        rig.input(IssuesInput::SetNewIssueTitle {
            text: "Add an Issues tab".to_owned(),
        });
        rig.input(IssuesInput::SetNewIssueBody {
            text: "Browse issues.".to_owned(),
        });
        rig.input(IssuesInput::SetNewIssueLabels {
            text: "enhancement, ui, ui".to_owned(),
        });
        assert!(rig.screen.view().new_issue.expect("a sheet").can_submit);
        rig.input(IssuesInput::SubmitNewIssue);
        let created = rig.asked.iter().find_map(|e| match e {
            Effect::CreateIssue { issue, .. } => Some(issue.clone()),
            _ => None,
        });
        assert_eq!(
            created.map(|i| i.labels),
            Some(vec!["enhancement".to_owned(), "ui".to_owned()])
        );
        let view = rig.screen.view();
        assert!(view.new_issue.is_none(), "the sheet closes");
        assert_eq!(view.rows[0].title, "Add an Issues tab");
        assert_eq!(view.rows[0].display_key, "#107");
        assert_eq!(view.rows.len(), 5);
    }

    #[test]
    fn rfc3339_times_parse_with_offsets() {
        assert_eq!(parse_time("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_time("1970-01-01T01:00:00.123+01:00"), Some(0));
        assert_eq!(
            parse_time(&UnixMillis(1_800_000_000_000).to_iso()),
            Some(1_800_000_000_000)
        );
        assert_eq!(parse_time("yesterday"), None);
    }
}
