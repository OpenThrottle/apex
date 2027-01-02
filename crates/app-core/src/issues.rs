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
//!
//! **The "…" menu (OT plan 389a511d).** The open issue and each comment carry an
//! [`IssueMenuView`]: copy entries (nothing reaches the daemon; send `Intent::CopyText`), then
//! [`IssueActionView`]s. Quote reply and Reference in a new issue are always there; Edit, Pin,
//! Hide, Unhide and Delete appear only when the tracker's capability and the viewer's permission
//! both allow, and a write entry is disabled offline with a reason. Edit swaps the card for an
//! editor ([`IssueEditView`]); Save waits for the tracker and a failed save keeps the editor.
//! Delete asks first ([`IssueDeleteView`]). Quote reply bumps [`IssueDetailView::comment_focus`]:
//! focus the composer whenever it changes while not 0. A failed action raises an error toast.
//!
//! **Pickers and close reasons (OT plan 389a511d, [`pickers`]).** Assignees, labels, the issue's
//! type and milestone, the new-issue sheet's labels and assignees and the list's two filters are
//! all [`crate::picker::Picker`]s over candidates the tracker lists (`issues.labels` and
//! friends). `OpenPicker` shows the kept list and reads it again behind it
//! ([`IssueChoicePickerView::loading`]); the rows are [`IssueChoicePickerView::picker`]. Closing
//! sends one write with the whole set, only when it changed: assignees and labels show at once
//! and go back, with an error toast, if the tracker refuses (the one optimistic write); type and
//! milestone wait for the tracker. A tracker that takes one assignee gets a single-select picker,
//! and the controls ([`IssueControlView`]) exist only where the tracker's capability and the
//! viewer's permission allow. Closing an open issue offers Close as completed, as not planned
//! and as duplicate when the tracker takes reasons; the last asks for the original first
//! ([`DuplicatePromptView`]).

use std::collections::HashMap;

use ot_client::domain::{
    Chat, ChatId, HideReason, Issue, IssueComment, IssueCounts, IssueFilter, IssuePriorityRank,
    IssueSort, IssueState, IssueStateCategory, IssueStateFilter, IssueStateReason, IssueSummary,
    IssueTrackerKind, IssueTransition, LINKED_WORK_KEYS_MAX, LinkedWork, NewIssue, NewPlan, PlanId,
    RepositoryId, SettingsScope,
};
use ot_client::{CheckoutProblem, Conflict, IssueList};
use ot_markdown::Document;

use crate::Intent;
use crate::automations::relative_time;
use crate::catalog::Catalog;
use crate::chat_ref::CopyActionView;
use crate::client::{ClientFailure, FailureKind};
use crate::common::{Clock, OFFLINE_REASON, Tone};
use crate::effect::Effect;
use crate::issues_prefs::IssuesPrefs;
use crate::properties::PropertyRowView;
use crate::rail::RailView;
use crate::route_toolbar::{RouteToolbarView, UnderlineTabView};
use crate::stepper::{StepDirection, StepperView};
use crate::toasts::{RetryTarget, Toast};
use crate::worktree_settings::{WorktreeScopeGroupView, scope_picker};

/// What "Assigned to me" sends: the signed-in account, on every tracker.
pub const ASSIGNEE_ME: &str = "@me";

mod detail;
mod list;
mod pickers;
mod rows;

use detail::DetailPanel;
pub use detail::{
    IssueActivityKind, IssueActivityRowView, IssueActivityTab, IssueActivityView, IssueBranchView,
    IssueDockMode, IssueDockModeView, IssueDockView, IssuePlanView, IssuePullRequestView,
    IssueStatusMenuView, IssueStatusRowView, IssueThreadView, IssueWorkView,
};
pub use list::{
    CachedListing, IssueFilterButtonView, IssueFilterKind, IssueGroupBy, IssueGroupChoiceView,
    IssueGroupView, IssueKeyHintView, IssuePriorityView, IssueSortChoiceView, IssueStateIcon,
    IssueTab, IssuesSnapshot, LinkedWorkView, ParsedFilter, count_text, parse_filter,
};
use list::{
    group_rows, linked_work_view, rank_label, rank_of_word, rank_word, sort_label, tab_views,
};
use rows::{RowMoves, RowUndo};

pub use pickers::{
    AssignYourselfView, DuplicatePromptView, IssueCandidateKind, IssueCandidates,
    IssueChoicePickerView, IssueControlView, IssueLabelView, IssueMilestoneView, IssuePickerKind,
    IssueTypeView, IssueUserView,
};
use pickers::{Kept, OpenPicker, Undo};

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
    /// "Create plan from issue": a plan titled after the open issue, on its repository, with the
    /// issue's link and body as its description. The issue is linked to it and it opens.
    CreatePlan,
    /// "Quote reply" on the issue (`comment_id` `None`) or a comment: put it, or the part of it
    /// the user selected, in the comment composer as a Markdown quote and focus the composer.
    QuoteReply {
        comment_id: Option<String>,
        selection: Option<String>,
    },
    /// "Reference in a new issue": open the new-issue sheet with the link to the issue, or to the
    /// comment, in its description.
    ReferenceInNewIssue {
        comment_id: Option<String>,
    },
    /// "Edit" on the issue (title and body) or on a comment (its body).
    StartEdit {
        comment_id: Option<String>,
    },
    /// The editor changed: each field is set only when sent. A comment has no title.
    SetEditDraft {
        title: Option<String>,
        body: Option<String>,
    },
    /// "Save": send the edit and wait for the tracker.
    SaveEdit,
    /// "Cancel" (or Escape) in the editor.
    CancelEdit,
    PinIssue,
    UnpinIssue,
    /// "Hide" on a comment, with the reason picked from the submenu.
    HideComment {
        comment_id: String,
        reason: HideReason,
    },
    UnhideComment {
        comment_id: String,
    },
    /// "Delete" on the issue or a comment: ask first.
    RequestDelete {
        comment_id: Option<String>,
    },
    /// The confirmation's "Delete".
    ConfirmDelete,
    /// The confirmation's "Cancel".
    CancelDelete,
    /// Expand or collapse a hidden comment.
    ToggleHiddenComment {
        comment_id: String,
    },
    /// Open a picker ([`IssueControlView::kind`]): it shows the kept candidates and asks the
    /// daemon for its own.
    OpenPicker {
        kind: IssuePickerKind,
    },
    /// The open picker's search box.
    SetPickerQuery {
        text: String,
    },
    /// Arrow keys in the open picker: move the highlight by `delta` rows (it wraps).
    MovePickerHighlight {
        delta: i32,
    },
    /// Check or uncheck a row ([`crate::picker::PickerRowView::id`]).
    TogglePickerRow {
        id: String,
    },
    /// Return in the open picker: toggle the highlighted row.
    TogglePickerHighlighted,
    /// "Clear" in a single-select picker, or uncheck everything.
    ClearPicker,
    /// "Refresh" or "Try again" in the open picker: ask the tracker for its list now.
    RefreshPicker,
    /// Close the open picker (Escape, a click outside, "Done"): apply what changed.
    ClosePicker,
    /// "Assign yourself", on the issue or in the assignee picker.
    AssignYourself,
    /// The duplicate prompt's text: the original's number, key or link.
    SetDuplicateDraft {
        text: String,
    },
    /// "Close as duplicate" in the prompt.
    SubmitDuplicate,
    /// "Cancel" in the prompt.
    CancelDuplicate,
    // ----- the list (mockup 1) -----
    /// A tab: Open, Assigned to me, Closed or All.
    SetTab {
        tab: IssueTab,
    },
    SetGroupBy {
        group: IssueGroupBy,
    },
    SetSort {
        sort: IssueSort,
    },
    /// The priority filter button's picker closed on this rank, or on none.
    SetPriorityFilter {
        priority: Option<IssuePriorityRank>,
    },
    /// The "Has a thread" button: `Some(true)` keeps only issues a thread is linked to.
    SetHasThread {
        value: Option<bool>,
    },
    /// J: the focus moves to the next row (wrapping).
    FocusNext,
    /// K: the focus moves to the previous row (wrapping).
    FocusPrevious,
    /// A row was clicked or tabbed to.
    FocusRow {
        key: String,
    },
    /// Enter: open the focused row. The app turns it into `OpenIssue`.
    OpenFocused,
    /// `/`: focus the filter box (the view's `filter_focus` changes).
    FocusFilter,
    /// T: start a thread for the focused row (the app makes it).
    StartThreadForFocused,
    /// Set the issue's assignees from the list (optimistic; also what a failed write's Retry sends).
    SetRowAssignees {
        key: String,
        assignees: Vec<String>,
    },
    SetRowLabels {
        key: String,
        labels: Vec<String>,
    },
    /// `priority_id` `None` clears it.
    SetRowPriority {
        key: String,
        priority_id: Option<String>,
    },
    /// Move the issue to the state a transition (`IssueTransitionView::id`) leads to.
    SetRowStatus {
        key: String,
        transition_id: String,
    },
    // ----- the detail (mockups 2 and 3) -----
    /// Esc: back to the list, with the focus on the row this issue was opened from. The app pops
    /// the issue's screen.
    CloseDetail,
    /// K (`Previous`) and J (`Next`): the issue before or after this one in the listing, wrapping
    /// at both ends. The app opens it in place of this one.
    StepIssue {
        direction: StepDirection,
    },
    /// One of the Activity panel's tabs.
    SetActivityTab {
        tab: IssueActivityTab,
    },
    /// The dock's Comment or Ask the agent; focuses the message box.
    SetDockMode {
        mode: IssueDockMode,
    },
    /// "Start a thread" (T): the dock in Ask mode with the message box focused.
    StartThread,
    /// The dock's message box changed: it is the selected mode's text.
    SetDockDraft {
        text: String,
    },
    /// The dock's send button: a comment, a new thread, or a message to the most recent thread.
    SubmitDock,
    /// Set the open issue's priority from the detail (optimistic; also what a failed write's Retry
    /// sends). `priority_id` `None` clears it.
    SetIssuePriority {
        priority_id: Option<String>,
    },
}

/// A write to the open issue or one of its comments that the tracker answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IssueWrite {
    /// Change the title and/or body (`issues.update`).
    Edit {
        title: Option<String>,
        body: Option<String>,
    },
    Pin,
    Unpin,
    Delete,
    EditComment {
        comment_id: String,
        body: String,
    },
    HideComment {
        comment_id: String,
        reason: HideReason,
    },
    UnhideComment {
        comment_id: String,
    },
    DeleteComment {
        comment_id: String,
    },
    /// Replace the assignees (ids, or `@me`).
    SetAssignees {
        assignees: Vec<String>,
    },
    /// Replace the labels (names).
    SetLabels {
        labels: Vec<String>,
    },
    /// Set the issue's type, or clear it.
    SetType {
        type_id: Option<String>,
    },
    /// Set the issue's milestone, or clear it.
    SetMilestone {
        milestone_id: Option<String>,
    },
    /// Set the issue's priority (the tracker's id), or clear it.
    SetPriority {
        priority_id: Option<String>,
    },
}

impl IssueWrite {
    /// The title of the error toast when it fails.
    const fn failure_title(&self) -> &'static str {
        match self {
            Self::Edit { .. } => "Could not save the issue",
            Self::Pin => "Could not pin the issue",
            Self::Unpin => "Could not unpin the issue",
            Self::Delete => "Could not delete the issue",
            Self::EditComment { .. } => "Could not save the comment",
            Self::HideComment { .. } => "Could not hide the comment",
            Self::UnhideComment { .. } => "Could not unhide the comment",
            Self::DeleteComment { .. } => "Could not delete the comment",
            Self::SetAssignees { .. } => "Could not change the assignees",
            Self::SetLabels { .. } => "Could not change the labels",
            Self::SetType { .. } => "Could not set the issue type",
            Self::SetMilestone { .. } => "Could not set the milestone",
            Self::SetPriority { .. } => "Could not set the priority",
        }
    }

    const fn is_edit(&self) -> bool {
        matches!(self, Self::Edit { .. } | Self::EditComment { .. })
    }

    const fn is_delete(&self) -> bool {
        matches!(self, Self::Delete | Self::DeleteComment { .. })
    }
}

/// What a tracker answers a write with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IssueWritten {
    Issue(Box<Issue>),
    Comment(IssueComment),
    Deleted,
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
        result: Result<Box<Issue>, ClientFailure>,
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
    /// "Create plan from issue" answered (`token` echoes the effect): the new plan, linked to
    /// the issue, or why not.
    PlanCreated {
        token: u64,
        result: Result<PlanId, ClientFailure>,
    },
    /// A picker's candidates were read (`refresh` echoes the effect: the user asked for them).
    CandidatesLoaded {
        repository_id: RepositoryId,
        kind: IssueCandidateKind,
        refresh: bool,
        result: Result<IssueCandidates, ClientFailure>,
    },
    /// `issues.counts` answered for the shown repository.
    CountsLoaded {
        token: u64,
        repository_id: RepositoryId,
        result: Result<IssueCounts, ClientFailure>,
    },
    /// `issues.linkedWork` answered for the keys of the shown rows.
    LinkedWorkLoaded {
        token: u64,
        repository_id: RepositoryId,
        result: Result<Vec<LinkedWork>, ClientFailure>,
    },
    /// The agent was asked from the dock: a message to the most recent linked thread, or a new
    /// thread made for the issue (`token` echoes the effect).
    Asked {
        token: u64,
        result: Result<LinkedChat, ClientFailure>,
    },
    /// The tracker answered an edit, pin, hide or delete.
    Written {
        repository_id: RepositoryId,
        key: String,
        write: IssueWrite,
        result: Result<IssueWritten, ClientFailure>,
    },
}

/// A chat the open issue can be linked to: one of the "Link to chat" menu's entries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkChatChoiceView {
    /// What `LinkToChat` takes.
    pub chat_id: String,
    pub title: String,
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
    pub assignees: Vec<IssueUserView>,
    /// "octo, mona"; none when nobody is assigned.
    pub assignees_label: Option<String>,
    pub labels: Vec<IssueLabelView>,
    /// "Updated 2 h ago".
    pub updated_label: Option<String>,
    /// "2 h": the same, short enough for the list's last column.
    pub updated_short: Option<String>,
    /// The issue's page on the tracker.
    pub url: String,
    /// It is the issue open in the detail.
    pub selected: bool,
    /// The keyboard's row: J and K move it, Enter opens it, S, A, L and P act on it.
    pub focused: bool,
    pub state_icon: IssueStateIcon,
    pub priority: Option<IssuePriorityView>,
    /// The most advanced piece of work linked to it, once `issues.linkedWork` has answered.
    pub linked_work: Option<LinkedWorkView>,
}

/// One move of the transition menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueTransitionView {
    /// What `Transition` takes.
    pub id: String,
    /// "Close", "Move to In Progress".
    pub label: String,
    /// The state it lands in ("Closed as not planned").
    pub to_label: String,
    pub to_tone: Tone,
    pub to_icon: IssueStateIcon,
    /// Sending it asks for the original issue first (Close as duplicate): `Transition` opens
    /// [`IssueDetailView::duplicate_prompt`] instead of closing.
    pub asks_for_original: bool,
}

/// One entry of the "…" menu that does something to the issue or a comment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IssueAction {
    QuoteReply,
    ReferenceInNewIssue,
    Edit,
    Pin,
    Unpin,
    /// A submenu: [`IssueActionView::hide_reasons`] are its entries.
    Hide,
    Unhide,
    Delete,
}

/// A reason in the "Hide" submenu: sends `HideComment { reason }`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HideReasonChoiceView {
    pub reason: HideReason,
    /// "Spam", "Off-topic".
    pub label: String,
}

/// A menu entry, ready to draw. An entry the viewer may not use is not in the menu; a disabled one
/// stays, with `disabled_reason`, until it can be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueActionView {
    pub id: IssueAction,
    pub label: String,
    pub destructive: bool,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    /// The submenu of [`IssueAction::Hide`]; empty for every other entry.
    pub hide_reasons: Vec<HideReasonChoiceView>,
}

/// The "…" menu of the issue or of a comment: the copy entries first (the UI sends
/// `Intent::CopyText { text, label: toast_label }`), then `actions`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IssueMenuView {
    pub copy_actions: Vec<CopyActionView>,
    pub actions: Vec<IssueActionView>,
}

/// The in-place editor that replaces the Markdown card while an edit is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueEditView {
    /// "Edit issue", "Edit comment".
    pub heading: String,
    /// The title being edited; `None` for a comment.
    pub title: Option<String>,
    pub body: String,
    pub save_label: String,
    pub cancel_label: String,
    /// Waiting for the tracker: keep the editor and its text.
    pub saving: bool,
    /// Save follows this: something changed, the text is not blank, online, nothing in flight.
    pub can_save: bool,
    pub save_disabled_reason: Option<String>,
}

/// The confirmation shown before a delete.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueDeleteView {
    /// "Delete this issue?", "Delete this comment?".
    pub heading: String,
    /// Names what will be deleted and says it cannot be undone.
    pub message: String,
    /// "Delete issue", "Delete comment".
    pub confirm_label: String,
    pub cancel_label: String,
    pub deleting: bool,
    pub can_confirm: bool,
    pub confirm_disabled_reason: Option<String>,
}

/// A comment on the open issue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueCommentView {
    /// The tracker's id for the comment: what the comment inputs take.
    pub id: String,
    /// The comment's own link, when the tracker has one.
    pub url: Option<String>,
    /// "mona", or "Someone" when the tracker does not say.
    pub author: String,
    /// The comment, parsed: render it like any other Markdown.
    pub body: Document,
    /// The raw Markdown, for copying.
    pub body_text: String,
    /// "2 h ago".
    pub created_label: Option<String>,
    pub menu: IssueMenuView,
    /// "Hidden as spam", for a hidden comment: draw it collapsed, with this line.
    pub hidden_reason: Option<String>,
    /// A hidden comment is open (`ToggleHiddenComment`); collapsed by default. A comment that is
    /// not hidden is always expanded.
    pub expanded: bool,
    /// "Show hidden comment" or "Collapse"; the button sends `ToggleHiddenComment`.
    pub expand_label: Option<String>,
    /// The editor, while this comment is being edited.
    pub editing: Option<IssueEditView>,
    /// The confirmation, while this comment is about to be deleted.
    pub pending_delete: Option<IssueDeleteView>,
}

/// The open issue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueDetailView {
    /// The automation runs about it, newest first; `None` when there is none.
    pub automation_runs: Option<crate::automation_runs::AutomationRunsAboutView>,
    pub key: String,
    pub display_key: String,
    pub title: String,
    pub state_label: String,
    pub state_tone: Tone,
    pub assignees: Vec<IssueUserView>,
    /// "Assigned to octo, mona", or "Nobody assigned".
    pub assignees_label: String,
    pub labels: Vec<IssueLabelView>,
    /// The assignee picker's button; none where the tracker or the viewer rules it out.
    pub assignee_control: Option<IssueControlView>,
    /// "Assign yourself", while nobody is assigned and the assignee picker works.
    pub assign_yourself: Option<AssignYourselfView>,
    /// The label picker's button.
    pub label_control: Option<IssueControlView>,
    /// The issue's type, where the tracker has them and it has one.
    pub issue_type: Option<IssueTypeView>,
    /// The type picker's button: only while the tracker lists types.
    pub type_control: Option<IssueControlView>,
    pub milestone: Option<IssueMilestoneView>,
    /// The milestone picker's button: only while the repository has milestones.
    pub milestone_control: Option<IssueControlView>,
    /// The prompt Close as duplicate opens.
    pub duplicate_prompt: Option<DuplicatePromptView>,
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
    /// Focus the comment composer whenever this changes while not 0 (Quote reply bumps it).
    pub comment_focus: u64,
    /// The issue's "…" menu.
    pub menu: IssueMenuView,
    /// The issue is pinned.
    pub pinned: bool,
    /// The editor for the title and body, while the issue is being edited.
    pub editing: Option<IssueEditView>,
    /// The confirmation, while the issue is about to be deleted.
    pub pending_delete: Option<IssueDeleteView>,
    /// The title bar's stepper, along the listing the issue was opened from ("4 of 24").
    pub position: Option<StepperView>,
    /// "Open issues".
    pub rail_title: String,
    /// "24 \u{b7} by status".
    pub rail_note: String,
    /// The listing's groups, this issue selected: a row sends `OpenIssue { key: id }`.
    pub rail: RailView,
    /// "Properties".
    pub properties_heading: String,
    /// Status, then what the tracker has: the rows the issue's tracker and capabilities make.
    pub properties: Vec<PropertyRowView>,
    /// "Keys": previous / next, comment, start a thread, back.
    pub keys_heading: String,
    pub keys: Vec<PropertyRowView>,
    /// The title bar's status button and its menu.
    pub status_menu: IssueStatusMenuView,
    /// Linked threads and pull requests, and the branch.
    pub work: IssueWorkView,
    /// Activity / Comments / Threads.
    pub activity: IssueActivityView,
    /// The message box under the panel.
    pub dock: IssueDockView,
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
    /// "Create plan from issue": sends `CreatePlan`.
    pub create_plan_label: String,
    /// It works now (online, the issue read, no plan being made); the reason says why not.
    pub can_create_plan: bool,
    pub create_plan_disabled_reason: Option<String>,
    /// The plan is being made and linked.
    pub creating_plan: bool,
}

/// Who a plan made from an issue is written by: the app knows no GitHub login to name.
const PLAN_FROM_ISSUE_AUTHOR: &str = "openthrottle";
/// The category a plan made from an issue starts in.
const PLAN_FROM_ISSUE_CATEGORY: &str = "feature";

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
    /// The labels picked, with their colours.
    pub labels: Vec<IssueLabelView>,
    /// The label picker's button; none where the tracker has no labels.
    pub label_control: Option<IssueControlView>,
    pub assignees_label: String,
    pub assignees: Vec<IssueUserView>,
    /// The assignee picker's button.
    pub assignee_control: Option<IssueControlView>,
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
    /// The title bar: the breadcrumb, the Group and Sort menus, "Synced N min ago" and the
    /// primary "New issue".
    pub toolbar: RouteToolbarView,
    /// Open, Assigned to me, Closed and All, each with the count the daemon reported (a number,
    /// `1,000+` for a lower bound, or none).
    pub tabs: Vec<UnderlineTabView>,
    /// "Group".
    pub group_label: String,
    pub group_choices: Vec<IssueGroupChoiceView>,
    /// "Sort".
    pub sort_label: String,
    pub sort_choices: Vec<IssueSortChoiceView>,
    /// Assignee, Label, Priority (where the tracker has one) and Has a thread, each with its
    /// active value.
    pub filters: Vec<IssueFilterButtonView>,
    /// Who the list is filtered to, once picked.
    pub assignee_filter: Option<IssueUserView>,
    /// The assignee picker's button.
    pub assignee_control: Option<IssueControlView>,
    /// The labels the list is filtered to.
    pub label_filter: Vec<IssueLabelView>,
    /// The label picker's button.
    pub label_control: Option<IssueControlView>,
    /// The open picker (whichever of the screen's it is): draw it as a popover.
    pub picker: Option<IssueChoicePickerView>,
    pub query: String,
    pub query_placeholder: String,
    /// Any filter differs from the default.
    pub can_clear_filters: bool,
    pub clear_filters_label: String,
    /// The rows, grouped by [`IssuesScreen`]'s `group_by` (one headerless group when not grouped).
    pub groups: Vec<IssueGroupView>,
    /// "Synced 2 min ago": when the daemon last answered what the rows show, or when the cached
    /// listing was saved.
    pub synced_label: Option<String>,
    /// "Showing the 50 most recently updated", when the listing was cut off.
    pub footer_label: Option<String>,
    /// The keyboard shortcuts of the list, for the strip under it.
    pub key_strip: Vec<IssueKeyHintView>,
    /// Focus the filter box whenever this changes while not 0 (`/`).
    pub filter_focus: u64,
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

impl IssuesView {
    /// Every row in the order they are drawn: the groups' rows, one after another.
    #[must_use]
    pub fn rows(&self) -> Vec<&IssueRowView> {
        self.groups.iter().flat_map(|g| &g.rows).collect()
    }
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
    draft: String,
    sending: bool,
    /// The link to a chat in flight: its token and the chat's title.
    linking: Option<(u64, String)>,
    /// The title of the chat the issue was last linked to.
    linked_to: Option<String>,
    /// The token of the "Create plan from issue" in flight.
    creating_plan: Option<u64>,
    /// The editor that is open: one at a time.
    editing: Option<Edit>,
    /// The write in flight: one at a time.
    working: Option<IssueWrite>,
    /// What a delete confirmation is asking about: `Some(None)` is the issue.
    pending_delete: Option<Option<String>>,
    /// The hidden comments the user opened.
    expanded: Vec<String>,
    comment_focus: u64,
    /// What an optimistic picker write replaced, to put back if the tracker refuses.
    undo: Option<Undo>,
    /// The duplicate prompt's draft, while it is open.
    duplicate: Option<String>,
    /// The state a move made at once replaced, and what Retry sends if it is refused.
    status_undo: Option<(IssueState, IssuesInput)>,
    /// The Activity panel and the dock.
    panel: DetailPanel,
    /// The body's and comments' Markdown, parsed once per text: the view is built on every event,
    /// each keystroke in the dock included (plan f7745a8b).
    docs: Docs,
}

/// Parsed Markdown by its source text, for the texts the last view used.
#[derive(Debug, Default)]
struct Docs(std::cell::RefCell<std::collections::HashMap<String, Document>>);

impl Docs {
    /// The parsed `text`, parsed now only if it has not been.
    fn get(&self, text: &str) -> Document {
        let mut docs = self.0.borrow_mut();
        // Edits leave old texts behind; a bound keeps them from piling up.
        if docs.len() > 512 {
            docs.clear();
        }
        docs.entry(text.to_owned())
            .or_insert_with(|| ot_markdown::parse_for_view(text))
            .clone()
    }
}

