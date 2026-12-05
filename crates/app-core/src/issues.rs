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

use ot_client::domain::{
    Chat, ChatId, HideReason, Issue, IssueComment, IssueFilter, IssueState, IssueStateCategory,
    IssueStateFilter, IssueStateReason, IssueSummary, IssueTrackerKind, IssueTransition, NewIssue,
    RepositoryId, SettingsScope,
};
use ot_client::{CheckoutProblem, Conflict, IssueList};
use ot_markdown::Document;

use crate::catalog::Catalog;
use crate::chat_ref::CopyActionView;
use crate::client::{ClientFailure, FailureKind};
use crate::common::{Clock, OFFLINE_REASON, Tone};
use crate::effect::Effect;
use crate::scheduled::relative_time;
use crate::toasts::Toast;
use crate::worktree_settings::{WorktreeScopeGroupView, scope_picker};

/// What "Assigned to me" sends: the signed-in account, on every tracker.
pub const ASSIGNEE_ME: &str = "@me";

mod pickers;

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
    /// Open a picker ([`IssueControlView::kind`]): it shows the kept candidates and reads them
    /// again behind them.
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
    /// A picker's candidates were read (`refresh` echoes the effect: an open picker's read, as
    /// against the quiet one that decides whether the type and milestone controls exist).
    CandidatesLoaded {
        repository_id: RepositoryId,
        kind: IssueCandidateKind,
        refresh: bool,
        result: Result<IssueCandidates, ClientFailure>,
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
    pub assignees: Vec<IssueUserView>,
    /// "octo, mona"; none when nobody is assigned.
    pub assignees_label: Option<String>,
    pub labels: Vec<IssueLabelView>,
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
    /// The state it lands in ("Closed as not planned").
    pub to_label: String,
    pub to_tone: Tone,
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
    pub state_choices: Vec<IssueStateChoiceView>,
    pub assignee_choices: Vec<IssueAssigneeChoiceView>,
    /// Who "Assigned to…" filters to, once picked.
    pub assignee_filter: Option<IssueUserView>,
    /// The assignee picker's button, while the mode is Someone.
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
    draft: String,
    sending: bool,
    /// The link to a chat in flight: its token and the chat's title.
    linking: Option<(u64, String)>,
    /// The title of the chat the issue was last linked to.
    linked_to: Option<String>,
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
    query: String,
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
        self.picker = None;
    }

    /// The list came on screen (the tab, or Back from an issue): show the picked repository,
    /// else the first, and read it unless it is already read for this filter.
    pub(crate) fn opened(&mut self) -> Vec<Effect> {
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
            labels: self.labels.clone(),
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
            editing: None,
            working: None,
            pending_delete: None,
            expanded: Vec::new(),
            comment_focus: 0,
            undo: None,
            duplicate: None,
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
                        let repository_id = detail.repository_id;
                        self.kept
                            .learn(repository_id, issue.capabilities, issue.permissions);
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
                detail.duplicate = None;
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
        let written = match result {
            Ok(written) => written,
            Err(failure) => {
                // A picker's optimistic change goes back; an editor, with its text, stays.
                if let Some(undo) = undo {
                    self.undo(repository_id, key, undo);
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
            IssuesInput::QueryCommitted { text } => {
                self.query = text.trim().to_owned();
                self.filter_changed()
            }
            IssuesInput::ClearFilters => {
                self.state = IssueStateFilter::Open;
                self.assignee_mode = IssueAssigneeMode::Anyone;
                self.assignee.clear();
                self.labels.clear();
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
            | IssuesInput::SetDuplicateDraft { .. }
            | IssuesInput::SubmitDuplicate
            | IssuesInput::CancelDuplicate) => self.picker_input(input),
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
        vec![Effect::TransitionIssue {
            repository_id: detail.repository_id,
            key: detail.key.clone(),
            transition: move_id.to_owned(),
            reason,
            duplicate_of: None,
        }]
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
            .map(|c| self.comment_view(detail, c))
            .collect();
        let assignees = summary
            .map(|s| user_names(&s.assignees))
            .unwrap_or_default();
        let comment_disabled_reason = self.comment_blocked(detail).map(str::to_owned);
        let transition_disabled_reason = self.transition_blocked(detail).map(str::to_owned);
        let link_disabled_reason = self.link_blocked(detail).map(str::to_owned);
        IssueDetailView {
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
        }
    }

    fn comment_view(&self, detail: &Detail, c: &IssueComment) -> IssueCommentView {
        let hidden = c.minimized;
        let expanded = hidden.is_none() || detail.expanded.contains(&c.id);
        IssueCommentView {
            id: c.id.clone(),
            url: c.url.clone(),
            author: c.author.clone().unwrap_or_else(|| "Someone".to_owned()),
            body: ot_markdown::parse(&c.body),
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
            assignee_filter: (self.assignee_mode == IssueAssigneeMode::Someone
                && !self.assignee.is_empty())
            .then(|| self.filter_user_view()),
            assignee_control: (self.assignee_mode == IssueAssigneeMode::Someone)
                .then(|| self.control(IssuePickerKind::FilterAssignee))
                .flatten(),
            label_filter: self.label_views(self.repository, &self.labels),
            label_control: self.control(IssuePickerKind::FilterLabels),
            picker: self.picker_view(),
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

    use ot_client::domain::{
        HideReason, IssueCapabilities, IssuePermissions, IssueStateFilter, Repository, SettingKey,
        UnixMillis,
    };
    use serde_json::json;

    use super::*;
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
                    // A toast is the shell's, not the daemon's: it stays in `asked`.
                    Effect::Toast(_) => continue,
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
        rig.pick(IssuePickerKind::FilterLabels, &["performance"]);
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
        rig.input(IssuesInput::SetAssigneeMode {
            mode: IssueAssigneeMode::Someone,
        });
        rig.pick(IssuePickerKind::FilterAssignee, &["mona"]);
        let view = rig.screen.view();
        assert!(view.assignee_control.is_some() && view.can_clear_filters);
        assert_eq!(
            view.assignee_filter.map(|u| u.login),
            Some("mona".to_owned())
        );
        assert_eq!(view.rows.len(), 1);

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
        assert!(rig.screen.view().rows[0].selected);

        rig.asked.clear();
        rig.input(IssuesInput::Transition {
            transition_id: "close:completed".to_owned(),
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
        assert_eq!(view.rows[0].title, "Add an Issues tab");
        assert_eq!(view.rows[0].display_key, "#107");
        assert_eq!(view.rows.len(), 5);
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
        let d = view.detail.expect("detail");
        assert_eq!(d.title, "Renamed");
        assert_eq!(d.body_text, "New body");
        assert!(d.editing.is_none());
        assert_eq!(d.comments.len(), 2, "the comments stay");
        assert!(view.rows.iter().any(|r| r.title == "Renamed"));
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
        assert_eq!(rig.screen.view().rows.len(), 4);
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
        assert_eq!(view.rows.len(), 3);
        assert!(view.rows.iter().all(|r| r.key != "106"));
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
        assert_eq!(rig.screen.view().rows.len(), 4);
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
        let d = view.detail.expect("a detail");
        assert_eq!(d.state_label, "Closed as not planned");
        assert_eq!(d.state_tone, Tone::Neutral);
        let row = view.rows.iter().find(|r| r.key == "106").expect("row");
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
    fn opening_a_picker_shows_the_kept_list_and_reads_it_again_behind_it() {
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
                refresh: true,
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

        // Closing and opening again: the kept list is there at once, and refreshed again.
        rig.input(IssuesInput::ClosePicker);
        let effects = rig.screen.update(Event::Input(IssuesInput::OpenPicker {
            kind: IssuePickerKind::Assignees,
        }));
        let picker = rig.screen.view().picker.expect("open");
        assert!(picker.loading && picker.picker.rows.len() == 3);
        assert!(matches!(
            effects.as_slice(),
            [Effect::LoadIssueCandidates { refresh: true, .. }]
        ));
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
        let row = view.rows.iter().find(|r| r.key == "106").expect("row");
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
            .rows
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
        let row = rig.screen.view().rows.remove(0);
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
}