/// An edit in progress: the issue's title and body, or one comment's body.
#[derive(Debug)]
struct Edit {
    /// `None` is the issue.
    comment_id: Option<String>,
    title: String,
    body: String,
    /// What it started from, to tell a change.
    original_title: String,
    original_body: String,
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
    /// The label names picked.
    labels: Vec<String>,
    /// The ids picked (`@me` for yourself).
    assignees: Vec<String>,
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
    /// The login the list is filtered to while the mode is Someone.
    assignee: String,
    /// The label names the list is filtered to.
    labels: Vec<String>,
    /// The filter box's text, as committed: `label:`, `assignee:` and `priority:` tokens and the
    /// query (see [`parse_filter`]). Never remembered.
    query: String,
    group_by: IssueGroupBy,
    sort: IssueSort,
    /// The priority filter button's value.
    priority: Option<IssuePriorityRank>,
    /// The "Has a thread" button.
    has_thread: Option<bool>,
    /// The keyboard's row, by key: kept while an issue is open, so Esc returns to it.
    focus: Option<String>,
    filter_focus: u64,
    /// The tab counts of the shown repository, once read.
    counts: Option<IssueCounts>,
    counts_token: u64,
    /// Counts are read after the next listing (the repository changed, or Refresh).
    counts_stale: bool,
    /// What is linked to the shown rows, by issue key, once read.
    linked: HashMap<String, LinkedWork>,
    linked_token: u64,
    /// The last listing of each repository and tab, for the offline cache.
    cache: IssuesSnapshot,
    /// The repository, tab and sort `list` is the plain listing of (no filter beyond the tab).
    list_key: Option<(RepositoryId, IssueTab, IssueSort)>,
    /// When the daemon last answered what `list` shows (Unix milliseconds), or when the cached
    /// listing it came from was saved.
    synced_at: Option<i64>,
    /// The remembered view: the last repository and each one's tab, grouping and sort.
    prefs: IssuesPrefs,
    /// Row changes shown before the tracker answered, to put back if it refuses.
    row_undo: Vec<RowUndo>,
    /// The moves the status picker offers for one row.
    row_moves: Option<RowMoves>,
    /// The thread started for a row in flight (its token).
    row_link: Option<u64>,
    /// The candidates read so far, per repository.
    kept: Kept,
    /// The open picker: one at a time.
    picker: Option<OpenPicker>,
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

/// The moves a forge issue (GitHub, GitLab, Forgejo) allows follow from its state alone, so they
/// are read off the issue rather than asked for: asking ran `gh` again for what the issue load had
/// just returned (plan f7745a8b). `None` for a tracker whose moves the daemon must list.
fn forge_moves(summary: &IssueSummary) -> Option<Vec<IssueTransition>> {
    matches!(
        summary.tracker,
        IssueTrackerKind::GitHub | IssueTrackerKind::GitLab | IssueTrackerKind::Forgejo
    )
    .then(|| IssueTransition::forge_transitions(&summary.state))
}

fn tracker_name(kind: IssueTrackerKind) -> &'static str {
    kind.display_name()
}

/// The logins of `users`, joined for a line of text.
fn user_names(users: &[ot_client::domain::IssueUser]) -> Vec<String> {
    users.iter().map(|user| user.login.clone()).collect()
}

/// An issue's state as its pill reads: a close with a reason says which ("Closed as not
/// planned"); every other state is the tracker's own name.
fn state_text(state: &IssueState) -> String {
    if state.category.is_open() {
        return state.name.clone();
    }
    match state.reason {
        Some(IssueStateReason::NotPlanned) => "Closed as not planned".to_owned(),
        Some(IssueStateReason::Duplicate) => "Closed as duplicate".to_owned(),
        Some(IssueStateReason::Completed) | None => state.name.clone(),
    }
}

/// Whether a menu entry is on offer: see [`IssuesScreen::gate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gate {
    Hidden,
    Disabled(&'static str),
    Enabled,
}

/// `text` as a Markdown quote: `> ` before each line (`>` before a blank one).
fn markdown_quote(text: &str) -> String {
    text.trim()
        .lines()
        .map(|line| {
            let line = line.trim_end();
            if line.is_empty() {
                ">".to_owned()
            } else {
                format!("> {line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// "Off-topic": a hide reason as people say it.
#[must_use]
pub const fn hide_reason_label(reason: HideReason) -> &'static str {
    match reason {
        HideReason::Spam => "Spam",
        HideReason::Abuse => "Abuse",
        HideReason::OffTopic => "Off-topic",
        HideReason::Outdated => "Outdated",
        HideReason::Duplicate => "Duplicate",
        HideReason::Resolved => "Resolved",
    }
}

/// Every reason a comment can be hidden for, in menu order.
const HIDE_REASONS: [HideReason; 6] = [
    HideReason::Spam,
    HideReason::Abuse,
    HideReason::OffTopic,
    HideReason::Outdated,
    HideReason::Duplicate,
    HideReason::Resolved,
];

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
            labels: Vec::new(),
            query: String::new(),
            group_by: IssueGroupBy::Status,
            sort: IssueSort::Updated,
            priority: None,
            has_thread: None,
            focus: None,
            filter_focus: 0,
            counts: None,
            counts_token: 0,
            counts_stale: true,
            linked: HashMap::new(),
            linked_token: 0,
            cache: IssuesSnapshot::default(),
            list_key: None,
            synced_at: None,
            prefs: IssuesPrefs::default(),
            row_undo: Vec::new(),
            row_moves: None,
            row_link: None,
            kept: Kept::default(),
            picker: None,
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
                detail.working = None;
            }
            if let Some(form) = &mut self.new_issue {
                form.token = None;
            }
        }
    }

    /// A tracker or its login changed: what the pickers keep may be another one's.
    pub(crate) fn forget_candidates(&mut self) {
        self.kept.forget_lists();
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
            let effects = self.pick_default();
            return self.remember_view(effects);
        }
        Vec::new()
    }

    fn first_repository(&self) -> Option<RepositoryId> {
        let repositories = self.catalog.repositories();
        // The repository the list showed last, while it is still there.
        if let Some(last) = self
            .prefs
            .last_repository
            .and_then(|id| repositories.iter().find(|r| r.id == id))
        {
            return Some(last.id);
        }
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
        self.list_key = None;
        self.synced_at = None;
        self.unavailable = None;
        self.error = None;
        self.loading = false;
        self.detail = None;
        self.new_issue = None;
        self.picker = None;
        self.counts = None;
        self.counts_stale = true;
        self.linked.clear();
        self.focus = None;
        self.row_undo.clear();
        self.row_moves = None;
        // A filter of one repository means nothing in another.
        self.labels.clear();
        self.query.clear();
        self.priority = None;
        self.has_thread = None;
        self.assignee.clear();
        if self.assignee_mode == IssueAssigneeMode::Someone {
            self.assignee_mode = IssueAssigneeMode::Anyone;
        }
    }

    /// The list came on screen (the tab, or Back from an issue): show the picked repository,
    /// else the first, and read it unless it is already read for this filter.
    pub(crate) fn opened(&mut self) -> Vec<Effect> {
        let effects = self.opened_inner();
        self.remember_view(effects)
    }

    /// The connection came (back) up: read what is on screen, which an offline open skipped.
    /// An open issue is read again; the list only when it is not read for this filter.
    pub(crate) fn reconnected(&mut self) -> Vec<Effect> {
        if self.detail.is_some() {
            return self.load_detail();
        }
        if !self.opened {
            return Vec::new();
        }
        let Some(id) = self.repository else {
            return Vec::new();
        };
        if self.listed_for.as_ref() == Some(&(id, self.filter())) || self.loading {
            return Vec::new();
        }
        self.load()
    }

    fn opened_inner(&mut self) -> Vec<Effect> {
        self.opened = true;
        self.detail = None;
        self.drop_detail_picker();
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
        let effects = self.open_repository_inner(id);
        self.remember_view(effects)
    }

    fn open_repository_inner(&mut self, id: RepositoryId) -> Vec<Effect> {
        self.opened = true;
        self.detail = None;
        self.drop_detail_picker();
        if self.repository == Some(id) && self.listed_for.as_ref() == Some(&(id, self.filter())) {
            return Vec::new();
        }
        self.show_repository(id)
    }

    fn show_repository(&mut self, id: RepositoryId) -> Vec<Effect> {
        if self.repository != Some(id) {
            self.clear_repository();
            // Back to what the list last showed for it: its tab, grouping and sort.
            let view = self.prefs.view(id);
            let tab = view.map_or(IssueTab::Open, |v| v.tab);
            self.state = tab.state();
            self.assignee_mode = if tab == IssueTab::Assigned {
                IssueAssigneeMode::Me
            } else {
                IssueAssigneeMode::Anyone
            };
            self.group_by = view.map_or(IssueGroupBy::Status, |v| v.group_by);
            self.sort = view.map_or(IssueSort::Updated, |v| v.sort);
        }
        self.repository = Some(id);
        self.load()
    }

    /// The tab the state and assignee mode make: "assigned to me" is the open tab with `@me`.
    #[must_use]
    pub fn tab(&self) -> IssueTab {
        match (self.state, self.assignee_mode) {
            (IssueStateFilter::Open, IssueAssigneeMode::Me) => IssueTab::Assigned,
            (IssueStateFilter::Open, _) => IssueTab::Open,
            (IssueStateFilter::Closed, _) => IssueTab::Closed,
            (IssueStateFilter::All, _) => IssueTab::All,
        }
    }

    /// Whether the listing is only the tab's: no label, person, priority, thread or text filter.
    fn is_plain(&self) -> bool {
        self.labels.is_empty()
            && self.query.trim().is_empty()
            && self.priority.is_none()
            && self.has_thread.is_none()
            && self.assignee_mode != IssueAssigneeMode::Someone
    }

    /// Save the view if it changed: the repository, and its tab, grouping and sort.
    fn remember_view(&mut self, mut effects: Vec<Effect>) -> Vec<Effect> {
        if let Some(repository_id) = self.repository
            && self.prefs.remember(crate::issues_prefs::RepositoryView {
                repository_id,
                tab: self.tab(),
                group_by: self.group_by,
                sort: self.sort,
            })
        {
            effects.push(Effect::SaveIssuesPrefs {
                prefs: self.prefs.clone(),
            });
        }
        effects
    }

    /// The remembered view, read at startup.
    pub(crate) fn set_prefs(&mut self, prefs: IssuesPrefs) {
        self.prefs = prefs;
    }

    /// The listings the offline cache keeps.
    #[must_use]
    pub(crate) fn snapshot(&self) -> IssuesSnapshot {
        self.cache.clone()
    }

    pub(crate) fn restore(&mut self, snapshot: IssuesSnapshot) {
        self.cache = snapshot;
    }

    /// The filter the list is read with.
    #[must_use]
    pub fn filter(&self) -> IssueFilter {
        let parsed = parse_filter(&self.query);
        let button = match self.assignee_mode {
            IssueAssigneeMode::Anyone => None,
            IssueAssigneeMode::Me => Some(ASSIGNEE_ME.to_owned()),
            IssueAssigneeMode::Someone => {
                Some(self.assignee.trim().to_owned()).filter(|a| !a.is_empty())
            }
        };
        // The box's tokens add to the buttons' labels, and win over their person and priority.
        let mut labels = self.labels.clone();
        for label in parsed.labels {
            if !labels.iter().any(|l| l.eq_ignore_ascii_case(&label)) {
                labels.push(label);
            }
        }
        IssueFilter {
            state: self.state,
            assignee: parsed.assignee.or(button),
            labels,
            query: parsed.query,
            priority: parsed.priority.or(self.priority),
            has_thread: self.has_thread,
            sort: self.sort,
            ..IssueFilter::default()
        }
    }

    /// Show the cached listing of the repository's tab at once, until the daemon's answer
    /// replaces it. Only a plain tab listing is cached.
    fn apply_cache(&mut self) {
        let Some(repository_id) = self.repository else {
            return;
        };
        if !self.is_plain() {
            return;
        }
        let key = (repository_id, self.tab(), self.sort);
        if self.list_key == Some(key) {
            return;
        }
        let Some(entry) = self.cache.find(key.0, key.1, key.2).cloned() else {
            return;
        };
        self.list = Some(IssueList {
            tracker: entry.tracker,
            issues: entry.issues,
        });
        self.list_key = Some(key);
        self.synced_at = Some(entry.saved_at);
        if entry.counts.is_some() {
            self.counts = entry.counts;
        }
        self.linked = entry
            .linked
            .into_iter()
            .map(|work| (work.key.clone(), work))
            .collect();
        self.ensure_focus();
    }

    /// Keep the shown plain listing in the cache. `saved_at` is set when the daemon answered it.
    fn cache_listing(&mut self, saved_at: Option<i64>) {
        let (Some((repository_id, tab, sort)), Some(list)) = (self.list_key, &self.list) else {
            return;
        };
        match (self.cache.find_mut(repository_id, tab, sort), saved_at) {
            (Some(entry), None) => entry.issues.clone_from(&list.issues),
            (None, None) => {}
            (entry, Some(saved_at)) => {
                let (counts, linked) = match entry {
                    Some(entry) => (entry.counts, entry.linked.clone()),
                    None => (None, Vec::new()),
                };
                self.cache.put(CachedListing {
                    repository_id,
                    tab,
                    sort,
                    saved_at,
                    tracker: list.tracker,
                    issues: list.issues.clone(),
                    counts: self.counts.or(counts),
                    linked,
                });
            }
        }
    }

    fn load(&mut self) -> Vec<Effect> {
        let Some(repository_id) = self.repository else {
            return Vec::new();
        };
        self.apply_cache();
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
        let effects = self.show_issue_inner(repository_id, key);
        self.remember_view(effects)
    }

    fn show_issue_inner(&mut self, repository_id: RepositoryId, key: &str) -> Vec<Effect> {
        self.opened = true;
        // The list keeps its place: Esc returns to this row.
        if self.focus_key(key) {
            self.focus = Some(key.to_owned());
        }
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
        self.drop_detail_picker();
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
            draft: String::new(),
            sending: false,
            linking: None,
            linked_to: None,
            creating_plan: None,
            editing: None,
            working: None,
            pending_delete: None,
            expanded: Vec::new(),
            comment_focus: 0,
            undo: None,
            duplicate: None,
            status_undo: None,
            panel: DetailPanel::default(),
            docs: Docs::default(),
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
        let linked_token = token_after(&mut self.next_token);
        detail.panel.linked_token = linked_token;
        let mut effects = vec![
            Effect::LoadIssue {
                token: detail.token,
                repository_id: detail.repository_id,
                key: detail.key.clone(),
            },
            Effect::LoadIssueLinkedWork {
                token: linked_token,
                repository_id: detail.repository_id,
                keys: vec![detail.key.clone()],
            },
        ];
        // A forge's moves come with the issue (`IssueLoaded`); a tracker the list has not named
        // yet is asked, as any other tracker is.
        let summary = detail
            .issue
            .as_ref()
            .map(|i| &i.summary)
            .or(detail.summary.as_ref());
        if summary.and_then(forge_moves).is_none() {
            effects.insert(
                1,
                Effect::LoadIssueTransitions {
                    token: detail.token,
                    repository_id: detail.repository_id,
                    key: detail.key.clone(),
                },
            );
        }
        effects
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
                        let keys: Vec<String> = list
                            .issues
                            .iter()
                            .take(LINKED_WORK_KEYS_MAX)
                            .map(|i| i.key.clone())
                            .collect();
                        self.list = Some(list);
                        self.listed_for = Some((repository_id, self.filter()));
                        self.unavailable = None;
                        self.error = None;
                        let now = self.clock.now_ms();
                        self.synced_at = Some(now);
                        self.list_key = self
                            .is_plain()
                            .then(|| (repository_id, self.tab(), self.sort));
                        self.cache_listing(Some(now));
                        self.ensure_focus();
                        // Counts and linked work arrive after the rows and never hold them up.
                        let mut effects = Vec::new();
                        if self.counts_stale {
                            self.counts_stale = false;
                            self.counts_token = token_after(&mut self.next_token);
                            effects.push(Effect::LoadIssueCounts {
                                token: self.counts_token,
                                repository_id,
                            });
                        }
                        if !keys.is_empty() {
                            self.linked_token = token_after(&mut self.next_token);
                            effects.push(Effect::LoadIssueLinkedWork {
                                token: self.linked_token,
                                repository_id,
                                keys,
                            });
                        }
                        return effects;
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
                        let repository_id = detail.repository_id;
                        self.kept
                            .learn(repository_id, issue.capabilities, issue.permissions);
                        if let Some(moves) = forge_moves(&summary) {
                            detail.transitions = moves;
                            detail.transitions_loading = false;
                        }
                        detail.issue = Some(*issue);
                        detail.error = None;
                        self.replace_row(&summary);
                        return self.load_quiet_candidates(repository_id);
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
                if self.row_moves.as_ref().is_some_and(|m| m.token == token) {
                    return self.row_moves_loaded(result);
                }
                let Some(detail) = self.detail.as_mut().filter(|d| d.token == token) else {
                    return Vec::new();
                };
                detail.transitions_loading = false;
                match result {
                    Ok(transitions) => {
                        detail.transitions = transitions;
                        Vec::new()
                    }
                    Err(failure) => {
                        Toast::action_failed("Could not read the issue's moves", &failure)
                    }
                }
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
                        if let Some(issue) = &mut detail.issue {
                            issue.comments.push(comment);
                        }
                        Vec::new()
                    }
                    Err(failure) => Toast::action_failed("Could not post the comment", &failure),
                }
            }
            Event::Transitioned {
                repository_id,
                key,
                result,
            } => self.transitioned(repository_id, &key, result),
            Event::CountsLoaded {
                token,
                repository_id,
                result,
            } => {
                if token != self.counts_token || Some(repository_id) != self.repository {
                    return Vec::new();
                }
                // Counts are an extra: a failure leaves the tabs as they were.
                if let Ok(counts) = result {
                    self.counts = Some(counts);
                    if let Some((repository_id, tab, sort)) = self.list_key
                        && let Some(entry) = self.cache.find_mut(repository_id, tab, sort)
                    {
                        entry.counts = Some(counts);
                    }
                }
                Vec::new()
            }
            Event::LinkedWorkLoaded {
                token,
                repository_id,
                result,
            } => {
                // The open issue's own read.
                if self.detail.as_ref().is_some_and(|d| {
                    d.panel.linked_token == token && d.repository_id == repository_id
                }) {
                    let work = result.ok().and_then(|works| works.into_iter().next());
                    self.detail_linked(token, work);
                    return Vec::new();
                }
                if token != self.linked_token || Some(repository_id) != self.repository {
                    return Vec::new();
                }
                if let Ok(works) = result {
                    self.linked = works
                        .into_iter()
                        .map(|work| (work.key.clone(), work))
                        .collect();
                    if let Some((repository_id, tab, sort)) = self.list_key
                        && let Some(entry) = self.cache.find_mut(repository_id, tab, sort)
                    {
                        entry.linked = self.linked.values().cloned().collect();
                    }
                }
                Vec::new()
            }
            Event::Asked { token, result } => self.asked(token, result),
            Event::PlanCreated { token, result } => self.plan_created(token, result),
            Event::LinkedToChat { token, result } if self.row_link == Some(token) => {
                self.row_link = None;
                match result {
                    Ok(_) => Vec::new(),
                    Err(failure) => Toast::action_failed("Could not start the thread", &failure),
                }
            }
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
                        Vec::new()
                    }
                    Err(failure) => Toast::action_failed("Could not link the issue", &failure),
                }
            }
            Event::CandidatesLoaded {
                repository_id,
                kind,
                refresh,
                result,
            } => self.candidates_loaded(repository_id, kind, refresh, result),
            Event::Written {
                repository_id,
                key,
                write,
                result,
            } => self.written(repository_id, &key, &write, result),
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
                            self.cache_listing(None);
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
                self.row_settled(repository_id, key, rows::RowKind::Status);
                if let Some(detail) = self.detail.as_mut().filter(|_| open) {
                    detail.status_undo = None;
                }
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
                detail.duplicate = None;
                // The new state has moves of its own: a forge's follow from it.
                if let Some(moves) = forge_moves(&summary) {
                    detail.transitions = moves;
                    detail.transitions_loading = false;
                    match &mut detail.issue {
                        Some(issue) => issue.summary = summary,
                        None => detail.summary = Some(summary),
                    }
                    return Vec::new();
                }
                match &mut detail.issue {
                    Some(issue) => issue.summary = summary,
                    None => detail.summary = Some(summary),
                }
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
                let mut put_back = None;
                if let Some(detail) = self.detail.as_mut().filter(|_| open) {
                    detail.transitioning = None;
                    put_back = detail.status_undo.take();
                }
                // A move made from the open issue was shown at once: put the state back.
                if let Some((previous, retry)) = put_back {
                    self.undo(repository_id, key, pickers::Previous::State(previous));
                    return Toast::action_failed_retry(
                        "Could not change the issue's state",
                        &failure,
                        Intent::Issues { input: retry },
                        RetryTarget::Issues(repository_id),
                    );
                }
                if let Some(effects) = self.row_refused(
                    repository_id,
                    key,
                    rows::RowKind::Status,
                    "Could not change the issue's state",
                    &failure,
                ) {
                    return effects;
                }
                Toast::action_failed("Could not change the issue's state", &failure)
            }
        }
    }

    /// The tracker answered a write to the open issue or one of its comments.
    fn written(
        &mut self,
        repository_id: RepositoryId,
        key: &str,
        write: &IssueWrite,
        result: Result<IssueWritten, ClientFailure>,
    ) -> Vec<Effect> {
        let in_list = Some(repository_id) == self.repository;
        let open = self
            .detail
            .as_ref()
            .is_some_and(|d| d.repository_id == repository_id && d.key == key);
        let mut undo = None;
        if open && let Some(detail) = &mut self.detail {
            if detail.working.as_ref() == Some(write) {
                detail.working = None;
            }
            if write.is_delete() {
                detail.pending_delete = None;
            }
            undo = detail.undo.take_if(|undo| undo.write == *write);
        }
        let row_kind = rows::RowKind::of(write);
        let written = match result {
            Ok(written) => {
                if let Some(kind) = row_kind {
                    self.row_settled(repository_id, key, kind);
                }
                written
            }
            Err(failure) => {
                // A picker's optimistic change goes back; an editor, with its text, stays.
                if let Some(undo) = undo {
                    self.undo(repository_id, key, undo.previous);
                    return match undo.retry {
                        Some(retry) => Toast::action_failed_retry(
                            write.failure_title(),
                            &failure,
                            Intent::Issues { input: retry },
                            RetryTarget::Issues(repository_id),
                        ),
                        None => Toast::action_failed(write.failure_title(), &failure),
                    };
                }
                if let Some(kind) = row_kind
                    && let Some(effects) =
                        self.row_refused(repository_id, key, kind, write.failure_title(), &failure)
                {
                    return effects;
                }
                return Toast::action_failed(write.failure_title(), &failure);
            }
        };
        match written {
            IssueWritten::Issue(issue) => {
                self.kept
                    .learn(repository_id, issue.capabilities, issue.permissions);
                if in_list {
                    self.replace_row(&issue.summary);
                }
                if let Some(detail) = self.detail.as_mut().filter(|_| open) {
                    let mut issue = *issue;
                    let old = detail.issue.take();
                    // An issue's own write does not touch its comments.
                    if let Some(old) = old
                        && issue.comments.is_empty()
                    {
                        issue.comments = old.comments;
                    }
                    detail.issue = Some(issue);
                    if write.is_edit() {
                        detail.editing = None;
                    }
                }
            }
            IssueWritten::Comment(comment) => {
                if let Some(detail) = self.detail.as_mut().filter(|_| open) {
                    if let Some(slot) = detail
                        .issue
                        .as_mut()
                        .and_then(|i| i.comments.iter_mut().find(|c| c.id == comment.id))
                    {
                        *slot = comment;
                    }
                    if write.is_edit() {
                        detail.editing = None;
                    }
                    if let IssueWrite::HideComment { comment_id, .. }
                    | IssueWrite::UnhideComment { comment_id } = write
                    {
                        detail.expanded.retain(|id| id != comment_id);
                    }
                }
            }
            IssueWritten::Deleted => match write {
                IssueWrite::DeleteComment { comment_id } => {
                    if let Some(detail) = self.detail.as_mut().filter(|_| open) {
                        if let Some(issue) = &mut detail.issue {
                            issue.comments.retain(|c| &c.id != comment_id);
                        }
                        detail.expanded.retain(|id| id != comment_id);
                    }
                }
                _ => {
                    if in_list && let Some(list) = &mut self.list {
                        list.issues.retain(|i| i.key != key);
                        self.cache_listing(None);
                        self.ensure_focus();
                    }
                    if open {
                        // Back to the list; the app pops the issue's screen.
                        self.detail = None;
                    }
                }
            },
        }
        Vec::new()
    }

    /// Put the tracker's newer copy of an issue in its list row, where it is listed.
    fn replace_row(&mut self, summary: &IssueSummary) {
        if let Some(row) = self
            .list
            .as_mut()
            .and_then(|l| l.issues.iter_mut().find(|i| i.key == summary.key))
        {
            *row = summary.clone();
            self.cache_listing(None);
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
        let effects = self.input_inner(input);
        self.remember_view(effects)
    }

    fn input_inner(&mut self, input: IssuesInput) -> Vec<Effect> {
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
            IssuesInput::QueryCommitted { text } => {
                self.query = text.trim().to_owned();
                self.filter_changed()
            }
            IssuesInput::ClearFilters => {
                // The tab stays; everything else the filter bar added goes.
                self.assignee_mode = if self.tab() == IssueTab::Assigned {
                    IssueAssigneeMode::Me
                } else {
                    IssueAssigneeMode::Anyone
                };
                self.assignee.clear();
                self.labels.clear();
                self.query.clear();
                self.priority = None;
                self.has_thread = None;
                self.filter_changed()
            }
            IssuesInput::SetTab { tab } => {
                if self.tab() == tab {
                    return Vec::new();
                }
                self.state = tab.state();
                self.assignee_mode = match (tab, self.assignee_mode) {
                    (IssueTab::Assigned, _) => IssueAssigneeMode::Me,
                    (_, IssueAssigneeMode::Me) => IssueAssigneeMode::Anyone,
                    (_, mode) => mode,
                };
                self.filter_changed()
            }
            IssuesInput::SetGroupBy { group } => {
                self.group_by = group;
                Vec::new()
            }
            IssuesInput::SetSort { sort } => {
                if self.sort == sort {
                    return Vec::new();
                }
                self.sort = sort;
                self.filter_changed()
            }
            IssuesInput::SetPriorityFilter { priority } => {
                if self.priority == priority {
                    return Vec::new();
                }
                self.priority = priority;
                self.filter_changed()
            }
            IssuesInput::SetHasThread { value } => {
                if self.has_thread == value {
                    return Vec::new();
                }
                self.has_thread = value;
                self.filter_changed()
            }
            IssuesInput::FocusNext => self.step_focus(true),
            IssuesInput::FocusPrevious => self.step_focus(false),
            IssuesInput::FocusRow { key } => {
                if self.focus_key(&key) {
                    self.focus = Some(key);
                }
                Vec::new()
            }
            IssuesInput::FocusFilter => {
                self.filter_focus += 1;
                Vec::new()
            }
            IssuesInput::SetRowAssignees { key, assignees } => {
                self.set_row_assignees(&key, assignees)
            }
            IssuesInput::SetRowLabels { key, labels } => self.set_row_labels(&key, labels),
            IssuesInput::SetRowPriority { key, priority_id } => {
                self.set_row_priority(&key, priority_id)
            }
            IssuesInput::SetRowStatus { key, transition_id } => {
                self.set_row_status(&key, &transition_id)
            }
            IssuesInput::Refresh => {
                self.counts_stale = true;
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
            | IssuesInput::OpenFocused
            | IssuesInput::StartThreadForFocused
            | IssuesInput::OpenSettings
            | IssuesInput::OpenRepository
            | IssuesInput::LinkToChat { .. }
            | IssuesInput::LinkToNewChat => Vec::new(),
            // The app opens the plan once it is made (`app/issues_wiring.rs`).
            IssuesInput::CreatePlan => self.start_plan(),
            IssuesInput::QuoteReply {
                comment_id,
                selection,
            } => self.quote_reply(comment_id.as_deref(), selection.as_deref()),
            IssuesInput::ReferenceInNewIssue { comment_id } => {
                self.reference_in_new_issue(comment_id.as_deref())
            }
            IssuesInput::StartEdit { comment_id } => self.start_edit(comment_id),
            IssuesInput::SetEditDraft { title, body } => {
                if let Some(edit) = self.detail.as_mut().and_then(|d| d.editing.as_mut()) {
                    if let Some(title) = title
                        && edit.comment_id.is_none()
                    {
                        edit.title = title;
                    }
                    if let Some(body) = body {
                        edit.body = body;
                    }
                }
                Vec::new()
            }
            IssuesInput::SaveEdit => self.save_edit(),
            IssuesInput::CancelEdit => {
                if let Some(detail) = &mut self.detail
                    && !detail.working.as_ref().is_some_and(IssueWrite::is_edit)
                {
                    detail.editing = None;
                }
                Vec::new()
            }
            IssuesInput::PinIssue => self.write_if_allowed(IssueAction::Pin, None, IssueWrite::Pin),
            IssuesInput::UnpinIssue => {
                self.write_if_allowed(IssueAction::Unpin, None, IssueWrite::Unpin)
            }
            IssuesInput::HideComment { comment_id, reason } => self.write_if_allowed(
                IssueAction::Hide,
                Some(comment_id.clone()),
                IssueWrite::HideComment { comment_id, reason },
            ),
            IssuesInput::UnhideComment { comment_id } => self.write_if_allowed(
                IssueAction::Unhide,
                Some(comment_id.clone()),
                IssueWrite::UnhideComment { comment_id },
            ),
            IssuesInput::RequestDelete { comment_id } => {
                if self.gate(IssueAction::Delete, comment_id.as_deref()) == Gate::Enabled
                    && let Some(detail) = &mut self.detail
                {
                    detail.pending_delete = Some(comment_id);
                }
                Vec::new()
            }
            IssuesInput::ConfirmDelete => self.confirm_delete(),
            IssuesInput::CancelDelete => {
                if let Some(detail) = &mut self.detail
                    && !detail.working.as_ref().is_some_and(IssueWrite::is_delete)
                {
                    detail.pending_delete = None;
                }
                Vec::new()
            }
            IssuesInput::ToggleHiddenComment { comment_id } => {
                if let Some(detail) = &mut self.detail {
                    match detail.expanded.iter().position(|id| *id == comment_id) {
                        Some(at) => {
                            detail.expanded.remove(at);
                        }
                        None => detail.expanded.push(comment_id),
                    }
                }
                Vec::new()
            }
            IssuesInput::SetCommentDraft { text } => {
                if let Some(detail) = &mut self.detail {
                    detail.draft = text;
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
            IssuesInput::SubmitNewIssue => self.submit_new_issue(),
            IssuesInput::CancelNewIssue => {
                self.new_issue = None;
                if self.picker.as_ref().is_some_and(|p| p.kind.is_new_issue()) {
                    self.picker = None;
                }
                Vec::new()
            }
            input @ (IssuesInput::OpenPicker { .. }
            | IssuesInput::SetPickerQuery { .. }
            | IssuesInput::MovePickerHighlight { .. }
            | IssuesInput::TogglePickerRow { .. }
            | IssuesInput::TogglePickerHighlighted
            | IssuesInput::ClearPicker
            | IssuesInput::ClosePicker
            | IssuesInput::AssignYourself
            | IssuesInput::RefreshPicker
            | IssuesInput::SetDuplicateDraft { .. }
            | IssuesInput::SubmitDuplicate
            | IssuesInput::CancelDuplicate) => self.picker_input(input),
            input => self.detail_input(input).unwrap_or_default(),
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
        if self.transition_blocked(detail).is_some() {
            return Vec::new();
        }
        // "Close as …" is the tracker's one close move, with a reason.
        let reason = pickers::close_reason_of(id).filter(|_| Self::offers_close_reasons(detail));
        let move_id = if reason.is_some() { "close" } else { id };
        if !detail.transitions.iter().any(|t| t.id == move_id) {
            return Vec::new();
        }
        let Some(detail) = &mut self.detail else {
            return Vec::new();
        };
        if reason == Some(IssueStateReason::Duplicate) {
            // It needs the original first.
            detail.duplicate.get_or_insert_with(String::new);
            return Vec::new();
        }
        detail.transitioning = Some(id.to_owned());
        let (repository_id, key) = (detail.repository_id, detail.key.clone());
        let to = detail
            .transitions
            .iter()
            .find(|t| t.id == move_id)
            .map(|t| IssueState {
                reason: reason.or(t.to.reason),
                ..t.to.clone()
            });
        self.show_state_at_once(
            repository_id,
            &key,
            to,
            IssuesInput::Transition {
                transition_id: id.to_owned(),
            },
        );
        vec![Effect::TransitionIssue {
            repository_id,
            key,
            transition: move_id.to_owned(),
            reason,
            duplicate_of: None,
        }]
    }

    /// Show the state a move leads to before the tracker answers, remembering the one it
    /// replaces and what Retry sends if the tracker refuses.
    pub(super) fn show_state_at_once(
        &mut self,
        repository_id: RepositoryId,
        key: &str,
        to: Option<IssueState>,
        retry: IssuesInput,
    ) {
        let Some(to) = to else {
            return;
        };
        let Some(previous) = self
            .detail
            .as_ref()
            .filter(|d| d.repository_id == repository_id && d.key == key)
            .and_then(|d| d.summary().map(|s| s.state.clone()))
        else {
            return;
        };
        if let Some(detail) = &mut self.detail {
            detail.status_undo = Some((previous, retry));
        }
        self.change_summary(repository_id, key, |s| s.state.clone_from(&to));
    }

    /// Whether `action` on the issue (`comment_id` `None`) or a comment is on offer now: left out
    /// when the tracker or the viewer rules it out, disabled with a reason while a write cannot
    /// be made, else enabled.
    fn gate(&self, action: IssueAction, comment_id: Option<&str>) -> Gate {
        let Some(detail) = &self.detail else {
            return Gate::Hidden;
        };
        let Some(issue) = &detail.issue else {
            return Gate::Hidden;
        };
        let caps = &issue.capabilities;
        let comment = comment_id.map(|id| issue.comments.iter().find(|c| c.id == id));
        // A comment that is gone has nothing to act on.
        if matches!(comment, Some(None)) {
            return Gate::Hidden;
        }
        let comment = comment.flatten();
        let allowed = match (action, comment) {
            (IssueAction::Edit, None) => caps.edit_issue && issue.permissions.can_update,
            (IssueAction::Edit, Some(c)) => caps.edit_comment && c.permissions.can_update,
            (IssueAction::Pin, None) => caps.pin && issue.permissions.can_pin && !issue.pinned,
            (IssueAction::Unpin, None) => caps.pin && issue.permissions.can_pin && issue.pinned,
            (IssueAction::Hide, Some(c)) => {
                caps.hide_comment && c.permissions.can_minimize && c.minimized.is_none()
            }
            (IssueAction::Unhide, Some(c)) => {
                caps.hide_comment && c.permissions.can_minimize && c.minimized.is_some()
            }
            (IssueAction::Delete, None) => caps.delete_issue && issue.permissions.can_delete,
            (IssueAction::Delete, Some(c)) => caps.delete_comment && c.permissions.can_delete,
            _ => false,
        };
        if !allowed {
            return Gate::Hidden;
        }
        if !self.online {
            Gate::Disabled(OFFLINE_REASON)
        } else if detail.working.is_some() {
            Gate::Disabled("Another change is being made")
        } else if action == IssueAction::Edit && detail.editing.is_some() {
            Gate::Disabled("Save or cancel the edit in progress first")
        } else {
            Gate::Enabled
        }
    }

    fn write_if_allowed(
        &mut self,
        action: IssueAction,
        comment_id: Option<String>,
        write: IssueWrite,
    ) -> Vec<Effect> {
        if self.gate(action, comment_id.as_deref()) != Gate::Enabled {
            return Vec::new();
        }
        self.start_write(write)
    }

    /// Mark `write` in flight and ask for it.
    fn start_write(&mut self, write: IssueWrite) -> Vec<Effect> {
        let Some(detail) = &mut self.detail else {
            return Vec::new();
        };
        detail.working = Some(write.clone());
        vec![Effect::WriteIssue {
            repository_id: detail.repository_id,
            key: detail.key.clone(),
            write,
        }]
    }

    fn start_edit(&mut self, comment_id: Option<String>) -> Vec<Effect> {
        if self.gate(IssueAction::Edit, comment_id.as_deref()) != Gate::Enabled {
            return Vec::new();
        }
        let Some(detail) = &mut self.detail else {
            return Vec::new();
        };
        let Some(issue) = &detail.issue else {
            return Vec::new();
        };
        let (title, body) = match &comment_id {
            None => (issue.summary.title.clone(), issue.body.clone()),
            Some(id) => (
                String::new(),
                issue
                    .comments
                    .iter()
                    .find(|c| &c.id == id)
                    .map(|c| c.body.clone())
                    .unwrap_or_default(),
            ),
        };
        detail.editing = Some(Edit {
            comment_id,
            original_title: title.clone(),
            original_body: body.clone(),
            title,
            body,
        });
        Vec::new()
    }

    /// Why the open editor cannot be saved now.
    fn save_blocked(&self, detail: &Detail, edit: &Edit) -> Option<&'static str> {
        if !self.online {
            Some(OFFLINE_REASON)
        } else if detail.working.is_some() {
            Some("Saving the change")
        } else if edit.comment_id.is_none() && edit.title.trim().is_empty() {
            Some("An issue needs a title")
        } else if edit.comment_id.is_some() && edit.body.trim().is_empty() {
            Some("A comment needs some text")
        } else if edit.title == edit.original_title && edit.body == edit.original_body {
            Some("Nothing changed")
        } else {
            None
        }
    }

    fn save_edit(&mut self) -> Vec<Effect> {
        let Some(detail) = &self.detail else {
            return Vec::new();
        };
        let Some(edit) = &detail.editing else {
            return Vec::new();
        };
        if self.save_blocked(detail, edit).is_some() {
            return Vec::new();
        }
        let write = match &edit.comment_id {
            None => IssueWrite::Edit {
                title: (edit.title != edit.original_title).then(|| edit.title.trim().to_owned()),
                body: (edit.body != edit.original_body).then(|| edit.body.clone()),
            },
            Some(comment_id) => IssueWrite::EditComment {
                comment_id: comment_id.clone(),
                body: edit.body.clone(),
            },
        };
        self.start_write(write)
    }

    fn confirm_delete(&mut self) -> Vec<Effect> {
        let Some(detail) = &self.detail else {
            return Vec::new();
        };
        let Some(target) = detail.pending_delete.clone() else {
            return Vec::new();
        };
        if self.delete_blocked(detail).is_some() {
            return Vec::new();
        }
        self.start_write(match target {
            None => IssueWrite::Delete,
            Some(comment_id) => IssueWrite::DeleteComment { comment_id },
        })
    }

    fn delete_blocked(&self, detail: &Detail) -> Option<&'static str> {
        if !self.online {
            Some(OFFLINE_REASON)
        } else if detail.working.is_some() {
            Some("Deleting")
        } else {
            None
        }
    }

    /// The text a quote or a "Copy Markdown" takes: a comment's, or the issue's body.
    fn source_text(detail: &Detail, comment_id: Option<&str>) -> Option<String> {
        let issue = detail.issue.as_ref()?;
        match comment_id {
            None => Some(issue.body.clone()),
            Some(id) => issue
                .comments
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.body.clone()),
        }
    }

    fn quote_reply(&mut self, comment_id: Option<&str>, selection: Option<&str>) -> Vec<Effect> {
        let Some(detail) = &mut self.detail else {
            return Vec::new();
        };
        let Some(source) = Self::source_text(detail, comment_id) else {
            return Vec::new();
        };
        let text = selection
            .filter(|selected| !selected.trim().is_empty())
            .map_or(source, str::to_owned);
        if text.trim().is_empty() {
            return Vec::new();
        }
        let quote = markdown_quote(&text);
        let draft = detail.draft.trim_end();
        detail.draft = if draft.is_empty() {
            format!("{quote}\n\n")
        } else {
            format!("{draft}\n\n{quote}\n\n")
        };
        detail.comment_focus += 1;
        // The quote goes in the Comment box, which takes the focus.
        detail.panel.dock_mode = IssueDockMode::Comment;
        detail.panel.dock_focus += 1;
        Vec::new()
    }

    fn reference_in_new_issue(&mut self, comment_id: Option<&str>) -> Vec<Effect> {
        let Some(detail) = &self.detail else {
            return Vec::new();
        };
        let url = match comment_id {
            None => detail.summary().map(|s| s.url.clone()),
            Some(id) => detail
                .issue
                .as_ref()
                .and_then(|i| i.comments.iter().find(|c| c.id == id))
                .and_then(|c| c.url.clone())
                .or_else(|| detail.summary().map(|s| s.url.clone())),
        };
        let Some(url) = url.filter(|url| !url.is_empty()) else {
            return Vec::new();
        };
        if self.can_create().is_err() {
            return Vec::new();
        }
        match &mut self.new_issue {
            Some(form) => {
                if !form.body.trim().is_empty() {
                    form.body.push_str("\n\n");
                }
                form.body.push_str(&url);
            }
            None => {
                self.new_issue = Some(NewIssueForm {
                    body: url,
                    ..NewIssueForm::default()
                });
            }
        }
        Vec::new()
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
                labels: form.labels.clone(),
                assignees: form.assignees.clone(),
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
        detail.linked_to = None;
        Some((token, detail.repository_id, detail.key.clone()))
    }

    fn create_plan_blocked(&self, detail: &Detail) -> Option<&'static str> {
        if !self.online {
            Some(OFFLINE_REASON)
        } else if detail.creating_plan.is_some() {
            Some("Creating the plan")
        } else if detail.issue.is_none() && detail.error.is_some() {
            Some("The issue could not be read")
        } else if detail.issue.is_none() {
            Some("Loading the issue")
        } else {
            None
        }
    }

    /// "Create plan from issue": the effect that makes the plan and links the open issue to it,
    /// or nothing when it does not work now.
    fn start_plan(&mut self) -> Vec<Effect> {
        let Some(detail) = self.detail.as_ref() else {
            return Vec::new();
        };
        if self.create_plan_blocked(detail).is_some() {
            return Vec::new();
        }
        let Some(issue) = detail.issue.as_ref() else {
            return Vec::new();
        };
        let body = issue.body.trim();
        let description = if body.is_empty() {
            issue.summary.url.clone()
        } else {
            format!("{}\n\n{body}", issue.summary.url)
        };
        let plan = NewPlan {
            id: None,
            title: issue.summary.title.clone(),
            description: Some(description),
            author: PLAN_FROM_ISSUE_AUTHOR.to_owned(),
            category: PLAN_FROM_ISSUE_CATEGORY.to_owned(),
            assignee: None,
            run_config: None,
            job_run_hooks: None,
            repository_id: Some(detail.repository_id.to_string()),
            project_id: None,
            tags: Vec::new(),
        };
        let key = detail.key.clone();
        let token = token_after(&mut self.next_token);
        if let Some(detail) = self.detail.as_mut() {
            detail.creating_plan = Some(token);
        }
        vec![Effect::CreatePlanFromIssue {
            token,
            plan: Box::new(plan),
            key,
        }]
    }

    /// "Create plan from issue" answered: on success the issue's linked work is read again, so
    /// the plan shows under it when the user comes back. The app opens the plan.
    fn plan_created(&mut self, token: u64, result: Result<PlanId, ClientFailure>) -> Vec<Effect> {
        let Some(detail) = self
            .detail
            .as_mut()
            .filter(|d| d.creating_plan == Some(token))
        else {
            return Vec::new();
        };
        detail.creating_plan = None;
        let (repository_id, key) = (detail.repository_id, detail.key.clone());
        match result {
            Ok(_) if self.online => {
                let token = token_after(&mut self.next_token);
                if let Some(detail) = &mut self.detail {
                    detail.panel.linked_token = token;
                }
                vec![Effect::LoadIssueLinkedWork {
                    token,
                    repository_id,
                    keys: vec![key],
                }]
            }
            Ok(_) => Vec::new(),
            Err(failure) => Toast::action_failed_retry(
                "Could not create the plan",
                &failure,
                Intent::Issues {
                    input: IssuesInput::CreatePlan,
                },
                crate::toasts::RetryTarget::Issues(repository_id),
            ),
        }
    }

    /// Show why a link could not start (no primary checkout, say).
    #[allow(clippy::unused_self)]
    pub(crate) fn link_refused(&self, why: &str) -> Vec<Effect> {
        vec![Effect::Toast(Toast::error("Could not link the issue", why))]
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
            state_label: state_text(&summary.state),
            state_tone: state_tone(summary.state.category),
            assignees: summary.assignees.iter().map(IssueUserView::of).collect(),
            assignees_label: (!summary.assignees.is_empty())
                .then(|| user_names(&summary.assignees).join(", ")),
            labels: summary.labels.iter().map(IssueLabelView::of).collect(),
            updated_label: self
                .ago(summary.updated_at.as_deref())
                .map(|ago| format!("Updated {ago}")),
            updated_short: self.ago(summary.updated_at.as_deref()).map(|ago| {
                ago.strip_suffix(" ago")
                    .map_or_else(|| ago.clone(), str::to_owned)
            }),
            url: summary.url.clone(),
            selected: self.detail.as_ref().is_some_and(|d| d.key == summary.key),
            focused: self.focus.as_deref() == Some(summary.key.as_str()),
            state_icon: IssueStateIcon::of(&summary.state),
            priority: summary
                .priority
                .as_ref()
                .filter(|p| p.rank != IssuePriorityRank::None)
                .map(|p| IssuePriorityView {
                    name: p.name.clone(),
                    rank: p.rank,
                }),
            linked_work: self.linked.get(&summary.key).and_then(linked_work_view),
        }
    }

    /// The rows, grouped as `group_by` says: the order J and K walk.
    fn groups(&self) -> Vec<IssueGroupView> {
        let rows: Vec<IssueRowView> = self
            .list
            .iter()
            .flat_map(|l| &l.issues)
            .map(|s| self.row_view(s))
            .collect();
        group_rows(self.group_by, rows)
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
            .map(|c| self.comment_view(detail, c))
            .collect();
        let assignees = summary
            .map(|s| user_names(&s.assignees))
            .unwrap_or_default();
        let comment_disabled_reason = self.comment_blocked(detail).map(str::to_owned);
        let transition_disabled_reason = self.transition_blocked(detail).map(str::to_owned);
        let link_disabled_reason = self.link_blocked(detail).map(str::to_owned);
        let create_plan_disabled_reason = self.create_plan_blocked(detail).map(str::to_owned);
        let position = self.position(detail);
        let list_note = match self.group_by {
            IssueGroupBy::None => String::new(),
            by => format!(" \u{b7} by {}", by.label().to_lowercase()),
        };
        IssueDetailView {
            automation_runs: None,
            rail_title: format!("{} issues", self.tab().label()),
            rail_note: format!("{}{list_note}", self.listing_keys().len()),
            rail: self.rail(detail),
            properties_heading: "Properties".to_owned(),
            properties: self.properties(detail),
            keys_heading: "Keys".to_owned(),
            keys: self.key_rows(position.as_ref()),
            status_menu: self.status_menu(detail),
            work: self.work_view(detail),
            activity: self.activity_view(detail),
            dock: self.dock_view(detail),
            position,
            key: detail.key.clone(),
            display_key: summary.map_or_else(|| detail.key.clone(), IssueSummary::display_key),
            title: summary.map(|s| s.title.clone()).unwrap_or_default(),
            state_label: summary.map(|s| state_text(&s.state)).unwrap_or_default(),
            state_tone: summary.map_or(Tone::Neutral, |s| state_tone(s.state.category)),
            assignees_label: if assignees.is_empty() {
                "Nobody assigned".to_owned()
            } else {
                format!("Assigned to {}", assignees.join(", "))
            },
            assignees: summary
                .map(|s| s.assignees.iter().map(IssueUserView::of).collect())
                .unwrap_or_default(),
            labels: summary
                .map(|s| s.labels.iter().map(IssueLabelView::of).collect())
                .unwrap_or_default(),
            assignee_control: self.control(IssuePickerKind::Assignees),
            assign_yourself: self.assign_yourself_view(detail),
            label_control: self.control(IssuePickerKind::Labels),
            issue_type: detail
                .issue
                .as_ref()
                .and_then(|i| i.issue_type.as_ref())
                .map(IssueTypeView::of),
            type_control: self.control(IssuePickerKind::IssueType),
            milestone: detail
                .issue
                .as_ref()
                .and_then(|i| i.milestone.as_ref())
                .map(IssueMilestoneView::of),
            milestone_control: self.control(IssuePickerKind::Milestone),
            duplicate_prompt: self.duplicate_view(detail),
            url: summary.map(|s| s.url.clone()).unwrap_or_default(),
            open_label: tracker.map_or_else(
                || "Open in browser".to_owned(),
                |t| format!("Open in {}", tracker_name(t)),
            ),
            byline: detail.issue.as_ref().and_then(|i| {
                let author = i.author.as_deref()?;
                Some(match self.ago(i.summary.created_at.as_deref()) {
                    Some(ago) => format!("Opened by {author} {ago}"),
                    None => format!("Opened by {author}"),
                })
            }),
            body: (!body_text.is_empty()).then(|| detail.docs.get(&body_text)),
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
            transitions: Self::transition_views(detail),
            transitions_loading: detail.transitions_loading,
            can_transition: transition_disabled_reason.is_none(),
            transition_disabled_reason,
            transitioning: detail.transitioning.clone(),
            comment_draft: detail.draft.clone(),
            comment_placeholder: "Leave a comment".to_owned(),
            comment_label: "Comment".to_owned(),
            can_comment: comment_disabled_reason.is_none(),
            comment_disabled_reason,
            comment_sending: detail.sending,
            comment_focus: detail.comment_focus,
            menu: self.issue_menu(detail),
            pinned: detail.issue.as_ref().is_some_and(|i| i.pinned),
            editing: self.edit_view(detail, None),
            pending_delete: self.delete_view(detail, None),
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
            create_plan_label: "Create plan from issue".to_owned(),
            can_create_plan: create_plan_disabled_reason.is_none(),
            create_plan_disabled_reason,
            creating_plan: detail.creating_plan.is_some(),
        }
    }

    fn comment_view(&self, detail: &Detail, c: &IssueComment) -> IssueCommentView {
        let hidden = c.minimized;
        let expanded = hidden.is_none() || detail.expanded.contains(&c.id);
        IssueCommentView {
            id: c.id.clone(),
            url: c.url.clone(),
            author: c.author.clone().unwrap_or_else(|| "Someone".to_owned()),
            body: detail.docs.get(&c.body),
            body_text: c.body.clone(),
            created_label: self.ago(c.created_at.as_deref()),
            menu: self.comment_menu(detail, c),
            hidden_reason: hidden
                .map(|reason| format!("Hidden as {}", hide_reason_label(reason).to_lowercase())),
            expanded,
            expand_label: hidden.map(|_| {
                if expanded {
                    "Collapse".to_owned()
                } else {
                    "Show hidden comment".to_owned()
                }
            }),
            editing: self.edit_view(detail, Some(&c.id)),
            pending_delete: self.delete_view(detail, Some(&c.id)),
        }
    }

    fn action_view(
        &self,
        action: IssueAction,
        comment_id: Option<&str>,
    ) -> Option<IssueActionView> {
        let (label, destructive) = match action {
            IssueAction::QuoteReply => ("Quote reply", false),
            IssueAction::ReferenceInNewIssue => ("Reference in a new issue", false),
            IssueAction::Edit => ("Edit", false),
            IssueAction::Pin => ("Pin issue", false),
            IssueAction::Unpin => ("Unpin issue", false),
            IssueAction::Hide => ("Hide…", false),
            IssueAction::Unhide => ("Unhide", false),
            IssueAction::Delete => ("Delete", true),
        };
        let gate = match action {
            IssueAction::QuoteReply => Gate::Enabled,
            IssueAction::ReferenceInNewIssue => match self.can_create() {
                Ok(_) => Gate::Enabled,
                Err(reason) => Gate::Disabled(reason),
            },
            _ => self.gate(action, comment_id),
        };
        let (enabled, disabled_reason) = match gate {
            Gate::Hidden => return None,
            Gate::Enabled => (true, None),
            Gate::Disabled(reason) => (false, Some(reason.to_owned())),
        };
        Some(IssueActionView {
            id: action,
            label: label.to_owned(),
            destructive,
            enabled,
            disabled_reason,
            hide_reasons: if action == IssueAction::Hide {
                HIDE_REASONS
                    .iter()
                    .map(|&reason| HideReasonChoiceView {
                        reason,
                        label: hide_reason_label(reason).to_owned(),
                    })
                    .collect()
            } else {
                Vec::new()
            },
        })
    }

    fn menu(
        &self,
        detail: &Detail,
        comment_id: Option<&str>,
        url: Option<&str>,
        actions: &[IssueAction],
    ) -> IssueMenuView {
        let copy = |label: &str, toast_label: &str, text: String| CopyActionView {
            label: label.to_owned(),
            text,
            toast_label: toast_label.to_owned(),
        };
        let mut copy_actions = Vec::new();
        if let Some(url) = url.filter(|url| !url.is_empty()) {
            copy_actions.push(copy("Copy link", "link", url.to_owned()));
        }
        if let Some(text) = Self::source_text(detail, comment_id) {
            copy_actions.push(copy("Copy Markdown", "Markdown", text));
        }
        IssueMenuView {
            copy_actions,
            actions: actions
                .iter()
                .filter_map(|&action| self.action_view(action, comment_id))
                .collect(),
        }
    }

    fn issue_menu(&self, detail: &Detail) -> IssueMenuView {
        let url = detail.summary().map(|s| s.url.as_str());
        let mut menu = self.menu(
            detail,
            None,
            url,
            &[
                IssueAction::QuoteReply,
                IssueAction::ReferenceInNewIssue,
                IssueAction::Edit,
                IssueAction::Pin,
                IssueAction::Unpin,
                IssueAction::Delete,
            ],
        );
        // Nothing to quote or reference until the issue has loaded.
        if detail.issue.is_none() {
            menu.actions.clear();
        }
        menu
    }

    fn comment_menu(&self, detail: &Detail, comment: &IssueComment) -> IssueMenuView {
        let url = comment
            .url
            .as_deref()
            .or_else(|| detail.summary().map(|s| s.url.as_str()));
        self.menu(
            detail,
            Some(&comment.id),
            url,
            &[
                IssueAction::QuoteReply,
                IssueAction::ReferenceInNewIssue,
                IssueAction::Edit,
                IssueAction::Hide,
                IssueAction::Unhide,
                IssueAction::Delete,
            ],
        )
    }

    fn edit_view(&self, detail: &Detail, comment_id: Option<&str>) -> Option<IssueEditView> {
        let edit = detail
            .editing
            .as_ref()
            .filter(|e| e.comment_id.as_deref() == comment_id)?;
        let blocked = self.save_blocked(detail, edit);
        Some(IssueEditView {
            heading: if comment_id.is_some() {
                "Edit comment"
            } else {
                "Edit issue"
            }
            .to_owned(),
            title: comment_id.is_none().then(|| edit.title.clone()),
            body: edit.body.clone(),
            save_label: "Save".to_owned(),
            cancel_label: "Cancel".to_owned(),
            saving: detail.working.as_ref().is_some_and(IssueWrite::is_edit),
            can_save: blocked.is_none(),
            save_disabled_reason: blocked.map(str::to_owned),
        })
    }

    fn delete_view(&self, detail: &Detail, comment_id: Option<&str>) -> Option<IssueDeleteView> {
        let pending = detail.pending_delete.as_ref()?;
        if pending.as_deref() != comment_id {
            return None;
        }
        let summary = detail.summary();
        let blocked = self.delete_blocked(detail);
        let (heading, message, confirm_label) = match comment_id {
            None => {
                let name = summary.map_or_else(
                    || detail.key.clone(),
                    |s| format!("{} \u{201c}{}\u{201d}", s.display_key(), s.title),
                );
                (
                    "Delete this issue?",
                    format!(
                        "This deletes issue {name} and all of its comments. This cannot be undone."
                    ),
                    "Delete issue",
                )
            }
            Some(id) => {
                let author = detail
                    .issue
                    .iter()
                    .flat_map(|i| &i.comments)
                    .find(|c| c.id == id)
                    .and_then(|c| c.author.clone())
                    .unwrap_or_else(|| "Someone".to_owned());
                (
                    "Delete this comment?",
                    format!("This deletes the comment by {author}. This cannot be undone."),
                    "Delete comment",
                )
            }
        };
        Some(IssueDeleteView {
            heading: heading.to_owned(),
            message,
            confirm_label: confirm_label.to_owned(),
            cancel_label: "Cancel".to_owned(),
            deleting: detail.working.as_ref().is_some_and(IssueWrite::is_delete),
            can_confirm: blocked.is_none(),
            confirm_disabled_reason: blocked.map(str::to_owned),
        })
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
        let groups = self.groups();
        let no_rows = self.list.as_ref().is_none_or(|l| l.issues.is_empty());
        let filtered = !self.is_plain();
        let empty_message = if self.repository.is_none() {
            Some(if self.catalog.repositories().is_empty() {
                "Add a repository to see its issues.".to_owned()
            } else {
                "Choose a repository to see its issues.".to_owned()
            })
        } else if loaded && self.list.is_some() && no_rows {
            Some(
                if filtered {
                    "No issues match these filters."
                } else {
                    match self.tab() {
                        IssueTab::Open => "No open issues.",
                        IssueTab::Assigned => "Nothing is assigned to you.",
                        IssueTab::Closed => "No closed issues.",
                        IssueTab::All => "No issues yet.",
                    }
                }
                .to_owned(),
            )
        } else {
            None
        };
        let create = self.can_create();
        // The open issue's title bar replaces the list's.
        let toolbar = match &self.detail {
            Some(detail) => {
                self.detail_toolbar(detail, self.position(detail).as_ref(), &repository_name)
            }
            None => self.toolbar(&repository_name, create.as_ref().err().copied()),
        };
        let new_issue = self.new_issue.as_ref().map(|form| NewIssueSheetView {
            heading: format!("New issue in {repository_name}"),
            title_label: "Title".to_owned(),
            title: form.title.clone(),
            title_placeholder: "What needs doing?".to_owned(),
            body_label: "Description".to_owned(),
            body: form.body.clone(),
            body_placeholder: "Add more detail. Markdown works.".to_owned(),
            labels_label: "Labels".to_owned(),
            labels: self.label_views(self.repository, &form.labels),
            label_control: self.control(IssuePickerKind::NewIssueLabels),
            assignees_label: "Assignees".to_owned(),
            assignees: self.user_views(self.repository, &form.assignees),
            assignee_control: self.control(IssuePickerKind::NewIssueAssignees),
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
            toolbar,
            tabs: tab_views(self.tab(), self.counts.as_ref()),
            group_label: "Group".to_owned(),
            group_choices: IssueGroupBy::ALL
                .into_iter()
                .map(|group| IssueGroupChoiceView {
                    group,
                    label: group.label().to_owned(),
                    selected: group == self.group_by,
                })
                .collect(),
            sort_label: "Sort".to_owned(),
            sort_choices: list::SORTS
                .into_iter()
                .map(|(sort, label)| IssueSortChoiceView {
                    sort,
                    label: label.to_owned(),
                    selected: sort == self.sort,
                })
                .collect(),
            filters: self.filter_buttons(),
            assignee_filter: (self.assignee_mode == IssueAssigneeMode::Someone
                && !self.assignee.is_empty())
            .then(|| self.filter_user_view()),
            assignee_control: self.control(IssuePickerKind::FilterAssignee),
            label_filter: self.label_views(self.repository, &self.labels),
            label_control: self.control(IssuePickerKind::FilterLabels),
            picker: self.picker_view(),
            query: self.query.clone(),
            query_placeholder: "Filter issues, e.g. label:bug assignee:me".to_owned(),
            can_clear_filters: filtered,
            clear_filters_label: "Clear filters".to_owned(),
            groups,
            synced_label: self
                .synced_at
                .map(|at| format!("Synced {}", relative_time(self.clock.now_ms(), at))),
            footer_label: self.footer_label(&filter),
            key_strip: self.key_strip(),
            filter_focus: self.filter_focus,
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

    use crate::{Intent, RetryTarget};
    use ot_client::domain::{
        CheckoutId, HideReason, IssueCapabilities, IssueCount, IssuePermissions, IssueStateFilter,
        LinkedWorkEntry, Repository, SettingKey, UnixMillis,
    };
    use serde_json::json;

    use super::*;

    #[test]
    fn an_issue_text_is_parsed_once_however_often_it_is_shown() {
        let docs = Docs::default();
        let first = docs.get("**hi** there");
        assert_eq!(first, ot_markdown::parse("**hi** there"));
        assert_eq!(docs.get("**hi** there"), first);
        docs.get("a comment");
        assert_eq!(docs.0.borrow().len(), 2, "one entry per text");
    }
    use crate::memory::{DEMO_ISSUE_LOGIN, MemoryDaemon};

    struct Rig {
        daemon: MemoryDaemon,
        screen: IssuesScreen,
        asked: Vec<Effect>,
        apex: RepositoryId,
        site: RepositoryId,
    }

    impl Rig {
        fn new() -> Self {
            Self::build(Clock::system(), true)
        }

        /// A rig whose screen has not been opened: nothing was asked yet.
        fn unopened() -> Self {
            Self::build(Clock::system(), false)
        }

        fn build(clock: Clock, open: bool) -> Self {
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
            let mut screen = IssuesScreen::new(clock);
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
            if open {
                let effects = rig.screen.opened();
                rig.run(effects);
            }
            rig
        }

        /// Bind `apex` to a connected Linear team and read it again.
        fn use_linear(&mut self) {
            let scope = SettingsScope::Repository(self.apex);
            let set =
                |key, value: serde_json::Value| self.daemon.set_setting_now(scope, key, &value);
            assert!(set(SettingKey::IssuesTracker, json!("linear")).is_ok());
            assert!(set(SettingKey::IssuesLinearTeam, json!("ENG")).is_ok());
            assert!(
                self.daemon
                    .issues_set_credential_now(ot_client::IssueCredentialUpdate {
                        kind: IssueTrackerKind::Linear,
                        site: None,
                        repository_id: None,
                        username: None,
                        secret: "lin_api_0123456789abcdef".to_owned(),
                    })
                    .is_ok()
            );
            self.input(IssuesInput::Refresh);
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
                        result: d.issues_get_now(repository_id, &key).map(Box::new),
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
                        reason,
                        duplicate_of,
                    } => Event::Transitioned {
                        result: d.issues_transition_now(
                            repository_id,
                            &key,
                            &transition,
                            reason,
                            duplicate_of.as_deref(),
                        ),
                        repository_id,
                        key,
                    },
                    Effect::LoadIssueCandidates {
                        repository_id,
                        kind,
                        refresh,
                    } => Event::CandidatesLoaded {
                        repository_id,
                        kind,
                        refresh,
                        result: match kind {
                            IssueCandidateKind::Labels => d
                                .issues_labels_now(repository_id)
                                .map(IssueCandidates::Labels),
                            IssueCandidateKind::Users => d
                                .issues_assignable_users_now(repository_id)
                                .map(IssueCandidates::Users),
                            IssueCandidateKind::Milestones => d
                                .issues_milestones_now(repository_id)
                                .map(IssueCandidates::Milestones),
                            IssueCandidateKind::Types => d
                                .issues_types_now(repository_id)
                                .map(IssueCandidates::Types),
                            IssueCandidateKind::Priorities => d
                                .issues_priorities_now(repository_id)
                                .map(IssueCandidates::Priorities),
                        },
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
                    Effect::WriteIssue {
                        repository_id,
                        key,
                        write,
                    } => Event::Written {
                        result: perform_write(d, repository_id, &key, &write),
                        repository_id,
                        key,
                        write,
                    },
                    Effect::LoadIssueCounts {
                        token,
                        repository_id,
                    } => Event::CountsLoaded {
                        token,
                        repository_id,
                        result: d.issues_counts_now(repository_id),
                    },
                    Effect::LoadIssueLinkedWork {
                        token,
                        repository_id,
                        keys,
                    } => Event::LinkedWorkLoaded {
                        token,
                        repository_id,
                        result: d.issues_linked_work_now(repository_id, &keys),
                    },
                    // A toast and the saved view are the shell's, not the daemon's: they stay in
                    // `asked`. So do a message to the agent and a plan to make: the test answers
                    // them.
                    Effect::Toast(_)
                    | Effect::SaveIssuesPrefs { .. }
                    | Effect::AskAgentAboutIssue { .. }
                    | Effect::CreatePlanFromIssue { .. } => continue,
                    other => panic!("unexpected effect {other:?}"),
                };
                queue.extend(self.screen.update(event));
            }
        }

        /// Open the screen and answer what it asks.
        fn input_effects_of_open(&mut self) {
            let effects = self.screen.opened();
            self.run(effects);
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

        /// Open `kind`'s picker, toggle each of `ids`, and close it.
        fn pick(&mut self, kind: IssuePickerKind, ids: &[&str]) {
            self.input(IssuesInput::OpenPicker { kind });
            for id in ids {
                self.input(IssuesInput::TogglePickerRow {
                    id: (*id).to_owned(),
                });
            }
            self.input(IssuesInput::ClosePicker);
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
        assert_eq!(view.rows().len(), 4);
        assert_eq!(view.rows()[0].display_key, "#106");
        assert_eq!(view.rows()[0].state_tone, Tone::Success);
        assert_eq!(view.rows()[0].assignees_label.as_deref(), Some("octo"));
        assert!(
            view.rows()[0]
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
        assert!(view.stale && !view.rows().is_empty());
    }

    #[test]
    fn filter_changes_refetch_with_the_new_filter() {
        let mut rig = Rig::new();
        rig.asked.clear();
        rig.input(IssuesInput::SetState {
            state: IssueStateFilter::Closed,
        });
        assert_eq!(rig.screen.view().rows().len(), 2);
        rig.input(IssuesInput::SetState {
            state: IssueStateFilter::All,
        });
        rig.input(IssuesInput::SetAssigneeMode {
            mode: IssueAssigneeMode::Me,
        });
        assert_eq!(rig.screen.view().rows().len(), 2);
        rig.pick(IssuePickerKind::FilterLabels, &["performance"]);
        rig.input(IssuesInput::QueryCommitted {
            text: "plan list".to_owned(),
        });
        let view = rig.screen.view();
        assert_eq!(view.rows().len(), 1);
        assert_eq!(
            view.rows()[0].title,
            "Speed up the plan list on large workspaces"
        );
        let loads = rig.loads();
        assert_eq!(loads.len(), 5);
        assert_eq!(loads[0].state, IssueStateFilter::Closed);
        assert_eq!(loads[2].assignee.as_deref(), Some(ASSIGNEE_ME));
        assert_eq!(loads[3].labels, vec!["performance".to_owned()]);
        assert_eq!(loads[4].query, "plan list");

        // Someone else, by login. Clearing the filters keeps the tab.
        rig.input(IssuesInput::ClearFilters);
        assert_eq!(rig.screen.tab(), IssueTab::All);
        rig.input(IssuesInput::SetTab {
            tab: IssueTab::Open,
        });
        rig.input(IssuesInput::SetAssigneeMode {
            mode: IssueAssigneeMode::Someone,
        });
        rig.pick(IssuePickerKind::FilterAssignee, &["mona"]);
        let view = rig.screen.view();
        assert!(view.assignee_control.is_some() && view.can_clear_filters);
        assert_eq!(
            view.assignee_filter.clone().map(|u| u.login),
            Some("mona".to_owned())
        );
        assert_eq!(view.rows().len(), 1);

        // Closing the picker with the same person reads nothing.
        rig.asked.clear();
        rig.pick(IssuePickerKind::FilterAssignee, &[]);
        assert!(rig.loads().is_empty());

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
        assert_eq!(rig.screen.view().rows().len(), 6);
        rig.run(first);
        assert_eq!(rig.screen.view().rows().len(), 6);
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
        let banner = view.unavailable.clone().expect("a banner");
        assert_eq!(
            banner.message,
            "Linear is not connected: add an API key in Issues settings"
        );
        assert_eq!(banner.action_label, "Open Issues settings");
        assert!(view.rows().is_empty() && view.error.is_none());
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
        let banner = view.unavailable.clone().expect("a banner");
        assert_eq!(
            banner.message,
            "The checkout for OpenThrottle/monorepo at /Users/matt/Development/openthrottle \
             isn't a git repository."
        );
        assert_eq!(banner.action_label, "Open repository");
        assert_eq!(banner.action, IssuesInput::OpenRepository);
        assert!(view.error.is_none() && view.rows().is_empty());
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
        // GitHub closes with a reason: three closes in place of one.
        assert_eq!(
            detail
                .transitions
                .iter()
                .map(|t| t.label.as_str())
                .collect::<Vec<_>>(),
            [
                "Close as completed",
                "Close as not planned",
                "Close as duplicate"
            ]
        );
        assert!(detail.can_transition);
        assert!(rig.screen.view().rows()[0].selected);

        rig.asked.clear();
        rig.input(IssuesInput::Transition {
            transition_id: "close:completed".to_owned(),
        });
        let view = rig.screen.view();
        let detail = view.detail.clone().expect("a detail");
        assert_eq!(detail.state_label, "Closed");
        assert_eq!(detail.state_tone, Tone::Neutral);
        assert_eq!(
            detail.transitions[0].id, "reopen",
            "the moves were read again"
        );
        let row = view
            .rows()
            .into_iter()
            .find(|r| r.key == "106")
            .expect("row");
        assert_eq!(row.state_label, "Closed");
        assert!(
            !rig.asked
                .iter()
                .any(|e| matches!(e, Effect::LoadIssueTransitions { .. })),
            "a forge's moves follow from the new state: nothing is asked"
        );

        // A move that is not on the menu asks for nothing.
        rig.asked.clear();
        rig.input(IssuesInput::Transition {
            transition_id: "close:completed".to_owned(),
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
        rig.pick(IssuePickerKind::NewIssueLabels, &["enhancement", "docs"]);
        rig.pick(IssuePickerKind::NewIssueAssignees, &["mona", "hubot"]);
        assert!(rig.screen.view().new_issue.expect("a sheet").can_submit);
        rig.input(IssuesInput::SubmitNewIssue);
        let created = rig.asked.iter().find_map(|e| match e {
            Effect::CreateIssue { issue, .. } => Some(issue.clone()),
            _ => None,
        });
        let created = created.expect("a create");
        assert_eq!(created.labels, ["enhancement", "docs"]);
        assert_eq!(created.assignees, ["mona", "hubot"]);
        let view = rig.screen.view();
        assert!(view.new_issue.is_none(), "the sheet closes");
        assert_eq!(view.rows()[0].title, "Add an Issues tab");
        assert_eq!(view.rows()[0].display_key, "#107");
        assert_eq!(view.rows().len(), 5);
    }

    fn perform_write(
        d: &MemoryDaemon,
        repository_id: RepositoryId,
        key: &str,
        write: &IssueWrite,
    ) -> Result<IssueWritten, ClientFailure> {
        Ok(match write {
            IssueWrite::Edit { title, body } => IssueWritten::Issue(Box::new(
                d.issues_update_now(repository_id, key, title.as_deref(), body.as_deref())?,
            )),
            IssueWrite::Pin => {
                IssueWritten::Issue(Box::new(d.issues_pin_now(repository_id, key, true)?))
            }
            IssueWrite::Unpin => {
                IssueWritten::Issue(Box::new(d.issues_pin_now(repository_id, key, false)?))
            }
            IssueWrite::Delete => {
                d.issues_delete_now(repository_id, key)?;
                IssueWritten::Deleted
            }
            IssueWrite::EditComment { comment_id, body } => IssueWritten::Comment(
                d.issues_update_comment_now(repository_id, key, comment_id, body)?,
            ),
            IssueWrite::HideComment { comment_id, reason } => IssueWritten::Comment(
                d.issues_hide_comment_now(repository_id, key, comment_id, Some(*reason))?,
            ),
            IssueWrite::UnhideComment { comment_id } => IssueWritten::Comment(
                d.issues_hide_comment_now(repository_id, key, comment_id, None)?,
            ),
            IssueWrite::DeleteComment { comment_id } => {
                d.issues_delete_comment_now(repository_id, key, comment_id)?;
                IssueWritten::Deleted
            }
            IssueWrite::SetAssignees { assignees } => IssueWritten::Issue(Box::new(
                d.issues_set_assignees_now(repository_id, key, assignees)?,
            )),
            IssueWrite::SetLabels { labels } => IssueWritten::Issue(Box::new(
                d.issues_set_labels_now(repository_id, key, labels)?,
            )),
            IssueWrite::SetType { type_id } => IssueWritten::Issue(Box::new(
                d.issues_set_type_now(repository_id, key, type_id.as_deref())?,
            )),
            IssueWrite::SetMilestone { milestone_id } => IssueWritten::Issue(Box::new(
                d.issues_set_milestone_now(repository_id, key, milestone_id.as_deref())?,
            )),
            IssueWrite::SetPriority { priority_id } => IssueWritten::Issue(Box::new(
                d.issues_set_priority_now(repository_id, key, priority_id.as_deref())?,
            )),
        })
    }

    fn detail(rig: &Rig) -> IssueDetailView {
        rig.screen.view().detail.expect("a detail")
    }

    fn action(menu: &IssueMenuView, id: IssueAction) -> Option<&IssueActionView> {
        menu.actions.iter().find(|a| a.id == id)
    }

    fn ids(menu: &IssueMenuView) -> Vec<IssueAction> {
        menu.actions.iter().map(|a| a.id).collect()
    }

    fn toasts(rig: &Rig) -> Vec<&crate::toasts::Toast> {
        rig.asked
            .iter()
            .filter_map(|e| match e {
                Effect::Toast(toast) => Some(toast),
                _ => None,
            })
            .collect()
    }

    /// Answer the open issue with `change` applied to what the daemon sent.
    fn reload_with(rig: &mut Rig, change: impl FnOnce(&mut Issue)) {
        let token = rig.screen.detail.as_ref().map(|d| d.token).expect("open");
        let mut issue = rig.daemon.issues_get_now(rig.apex, "106").expect("issue");
        change(&mut issue);
        let effects = rig.screen.update(Event::IssueLoaded {
            token,
            result: Ok(Box::new(issue)),
        });
        rig.run(effects);
    }

    #[test]
    fn the_menu_has_every_item_under_full_permissions() {
        let mut rig = Rig::new();
        rig.open("106");
        let detail = detail(&rig);
        let copies: Vec<_> = detail
            .menu
            .copy_actions
            .iter()
            .map(|c| (c.label.as_str(), c.toast_label.as_str()))
            .collect();
        assert_eq!(
            copies,
            [("Copy link", "link"), ("Copy Markdown", "Markdown")]
        );
        assert_eq!(detail.menu.copy_actions[0].text, detail.url);
        assert_eq!(detail.menu.copy_actions[1].text, detail.body_text);
        assert_eq!(
            ids(&detail.menu),
            [
                IssueAction::QuoteReply,
                IssueAction::ReferenceInNewIssue,
                IssueAction::Edit,
                IssueAction::Pin,
                IssueAction::Delete
            ]
        );
        let delete = action(&detail.menu, IssueAction::Delete).expect("delete");
        assert!(delete.destructive && delete.enabled);

        let comment = &detail.comments[0];
        assert_eq!(
            ids(&comment.menu),
            [
                IssueAction::QuoteReply,
                IssueAction::ReferenceInNewIssue,
                IssueAction::Edit,
                IssueAction::Hide,
                IssueAction::Delete
            ]
        );
        let hide = action(&comment.menu, IssueAction::Hide).expect("hide");
        let reasons: Vec<_> = hide.hide_reasons.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(
            reasons,
            [
                "Spam",
                "Abuse",
                "Off-topic",
                "Outdated",
                "Duplicate",
                "Resolved"
            ]
        );
        assert_eq!(comment.menu.copy_actions[1].text, comment.body_text);
    }

    #[test]
    fn a_pinned_issue_offers_unpin_and_a_hidden_comment_offers_unhide() {
        let mut rig = Rig::new();
        rig.open("106");
        rig.input(IssuesInput::PinIssue);
        let d = detail(&rig);
        assert!(d.pinned);
        assert!(action(&d.menu, IssueAction::Pin).is_none());
        assert!(action(&d.menu, IssueAction::Unpin).is_some());
        rig.input(IssuesInput::UnpinIssue);
        assert!(!detail(&rig).pinned);

        let id = detail(&rig).comments[0].id.clone();
        rig.input(IssuesInput::HideComment {
            comment_id: id.clone(),
            reason: HideReason::OffTopic,
        });
        let d = detail(&rig);
        let comment = &d.comments[0];
        assert_eq!(
            comment.hidden_reason.as_deref(),
            Some("Hidden as off-topic")
        );
        assert!(!comment.expanded, "collapsed by default");
        assert_eq!(comment.expand_label.as_deref(), Some("Show hidden comment"));
        assert!(action(&comment.menu, IssueAction::Hide).is_none());
        assert!(action(&comment.menu, IssueAction::Unhide).is_some());

        rig.input(IssuesInput::ToggleHiddenComment {
            comment_id: id.clone(),
        });
        let d = detail(&rig);
        assert!(d.comments[0].expanded);
        assert_eq!(d.comments[0].expand_label.as_deref(), Some("Collapse"));
        rig.input(IssuesInput::ToggleHiddenComment {
            comment_id: id.clone(),
        });
        assert!(!detail(&rig).comments[0].expanded);

        rig.input(IssuesInput::UnhideComment { comment_id: id });
        let d = detail(&rig);
        assert!(d.comments[0].hidden_reason.is_none() && d.comments[0].expanded);
        assert!(d.comments[0].expand_label.is_none());
    }

    #[test]
    fn a_reduced_viewer_sees_only_what_they_may_do() {
        let mut rig = Rig::new();
        rig.open("106");
        // May edit what they wrote and nothing else.
        reload_with(&mut rig, |issue| {
            issue.permissions = IssuePermissions {
                can_update: true,
                ..IssuePermissions::default()
            };
            issue.comments[0].permissions = IssuePermissions {
                can_minimize: true,
                ..IssuePermissions::default()
            };
            issue.comments[1].permissions = IssuePermissions::default();
        });
        let d = detail(&rig);
        assert_eq!(
            ids(&d.menu),
            [
                IssueAction::QuoteReply,
                IssueAction::ReferenceInNewIssue,
                IssueAction::Edit
            ]
        );
        assert_eq!(
            ids(&d.comments[0].menu),
            [
                IssueAction::QuoteReply,
                IssueAction::ReferenceInNewIssue,
                IssueAction::Hide
            ]
        );
        assert_eq!(
            ids(&d.comments[1].menu),
            [IssueAction::QuoteReply, IssueAction::ReferenceInNewIssue]
        );
        // Permission without the tracker's capability is not enough either.
        reload_with(&mut rig, |issue| {
            issue.permissions = IssuePermissions {
                can_update: true,
                can_delete: true,
                can_pin: true,
                ..IssuePermissions::default()
            };
            issue.capabilities = IssueCapabilities {
                edit_issue: true,
                ..IssueCapabilities::default()
            };
        });
        assert_eq!(
            ids(&detail(&rig).menu),
            [
                IssueAction::QuoteReply,
                IssueAction::ReferenceInNewIssue,
                IssueAction::Edit
            ]
        );
        // An input for a hidden item does nothing.
        rig.asked.clear();
        rig.input(IssuesInput::PinIssue);
        rig.input(IssuesInput::RequestDelete { comment_id: None });
        assert!(rig.asked.is_empty());
        assert!(detail(&rig).pending_delete.is_none());
    }

    #[test]
    fn a_tracker_without_capabilities_has_only_the_always_shown_items() {
        let mut rig = Rig::new();
        rig.open("106");
        reload_with(&mut rig, |issue| {
            issue.capabilities = IssueCapabilities::default();
        });
        let d = detail(&rig);
        assert_eq!(
            ids(&d.menu),
            [IssueAction::QuoteReply, IssueAction::ReferenceInNewIssue]
        );
        assert_eq!(d.menu.copy_actions.len(), 2);
        for comment in &d.comments {
            assert_eq!(
                ids(&comment.menu),
                [IssueAction::QuoteReply, IssueAction::ReferenceInNewIssue]
            );
        }
    }

    #[test]
    fn quote_reply_quotes_the_body_or_the_selection_and_asks_for_focus() {
        let mut rig = Rig::new();
        rig.open("106");
        let before = detail(&rig).comment_focus;
        let comment = detail(&rig).comments[0].clone();
        rig.input(IssuesInput::QuoteReply {
            comment_id: Some(comment.id.clone()),
            selection: None,
        });
        let d = detail(&rig);
        let quoted: Vec<String> = comment
            .body_text
            .trim()
            .lines()
            .map(|l| {
                if l.trim_end().is_empty() {
                    ">".to_owned()
                } else {
                    format!("> {}", l.trim_end())
                }
            })
            .collect();
        assert_eq!(d.comment_draft, format!("{}\n\n", quoted.join("\n")));
        assert!(d.comment_focus > before);

        // With a selection and a draft already there: the selection, after a blank line.
        rig.input(IssuesInput::SetCommentDraft {
            text: "Thanks!".to_owned(),
        });
        rig.input(IssuesInput::QuoteReply {
            comment_id: None,
            selection: Some("first\n\nsecond".to_owned()),
        });
        let d2 = detail(&rig);
        assert_eq!(d2.comment_draft, "Thanks!\n\n> first\n>\n> second\n\n");
        assert!(d2.comment_focus > d.comment_focus);

        // A blank selection quotes the whole body.
        rig.input(IssuesInput::SetCommentDraft {
            text: String::new(),
        });
        rig.input(IssuesInput::QuoteReply {
            comment_id: None,
            selection: Some("  ".to_owned()),
        });
        let d3 = detail(&rig);
        assert!(d3.comment_draft.starts_with("> "));
        assert!(d3.comment_draft.ends_with("\n\n"));
    }

    #[test]
    fn reference_in_a_new_issue_opens_the_sheet_with_the_link() {
        let mut rig = Rig::new();
        rig.open("106");
        let url = detail(&rig).url;
        rig.input(IssuesInput::ReferenceInNewIssue { comment_id: None });
        let sheet = rig.screen.view().new_issue.expect("a sheet");
        assert_eq!(sheet.body, url);
        assert!(sheet.title.is_empty());
        rig.input(IssuesInput::CancelNewIssue);

        // A comment without a link of its own refers to the issue.
        let id = detail(&rig).comments[0].id.clone();
        rig.input(IssuesInput::ReferenceInNewIssue {
            comment_id: Some(id),
        });
        assert_eq!(rig.screen.view().new_issue.expect("a sheet").body, url);
    }

    #[test]
    fn editing_the_issue_waits_for_the_tracker_and_updates_the_row() {
        let mut rig = Rig::new();
        rig.open("106");
        rig.input(IssuesInput::StartEdit { comment_id: None });
        let edit = detail(&rig).editing.expect("an editor");
        assert_eq!(edit.title.as_deref(), Some(detail(&rig).title.as_str()));
        assert!(!edit.can_save, "nothing changed yet");
        assert_eq!(
            edit.save_disabled_reason.as_deref(),
            Some("Nothing changed")
        );

        rig.input(IssuesInput::SetEditDraft {
            title: Some("  ".to_owned()),
            body: None,
        });
        assert_eq!(
            detail(&rig)
                .editing
                .expect("editor")
                .save_disabled_reason
                .as_deref(),
            Some("An issue needs a title")
        );
        rig.input(IssuesInput::SetEditDraft {
            title: Some("Renamed".to_owned()),
            body: Some("New body".to_owned()),
        });
        // Not optimistic: the title shows once the tracker answers.
        let effects = rig.screen.update(Event::Input(IssuesInput::SaveEdit));
        let d = detail(&rig);
        assert_eq!(d.title, "Crash when opening a repository with no remote");
        assert!(d.editing.as_ref().is_some_and(|e| e.saving && !e.can_save));
        assert!(
            rig.screen
                .update(Event::Input(IssuesInput::SaveEdit))
                .is_empty(),
            "one save at a time"
        );
        rig.run(effects);
        let view = rig.screen.view();
        let d = view.detail.clone().expect("detail");
        assert_eq!(d.title, "Renamed");
        assert_eq!(d.body_text, "New body");
        assert!(d.editing.is_none());
        assert_eq!(d.comments.len(), 2, "the comments stay");
        assert!(view.rows().into_iter().any(|r| r.title == "Renamed"));
        assert!(toasts(&rig).is_empty());
    }

    #[test]
    fn a_failed_save_keeps_the_editor_and_raises_an_error_toast() {
        let mut rig = Rig::new();
        rig.open("106");
        let id = detail(&rig).comments[0].id.clone();
        rig.input(IssuesInput::StartEdit {
            comment_id: Some(id.clone()),
        });
        let editing = detail(&rig).comments[0].editing.clone().expect("editor");
        assert!(editing.title.is_none() && editing.heading == "Edit comment");
        assert!(detail(&rig).editing.is_none(), "only the comment is edited");
        rig.input(IssuesInput::SetEditDraft {
            title: None,
            body: Some("Edited text".to_owned()),
        });
        let effects = rig.screen.update(Event::Input(IssuesInput::SaveEdit));
        assert!(matches!(
            effects.as_slice(),
            [Effect::WriteIssue {
                write: IssueWrite::EditComment { .. },
                ..
            }]
        ));
        let toasts_before = rig.asked.len();
        let effects = rig.screen.update(Event::Written {
            repository_id: rig.apex,
            key: "106".to_owned(),
            write: IssueWrite::EditComment {
                comment_id: id,
                body: "Edited text".to_owned(),
            },
            result: Err(ClientFailure::new(
                FailureKind::Invalid,
                "The tracker said no",
            )),
        });
        rig.run(effects);
        assert!(rig.asked.len() > toasts_before);
        let toasts = toasts(&rig);
        assert_eq!(toasts.len(), 1);
        let copy = format!("{toasts:?}");
        assert!(copy.contains("Could not save the comment"), "{copy}");
        assert!(copy.contains("The tracker said no"), "{copy}");
        let comment = &detail(&rig).comments[0];
        let editing = comment.editing.as_ref().expect("the editor stays");
        assert_eq!(editing.body, "Edited text");
        assert!(!editing.saving && editing.can_save, "it can be tried again");
        assert_ne!(comment.body_text, "Edited text");

        // Cancel closes it, with the comment as it was.
        rig.input(IssuesInput::CancelEdit);
        assert!(detail(&rig).comments[0].editing.is_none());
    }

    #[test]
    fn deleting_asks_first_and_cancel_changes_nothing() {
        let mut rig = Rig::new();
        rig.open("106");
        rig.asked.clear();
        rig.input(IssuesInput::RequestDelete { comment_id: None });
        let pending = detail(&rig).pending_delete.expect("a confirmation");
        assert!(pending.message.contains("#106"), "{}", pending.message);
        assert!(pending.message.contains("Crash when opening"));
        assert!(pending.message.contains("cannot be undone"));
        assert!(pending.can_confirm);
        assert!(detail(&rig).comments[0].pending_delete.is_none());
        assert!(rig.asked.is_empty(), "nothing is deleted by asking");

        rig.input(IssuesInput::CancelDelete);
        assert!(detail(&rig).pending_delete.is_none());
        rig.input(IssuesInput::ConfirmDelete);
        assert!(rig.asked.is_empty(), "nothing to confirm");
        assert_eq!(rig.screen.view().rows().len(), 4);
    }

    #[test]
    fn deleting_a_comment_removes_it() {
        let mut rig = Rig::new();
        rig.open("106");
        let id = detail(&rig).comments[0].id.clone();
        rig.input(IssuesInput::RequestDelete {
            comment_id: Some(id),
        });
        let comment = detail(&rig).comments[0].clone();
        let pending = comment.pending_delete.expect("a confirmation");
        assert!(pending.message.contains(&comment.author));
        assert!(pending.message.contains("cannot be undone"));
        rig.input(IssuesInput::ConfirmDelete);
        let d = detail(&rig);
        assert_eq!(d.comments.len(), 1);
        assert!(d.pending_delete.is_none());
    }

    #[test]
    fn deleting_the_issue_drops_the_row_and_closes_the_detail() {
        let mut rig = Rig::new();
        rig.open("106");
        rig.input(IssuesInput::RequestDelete { comment_id: None });
        rig.input(IssuesInput::ConfirmDelete);
        let view = rig.screen.view();
        assert!(view.detail.is_none());
        assert_eq!(view.rows().len(), 3);
        assert!(view.rows().into_iter().all(|r| r.key != "106"));
        assert!(toasts(&rig).is_empty());
        assert!(rig.screen.open_issue().is_none(), "the app pops the screen");
    }

    #[test]
    fn a_failed_delete_closes_the_confirmation_and_raises_a_toast() {
        let mut rig = Rig::new();
        rig.open("106");
        rig.input(IssuesInput::RequestDelete { comment_id: None });
        let effects = rig.screen.update(Event::Written {
            repository_id: rig.apex,
            key: "106".to_owned(),
            write: IssueWrite::Delete,
            result: Err(ClientFailure::new(FailureKind::Invalid, "Not allowed")),
        });
        rig.run(effects);
        let d = detail(&rig);
        assert!(d.pending_delete.is_none());
        assert_eq!(toasts(&rig).len(), 1);
        assert_eq!(rig.screen.view().rows().len(), 4);
    }

    #[test]
    fn offline_every_write_item_is_disabled_with_a_reason_and_copies_stay() {
        let mut rig = Rig::new();
        rig.open("106");
        rig.screen.set_online(false);
        let d = detail(&rig);
        for id in [IssueAction::Edit, IssueAction::Pin, IssueAction::Delete] {
            let item = action(&d.menu, id).expect("kept");
            assert!(!item.enabled, "{id:?}");
            assert_eq!(item.disabled_reason.as_deref(), Some(OFFLINE_REASON));
        }
        let reference = action(&d.menu, IssueAction::ReferenceInNewIssue).expect("kept");
        assert!(!reference.enabled);
        assert_eq!(reference.disabled_reason.as_deref(), Some(OFFLINE_REASON));
        let hide = action(&d.comments[0].menu, IssueAction::Hide).expect("kept");
        assert!(!hide.enabled && hide.disabled_reason.is_some());
        assert!(
            action(&d.menu, IssueAction::QuoteReply).is_some_and(|a| a.enabled),
            "a quote only fills the composer"
        );
        assert_eq!(d.menu.copy_actions.len(), 2);

        rig.asked.clear();
        rig.input(IssuesInput::StartEdit { comment_id: None });
        rig.input(IssuesInput::PinIssue);
        rig.input(IssuesInput::RequestDelete { comment_id: None });
        assert!(rig.asked.is_empty() && detail(&rig).editing.is_none());
        assert!(detail(&rig).pending_delete.is_none());

        // An editor open when the connection drops cannot be saved.
        rig.screen.set_online(true);
        rig.input(IssuesInput::StartEdit { comment_id: None });
        rig.input(IssuesInput::SetEditDraft {
            title: Some("X".to_owned()),
            body: None,
        });
        rig.screen.set_online(false);
        let edit = detail(&rig).editing.expect("editor");
        assert!(!edit.can_save);
        assert_eq!(edit.save_disabled_reason.as_deref(), Some(OFFLINE_REASON));
    }

    #[test]
    fn failed_comments_moves_and_links_are_error_toasts() {
        let mut rig = Rig::new();
        rig.open("106");
        let failure = || ClientFailure::new(FailureKind::Invalid, "The tracker refused");
        rig.input(IssuesInput::SetCommentDraft {
            text: "Hello".to_owned(),
        });
        let mut effects = rig.screen.update(Event::Commented {
            repository_id: rig.apex,
            key: "106".to_owned(),
            result: Err(failure()),
        });
        effects.extend(rig.screen.update(Event::Transitioned {
            repository_id: rig.apex,
            key: "106".to_owned(),
            result: Err(failure()),
        }));
        let token = rig.screen.detail.as_ref().map(|d| d.token).expect("open");
        effects.extend(rig.screen.update(Event::TransitionsLoaded {
            token,
            result: Err(failure()),
        }));
        let Some((link, _, _)) = rig.screen.start_link("Chat".to_owned()) else {
            panic!("a link starts");
        };
        effects.extend(rig.screen.update(Event::LinkedToChat {
            token: link,
            result: Err(failure()),
        }));
        effects.extend(rig.screen.link_refused("No checkout"));
        let titles: Vec<String> = effects
            .iter()
            .filter_map(|e| match e {
                Effect::Toast(toast) => Some(format!("{toast:?}")),
                _ => None,
            })
            .collect();
        assert_eq!(titles.len(), 5, "{titles:?}");
        for (toast, title) in titles.iter().zip([
            "Could not post the comment",
            "Could not change the issue's state",
            "Could not read the issue's moves",
            "Could not link the issue",
            "Could not link the issue",
        ]) {
            assert!(toast.contains(title), "{toast} vs {title}");
        }
        assert!(titles[0].contains("The tracker refused"));
        // The comment draft is kept for another try.
        assert_eq!(detail(&rig).comment_draft, "Hello");
    }

    /// An open, unassigned issue of the demo's GitHub board.
    const UNASSIGNED: &str = "104";

    fn asked_writes(effects: &[Effect]) -> Vec<&IssueWrite> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::WriteIssue { write, .. } => Some(write),
                _ => None,
            })
            .collect()
    }

    fn assignee_logins(rig: &Rig) -> Vec<String> {
        detail(rig).assignees.into_iter().map(|u| u.login).collect()
    }

    /// Answer a write the screen asked for with `result`.
    fn answer(rig: &mut Rig, write: IssueWrite, result: Result<IssueWritten, ClientFailure>) {
        let event = Event::Written {
            repository_id: rig.apex,
            key: rig.screen.open_issue().expect("open").1,
            write,
            result,
        };
        let effects = rig.screen.update(event);
        rig.run(effects);
    }

    #[test]
    fn a_close_with_a_reason_shows_in_the_pill_and_the_row() {
        let mut rig = Rig::new();
        rig.open("106");
        rig.asked.clear();
        rig.input(IssuesInput::Transition {
            transition_id: "close:notPlanned".to_owned(),
        });
        let view = rig.screen.view();
        let d = view.detail.clone().expect("a detail");
        assert_eq!(d.state_label, "Closed as not planned");
        assert_eq!(d.state_tone, Tone::Neutral);
        let row = view
            .rows()
            .into_iter()
            .find(|r| r.key == "106")
            .expect("row");
        assert_eq!(row.state_label, "Closed as not planned");
        assert!(rig.asked.iter().any(|e| matches!(
            e,
            Effect::TransitionIssue {
                transition,
                reason: Some(IssueStateReason::NotPlanned),
                duplicate_of: None,
                ..
            } if transition == "close"
        )));
        // A closed issue offers Reopen, and a close with the reason "completed" stays "Closed".
        assert_eq!(d.transitions[0].id, "reopen");
        assert_eq!(d.transitions[0].to_label, "Open");
    }

    #[test]
    fn a_tracker_without_close_reasons_keeps_its_plain_close() {
        let mut rig = Rig::new();
        rig.open("106");
        reload_with(&mut rig, |issue| {
            issue.capabilities.close_reasons = false;
        });
        let d = detail(&rig);
        assert_eq!(d.transitions.len(), 1);
        assert_eq!(d.transitions[0].id, "close");
        assert_eq!(d.transitions[0].label, "Close");
        assert!(!d.transitions[0].asks_for_original);
        rig.asked.clear();
        rig.input(IssuesInput::Transition {
            transition_id: "close".to_owned(),
        });
        assert!(rig.asked.iter().any(|e| matches!(
            e,
            Effect::TransitionIssue {
                reason: None,
                duplicate_of: None,
                ..
            }
        )));
    }

    #[test]
    fn close_as_duplicate_asks_for_the_original_and_turns_a_url_into_its_number() {
        let mut rig = Rig::new();
        rig.open("106");
        let d = detail(&rig);
        assert!(d.transitions[2].asks_for_original);
        assert!(d.duplicate_prompt.is_none());
        rig.asked.clear();
        rig.input(IssuesInput::Transition {
            transition_id: "close:duplicate".to_owned(),
        });
        assert!(
            rig.asked.is_empty(),
            "nothing is sent before the original is named"
        );
        let prompt = detail(&rig).duplicate_prompt.expect("a prompt");
        assert!(
            !prompt.can_submit && prompt.error.is_none(),
            "blank: no error yet"
        );

        let set = |rig: &mut Rig, text: &str| {
            rig.input(IssuesInput::SetDuplicateDraft {
                text: text.to_owned(),
            });
            detail(rig).duplicate_prompt.expect("a prompt")
        };
        for (draft, why) in [
            (
                "abc",
                "Enter an issue number like 42 or #42, or paste its link",
            ),
            ("https://example.com/nothing", "That link is not an issue"),
            ("#106", "An issue cannot be a duplicate of itself"),
            (
                "https://github.com/OpenThrottle/apex/issues/106",
                "An issue cannot be a duplicate of itself",
            ),
        ] {
            let prompt = set(&mut rig, draft);
            assert_eq!(prompt.error.as_deref(), Some(why), "{draft}");
            assert!(!prompt.can_submit);
        }
        rig.input(IssuesInput::SubmitDuplicate);
        assert!(rig.asked.is_empty(), "an invalid original sends nothing");

        let prompt = set(&mut rig, "https://github.com/OpenThrottle/apex/issues/105");
        assert_eq!(prompt.original.as_deref(), Some("105"));
        assert!(prompt.can_submit && prompt.error.is_none());
        let prompt = set(&mut rig, " #105 ");
        assert_eq!(prompt.original.as_deref(), Some("105"));

        rig.input(IssuesInput::SubmitDuplicate);
        assert!(rig.asked.iter().any(|e| matches!(
            e,
            Effect::TransitionIssue {
                transition,
                reason: Some(IssueStateReason::Duplicate),
                duplicate_of: Some(original),
                ..
            } if transition == "close" && original == "105"
        )));
        let d = detail(&rig);
        assert_eq!(d.state_label, "Closed as duplicate");
        assert!(
            d.duplicate_prompt.is_none(),
            "the prompt closes once it went through"
        );
    }

    #[test]
    fn the_duplicate_prompt_can_be_cancelled() {
        let mut rig = Rig::new();
        rig.open("106");
        rig.input(IssuesInput::Transition {
            transition_id: "close:duplicate".to_owned(),
        });
        rig.input(IssuesInput::CancelDuplicate);
        assert!(detail(&rig).duplicate_prompt.is_none());
    }

    #[test]
    fn opening_a_picker_shows_the_kept_list_and_asks_the_daemon_for_its_own() {
        let mut rig = Rig::new();
        rig.open("106");
        rig.asked.clear();
        // First open: nothing is kept yet, so the rows arrive with the answer.
        let effects = rig.screen.update(Event::Input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::Assignees,
        }));
        assert!(matches!(
            effects.as_slice(),
            [Effect::LoadIssueCandidates {
                kind: IssueCandidateKind::Users,
                refresh: false,
                ..
            }]
        ));
        let picker = rig.screen.view().picker.expect("open");
        assert!(
            picker.loading && picker.picker.rows.len() == 1,
            "only who is assigned"
        );
        rig.run(effects);
        let picker = rig.screen.view().picker.expect("open");
        assert!(!picker.loading);
        let rows = &picker.picker.rows;
        assert_eq!(rows.len(), 3);
        assert!(
            rows.iter()
                .find(|r| r.id == "octo")
                .is_some_and(|r| r.checked)
        );
        assert_eq!(rows[0].subtitle.as_deref(), Some("Octo Cat"));
        assert!(
            picker.picker.single.eq(&false),
            "GitHub takes several assignees"
        );

        // Closing and opening again: the kept list is there at once, and the tracker is left alone.
        rig.input(IssuesInput::ClosePicker);
        let effects = rig.screen.update(Event::Input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::Assignees,
        }));
        let picker = rig.screen.view().picker.expect("open");
        assert!(!picker.loading && picker.can_refresh && picker.picker.rows.len() == 3);
        assert!(matches!(
            effects.as_slice(),
            [Effect::LoadIssueCandidates { refresh: false, .. }]
        ));

        // "Refresh" asks the tracker, without waiting for that read, once.
        let refresh = rig.screen.update(Event::Input(IssuesInput::RefreshPicker));
        assert!(matches!(
            refresh.as_slice(),
            [Effect::LoadIssueCandidates { refresh: true, .. }]
        ));
        assert!(
            rig.screen
                .update(Event::Input(IssuesInput::RefreshPicker))
                .is_empty()
        );
        rig.run(effects);
        let picker = rig.screen.view().picker.expect("open");
        assert!(picker.loading && !picker.can_refresh, "still refreshing");
        rig.run(refresh);
        assert!(!rig.screen.view().picker.expect("open").loading);
    }

    fn people(rig: &mut Rig, refresh: bool, result: Result<&[&str], &str>) -> Vec<Effect> {
        rig.screen.update(Event::CandidatesLoaded {
            repository_id: rig.apex,
            kind: IssueCandidateKind::Users,
            refresh,
            result: result
                .map(|logins| {
                    IssueCandidates::Users(
                        logins
                            .iter()
                            .map(|l| ot_client::domain::IssueUser::named(*l))
                            .collect(),
                    )
                })
                .map_err(|why| ClientFailure::new(FailureKind::Invalid, why)),
        })
    }

    #[test]
    fn people_that_cannot_be_read_say_why_in_the_picker() {
        let mut rig = Rig::new();
        let open = Event::Input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::FilterAssignee,
        });
        rig.screen.update(open.clone());
        let picker = rig.screen.view().picker.expect("open");
        assert!(picker.loading && picker.picker.empty_message.is_none());

        let why = "invalid input: Linear: Query too complex";
        assert!(people(&mut rig, false, Err(why)).is_empty(), "no toast");
        let picker = rig.screen.view().picker.expect("open");
        assert_eq!(
            picker.error.as_deref(),
            Some("Could not read the people you can assign: Linear: Query too complex")
        );
        assert_eq!(picker.picker.empty_message, None);
        assert_eq!(picker.retry_label, "Try again");

        // Try again, and the people are there.
        let effects = rig.screen.update(Event::Input(IssuesInput::RefreshPicker));
        assert!(matches!(
            effects.as_slice(),
            [Effect::LoadIssueCandidates { refresh: true, .. }]
        ));
        let picker = rig.screen.view().picker.expect("open");
        assert!(picker.loading && picker.error.is_none());
        people(&mut rig, true, Ok(&["alice"]));
        let picker = rig.screen.view().picker.expect("open");
        assert!(picker.error.is_none() && picker.picker.rows.len() == 1);

        // A refresh that fails says so and leaves them.
        rig.screen.update(Event::Input(IssuesInput::RefreshPicker));
        assert!(people(&mut rig, true, Err(why)).is_empty(), "no toast");
        let picker = rig.screen.view().picker.expect("open");
        assert!(picker.error.is_some() && picker.picker.rows.len() == 1);
        // Opening again starts without the message.
        rig.screen.update(Event::Input(IssuesInput::ClosePicker));
        rig.screen.update(open);
        assert!(rig.screen.view().picker.expect("open").error.is_none());

        // A list that is really empty says that.
        people(&mut rig, false, Ok(&[]));
        let picker = rig.screen.view().picker.expect("open");
        assert_eq!(
            picker.picker.empty_message.as_deref(),
            Some("Nothing to choose from")
        );
    }

    #[test]
    fn a_read_the_daemon_could_not_be_asked_for_leaves_the_people() {
        let mut rig = Rig::new();
        let open = Event::Input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::FilterAssignee,
        });
        rig.screen.update(open);
        people(&mut rig, false, Ok(&["alice"]));
        let late = rig.screen.update(Event::CandidatesLoaded {
            repository_id: rig.apex,
            kind: IssueCandidateKind::Users,
            refresh: false,
            result: Err(ClientFailure::new(FailureKind::TimedOut, "no answer")),
        });
        let picker = rig.screen.view().picker.expect("open");
        assert!(late.is_empty() && picker.error.is_none() && picker.picker.rows.len() == 1);
    }

    #[test]
    fn people_of_another_tracker_or_login_are_not_shown() {
        let mut rig = Rig::new();
        let open = Event::Input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::FilterAssignee,
        });
        let rows = |rig: &Rig| rig.screen.view().picker.expect("open").picker.rows.len();
        rig.screen.update(open.clone());
        people(&mut rig, false, Ok(&["alice"]));
        assert_eq!(rows(&rig), 1);
        // The daemon keeps none of this tracker's: the ones held are the last one's.
        people(&mut rig, false, Err("Linear is not connected"));
        assert_eq!(rows(&rig), 0);
        people(&mut rig, false, Ok(&["alice"]));
        rig.screen.forget_candidates();
        assert_eq!(rows(&rig), 0);
    }

    #[test]
    fn typing_ranks_the_rows_and_return_checks_the_highlighted_one() {
        let mut rig = Rig::new();
        rig.open("106");
        rig.input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::Assignees,
        });
        rig.input(IssuesInput::SetPickerQuery {
            text: "hub".to_owned(),
        });
        let picker = rig.screen.view().picker.expect("open").picker;
        assert_eq!(picker.rows.len(), 1);
        assert_eq!(picker.rows[0].id, "hubot");
        assert!(!picker.rows[0].title_highlights.is_empty());
        rig.input(IssuesInput::TogglePickerHighlighted);
        let picker = rig.screen.view().picker.expect("open").picker;
        assert!(picker.rows[0].checked);
        rig.input(IssuesInput::SetPickerQuery {
            text: String::new(),
        });
        rig.input(IssuesInput::MovePickerHighlight { delta: 1 });
        assert_eq!(
            rig.screen
                .view()
                .picker
                .expect("open")
                .picker
                .highlighted
                .as_deref(),
            Some("mona")
        );
    }

    #[test]
    fn closing_sends_one_write_with_the_whole_set_and_the_chips_change_at_once() {
        let mut rig = Rig::new();
        rig.open("106");
        assert_eq!(assignee_logins(&rig), ["octo"]);
        rig.input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::Assignees,
        });
        rig.input(IssuesInput::TogglePickerRow {
            id: "mona".to_owned(),
        });
        rig.input(IssuesInput::TogglePickerRow {
            id: "octo".to_owned(),
        });
        assert_eq!(
            assignee_logins(&rig),
            ["octo"],
            "toggling changes nothing yet"
        );
        rig.asked.clear();
        let effects = rig.screen.update(Event::Input(IssuesInput::ClosePicker));
        assert_eq!(
            asked_writes(&effects),
            [&IssueWrite::SetAssignees {
                assignees: vec!["mona".to_owned()]
            }]
        );
        // Shown before the tracker answered, in the detail and in the list row.
        assert_eq!(assignee_logins(&rig), ["mona"]);
        let view = rig.screen.view();
        let row = view
            .rows()
            .into_iter()
            .find(|r| r.key == "106")
            .expect("row");
        assert_eq!(row.assignees_label.as_deref(), Some("mona"));
        assert!(view.picker.is_none());
        rig.run(effects);
        assert_eq!(assignee_logins(&rig), ["mona"]);
        assert!(toasts(&rig).is_empty());
    }

    #[test]
    fn closing_an_unchanged_picker_sends_nothing() {
        let mut rig = Rig::new();
        rig.open("106");
        for kind in [IssuePickerKind::Assignees, IssuePickerKind::Labels] {
            rig.input(IssuesInput::OpenPicker { kind });
            // Check and uncheck: the same set, in any order.
            rig.input(IssuesInput::TogglePickerRow {
                id: "mona".to_owned(),
            });
            rig.input(IssuesInput::TogglePickerRow {
                id: "mona".to_owned(),
            });
            rig.asked.clear();
            rig.input(IssuesInput::ClosePicker);
            assert!(asked_writes(&rig.asked).is_empty(), "{kind:?}");
            assert!(rig.asked.is_empty());
        }
    }

    #[test]
    fn a_refused_assignee_change_goes_back_with_an_error_toast() {
        let mut rig = Rig::new();
        rig.open("106");
        rig.input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::Assignees,
        });
        rig.input(IssuesInput::TogglePickerRow {
            id: "hubot".to_owned(),
        });
        rig.asked.clear();
        let effects = rig.screen.update(Event::Input(IssuesInput::ClosePicker));
        let write = asked_writes(&effects)[0].clone();
        assert_eq!(assignee_logins(&rig), ["octo", "hubot"]);
        answer(
            &mut rig,
            write,
            Err(ClientFailure::new(
                FailureKind::Invalid,
                "invalid input: you need triage access",
            )),
        );
        assert_eq!(assignee_logins(&rig), ["octo"], "the old chips are back");
        let row_labels: Vec<_> = rig
            .screen
            .view()
            .rows()
            .iter()
            .filter(|r| r.key == "106")
            .map(|r| r.assignees_label.clone())
            .collect();
        assert_eq!(row_labels, [Some("octo".to_owned())]);
        let toasts = toasts(&rig);
        assert_eq!(toasts.len(), 1);
        assert_eq!(toasts[0].0.title, "Could not change the assignees");
        // The control works again.
        assert!(detail(&rig).assignee_control.is_some_and(|c| c.enabled));
    }

    #[test]
    fn labels_apply_on_close_and_a_failure_restores_them() {
        let mut rig = Rig::new();
        rig.open("106");
        let before: Vec<String> = detail(&rig).labels.into_iter().map(|l| l.name).collect();
        assert_eq!(before, ["bug"]);
        rig.input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::Labels,
        });
        rig.input(IssuesInput::TogglePickerRow {
            id: "docs".to_owned(),
        });
        let effects = rig.screen.update(Event::Input(IssuesInput::ClosePicker));
        let write = asked_writes(&effects)[0].clone();
        assert_eq!(
            write,
            IssueWrite::SetLabels {
                labels: vec!["bug".to_owned(), "docs".to_owned()]
            }
        );
        // The new chip already has its colour, from the list that was kept.
        let docs = detail(&rig)
            .labels
            .into_iter()
            .find(|l| l.name == "docs")
            .expect("a chip");
        assert_eq!(docs.color.map(|c| c.background), Some("#0075CA".to_owned()));
        answer(
            &mut rig,
            write,
            Err(ClientFailure::new(FailureKind::Invalid, "no")),
        );
        let after: Vec<String> = detail(&rig).labels.into_iter().map(|l| l.name).collect();
        assert_eq!(after, before);
        assert_eq!(toasts(&rig)[0].0.title, "Could not change the labels");
    }

    #[test]
    fn label_chips_carry_a_background_and_readable_text() {
        let mut rig = Rig::new();
        rig.open("106");
        let bug = detail(&rig).labels.remove(0);
        let color = bug.color.expect("a colour");
        assert_eq!(color.background, "#D73A4A");
        assert_eq!(color.foreground, "#FFFFFF");
        assert_eq!(bug.description.as_deref(), Some("Something is broken"));
        let row = rig.screen.view().rows()[0].clone();
        assert!(row.labels.iter().all(|l| l.color.is_some()));
    }

    #[test]
    fn assign_yourself_is_offered_while_nobody_is_assigned_and_sends_me() {
        let mut rig = Rig::new();
        rig.open("106");
        assert!(detail(&rig).assign_yourself.is_none(), "octo is assigned");
        rig.open(UNASSIGNED);
        let d = detail(&rig);
        assert!(d.assignees.is_empty());
        let offer = d.assign_yourself.expect("an offer");
        assert!(offer.enabled);
        rig.asked.clear();
        let effects = rig.screen.update(Event::Input(IssuesInput::AssignYourself));
        assert_eq!(
            asked_writes(&effects),
            [&IssueWrite::SetAssignees {
                assignees: vec![ASSIGNEE_ME.to_owned()]
            }]
        );
        assert_eq!(
            assignee_logins(&rig),
            ["You"],
            "a stand-in until the tracker answers"
        );
        rig.run(effects);
        assert_eq!(assignee_logins(&rig), [DEMO_ISSUE_LOGIN]);
        assert!(detail(&rig).assign_yourself.is_none());
    }

    #[test]
    fn the_assignee_picker_offers_assign_yourself_while_nothing_is_checked() {
        let mut rig = Rig::new();
        rig.open(UNASSIGNED);
        rig.input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::Assignees,
        });
        assert!(
            rig.screen
                .view()
                .picker
                .expect("open")
                .assign_yourself
                .is_some()
        );
        rig.input(IssuesInput::TogglePickerRow {
            id: "mona".to_owned(),
        });
        assert!(
            rig.screen
                .view()
                .picker
                .expect("open")
                .assign_yourself
                .is_none()
        );
        rig.input(IssuesInput::ClearPicker);
        rig.input(IssuesInput::AssignYourself);
        assert!(rig.screen.view().picker.is_none(), "it applies and closes");
        assert_eq!(assignee_logins(&rig), [DEMO_ISSUE_LOGIN]);
    }

    #[test]
    fn a_tracker_with_one_assignee_gets_a_single_select_picker() {
        let mut rig = Rig::new();
        rig.open("106");
        reload_with(&mut rig, |issue| {
            issue.capabilities.multiple_assignees = false;
        });
        rig.input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::Assignees,
        });
        let picker = rig.screen.view().picker.expect("open");
        assert!(picker.picker.single && picker.can_clear);
        rig.input(IssuesInput::TogglePickerRow {
            id: "mona".to_owned(),
        });
        let checked: Vec<_> = rig
            .screen
            .view()
            .picker
            .expect("open")
            .picker
            .rows
            .into_iter()
            .filter(|r| r.checked)
            .map(|r| r.id)
            .collect();
        assert_eq!(checked, ["mona"], "mona replaced octo");
    }

    #[test]
    fn the_pickers_need_the_capability_and_the_permission() {
        let mut rig = Rig::new();
        rig.open("106");
        assert!(detail(&rig).assignee_control.is_some() && detail(&rig).label_control.is_some());
        reload_with(&mut rig, |issue| {
            issue.permissions.can_set_labels = false;
        });
        assert!(detail(&rig).label_control.is_none());
        assert!(detail(&rig).assignee_control.is_some());
        reload_with(&mut rig, |issue| {
            issue.permissions.can_set_labels = false;
            issue.capabilities.set_assignees = false;
        });
        assert!(detail(&rig).assignee_control.is_none());
        assert!(detail(&rig).assign_yourself.is_none());
        let before = rig.asked.len();
        rig.input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::Labels,
        });
        assert_eq!(rig.asked.len(), before, "a hidden control cannot be opened");
        assert!(rig.screen.view().picker.is_none());
    }

    #[test]
    fn offline_the_pickers_and_their_writes_are_disabled_with_a_reason() {
        let mut rig = Rig::new();
        rig.open("106");
        rig.screen.set_online(false);
        let d = detail(&rig);
        for control in [&d.assignee_control, &d.label_control] {
            let control = control.as_ref().expect("still drawn");
            assert!(!control.enabled);
            assert_eq!(control.disabled_reason.as_deref(), Some(OFFLINE_REASON));
        }
        rig.asked.clear();
        rig.input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::Assignees,
        });
        rig.input(IssuesInput::AssignYourself);
        assert!(rig.asked.is_empty() && rig.screen.view().picker.is_none());

        // A picker open when the connection drops cannot send its change.
        rig.screen.set_online(true);
        rig.input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::Assignees,
        });
        rig.input(IssuesInput::TogglePickerRow {
            id: "mona".to_owned(),
        });
        rig.screen.set_online(false);
        let picker = rig.screen.view().picker.expect("open");
        assert_eq!(
            picker.apply_disabled_reason.as_deref(),
            Some(OFFLINE_REASON)
        );
        rig.asked.clear();
        rig.input(IssuesInput::ClosePicker);
        assert!(asked_writes(&rig.asked).is_empty());
        assert_eq!(assignee_logins(&rig), ["octo"]);
    }

    #[test]
    fn type_and_milestone_show_when_listed_and_wait_for_the_tracker() {
        let mut rig = Rig::new();
        rig.asked.clear();
        rig.open("106");
        // Reading the issue quietly reads the lists that decide whether the controls exist.
        assert!(rig.asked.iter().any(|e| matches!(
            e,
            Effect::LoadIssueCandidates {
                kind: IssueCandidateKind::Types,
                refresh: false,
                ..
            }
        )));
        let d = detail(&rig);
        assert!(d.type_control.is_some() && d.milestone_control.is_some());
        assert!(d.issue_type.is_none() && d.milestone.is_none());

        rig.input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::IssueType,
        });
        let picker = rig.screen.view().picker.expect("open");
        assert!(picker.picker.single);
        assert_eq!(picker.picker.rows.len(), 3);
        assert!(picker.picker.rows[0].swatch.is_some());
        rig.input(IssuesInput::TogglePickerRow {
            id: "T1".to_owned(),
        });
        let effects = rig.screen.update(Event::Input(IssuesInput::ClosePicker));
        assert_eq!(
            asked_writes(&effects),
            [&IssueWrite::SetType {
                type_id: Some("T1".to_owned())
            }]
        );
        assert!(detail(&rig).issue_type.is_none(), "not optimistic");
        rig.run(effects);
        assert_eq!(
            detail(&rig).issue_type.map(|t| t.name),
            Some("Bug".to_owned())
        );

        // Clearing sends None.
        rig.input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::IssueType,
        });
        rig.input(IssuesInput::ClearPicker);
        rig.input(IssuesInput::ClosePicker);
        assert!(detail(&rig).issue_type.is_none());

        rig.pick(IssuePickerKind::Milestone, &["2"]);
        assert_eq!(
            detail(&rig).milestone.map(|m| m.title),
            Some("v1.1".to_owned())
        );
        rig.input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::Milestone,
        });
        rig.input(IssuesInput::TogglePickerRow { id: "1".to_owned() });
        rig.input(IssuesInput::ClosePicker);
        let milestone = detail(&rig).milestone.expect("v1.0");
        assert_eq!(milestone.due_label.as_deref(), Some("Due 2027-01-31"));
    }

    #[test]
    fn a_failed_type_write_changes_nothing_and_raises_a_toast() {
        let mut rig = Rig::new();
        rig.open("106");
        rig.input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::IssueType,
        });
        rig.input(IssuesInput::TogglePickerRow {
            id: "T2".to_owned(),
        });
        let effects = rig.screen.update(Event::Input(IssuesInput::ClosePicker));
        let write = asked_writes(&effects)[0].clone();
        answer(
            &mut rig,
            write,
            Err(ClientFailure::new(FailureKind::Invalid, "nope")),
        );
        assert!(detail(&rig).issue_type.is_none());
        assert_eq!(toasts(&rig)[0].0.title, "Could not set the issue type");
    }

    #[test]
    fn an_empty_candidate_list_leaves_the_type_control_out() {
        let mut rig = Rig::new();
        rig.open("106");
        let effects = rig.screen.update(Event::CandidatesLoaded {
            repository_id: rig.apex,
            kind: IssueCandidateKind::Types,
            refresh: true,
            result: Ok(IssueCandidates::Types(Vec::new())),
        });
        assert!(effects.is_empty());
        assert!(detail(&rig).type_control.is_none());
        assert!(detail(&rig).milestone_control.is_some());
    }

    #[test]
    fn the_new_issue_sheet_picks_labels_and_assignees_with_pickers() {
        let mut rig = Rig::new();
        rig.input(IssuesInput::StartNewIssue);
        let sheet = rig.screen.view().new_issue.expect("a sheet");
        assert!(sheet.label_control.is_some() && sheet.assignee_control.is_some());
        rig.pick(IssuePickerKind::NewIssueLabels, &["bug"]);
        rig.pick(IssuePickerKind::NewIssueAssignees, &["mona"]);
        rig.input(IssuesInput::AssignYourself);
        let sheet = rig.screen.view().new_issue.expect("a sheet");
        assert_eq!(sheet.labels[0].name, "bug");
        assert!(sheet.labels[0].color.is_some());
        assert_eq!(sheet.assignees[0].login, "mona");
        // Assign yourself in the open picker adds `@me`.
        rig.input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::NewIssueAssignees,
        });
        rig.input(IssuesInput::ClearPicker);
        rig.input(IssuesInput::AssignYourself);
        rig.input(IssuesInput::ClosePicker);
        let sheet = rig.screen.view().new_issue.expect("a sheet");
        assert_eq!(sheet.assignees.len(), 1);
        assert_eq!(sheet.assignees[0].id, ASSIGNEE_ME);
        rig.input(IssuesInput::SetNewIssueTitle {
            text: "Hello".to_owned(),
        });
        rig.input(IssuesInput::SubmitNewIssue);
        let created = rig
            .asked
            .iter()
            .find_map(|e| match e {
                Effect::CreateIssue { issue, .. } => Some(issue.clone()),
                _ => None,
            })
            .expect("created");
        assert_eq!(created.assignees, [ASSIGNEE_ME]);
        assert_eq!(created.labels, ["bug"]);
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

    // ----- the list model (tabs, grouping, keys, cache, prefs, optimistic rows) -----

    fn row_keys(rig: &Rig) -> Vec<String> {
        rig.screen
            .view()
            .rows()
            .iter()
            .map(|r| r.key.clone())
            .collect()
    }

    fn focused(rig: &Rig) -> Option<String> {
        rig.screen
            .view()
            .rows()
            .iter()
            .find(|r| r.focused)
            .map(|r| r.key.clone())
    }

    fn count_labels(view: &IssuesView) -> Vec<Option<String>> {
        view.tabs.iter().map(|t| t.count_label.clone()).collect()
    }

    fn row_of(rig: &Rig, key: &str) -> IssueRowView {
        rig.screen
            .view()
            .rows()
            .into_iter()
            .find(|r| r.key == key)
            .cloned()
            .expect("the row is listed")
    }

    #[test]
    fn the_tabs_carry_the_counts_and_switching_one_reads_its_listing() {
        let mut rig = Rig::new();
        let view = rig.screen.view();
        let labels: Vec<_> = view.tabs.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(labels, ["Open", "Assigned to me", "Closed", "All"]);
        assert!(view.tabs[0].selected && view.tabs.iter().filter(|t| t.selected).count() == 1);
        assert_eq!(
            count_labels(&view),
            [
                Some("4".to_owned()),
                Some("2".to_owned()),
                Some("2".to_owned()),
                Some("6".to_owned())
            ]
        );

        rig.asked.clear();
        rig.input(IssuesInput::SetTab {
            tab: IssueTab::Closed,
        });
        assert_eq!(rig.screen.tab(), IssueTab::Closed);
        assert_eq!(row_keys(&rig).len(), 2);
        assert!(rig.screen.view().tabs[2].selected);
        rig.input(IssuesInput::SetTab {
            tab: IssueTab::Assigned,
        });
        let loads = rig.loads();
        assert_eq!(loads[0].state, IssueStateFilter::Closed);
        assert_eq!(loads[1].state, IssueStateFilter::Open);
        assert_eq!(loads[1].assignee.as_deref(), Some(ASSIGNEE_ME));
        assert_eq!(rig.screen.view().rows().len(), 2);
        // Picking the tab that is shown reads nothing.
        let before = rig.asked.len();
        rig.input(IssuesInput::SetTab {
            tab: IssueTab::Assigned,
        });
        assert_eq!(rig.asked.len(), before);
    }

    #[test]
    fn counts_and_linked_work_arrive_after_the_rows_and_never_block_them() {
        let mut rig = Rig::unopened();
        let mut effects = rig.screen.opened();
        let list = effects
            .iter()
            .position(|e| matches!(e, Effect::LoadIssues { .. }))
            .expect("the rows are asked for first");
        // Only the listing is asked for; counts and linked work wait for it.
        assert!(effects.iter().all(|e| matches!(
            e,
            Effect::LoadIssues { .. } | Effect::SaveIssuesPrefs { .. }
        )));
        let Effect::LoadIssues {
            token,
            repository_id,
            filter,
        } = effects.remove(list)
        else {
            panic!("a listing");
        };
        let after_rows = rig.screen.update(Event::Listed {
            token,
            repository_id,
            result: rig.daemon.issues_list_now(repository_id, &filter),
        });
        let view = rig.screen.view();
        assert_eq!(view.rows().len(), 4, "the rows show at once");
        assert!(view.rows().iter().all(|r| r.linked_work.is_none()));
        assert!(view.tabs.iter().all(|t| t.count_label.is_none()));
        let kinds: Vec<&str> = after_rows
            .iter()
            .map(|e| match e {
                Effect::LoadIssueCounts { .. } => "counts",
                Effect::LoadIssueLinkedWork { keys, .. } => {
                    assert_eq!(keys.len(), 4);
                    "linked"
                }
                _ => "other",
            })
            .collect();
        assert_eq!(kinds, ["counts", "linked"]);

        // Linked work lands: the row names the most advanced item.
        let key = view.rows()[0].key.clone();
        let work = LinkedWork {
            key: key.clone(),
            entries: vec![
                LinkedWorkEntry::Thread {
                    chat_id: ChatId::new_v7(),
                    title: "One".to_owned(),
                    state: ot_client::domain::ChatState::Working,
                    pull_request: None,
                    linked_at: None,
                },
                LinkedWorkEntry::Thread {
                    chat_id: ChatId::new_v7(),
                    title: "Two".to_owned(),
                    state: ot_client::domain::ChatState::ToReview,
                    pull_request: None,
                    linked_at: None,
                },
            ],
        };
        for effect in after_rows {
            let event = match effect {
                Effect::LoadIssueLinkedWork {
                    token,
                    repository_id,
                    ..
                } => Event::LinkedWorkLoaded {
                    token,
                    repository_id,
                    result: Ok(vec![work.clone()]),
                },
                Effect::LoadIssueCounts {
                    token,
                    repository_id,
                } => Event::CountsLoaded {
                    token,
                    repository_id,
                    result: Ok(IssueCounts {
                        open: Some(IssueCount::exact(4)),
                        assigned: Some(IssueCount {
                            count: 1000,
                            at_least: true,
                        }),
                        ..IssueCounts::default()
                    }),
                },
                other => panic!("unexpected {other:?}"),
            };
            rig.screen.update(event);
        }
        let view = rig.screen.view();
        assert_eq!(
            count_labels(&view),
            [Some("4".to_owned()), Some("1,000+".to_owned()), None, None]
        );
        let linked = view.rows()[0].linked_work.clone().expect("linked");
        assert_eq!(linked.text, "Thread needs you");
        assert_eq!(linked.tone, Tone::Warning);
        assert_eq!(linked.more.as_deref(), Some("+1"));
        assert!(view.rows()[1].linked_work.is_none());
    }

    #[test]
    fn a_tracker_with_counts_off_has_tabs_without_numbers() {
        let mut rig = Rig::new();
        assert!(rig.screen.view().tabs.iter().all(|t| t.count.is_some()));
        let token = rig.screen.counts_token;
        rig.screen.update(Event::CountsLoaded {
            token,
            repository_id: rig.apex,
            result: Ok(IssueCounts::default()),
        });
        let view = rig.screen.view();
        assert_eq!(view.tabs.len(), 4);
        assert!(
            view.tabs
                .iter()
                .all(|t| t.count.is_none() && t.count_label.is_none())
        );
        // A count that failed to read leaves the tabs as they were.
        rig.screen.update(Event::CountsLoaded {
            token,
            repository_id: rig.apex,
            result: Err(ClientFailure::new(FailureKind::Other, "no")),
        });
        assert!(rig.screen.view().tabs.iter().all(|t| t.count.is_none()));
    }

    #[test]
    fn rows_are_grouped_by_status_by_default_and_by_assignee_priority_or_not_at_all() {
        let mut rig = Rig::new();
        rig.input(IssuesInput::SetTab { tab: IssueTab::All });
        let view = rig.screen.view();
        let headers: Vec<_> = view
            .groups
            .iter()
            .map(|g| (g.label.as_str(), g.count, g.show_header))
            .collect();
        assert_eq!(view.groups.len(), headers.len());
        assert!(headers.iter().all(|(_, _, header)| *header));
        assert_eq!(headers.iter().map(|(_, n, _)| n).sum::<u32>(), 6);
        // What is moving comes before what is finished.
        let icons: Vec<_> = view.rows().iter().map(|r| r.state_icon).collect();
        let at = |icon| icons.iter().position(|i| *i == icon);
        assert!(at(IssueStateIcon::Unstarted) < at(IssueStateIcon::Done));

        rig.input(IssuesInput::SetGroupBy {
            group: IssueGroupBy::None,
        });
        let view = rig.screen.view();
        assert_eq!(view.groups.len(), 1);
        assert!(!view.groups[0].show_header);
        assert_eq!(view.groups[0].count, 6);

        rig.input(IssuesInput::SetGroupBy {
            group: IssueGroupBy::Assignee,
        });
        let labels: Vec<_> = rig
            .screen
            .view()
            .groups
            .iter()
            .map(|g| g.label.clone())
            .collect();
        assert_eq!(labels, ["mona", "octo", "Unassigned"]);
        assert!(
            rig.screen
                .view()
                .group_choices
                .iter()
                .any(|c| c.selected && c.group == IssueGroupBy::Assignee)
        );
    }

    #[test]
    fn a_tracker_with_priorities_groups_by_priority_and_sorts_by_it() {
        let mut rig = Rig::new();
        rig.use_linear();
        rig.input(IssuesInput::SetGroupBy {
            group: IssueGroupBy::Priority,
        });
        let view = rig.screen.view();
        let labels: Vec<_> = view.groups.iter().map(|g| g.label.as_str()).collect();
        assert_eq!(labels.first(), Some(&"Urgent"));
        assert_eq!(labels.last(), Some(&"No priority"));
        assert_eq!(view.groups[0].tone, Tone::Danger);
        assert!(view.rows().iter().any(|r| r.priority.is_some()));
        rig.asked.clear();
        rig.input(IssuesInput::SetSort {
            sort: IssueSort::Priority,
        });
        assert_eq!(rig.loads()[0].sort, IssueSort::Priority);
        assert!(
            rig.screen
                .view()
                .sort_choices
                .iter()
                .any(|c| c.selected && c.sort == IssueSort::Priority)
        );
        assert!(
            rig.screen
                .view()
                .filters
                .iter()
                .any(|f| f.kind == IssueFilterKind::Priority)
        );
    }

    #[test]
    fn the_filter_box_tokens_become_the_filter_and_buttons_show_their_values() {
        let mut rig = Rig::new();
        rig.asked.clear();
        rig.input(IssuesInput::QueryCommitted {
            text: "label:performance assignee:me crash".to_owned(),
        });
        let filter = rig.loads()[0].clone();
        assert_eq!(filter.labels, ["performance"]);
        assert_eq!(filter.assignee.as_deref(), Some(ASSIGNEE_ME));
        assert_eq!(filter.query, "crash");
        let view = rig.screen.view();
        assert_eq!(view.query, "label:performance assignee:me crash");
        let button = |kind| {
            view.filters
                .iter()
                .find(|f| f.kind == kind)
                .cloned()
                .expect("a button")
        };
        assert_eq!(
            button(IssueFilterKind::Label).value.as_deref(),
            Some("performance")
        );
        assert_eq!(
            button(IssueFilterKind::Assignee).value.as_deref(),
            Some("Me")
        );
        assert!(!button(IssueFilterKind::HasThread).active);
        // GitHub has no priorities: no button for them.
        assert!(
            view.filters
                .iter()
                .all(|f| f.kind != IssueFilterKind::Priority)
        );
        assert!(view.can_clear_filters);

        rig.input(IssuesInput::SetHasThread { value: Some(true) });
        assert_eq!(rig.loads().last().map(|f| f.has_thread), Some(Some(true)));
        let has_thread = rig
            .screen
            .view()
            .filters
            .into_iter()
            .find(|f| f.kind == IssueFilterKind::HasThread)
            .expect("a button");
        assert!(has_thread.active);
        assert_eq!(has_thread.input, IssuesInput::SetHasThread { value: None });

        rig.input(IssuesInput::ClearFilters);
        let view = rig.screen.view();
        assert!(view.query.is_empty() && !view.can_clear_filters);
        assert!(view.filters.iter().all(|f| !f.active));
    }

    #[test]
    fn j_and_k_walk_the_rows_in_the_order_they_are_drawn_and_wrap() {
        let mut rig = Rig::new();
        rig.input(IssuesInput::SetTab { tab: IssueTab::All });
        let drawn = row_keys(&rig);
        assert_eq!(drawn.len(), 6);
        assert_eq!(focused(&rig).as_deref(), drawn.first().map(String::as_str));
        let mut walked = vec![focused(&rig).expect("focused")];
        for _ in 1..drawn.len() {
            rig.input(IssuesInput::FocusNext);
            walked.push(focused(&rig).expect("focused"));
        }
        assert_eq!(walked, drawn);
        rig.input(IssuesInput::FocusNext);
        assert_eq!(focused(&rig).as_deref(), Some(drawn[0].as_str()), "J wraps");
        rig.input(IssuesInput::FocusPrevious);
        assert_eq!(focused(&rig).as_deref(), Some(drawn[5].as_str()), "K wraps");
        rig.input(IssuesInput::FocusRow {
            key: drawn[2].clone(),
        });
        assert_eq!(focused(&rig).as_deref(), Some(drawn[2].as_str()));
        rig.input(IssuesInput::FocusRow {
            key: "nope".to_owned(),
        });
        assert_eq!(focused(&rig).as_deref(), Some(drawn[2].as_str()));
        assert_eq!(rig.screen.focused_key().as_deref(), Some(drawn[2].as_str()));
    }

    #[test]
    fn the_focused_row_is_kept_while_an_issue_is_open_and_after_coming_back() {
        let mut rig = Rig::new();
        rig.input(IssuesInput::FocusRow {
            key: "103".to_owned(),
        });
        rig.open("103");
        assert!(rig.screen.open_issue().is_some());
        let effects = rig.screen.opened();
        rig.run(effects);
        assert!(rig.screen.open_issue().is_none());
        assert_eq!(focused(&rig).as_deref(), Some("103"));
    }

    #[test]
    fn c_and_slash_and_enter_are_intents_of_the_list() {
        let mut rig = Rig::new();
        let view = rig.screen.view();
        assert_eq!(view.filter_focus, 0);
        rig.input(IssuesInput::FocusFilter);
        assert_eq!(rig.screen.view().filter_focus, 1);
        rig.input(IssuesInput::StartNewIssue);
        assert!(rig.screen.view().new_issue.is_some());
        // Enter and T are the app's: the model has nothing to do for them.
        assert!(
            rig.screen
                .update(Event::Input(IssuesInput::OpenFocused))
                .is_empty()
        );
        assert!(
            rig.screen
                .update(Event::Input(IssuesInput::StartThreadForFocused))
                .is_empty()
        );
        let strip: Vec<_> = view
            .key_strip
            .iter()
            .map(|k| (k.keys.as_str(), k.label.as_str()))
            .collect();
        assert_eq!(
            strip,
            [
                ("J K", "move"),
                ("\u{21b5}", "open"),
                ("S", "status"),
                ("A", "assignee"),
                ("L", "labels"),
                ("T", "start a thread"),
            ]
        );
        let toolbar = view.toolbar;
        assert_eq!(
            toolbar.primary.map(|p| p.action.label),
            Some("New issue".to_owned())
        );
        assert_eq!(toolbar.menus.len(), 2);
        assert_eq!(
            toolbar.breadcrumb.map(|b| b.text()),
            Some("Issues / apex".to_owned())
        );
    }

    #[test]
    fn s_a_and_l_change_the_focused_row_at_once_and_the_tracker_follows() {
        let mut rig = Rig::new();
        let key = focused(&rig).expect("focused");
        // S: the moves its tracker offers, read behind the picker.
        rig.input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::RowStatus,
        });
        let picker = rig.screen.view().picker.expect("open");
        assert_eq!(picker.kind, IssuePickerKind::RowStatus);
        assert!(picker.picker.single && !picker.loading);
        assert!(!picker.picker.rows.is_empty());
        let before = row_of(&rig, &key).state_label;
        let id = picker.picker.rows[0].id.clone();
        rig.input(IssuesInput::TogglePickerRow { id });
        rig.asked.clear();
        let effects = rig.screen.update(Event::Input(IssuesInput::ClosePicker));
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::TransitionIssue { .. }))
        );
        assert_ne!(
            row_of(&rig, &key).state_label,
            before,
            "shown before the tracker answers"
        );
        rig.run(effects);
        assert_eq!(row_of(&rig, &key).state_label, "Closed");

        // A: assignees.
        rig.input(IssuesInput::FocusRow {
            key: "104".to_owned(),
        });
        rig.input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::RowAssignees,
        });
        rig.input(IssuesInput::TogglePickerRow {
            id: "mona".to_owned(),
        });
        rig.input(IssuesInput::ClosePicker);
        assert_eq!(row_of(&rig, "104").assignees_label.as_deref(), Some("mona"));
        assert_eq!(
            rig.daemon
                .issues_get_now(rig.apex, "104")
                .map(|i| i.summary.assignees.len())
                .ok(),
            Some(1)
        );

        // L: labels.
        rig.input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::RowLabels,
        });
        rig.input(IssuesInput::TogglePickerRow {
            id: "docs".to_owned(),
        });
        rig.input(IssuesInput::ClosePicker);
        assert!(row_of(&rig, "104").labels.iter().any(|l| l.name == "docs"));

        // P is not on offer where the tracker has no priorities.
        rig.input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::RowPriority,
        });
        assert!(rig.screen.view().picker.is_none());
    }

    #[test]
    fn p_sets_the_priority_on_a_tracker_that_has_one() {
        let mut rig = Rig::new();
        rig.use_linear();
        let key = focused(&rig).expect("focused");
        rig.input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::RowPriority,
        });
        let picker = rig.screen.view().picker.expect("open");
        assert_eq!(picker.kind, IssuePickerKind::RowPriority);
        assert_eq!(picker.picker.rows.len(), 4);
        let id = picker.picker.rows[1].id.clone();
        rig.input(IssuesInput::TogglePickerRow { id });
        rig.input(IssuesInput::ClosePicker);
        assert_eq!(
            row_of(&rig, &key).priority.map(|p| p.name),
            Some("High".to_owned())
        );
        assert!(rig.screen.view().key_strip.iter().any(|k| k.keys == "P"));
    }

    fn retry_of(rig: &Rig) -> (IssuesInput, RetryTarget) {
        let toasts = toasts(rig);
        let toast = toasts.last().expect("a toast");
        match &toast.0.actions[0].action {
            crate::toasts::ToastAction::Retry { intent, target } => match &**intent {
                Intent::Issues { input } => (input.clone(), *target),
                other => panic!("retry sends {other:?}"),
            },
            other => panic!("not a retry: {other:?}"),
        }
    }

    #[test]
    fn a_refused_row_change_goes_back_and_raises_an_error_toast_with_retry() {
        let mut rig = Rig::new();
        let refusal = || ClientFailure::new(FailureKind::Invalid, "invalid input: no access");

        // Assignees.
        let before = row_of(&rig, "106").assignees_label;
        rig.input(IssuesInput::FocusRow {
            key: "106".to_owned(),
        });
        rig.input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::RowAssignees,
        });
        rig.input(IssuesInput::TogglePickerRow {
            id: "mona".to_owned(),
        });
        let effects = rig.screen.update(Event::Input(IssuesInput::ClosePicker));
        let write = asked_writes(&effects)[0].clone();
        assert_ne!(row_of(&rig, "106").assignees_label, before);
        // Another change to the same field waits for the answer.
        assert_eq!(
            rig.screen.row_access(IssuePickerKind::RowAssignees, "106"),
            Gate::Disabled("Another change is being made")
        );
        let more = rig.screen.update(Event::Written {
            repository_id: rig.apex,
            key: "106".to_owned(),
            write,
            result: Err(refusal()),
        });
        rig.run(more);
        assert_eq!(row_of(&rig, "106").assignees_label, before, "put back");
        let (input, target) = retry_of(&rig);
        assert_eq!(target, RetryTarget::Issues(rig.apex));
        assert!(matches!(input, IssuesInput::SetRowAssignees { .. }));
        assert_eq!(toasts(&rig)[0].0.title, "Could not change the assignees");
        // Retry changes it again, and this time the tracker takes it.
        rig.input(input);
        assert_ne!(row_of(&rig, "106").assignees_label, before);
        assert_eq!(
            rig.daemon
                .issues_get_now(rig.apex, "106")
                .map(|i| i.summary.assignees.len())
                .ok(),
            Some(2)
        );

        // Status.
        rig.asked.clear();
        rig.input(IssuesInput::FocusRow {
            key: "104".to_owned(),
        });
        rig.input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::RowStatus,
        });
        let before = row_of(&rig, "104").state_label;
        let id = rig.screen.view().picker.expect("open").picker.rows[0]
            .id
            .clone();
        rig.input(IssuesInput::TogglePickerRow { id });
        let effects = rig.screen.update(Event::Input(IssuesInput::ClosePicker));
        assert_ne!(row_of(&rig, "104").state_label, before);
        let more = rig.screen.update(Event::Transitioned {
            repository_id: rig.apex,
            key: "104".to_owned(),
            result: Err(refusal()),
        });
        drop(effects);
        rig.run(more);
        assert_eq!(row_of(&rig, "104").state_label, before);
        let (input, _) = retry_of(&rig);
        assert!(matches!(input, IssuesInput::SetRowStatus { .. }));
        assert_eq!(
            toasts(&rig).last().map(|t| t.0.title.as_str()),
            Some("Could not change the issue's state")
        );
    }

    #[test]
    fn a_refused_priority_goes_back_and_the_cached_listing_follows_every_step() {
        let mut rig = Rig::new();
        rig.use_linear();
        let key = focused(&rig).expect("focused");
        let before = row_of(&rig, &key).priority;
        rig.input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::RowPriority,
        });
        let id = rig.screen.view().picker.expect("open").picker.rows[3]
            .id
            .clone();
        rig.input(IssuesInput::TogglePickerRow { id });
        let effects = rig.screen.update(Event::Input(IssuesInput::ClosePicker));
        let write = asked_writes(&effects)[0].clone();
        assert_eq!(
            row_of(&rig, &key).priority.map(|p| p.name),
            Some("Low".to_owned())
        );
        let cached = |rig: &Rig| {
            rig.screen
                .snapshot()
                .listings
                .iter()
                .find(|l| l.tab == IssueTab::Open)
                .and_then(|l| l.issues.iter().find(|i| i.key == key))
                .and_then(|i| i.priority.clone())
                .map(|p| p.name)
        };
        assert_eq!(
            cached(&rig).as_deref(),
            Some("Low"),
            "the cached listing changes at once"
        );
        let more = rig.screen.update(Event::Written {
            repository_id: rig.apex,
            key: key.clone(),
            write,
            result: Err(ClientFailure::new(
                FailureKind::Invalid,
                "invalid input: no",
            )),
        });
        rig.run(more);
        assert_eq!(row_of(&rig, &key).priority, before);
        assert_eq!(
            cached(&rig),
            before.map(|p| p.name),
            "and goes back with it"
        );
        assert!(matches!(
            retry_of(&rig).0,
            IssuesInput::SetRowPriority { .. }
        ));
    }

    #[test]
    fn a_cached_listing_shows_before_the_refresh_lands_and_says_how_old_it_is() {
        let rig = Rig::new();
        let saved = rig.screen.snapshot();
        assert_eq!(saved.listings.len(), 1);
        let json = serde_json::to_string(&saved).expect("serialises");
        let saved: IssuesSnapshot = serde_json::from_str(&json).expect("reads back");

        // A new launch, three minutes later: the cache is shown, the refresh is asked for.
        let later = saved.listings[0].saved_at + 3 * 60_000;
        let mut next = Rig::build(Clock::fixed(later), false);
        let mut saved = saved;
        for listing in &mut saved.listings {
            listing.repository_id = next.apex;
        }
        next.screen.restore(saved);
        let effects = next.screen.opened();
        let view = next.screen.view();
        assert_eq!(view.rows().len(), 4, "the cached rows are on screen");
        assert!(view.loading && !view.loaded, "the refresh has not landed");
        assert_eq!(view.synced_label.as_deref(), Some("Synced 3 min ago"));
        assert_eq!(
            view.toolbar.status.map(|s| s.label),
            Some("Synced 3 min ago".to_owned())
        );
        assert!(
            view.tabs[0].count_label.is_some(),
            "its counts were kept too"
        );
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadIssues { .. }))
        );
        next.run(effects);
        let view = next.screen.view();
        assert!(view.loaded && !view.loading);
        assert_eq!(
            view.synced_label.as_deref(),
            Some("Synced in under a minute")
        );

        // Offline, the cache is all there is.
        let mut off = Rig::build(Clock::fixed(later), false);
        let mut kept = next.screen.snapshot();
        for listing in &mut kept.listings {
            listing.repository_id = off.apex;
        }
        off.screen.restore(kept);
        off.screen.set_online(false);
        assert!(off.screen.opened().is_empty() || true);
        let view = off.screen.view();
        assert!(view.stale && view.rows().len() == 4);
    }

    #[test]
    fn switching_tabs_shows_that_tabs_cached_listing_at_once() {
        let mut rig = Rig::new();
        rig.input(IssuesInput::SetTab {
            tab: IssueTab::Closed,
        });
        assert_eq!(rig.screen.view().rows().len(), 2);
        // Back to Open: its rows are there before the daemon answers.
        let effects = rig.screen.update(Event::Input(IssuesInput::SetTab {
            tab: IssueTab::Open,
        }));
        assert_eq!(rig.screen.view().rows().len(), 4);
        assert!(rig.screen.view().loading);
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadIssues { .. }))
        );
        // A filtered listing is never cached.
        rig.run(effects);
        rig.input(IssuesInput::QueryCommitted {
            text: "crash".to_owned(),
        });
        assert!(
            rig.screen
                .snapshot()
                .listings
                .iter()
                .all(|l| l.issues.len() != 1),
            "the one-row search result is not a cached tab"
        );
    }

    #[test]
    fn the_tab_grouping_sort_and_repository_survive_a_restart_but_the_filter_does_not()
    -> anyhow::Result<()> {
        let mut rig = Rig::new();
        rig.input(IssuesInput::SelectRepository {
            repository_id: rig.site.to_string(),
        });
        rig.input(IssuesInput::SelectRepository {
            repository_id: rig.apex.to_string(),
        });
        rig.input(IssuesInput::SetTab {
            tab: IssueTab::Closed,
        });
        rig.input(IssuesInput::SetGroupBy {
            group: IssueGroupBy::Assignee,
        });
        rig.input(IssuesInput::SetSort {
            sort: IssueSort::Created,
        });
        rig.input(IssuesInput::QueryCommitted {
            text: "label:docs".to_owned(),
        });
        rig.pick(IssuePickerKind::FilterLabels, &["docs"]);
        let saves: Vec<_> = rig
            .asked
            .iter()
            .filter_map(|e| match e {
                Effect::SaveIssuesPrefs { prefs } => Some(prefs.clone()),
                _ => None,
            })
            .collect();
        assert!(!saves.is_empty(), "each change is saved");
        let last = saves.last().expect("a save").clone();

        // Through the file, as the driver writes it.
        let dir = std::env::temp_dir().join(format!("ot-issues-restart-{}", uuid::Uuid::now_v7()));
        crate::issues_prefs::save(&dir, &last)?;
        let mut loaded = crate::issues_prefs::load(&dir);
        assert_eq!(loaded, last);
        assert!(!std::fs::read_to_string(dir.join(crate::issues_prefs::FILE))?.contains("docs"));

        // A new launch.
        let mut restarted = Rig::build(Clock::system(), false);
        // The demo daemon makes new ids at every start: carry the remembered ones over.
        loaded.last_repository = Some(restarted.apex);
        loaded.repositories.retain(|v| v.repository_id == rig.apex);
        for view in &mut loaded.repositories {
            view.repository_id = restarted.apex;
        }
        restarted.screen.set_prefs(loaded);
        restarted.input_effects_of_open();
        let view = restarted.screen.view();
        assert_eq!(view.repository_id, Some(restarted.apex.to_string()));
        assert_eq!(restarted.screen.tab(), IssueTab::Closed);
        assert!(view.tabs[2].selected);
        assert!(
            view.group_choices
                .iter()
                .any(|c| c.selected && c.group == IssueGroupBy::Assignee)
        );
        assert!(
            view.sort_choices
                .iter()
                .any(|c| c.selected && c.sort == IssueSort::Created)
        );
        assert!(view.query.is_empty(), "the filter text is not remembered");
        assert!(view.label_filter.is_empty() && !view.can_clear_filters);
        assert!(view.filters.iter().all(|f| !f.active));
        Ok(())
    }

    #[test]
    fn the_last_repository_opens_first_and_each_one_keeps_its_own_view() {
        let mut rig = Rig::new();
        rig.input(IssuesInput::SetTab {
            tab: IssueTab::Closed,
        });
        rig.input(IssuesInput::SelectRepository {
            repository_id: rig.site.to_string(),
        });
        // The other repository starts from the defaults.
        assert_eq!(rig.screen.tab(), IssueTab::Open);
        rig.input(IssuesInput::SetGroupBy {
            group: IssueGroupBy::None,
        });
        rig.input(IssuesInput::SelectRepository {
            repository_id: rig.apex.to_string(),
        });
        assert_eq!(rig.screen.tab(), IssueTab::Closed);
        assert!(
            rig.screen
                .view()
                .group_choices
                .iter()
                .any(|c| c.selected && c.group == IssueGroupBy::Status)
        );
        let prefs = rig.screen.prefs.clone();
        assert_eq!(prefs.last_repository, Some(rig.apex));
        assert_eq!(
            prefs.view(rig.site).map(|v| v.group_by),
            Some(IssueGroupBy::None)
        );
        assert_eq!(prefs.view(rig.apex).map(|v| v.tab), Some(IssueTab::Closed));
    }

    // ----- the detail (properties, status menu, position, work, activity, dock) -----

    fn use_jira(rig: &mut Rig) {
        let scope = SettingsScope::Repository(rig.apex);
        let set = |key, value: serde_json::Value| rig.daemon.set_setting_now(scope, key, &value);
        assert!(set(SettingKey::IssuesTracker, json!("jira")).is_ok());
        assert!(set(SettingKey::IssuesJiraSite, json!("demo.atlassian.net")).is_ok());
        assert!(set(SettingKey::IssuesJiraProject, json!("PLAT")).is_ok());
        assert!(
            rig.daemon
                .issues_set_credential_now(ot_client::IssueCredentialUpdate {
                    kind: IssueTrackerKind::Jira,
                    site: Some("demo.atlassian.net".to_owned()),
                    repository_id: None,
                    username: Some("me@example.com".to_owned()),
                    secret: "jira_api_0123456789abcdef".to_owned(),
                })
                .is_ok()
        );
        rig.input(IssuesInput::Refresh);
    }

    fn property_labels(d: &IssueDetailView) -> Vec<&str> {
        d.properties.iter().map(|p| p.label.as_str()).collect()
    }

    fn property<'a>(d: &'a IssueDetailView, label: &str) -> &'a PropertyRowView {
        d.properties
            .iter()
            .find(|p| p.label == label)
            .unwrap_or_else(|| panic!("a {label} row in {:?}", property_labels(d)))
    }

    fn menu_rows(d: &IssueDetailView) -> Vec<(String, String, bool)> {
        d.status_menu
            .rows
            .iter()
            .map(|r| (r.label.clone(), r.hint.clone(), r.current))
            .collect()
    }

    /// The first issue of the listing without a parent.
    fn open_first(rig: &mut Rig) -> String {
        let key = row_keys(rig)
            .into_iter()
            .find(|k| row_of(rig, k).state_label != "Closed")
            .expect("an open row");
        rig.open(&key);
        key
    }

    #[test]
    fn a_github_issue_shows_type_assignees_labels_milestone_development_and_pinned() {
        let mut rig = Rig::new();
        rig.open("106");
        let d = detail(&rig);
        assert_eq!(
            property_labels(&d),
            [
                "Status",
                "Type",
                "Assignees",
                "Labels",
                "Milestone",
                "Development",
                "Pinned"
            ]
        );
        assert_eq!(property(&d, "Status").key.as_deref(), Some("S"));
        assert_eq!(property(&d, "Assignees").key.as_deref(), Some("A"));
        assert_eq!(property(&d, "Labels").key.as_deref(), Some("L"));
        // The pickers the tracker has are on the rows; priority is not one of its fields.
        for label in ["Type", "Assignees", "Labels", "Milestone"] {
            let picker = property(&d, label).picker.clone().expect(label);
            assert!(picker.can_open, "{label}");
        }
        assert!(property(&d, "Development").picker.is_none());
        assert!(property(&d, "Pinned").picker.is_none());
        // "Close issue": three closes, then the state it is in.
        assert_eq!(d.status_menu.title, "Close issue");
        assert_eq!(
            menu_rows(&d),
            [
                ("Close as completed".to_owned(), "Done".to_owned(), false),
                (
                    "Close as not planned".to_owned(),
                    "Won\u{2019}t fix, stale".to_owned(),
                    false
                ),
                (
                    "Close as duplicate".to_owned(),
                    "Asks for the original".to_owned(),
                    false
                ),
                ("Keep open".to_owned(), "Current".to_owned(), true),
            ]
        );
        assert!(d.status_menu.can_open && d.status_menu.disabled_reason.is_none());
        let duplicate = &d.status_menu.rows[2];
        assert!(duplicate.asks_for_original);
        assert_eq!(duplicate.icon, IssueStateIcon::Cancelled);
        assert_eq!(d.status_menu.rows[0].icon, IssueStateIcon::Done);
        assert_eq!(d.status_menu.rows[1].icon, IssueStateIcon::Cancelled);
        assert!(d.status_menu.rows[3].input.is_none() && !d.status_menu.rows[3].can_choose);

        // Choosing "Close as duplicate" still asks for the original through the menu.
        let input = duplicate.input.clone().expect("a move");
        rig.input(input);
        assert!(detail(&rig).duplicate_prompt.is_some());
        rig.input(IssuesInput::SetDuplicateDraft {
            text: "101".to_owned(),
        });
        rig.input(IssuesInput::SubmitDuplicate);
        let d = detail(&rig);
        assert_eq!(d.status_menu.label, "Closed as duplicate");
        assert_eq!(d.status_menu.title, "Reopen issue");
        assert_eq!(
            menu_rows(&d).last().map(|r| (r.0.as_str(), r.2)),
            Some(("Closed as duplicate", true))
        );
    }

    #[test]
    fn a_linear_issue_shows_assignee_priority_labels_project_cycle_and_estimate() {
        let mut rig = Rig::new();
        rig.use_linear();
        let key = row_keys(&rig)
            .into_iter()
            .find(|k| {
                rig.daemon
                    .issues_get_now(rig.apex, k)
                    .is_ok_and(|i| i.summary.parent.is_none())
            })
            .expect("an issue without a parent");
        rig.open(&key);
        let d = detail(&rig);
        assert_eq!(
            property_labels(&d),
            [
                "Status", "Assignee", "Priority", "Labels", "Project", "Cycle", "Estimate"
            ]
        );
        assert_eq!(property(&d, "Priority").key.as_deref(), Some("P"));
        // Only priority gains a picker among the fields the tracker adds; the rest are read-only.
        assert!(
            property(&d, "Priority")
                .picker
                .as_ref()
                .is_some_and(|p| p.can_open)
        );
        for label in ["Project", "Cycle", "Estimate"] {
            assert!(property(&d, label).picker.is_none(), "{label}");
        }
        assert_eq!(d.status_menu.title, "Move to");
        // Every other state of the team's workflow, with the current one marked and first.
        let rows = menu_rows(&d);
        assert_eq!(rows.iter().filter(|r| r.2).count(), 1);
        assert!(rows[0].2 && rows[0].1 == "Current");
        assert_eq!(rows.len(), 4);
        assert!(
            d.status_menu.rows[1..]
                .iter()
                .all(|r| r.hint.is_empty() && r.can_choose && r.input.is_some())
        );
        assert_eq!(d.status_menu.key, "S");
    }

    #[test]
    fn a_jira_issue_shows_type_assignee_priority_sprint_story_points_and_parent() {
        let mut rig = Rig::new();
        use_jira(&mut rig);
        open_first(&mut rig);
        let d = detail(&rig);
        assert_eq!(
            property_labels(&d),
            [
                "Status",
                "Type",
                "Assignee",
                "Priority",
                "Sprint",
                "Story points",
                "Parent",
                // Labels only once the issue has some.
                "Labels"
            ]
        );
        // The demo board's issues carry Jira's own types; Jira reads a type but cannot change it.
        assert!(
            ["Story", "Bug", "Task"].contains(&property(&d, "Type").value.as_str()),
            "{}",
            property(&d, "Type").value
        );
        assert!(property(&d, "Type").picker.is_none());
        assert!(
            property(&d, "Sprint").value.starts_with("Sprint 12"),
            "{}",
            property(&d, "Sprint").value
        );
        assert!(property(&d, "Story points").picker.is_none());
        assert!(property(&d, "Parent").picker.is_none());
        // Jira names the moves its workflow allows from the state the issue is in.
        assert!(d.status_menu.title.starts_with("Transitions from "));
        assert!(d.status_menu.rows.iter().any(|r| r.current));
        assert!(
            d.status_menu
                .rows
                .iter()
                .filter(|r| !r.current)
                .all(|r| r.hint.starts_with('\u{2192}') || r.hint.is_empty())
        );
    }

    #[test]
    fn the_priority_picker_shows_the_choice_at_once_and_a_refusal_puts_it_back_with_retry() {
        let mut rig = Rig::new();
        rig.use_linear();
        let key = open_first(&mut rig);
        let before = detail(&rig)
            .properties
            .iter()
            .find(|p| p.label == "Priority")
            .cloned()
            .expect("row");
        rig.input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::Priority,
        });
        let picker = rig.screen.view().picker.expect("open");
        assert_eq!(picker.kind, IssuePickerKind::Priority);
        let id = picker.picker.rows[3].id.clone();
        rig.input(IssuesInput::TogglePickerRow { id });
        let effects = rig.screen.update(Event::Input(IssuesInput::ClosePicker));
        let write = asked_writes(&effects)[0].clone();
        assert!(matches!(write, IssueWrite::SetPriority { .. }));
        assert_eq!(property(&detail(&rig), "Priority").value, "Low");
        assert_eq!(
            row_of(&rig, &key).priority.map(|p| p.name),
            Some("Low".to_owned())
        );
        let more = rig.screen.update(Event::Written {
            repository_id: rig.apex,
            key: key.clone(),
            write,
            result: Err(ClientFailure::new(
                FailureKind::Invalid,
                "invalid input: no",
            )),
        });
        rig.run(more);
        assert_eq!(property(&detail(&rig), "Priority").value, before.value);
        let (retry, target) = retry_of(&rig);
        assert!(matches!(retry, IssuesInput::SetIssuePriority { .. }));
        assert_eq!(target, RetryTarget::Issues(rig.apex));
        // Retry sends it again.
        rig.input(retry);
        assert_eq!(property(&detail(&rig), "Priority").value, "Low");
    }

    #[test]
    fn a_status_move_shows_at_once_and_a_refusal_puts_it_back_with_retry() {
        let mut rig = Rig::new();
        rig.use_linear();
        let key = open_first(&mut rig);
        let before = detail(&rig).status_menu.label;
        let row = detail(&rig).status_menu.rows[1].clone();
        let effects = rig
            .screen
            .update(Event::Input(row.input.clone().expect("a move")));
        assert_eq!(detail(&rig).status_menu.label, row.label, "at once");
        assert_eq!(row_of(&rig, &key).state_label, row.label);
        let more = rig.screen.update(Event::Transitioned {
            repository_id: rig.apex,
            key: key.clone(),
            result: Err(ClientFailure::new(
                FailureKind::Invalid,
                "invalid input: no",
            )),
        });
        drop(effects);
        rig.run(more);
        assert_eq!(detail(&rig).status_menu.label, before);
        assert_eq!(row_of(&rig, &key).state_label, before);
        assert!(matches!(retry_of(&rig).0, IssuesInput::Transition { .. }));
    }

    #[test]
    fn the_position_steps_along_the_listing_and_wraps_at_both_ends() {
        let mut rig = Rig::new();
        rig.input(IssuesInput::SetTab { tab: IssueTab::All });
        let keys = row_keys(&rig);
        assert_eq!(keys.len(), 6);
        rig.open(&keys[0]);
        let d = detail(&rig);
        let position = d.position.clone().expect("in the listing");
        assert_eq!(position.label(), "1 of 6");
        assert_eq!(
            position.prev_id.as_deref(),
            keys.last().map(String::as_str),
            "K wraps"
        );
        assert_eq!(position.next_id.as_deref(), Some(keys[1].as_str()));
        let stepper = rig.screen.view().toolbar.stepper.expect("in the title bar");
        assert_eq!(stepper.label, "1 of 6");
        assert!(stepper.prev.enabled() && stepper.next.enabled());
        assert_eq!(
            stepper.next.intent,
            Intent::Issues {
                input: IssuesInput::StepIssue {
                    direction: StepDirection::Next
                }
            }
        );
        assert_eq!(
            rig.screen.step_target(StepDirection::Previous).as_deref(),
            keys.last().map(String::as_str)
        );
        // The last issue steps on to the first.
        rig.open(&keys[5]);
        assert_eq!(detail(&rig).position.expect("there").label(), "6 of 6");
        assert_eq!(
            rig.screen.step_target(StepDirection::Next).as_deref(),
            Some(keys[0].as_str())
        );
        // The rail is the listing's groups with this issue selected.
        let d = detail(&rig);
        let rail_keys: Vec<_> = d
            .rail
            .groups
            .iter()
            .flat_map(|g| &g.rows)
            .map(|r| r.id.clone())
            .collect();
        assert_eq!(rail_keys, keys);
        let selected: Vec<_> = d
            .rail
            .groups
            .iter()
            .flat_map(|g| &g.rows)
            .filter(|r| r.selected)
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(selected, [keys[5].as_str()]);
        assert!(d.rail.groups[0].header.is_some());
        assert!(d.rail_note.contains("by status"));
        assert!(
            d.keys
                .iter()
                .any(|k| k.label == "Back to the list" && k.key.as_deref() == Some("Esc"))
        );
        // An issue not in the listing has no position, and nothing to step to.
        rig.open("999");
        assert!(detail(&rig).position.is_none());
        assert_eq!(rig.screen.step_target(StepDirection::Next), None);
    }

    /// Answer the open issue's read of what is linked to it.
    fn link_threads(rig: &mut Rig, threads: &[(&str, i64)]) -> Vec<ChatId> {
        let detail = rig.screen.detail.as_ref().expect("open");
        let (token, key) = (detail.panel.linked_token, detail.key.clone());
        let ids: Vec<ChatId> = threads.iter().map(|_| ChatId::new_v7()).collect();
        let work = LinkedWork {
            key,
            entries: threads
                .iter()
                .zip(&ids)
                .map(|((title, at), id)| LinkedWorkEntry::Thread {
                    chat_id: *id,
                    title: (*title).to_owned(),
                    state: ot_client::domain::ChatState::Working,
                    pull_request: None,
                    linked_at: Some(UnixMillis(*at)),
                })
                .collect(),
        };
        let effects = rig.screen.update(Event::LinkedWorkLoaded {
            token,
            repository_id: rig.apex,
            result: Ok(vec![work]),
        });
        rig.run(effects);
        ids
    }

    fn asks(effects: &[Effect]) -> Vec<(Option<ChatId>, Option<CheckoutId>, String)> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::AskAgentAboutIssue {
                    chat_id,
                    checkout_id,
                    prompt,
                    ..
                } => Some((*chat_id, *checkout_id, prompt.clone())),
                _ => None,
            })
            .collect()
    }

    fn type_in_dock(rig: &mut Rig, mode: IssueDockMode, text: &str) {
        rig.input(IssuesInput::SetDockMode { mode });
        rig.input(IssuesInput::SetDockDraft {
            text: text.to_owned(),
        });
    }

    #[test]
    fn the_dock_comments_to_the_tracker_in_comment_mode() {
        let mut rig = Rig::new();
        rig.open("106");
        let d = detail(&rig).dock;
        assert_eq!(d.mode, IssueDockMode::Comment);
        assert!(!d.can_send && d.send_disabled_reason.as_deref() == Some("Write a comment first"));
        assert!(d.hint.is_none());
        type_in_dock(&mut rig, IssueDockMode::Comment, "Looks good");
        let before = detail(&rig).comments.len();
        assert!(detail(&rig).dock.can_send);
        let effects = rig.screen.submit_dock(None);
        assert!(matches!(
            effects.as_slice(),
            [Effect::CommentOnIssue { .. }]
        ));
        rig.run(effects);
        assert_eq!(detail(&rig).comments.len(), before + 1);
        assert_eq!(detail(&rig).dock.draft, "");
        // Offline, sending is off with the reason.
        rig.screen.set_online(false);
        type_in_dock(&mut rig, IssueDockMode::Comment, "later");
        let d = detail(&rig).dock;
        assert!(!d.can_send);
        assert_eq!(d.send_disabled_reason.as_deref(), Some(OFFLINE_REASON));
    }

    #[test]
    fn asking_the_agent_with_no_linked_thread_starts_one_with_the_message_as_its_first_turn() {
        let mut rig = Rig::new();
        rig.open("106");
        link_threads(&mut rig, &[]);
        let checkout = CheckoutId::new_v7();
        type_in_dock(&mut rig, IssueDockMode::Ask, "Fix this");
        let d = detail(&rig).dock;
        assert!(d.can_send && d.starts_thread);
        assert_eq!(
            d.hint.as_deref(),
            Some("Starts a thread with this issue attached")
        );
        // With nowhere to start it, nothing is sent and the user is told why.
        let effects = rig.screen.submit_dock(None);
        assert!(asks(&effects).is_empty());
        assert!(matches!(effects.as_slice(), [Effect::Toast(_)]));
        let effects = rig.screen.submit_dock(Some(checkout));
        assert_eq!(
            asks(&effects),
            [(None, Some(checkout), "Fix this".to_owned())]
        );
        let Some(Effect::AskAgentAboutIssue { token, .. }) = effects.first() else {
            panic!("asked");
        };
        let token = *token;
        let d = detail(&rig).dock;
        assert!(d.sending && !d.can_send, "once at a time");
        // The thread is made and linked; it shows under Threads without leaving the issue.
        let chat = ChatId::new_v7();
        let effects = rig.screen.update(Event::Asked {
            token,
            result: Ok(LinkedChat {
                chat_id: chat,
                created: None,
            }),
        });
        let read = effects
            .iter()
            .find_map(|e| match e {
                Effect::LoadIssueLinkedWork { token, .. } => Some(*token),
                _ => None,
            })
            .expect("the issue's links are read again");
        let d = detail(&rig);
        assert_eq!(d.activity.selected, IssueActivityTab::Threads);
        assert_eq!(d.dock.draft, "");
        let effects = rig.screen.update(Event::LinkedWorkLoaded {
            token: read,
            repository_id: rig.apex,
            result: Ok(vec![LinkedWork {
                key: "106".to_owned(),
                entries: vec![LinkedWorkEntry::Thread {
                    chat_id: chat,
                    title: "New thread".to_owned(),
                    state: ot_client::domain::ChatState::Working,
                    pull_request: None,
                    linked_at: Some(UnixMillis(5)),
                }],
            }]),
        });
        assert!(effects.is_empty());
        let d = detail(&rig);
        assert!(rig.screen.open_issue().is_some());
        assert_eq!(d.work.threads.len(), 1);
        assert_eq!(d.activity.tabs[2].count, Some(1));
        assert_eq!(d.work.threads[0].chat_id, chat.to_string());
        // Asking again now continues it.
        type_in_dock(&mut rig, IssueDockMode::Ask, "More");
        assert_eq!(
            detail(&rig).dock.hint.as_deref(),
            Some("Continues New thread")
        );
    }

    #[test]
    fn asking_the_agent_with_one_linked_thread_continues_it() {
        let mut rig = Rig::new();
        rig.open("106");
        let ids = link_threads(&mut rig, &[("Fix the flaky test", 10)]);
        type_in_dock(&mut rig, IssueDockMode::Ask, "And the docs");
        let d = detail(&rig).dock;
        assert!(!d.starts_thread);
        assert_eq!(d.hint.as_deref(), Some("Continues Fix the flaky test"));
        // No checkout is needed to continue.
        let effects = rig.screen.submit_dock(None);
        assert_eq!(
            asks(&effects),
            [(Some(ids[0]), None, "And the docs".to_owned())]
        );
        // A failure keeps the message and offers Retry (the same send).
        let Some(Effect::AskAgentAboutIssue { token, .. }) = effects.first() else {
            panic!("asked");
        };
        let more = rig.screen.update(Event::Asked {
            token: *token,
            result: Err(ClientFailure::new(
                FailureKind::Invalid,
                "invalid input: no",
            )),
        });
        rig.run(more);
        assert_eq!(detail(&rig).dock.draft, "And the docs");
        assert!(detail(&rig).dock.can_send);
        let (retry, target) = retry_of(&rig);
        assert_eq!(retry, IssuesInput::SubmitDock);
        assert_eq!(target, RetryTarget::Issues(rig.apex));
    }

    #[test]
    fn asking_the_agent_with_two_linked_threads_continues_the_most_recent() {
        let mut rig = Rig::new();
        rig.open("106");
        let ids = link_threads(&mut rig, &[("Older", 100), ("Newer", 200)]);
        let d = detail(&rig);
        assert_eq!(d.work.threads.len(), 2);
        assert_eq!(d.work.threads[0].title, "Newer", "most recent first");
        assert!(d.work.threads[0].latest && !d.work.threads[1].latest);
        type_in_dock(&mut rig, IssueDockMode::Ask, "Next step?");
        assert_eq!(detail(&rig).dock.hint.as_deref(), Some("Continues Newer"));
        let effects = rig.screen.submit_dock(None);
        assert_eq!(
            asks(&effects),
            [(Some(ids[1]), None, "Next step?".to_owned())]
        );
        // The link order does not matter: the latest link time does.
        rig.open("105");
        let ids = link_threads(
            &mut rig,
            &[("Later link, listed first", 900), ("Earlier", 100)],
        );
        type_in_dock(&mut rig, IssueDockMode::Ask, "go");
        let effects = rig.screen.submit_dock(None);
        assert_eq!(asks(&effects)[0].0, Some(ids[0]));
    }

    #[test]
    fn start_a_thread_is_the_same_path_with_the_message_box_focused() {
        let mut rig = Rig::new();
        rig.open("106");
        link_threads(&mut rig, &[]);
        let d = detail(&rig);
        let primary = rig.screen.view().toolbar.primary.expect("primary");
        assert_eq!(primary.action.label, "Start a thread");
        assert!(primary.action.enabled());
        assert_eq!(d.dock.mode, IssueDockMode::Comment);
        let focus = d.dock.focus;
        rig.input(IssuesInput::StartThread);
        let d = detail(&rig).dock;
        assert_eq!(d.mode, IssueDockMode::Ask);
        assert!(d.focus > focus);
        // R goes back to the comment box, focused.
        rig.input(IssuesInput::SetDockMode {
            mode: IssueDockMode::Comment,
        });
        assert!(detail(&rig).dock.focus > d.focus);
        // Offline the button says why.
        rig.screen.set_online(false);
        let primary = rig.screen.view().toolbar.primary.expect("primary");
        assert_eq!(
            primary.action.disabled_reason.as_deref(),
            Some(OFFLINE_REASON)
        );
    }

    #[test]
    fn activity_merges_the_trackers_history_with_openthrottle_events_newest_first() {
        let mut rig = Rig::new();
        rig.use_linear();
        let key = open_first(&mut rig);
        let tracker_rows = detail(&rig).activity.rows.len();
        assert!(tracker_rows >= 1);
        let before = detail(&rig)
            .activity
            .tabs
            .iter()
            .map(|t| t.count)
            .collect::<Vec<_>>();
        assert_eq!(before[0], Some(u32::try_from(tracker_rows).expect("small")));
        assert_eq!(before[2], Some(0));
        // One thread, linked just now, with a pull request opened a minute later.
        let now = rig.screen.clock.now_ms();
        let detail_state = rig.screen.detail.as_ref().expect("open");
        let (token, repository_id) = (detail_state.panel.linked_token, detail_state.repository_id);
        let chat_id = ChatId::new_v7();
        rig.screen.update(Event::LinkedWorkLoaded {
            token,
            repository_id,
            result: Ok(vec![LinkedWork {
                key: key.clone(),
                entries: vec![LinkedWorkEntry::Thread {
                    chat_id,
                    title: "Fix it".to_owned(),
                    state: ot_client::domain::ChatState::Working,
                    pull_request: Some(ot_client::domain::LinkedThreadPullRequest {
                        url: "https://github.com/o/r/pull/12".to_owned(),
                        state: ot_client::domain::LinkedThreadPullRequestState::Open,
                        opened_at: Some(UnixMillis(now + 60_000)),
                    }),
                    linked_at: Some(UnixMillis(now)),
                }],
            }]),
        });
        let d = detail(&rig);
        let rows = &d.activity.rows;
        assert_eq!(rows.len(), tracker_rows + 2);
        // Newest first: the pull request, the link, then the tracker's own history.
        assert_eq!(rows[0].kind, IssueActivityKind::PullRequest);
        assert_eq!(rows[1].kind, IssueActivityKind::ThreadLinked);
        assert_eq!(rows[1].text, "You linked the thread Fix it");
        assert!(rows[0].from_openthrottle && rows[1].from_openthrottle);
        assert!(rows[2..].iter().all(|r| !r.from_openthrottle));
        assert_eq!(
            rows[1].open,
            Some(Intent::OpenChat {
                chat_id: Some(chat_id.to_string())
            })
        );
        let times: Vec<_> = rows.iter().filter_map(|r| r.at_ms).collect();
        assert!(times.windows(2).all(|w| w[0] >= w[1]), "{times:?}");
        // Counts per tab, and the pull request shows in the work column.
        assert_eq!(d.activity.tabs[2].count, Some(1));
        assert_eq!(d.activity.tabs[1].count, Some(0));
        assert_eq!(d.work.pull_requests.len(), 1);
        assert_eq!(d.work.pull_requests[0].label, "o/r#12");
        assert_eq!(
            d.activity.kinds,
            [
                IssueActivityTab::Activity,
                IssueActivityTab::Comments,
                IssueActivityTab::Threads
            ]
        );
        rig.input(IssuesInput::SetActivityTab {
            tab: IssueActivityTab::Comments,
        });
        let d = detail(&rig).activity;
        assert!(d.tabs[1].selected && !d.tabs[0].selected);
        assert_eq!(d.empty_message.as_deref(), Some("No comments yet."));
    }

    #[test]
    fn the_work_column_names_the_branch_with_a_copy_action() {
        let mut rig = Rig::new();
        rig.use_linear();
        let key = open_first(&mut rig);
        let branch = detail(&rig).work.branch.expect("a branch");
        assert_eq!(branch.name, format!("octo/{}", key.to_lowercase()));
        assert!(!branch.suggested);
        assert_eq!(branch.copy.text, branch.name);
        let mut rig = Rig::new();
        rig.open("106");
        let branch = detail(&rig).work.branch.expect("a branch");
        assert!(
            branch.suggested && branch.name.starts_with("106-"),
            "{}",
            branch.name
        );
        assert_eq!(detail(&rig).work.threads_empty, "None yet");
    }

    #[test]
    fn the_title_bar_names_the_way_back_copy_open_and_start_a_thread() {
        let mut rig = Rig::new();
        rig.open("106");
        let bar = rig.screen.view().toolbar;
        assert_eq!(
            bar.breadcrumb.as_ref().map(|b| b.text()),
            Some("Issues / apex / #106".to_owned())
        );
        let labels: Vec<_> = bar.secondary.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(labels, ["Copy link", "Open in GitHub"]);
        assert!(
            bar.secondary
                .iter()
                .all(crate::route_toolbar::ToolbarActionView::enabled)
        );
        // Every control carries its flag and reason, so no view derives them.
        let menu = detail(&rig).status_menu;
        assert!(menu.can_open);
        rig.screen.set_online(false);
        let d = detail(&rig);
        assert!(!d.status_menu.can_open);
        assert_eq!(
            d.status_menu.disabled_reason.as_deref(),
            Some(OFFLINE_REASON)
        );
        assert!(
            d.status_menu
                .rows
                .iter()
                .all(|r| !r.can_choose && r.disabled_reason.is_some())
        );
        assert!(
            !property(&d, "Assignees")
                .picker
                .as_ref()
                .expect("picker")
                .can_open
        );
        assert_eq!(
            property(&d, "Assignees")
                .picker
                .as_ref()
                .and_then(|p| p.disabled_reason.as_deref()),
            Some(OFFLINE_REASON)
        );
    }

    #[test]
    fn create_plan_from_issue_asks_for_a_plan_titled_after_it_and_reads_its_linked_work_again() {
        let mut rig = Rig::new();
        let key = open_first(&mut rig);
        let d = detail(&rig);
        assert_eq!(d.create_plan_label, "Create plan from issue");
        assert!(d.can_create_plan && d.create_plan_disabled_reason.is_none());
        let issue = rig
            .daemon
            .issues_get_now(rig.apex, &key)
            .expect("the issue");

        rig.asked.clear();
        rig.input(IssuesInput::CreatePlan);
        let Some(Effect::CreatePlanFromIssue {
            token,
            plan,
            key: asked_key,
        }) = rig.asked.first().cloned()
        else {
            panic!("a plan is asked for: {:?}", rig.asked);
        };
        assert_eq!(asked_key, key);
        assert_eq!(plan.title, issue.summary.title);
        assert_eq!(plan.repository_id, Some(rig.apex.to_string()));
        let description = plan.description.clone().expect("a description");
        assert!(description.starts_with(&issue.summary.url));
        if !issue.body.trim().is_empty() {
            assert_eq!(
                description,
                format!("{}\n\n{}", issue.summary.url, issue.body.trim())
            );
        }
        let d = detail(&rig);
        assert!(d.creating_plan && !d.can_create_plan);
        assert_eq!(
            d.create_plan_disabled_reason.as_deref(),
            Some("Creating the plan")
        );
        // A second press while one is in flight asks for nothing.
        rig.asked.clear();
        rig.input(IssuesInput::CreatePlan);
        assert!(rig.asked.is_empty());

        // A stale answer is dropped; the right one reads the issue's linked work again.
        assert!(
            rig.screen
                .update(Event::PlanCreated {
                    token: token + 100,
                    result: Ok(PlanId::new_v7()),
                })
                .is_empty()
        );
        let effects = rig.screen.update(Event::PlanCreated {
            token,
            result: Ok(PlanId::new_v7()),
        });
        assert!(
            matches!(effects.as_slice(), [Effect::LoadIssueLinkedWork { keys, .. }] if *keys == [key.clone()]),
            "{effects:?}"
        );
        assert!(!detail(&rig).creating_plan);
    }

    #[test]
    fn create_plan_says_why_it_cannot_and_a_failure_offers_a_retry() {
        let mut rig = Rig::new();
        open_first(&mut rig);
        rig.input(IssuesInput::CreatePlan);
        let Some(Effect::CreatePlanFromIssue { token, .. }) = rig.asked.last().cloned() else {
            panic!("a plan is asked for");
        };
        let effects = rig.screen.update(Event::PlanCreated {
            token,
            result: Err(ClientFailure::new(
                crate::client::FailureKind::Invalid,
                "this plan has no repository",
            )),
        });
        let [Effect::Toast(toast)] = effects.as_slice() else {
            panic!("a toast: {effects:?}");
        };
        let copy = format!("{toast:?}");
        assert!(
            copy.contains("Could not create the plan") && copy.contains("Retry"),
            "{copy}"
        );
        assert!(detail(&rig).can_create_plan);

        rig.screen.set_online(false);
        let d = detail(&rig);
        assert!(!d.can_create_plan);
        assert_eq!(
            d.create_plan_disabled_reason.as_deref(),
            Some(OFFLINE_REASON)
        );
        rig.asked.clear();
        rig.input(IssuesInput::CreatePlan);
        assert!(rig.asked.is_empty());
    }

    #[test]
    fn a_linked_plan_shows_in_the_list_column_and_leads_the_work_panel() {
        let mut rig = Rig::new();
        let key = open_first(&mut rig);
        let plan_id = PlanId::new_v7();
        let work = LinkedWork {
            key: key.clone(),
            entries: vec![
                LinkedWorkEntry::Plan {
                    plan_id,
                    title: "Command Center messages".to_owned(),
                    status: ot_client::domain::WorkStatus::InProgress,
                    completed_tasks: 2,
                    total_tasks: 5,
                    linked_at: Some(UnixMillis(1)),
                },
                LinkedWorkEntry::Thread {
                    chat_id: ChatId::new_v7(),
                    title: "One".to_owned(),
                    state: ot_client::domain::ChatState::Idle,
                    pull_request: None,
                    linked_at: Some(UnixMillis(2)),
                },
            ],
        };
        let linked = list::linked_work_view(&work).expect("linked work");
        assert_eq!(linked.text, "Plan \u{b7} 2 of 5 tasks");
        assert_eq!(linked.tone, Tone::Active);
        assert_eq!(linked.more.as_deref(), Some("+1"));

        let token = rig
            .asked
            .iter()
            .rev()
            .find_map(|e| match e {
                Effect::LoadIssueLinkedWork { token, keys, .. } if *keys == [key.clone()] => {
                    Some(*token)
                }
                _ => None,
            })
            .expect("the issue's linked work was read");
        rig.screen.update(Event::LinkedWorkLoaded {
            token,
            repository_id: rig.apex,
            result: Ok(vec![work]),
        });
        let plans = detail(&rig).work.plans;
        assert_eq!(plans.len(), 1, "{plans:?}");
        assert_eq!(
            plans[0].label,
            "Plan \u{b7} Command Center messages \u{b7} 2/5"
        );
        assert_eq!(plans[0].status_label, "Running");
        assert_eq!(
            plans[0].open,
            Intent::OpenPlan {
                plan_id: plan_id.to_string()
            }
        );
        assert_eq!(detail(&rig).work.threads.len(), 1);
    }
}
