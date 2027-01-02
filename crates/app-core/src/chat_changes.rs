//! A chat's changes, one group per repository (OT plan a2a61f62): the files each repository's
//! worktree changed with their diffs, and Commit, Push and Open pull request for each, or Ship all.
//!
//! The model belongs to one conversation ([`crate::conversation::ConversationScreen`]) and its view
//! is the chat's `changes`. It reads `chat.changes` when the conversation opens, after every turn
//! that ends, on Refresh and when the base changes. Diff lines stay data (kind and text): the UI
//! draws them. Every action is the daemon's (`chat.commit`, `.push`, `.openPullRequest`,
//! `.shipAll`); this model holds what the user typed (a commit message per repository, the draft
//! switch), what is running, and what each repository's last action did.
//!
//! **Messages.** An empty commit message lets otd write one. Ship all sends the messages typed so
//! far, by checkout.
//!
//! **Looked at.** The review marks files the user has looked at (`chat.changes.mark`): a check beside
//! each file, a "Looked at 3 of 9 files" bar, and Mark looked at on the selected file (key V). The
//! daemon owns the marks and answers each file's `looked_at`; a file that changed since its mark
//! comes back not looked at. A mark or unmark shows at once and is sent to the daemon.
//!
//! **Line comments.** Picking a diff line and typing a comment makes a quoted block (`> path:line`,
//! `> <the line>`, then the comment) that the app puts in the composer's draft
//! ([`ChatChangesModel::take_comment`]); the agent gets it with the next message.
//!
//! **Base.** "Branch" compares against the merge base with the repository's default branch (what
//! the branch holds), "Uncommitted" against `HEAD` (what is not committed yet).

use crate::browser_pane::BrowserFindView;
use crate::changes_find::{ChangesFind, FindMatch, FindSpan};
use crate::chat_files::{self, ChatFilesModel, FilesInput, FilesRoot, FilesView};
use crate::context_chips::ReviewNote;
use crate::diff_options::DiffOptions;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use ot_client::domain::{ChatId, CheckoutId, RepositoryId};
use ot_client::{
    ChangesBase, ChatChanges, ChatCommits, CommitsScope, DiffHunk, DiffLineKind, FileChangeKind,
    FileDiff, GitActionStep, PushConfirmation, RepoActionResult, RepoChanges,
};

use crate::chat_ref::pr_label;
use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, count_of};
use crate::effect::Effect;
use crate::step_diff;
use crate::stepper::StepDirection;
use crate::toasts::{Toast, ToastAction};

/// What the changes are measured against.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ChangesBaseChoice {
    /// Everything on the branch, against the merge base with the default branch.
    #[default]
    MergeBase,
    /// Everything not committed yet.
    Head,
    /// What one turn changed, from its snapshots (`turn_id` is `TurnView::id`). The latest turn is
    /// labelled "This turn", an earlier one "Turn N".
    Turn { turn_id: String },
    /// The branch's own commits, each diffed on its own and read only (plan 01a29eaa, decision 3).
    /// The changes read for it are the branch's, for its repositories.
    Commits,
}

impl ChangesBaseChoice {
    fn wire(&self) -> ChangesBase {
        match self {
            Self::MergeBase | Self::Commits => ChangesBase::MergeBase,
            Self::Head => ChangesBase::Head,
            // An id that does not parse cannot name a turn: read the branch instead.
            Self::Turn { turn_id } => {
                turn_id
                    .parse()
                    .map_or(ChangesBase::MergeBase, |turn_id| ChangesBase::Turn {
                        turn_id,
                    })
            }
        }
    }

    /// The label of a base that is not a turn.
    const fn label(&self) -> &'static str {
        match self {
            Self::MergeBase => "Branch",
            Self::Head => "Uncommitted",
            Self::Turn { .. } => "Turn",
            Self::Commits => "Commits",
        }
    }
}

/// What a thread shows under its header: the switch's Chat, Changes, Files, Browser and
/// Devices, or the chat with one of the others beside it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThreadPane {
    /// The transcript and the composer.
    #[default]
    Chat,
    /// The changes on their own: the file list, the diff and the commit bar.
    Changes,
    /// The thread's browser tabs on their own (plan 01a27bad, [`crate::browser_pane`]).
    Browser,
    /// The checkouts' files on their own: the tree, the viewer and the editor
    /// ([`crate::chat_files`], plan 01a29eaa).
    Files,
    /// The simulators, emulators and phones opened beside the thread, on their own (plan 01a2a1bd,
    /// [`crate::devices_pane`]).
    Devices,
    /// `side` beside the chat (a wide window only; a narrow one shows `side` alone).
    Split { side: SidePane },
}

/// What a split shows beside the chat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SidePane {
    #[default]
    Changes,
    Browser,
    Files,
    Devices,
}

impl SidePane {
    /// This pane on its own, taking the whole thread.
    #[must_use]
    pub const fn alone(self) -> ThreadPane {
        match self {
            Self::Changes => ThreadPane::Changes,
            Self::Browser => ThreadPane::Browser,
            Self::Files => ThreadPane::Files,
            Self::Devices => ThreadPane::Devices,
        }
    }

    /// This pane beside the chat.
    #[must_use]
    pub const fn split(self) -> ThreadPane {
        ThreadPane::Split { side: self }
    }
}

impl ThreadPane {
    /// The pane shown instead of, or beside, the chat; `None` for the chat alone.
    #[must_use]
    pub const fn side(self) -> Option<SidePane> {
        match self {
            Self::Chat => None,
            Self::Changes => Some(SidePane::Changes),
            Self::Browser => Some(SidePane::Browser),
            Self::Files => Some(SidePane::Files),
            Self::Devices => Some(SidePane::Devices),
            Self::Split { side } => Some(side),
        }
    }

    /// The chat shows, alone or in a split.
    #[must_use]
    pub const fn shows_chat(self) -> bool {
        matches!(self, Self::Chat | Self::Split { .. })
    }

    /// The changes show, alone or beside the chat.
    #[must_use]
    pub const fn shows_changes(self) -> bool {
        matches!(self.side(), Some(SidePane::Changes))
    }

    /// The browser shows, alone or beside the chat.
    #[must_use]
    pub const fn shows_browser(self) -> bool {
        matches!(self.side(), Some(SidePane::Browser))
    }

    /// The files show, alone or beside the chat.
    #[must_use]
    pub const fn shows_files(self) -> bool {
        matches!(self.side(), Some(SidePane::Files))
    }

    /// The devices show, alone or beside the chat.
    #[must_use]
    pub const fn shows_devices(self) -> bool {
        matches!(self.side(), Some(SidePane::Devices))
    }

    #[must_use]
    pub const fn is_split(self) -> bool {
        matches!(self, Self::Split { .. })
    }

    /// What a narrow window draws: a split becomes its side pane alone; anything else is kept.
    #[must_use]
    pub const fn narrow(self) -> Self {
        match self {
            Self::Split { side } => side.alone(),
            other => other,
        }
    }
}

/// What the user can do in the changes panel. A UI sends these through `Intent::Changes`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangesInput {
    /// Read the changes again.
    Refresh,
    /// ⌘F: open the find bar over the review, or put the keyboard back in its field.
    OpenFind,
    /// The find bar's text changed: search every loaded file from the first match.
    SetFindQuery {
        text: String,
    },
    /// Return in the find bar: the next match, wrapping.
    FindNext,
    /// Shift+Return: the previous match, wrapping.
    FindPrevious,
    /// Esc or the close button: close the bar and fold back what it opened.
    CloseFind,
    SetBase {
        base: ChangesBaseChoice,
    },
    /// Open or close a repository's group (`ChangeGroupView::key`). Groups start open.
    ToggleGroup {
        key: String,
    },
    /// Open or close a file's hunks.
    ToggleFile {
        key: String,
        path: String,
    },
    /// Show the changes or go back to the chat (the toolbar's Changes, a changed file, Esc).
    /// Opening keeps a split; closing returns to Chat.
    SetOpen {
        open: bool,
    },
    /// Pick what the thread shows: the header's Chat / Changes switch and its split button.
    SetPane {
        pane: ThreadPane,
    },
    /// Open the panel at a file: its repository's group unfolded and its hunks open (the
    /// properties column's changed files). `key` is `ChangeGroupView::key`.
    Reveal {
        key: String,
        path: String,
    },
    /// Open the panel at the file at this absolute path (an edit step's "Open diff"): the changes
    /// are read again first, and a file with no change left says so instead.
    ///
    /// With a `turn_id` (a step of a turn that has a snapshot) the changes switch to that turn's
    /// base first, so the file opens in what that turn changed.
    RevealPath {
        path: String,
        turn_id: Option<String>,
    },
    /// Pick the file the review shows (`ChangeGroupView::key` and the file's path).
    SelectFile {
        key: String,
        path: String,
    },
    /// Move the review to the previous or next file, in the order the list shows (no wrapping).
    StepFile {
        direction: StepDirection,
    },
    /// The commit message box of a repository changed. Empty lets otd write the message.
    SetCommitMessage {
        key: String,
        text: String,
    },
    Commit {
        key: String,
    },
    Push {
        key: String,
    },
    OpenPullRequest {
        key: String,
    },
    /// Open pull requests as drafts (the switch above Ship all).
    SetDraft {
        draft: bool,
    },
    /// Commit, push and open a pull request in every repository that has changes.
    ShipAll,
    /// Run the hooks and do the push that asked ([`ChangesView::push_confirmation`]).
    ConfirmPush,
    /// Leave the push that asked unmade.
    CancelPush,
    /// Clear a repository's last result.
    DismissResult {
        key: String,
    },
    /// Mark a file looked at, or take the mark off (`ChangeGroupView::key` and the path).
    ToggleLookedAt {
        key: String,
        path: String,
    },
    /// Mark the file the review shows looked at, or take the mark off (key V).
    ToggleSelectedLookedAt,
    /// Pick a line of the file the review shows to comment on: its hunk and its place in the
    /// hunk, as the view lists them. Picking the picked line again lets it go.
    PickCommentLine {
        hunk: u32,
        line: u32,
    },
    /// Open the commit `sha` of the Commits list: its diff, read only.
    PickCommit {
        sha: String,
    },
    /// Go back from a commit's diff to the list.
    CloseCommit,
    /// Open the previous or next commit of the list (it is newest first: Next is the older one).
    StepCommit {
        direction: StepDirection,
    },
    /// The Files view's own input (plan 01a29eaa).
    Files {
        input: FilesInput,
    },
    /// A changed file's diff header: open the file in the Files view ("Open file").
    OpenFile {
        key: String,
        path: String,
    },
    /// The Files view's open file: show its diff ("View changes").
    OpenFileDiff,
    /// The comment box changed.
    SetCommentText {
        text: String,
    },
    /// "Ask about this line": add the picked line, with the comment when there is one, to the
    /// message being written and go back to the chat. The app does this one
    /// ([`ChatChangesModel::take_comment`]); the model itself does nothing.
    SubmitComment,
    /// Add the comment on the lines picked in the Files view as a chip on the message (the app
    /// does; see [`ChatChangesModel::take_file_note`]).
    SubmitFileComment,
    /// Add the lines picked in the Files view as a quote chip on the message.
    QuoteFileSelection,
}

/// One repository action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupAction {
    Commit,
    Push,
    PullRequest,
}

impl GroupAction {
    const fn busy_label(self) -> &'static str {
        match self {
            Self::Commit => "Committing…",
            Self::Push => "Pushing…",
            Self::PullRequest => "Opening the pull request…",
        }
    }
}

/// What can happen to the changes panel.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The conversation loaded (or the daemon came back): read the changes.
    Opened,
    /// A turn of the chat ended: its repositories changed.
    TurnSettled,
    Input(ChangesInput),
    /// An answer to the Files view's reads and writes.
    Files(chat_files::Event),
    Loaded {
        generation: u64,
        outcome: Result<ChatChanges, ClientFailure>,
    },
    ActionDone {
        checkout_id: CheckoutId,
        action: GroupAction,
        outcome: Result<RepoActionResult, ClientFailure>,
    },
    ShipDone {
        outcome: Result<Vec<RepoActionResult>, ClientFailure>,
    },
    /// The commit list was answered.
    CommitsLoaded {
        generation: u64,
        outcome: Result<ChatCommits, ClientFailure>,
    },
    /// One commit's diff was answered.
    CommitLoaded {
        generation: u64,
        sha: String,
        outcome: Result<ot_client::RepoDiff, ClientFailure>,
    },
    /// A mark or unmark was answered.
    MarkDone {
        outcome: Result<(), ClientFailure>,
    },
}

/// One changed line of a hunk: drawn as is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLineView {
    pub kind: DiffLineKindView,
    /// Without the marker and the newline.
    pub text: String,
    /// git marked it "No newline at end of file".
    pub no_newline_at_eof: bool,
    /// The line's number in the old file: none for an added line.
    pub old_line: Option<u32>,
    /// The line's number in the new file: none for a removed line.
    pub new_line: Option<u32>,
    /// The line the comment box is about (review only).
    pub picked: bool,
    /// The comments on the line (a task's review only).
    pub comments: Vec<LineCommentView>,
    /// The find's matches in the text.
    pub find: Vec<FindSpan>,
}

/// A comment drawn under its line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineCommentView {
    pub id: String,
    pub body: String,
    /// It is a draft: draw Edit and Delete.
    pub can_edit: bool,
    /// The comment box is changing it.
    pub editing: bool,
}

/// What a diff line is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffLineKindView {
    Context,
    Added,
    Removed,
}

/// One `@@` block of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffHunkView {
    /// The whole `@@ -a,b +c,d @@ section` line.
    pub header: String,
    pub lines: Vec<DiffLineView>,
    /// The review guide's stop on this hunk (a pull request's Files tab).
    pub guide: Option<HunkGuideView>,
}

/// A review guide's stop on a hunk: why to read it, and what to look at closely.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HunkGuideView {
    /// `Step 2 of 5`.
    pub step_label: String,
    pub why: String,
    /// The risky spot the guide flags, if it does.
    pub look_closely: Option<String>,
    /// The stop being followed now.
    pub current: bool,
}

/// One changed file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangedFileView {
    pub path: String,
    /// For a rename or copy, where it came from.
    pub original_path: Option<String>,
    /// "Added", "Modified", "Deleted", "Renamed", "Copied" or "Type changed".
    pub kind_label: String,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
    /// The path is a submodule: its hunks are the pointer move.
    pub submodule: bool,
    /// Whether the hunks are open; they are empty while closed.
    pub expanded: bool,
    pub has_hunks: bool,
    pub hunks: Vec<DiffHunkView>,
    /// The user has looked at this version of the file.
    pub looked_at: bool,
    /// The file can be marked: it is in a checkout and the daemon is reachable.
    pub can_mark: bool,
}

/// A pull request of the chat in one repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestLinkView {
    pub url: String,
    /// `owner/repo#12`, or the address.
    pub label: String,
    pub number: Option<i64>,
    /// What pressing the link does: the pull request's page, or its address.
    pub open: crate::app::Intent,
}

/// What a repository's last action did, in plain words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupResultView {
    /// "Committed a1b2c3d: subject", "Pushed", "Pull request opened: owner/repo#12".
    pub lines: Vec<String>,
    /// The step that failed, in words: "Could not push: rejected, the remote has new commits".
    pub error: Option<String>,
    /// "Commit", "Push", "Pull request" or "Link": which step failed.
    pub failed_step: Option<String>,
    pub warnings: Vec<String>,
}

/// One repository of the chat, ready to draw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangeGroupView {
    /// What every action of the group takes: its checkout's id (a submodule that is not a
    /// checkout is keyed by its path, and has no actions).
    pub key: String,
    pub repository_id: String,
    pub checkout_id: Option<String>,
    pub name: String,
    pub path: String,
    pub is_submodule: bool,
    pub branch: Option<String>,
    /// The branch, or "Detached HEAD".
    pub branch_label: String,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// "2 ahead, 1 behind", or none when level.
    pub sync_label: Option<String>,
    pub expanded: bool,
    pub files: Vec<ChangedFileView>,
    pub additions: u32,
    pub deletions: u32,
    /// "2 files changed".
    pub files_label: String,
    /// Hunks or file contents were left out for size.
    pub truncated: bool,
    /// "Some of the diff is left out for size." while `truncated`.
    pub truncated_label: Option<String>,
    /// Why the asked-for base could not be used.
    pub note: Option<String>,
    /// Why git could not be asked about this repository.
    pub error: Option<String>,
    /// The commit message box's text. Empty lets otd write it.
    pub commit_message: String,
    pub commit_placeholder: String,
    /// "Commit 2 files", or "Commit" with no file changed.
    pub commit_label: String,
    pub can_commit: bool,
    pub commit_disabled_reason: Option<String>,
    pub can_push: bool,
    pub push_disabled_reason: Option<String>,
    pub can_open_pull_request: bool,
    pub pull_request_disabled_reason: Option<String>,
    /// "Committing…" while an action of the group runs.
    pub busy: Option<String>,
    pub pull_request: Option<PullRequestLinkView>,
    pub result: Option<GroupResultView>,
}

/// One entry of the base switch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangesBaseOptionView {
    pub base: ChangesBaseChoice,
    pub label: String,
    pub selected: bool,
}

/// The changes panel, ready to draw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangesView {
    /// The chat has started: a chat not started yet has no changes.
    pub visible: bool,
    pub loading: bool,
    pub stale: bool,
    /// What went wrong reading the changes.
    pub error: Option<String>,
    pub base: ChangesBaseChoice,
    pub base_options: Vec<ChangesBaseOptionView>,
    pub groups: Vec<ChangeGroupView>,
    /// "3 files changed in 2 repositories", or "No changes".
    pub summary: String,
    pub files_changed: u32,
    pub additions: u32,
    pub deletions: u32,
    pub empty_message: Option<String>,
    /// Pull requests open as drafts.
    pub draft: bool,
    pub can_ship_all: bool,
    pub ship_all_disabled_reason: Option<String>,
    /// Ship all is running.
    pub shipping: bool,
    /// "Ship all", or "Shipping…" while it runs.
    pub ship_all_label: String,
    /// A push asked for a yes before running the repository's hooks: draw it over the commit bar.
    pub push_confirmation: Option<PushConfirmView>,
    /// The changes show (`pane` is Changes, or a split with Changes beside the chat). It is the app's state, so the toolbar and a
    /// changed file can open them.
    pub open: bool,
    /// What the thread shows under its header; the app remembers it per thread.
    pub pane: ThreadPane,
    /// The split button works: a wide window. A narrow one draws a split as its side pane alone.
    pub can_split: bool,
    /// The Changes view: tabs, the file list by repository and directory, and the selected
    /// file's diff. Present while the changes show.
    pub review: Option<ChangesReviewView>,
    /// How many of the changed files the user has looked at.
    pub progress: ReviewProgressView,
    /// The view is read only: a commit's diff has no commit, push or looked-at marks.
    pub read_only: bool,
    /// The Files view: the tree, the open file and its editor.
    pub files: FilesView,
}

/// "Looked at 3 of 9 files", with the bar's fill.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReviewProgressView {
    pub looked: u32,
    pub total: u32,
    /// "Looked at".
    pub label: String,
    /// "3 of 9 files", or "No files" with nothing to look at.
    pub count_label: String,
    /// 0 to 100: how much of the bar is filled.
    pub percent: u32,
}

/// One tab over the review's file list. Only the bases the daemon can read are tabs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewTabView {
    pub label: String,
    /// The base the tab compares against (`ChangesInput::SetBase`).
    pub base: ChangesBaseChoice,
    /// How many files, known only for the tab on screen.
    pub count: Option<u32>,
    pub selected: bool,
}

/// One file in the review's list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewFileView {
    /// The repository's `ChangeGroupView::key`.
    pub key: String,
    pub path: String,
    /// The file's name, without its directory.
    pub name: String,
    pub kind_label: String,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
    pub selected: bool,
    /// The user has looked at this version of the file: the check beside it is drawn.
    pub looked_at: bool,
    /// "Looked at" or "Not looked at", for the check.
    pub check_label: String,
    /// The check can be pressed.
    pub can_mark: bool,
}

/// The files of one directory, in the order git lists them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewDirView {
    /// The directory's path, or "Repository root".
    pub label: String,
    pub files: Vec<ReviewFileView>,
}

/// One repository of the review's list. A thread with several repositories heads each one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewRepositoryView {
    /// The repository's `ChangeGroupView::key`: its actions are that group's.
    pub key: String,
    pub name: String,
    pub branch_label: String,
    pub files_label: String,
    pub additions: u32,
    pub deletions: u32,
    /// Draw the name above the directories (more than one repository).
    pub show_heading: bool,
    pub dirs: Vec<ReviewDirView>,
}

/// The file the review shows: its header and its diff. Only this file's hunks are in the view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewSelectedView {
    pub key: String,
    pub path: String,
    pub original_path: Option<String>,
    pub repository_name: String,
    pub kind_label: String,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
    pub submodule: bool,
    pub hunks: Vec<DiffHunkView>,
    /// "4 of 9".
    pub position_label: String,
    pub can_previous: bool,
    pub can_next: bool,
    pub looked_at: bool,
    /// "Mark looked at", or "Looked at" once it is (pressing it again takes the mark off).
    pub mark_label: String,
    /// The key that does it: "V".
    pub mark_shortcut: String,
    pub can_mark: bool,
    /// The line comment box under the diff.
    pub comment: ReviewCommentView,
    /// The find's matches in the path.
    pub path_find: Vec<FindSpan>,
    /// The find opened this file's diff although files start folded; closing it folds back.
    pub find_opened: bool,
}

/// The comment box under the diff: the line it is about, the text and what adding does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReviewCommentView {
    /// The picked line as the agent will read it: "src/lib.rs:12". None until a line is picked.
    pub target: Option<String>,
    /// The picked line's text.
    pub line_text: Option<String>,
    pub text: String,
    pub placeholder: String,
    /// "Add to message".
    pub submit_label: String,
    pub can_submit: bool,
    /// Why it cannot be added yet.
    pub submit_disabled_reason: Option<String>,
    /// The box is changing a comment already written: draw Cancel (a task's review only).
    pub editing: bool,
}

/// One commit of the Commits list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitRowView {
    pub sha: String,
    /// The first seven characters.
    pub short_sha: String,
    pub subject: String,
    /// When it was committed, in milliseconds since the epoch.
    pub committed_at_ms: i64,
    pub selected: bool,
}

/// The commit the review shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickedCommitView {
    pub sha: String,
    pub short_sha: String,
    pub subject: String,
    pub committed_at_ms: i64,
    /// "2 of 5".
    pub position_label: String,
    /// There is a newer commit before it in the list.
    pub can_previous: bool,
    /// There is an older commit after it in the list.
    pub can_next: bool,
    /// Its diff is being read.
    pub loading: bool,
}

/// The Commits tab: the list, or one commit's diff once picked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitsView {
    /// "Commits on this branch", or "Recent commits on main".
    pub heading: String,
    /// The repository the commits are of, when the thread has several.
    pub repository_name: Option<String>,
    pub loading: bool,
    pub error: Option<String>,
    pub rows: Vec<CommitRowView>,
    /// Why there are no rows.
    pub empty_message: Option<String>,
    pub picked: Option<PickedCommitView>,
}

/// The three-pane review beside the conversation (wide windows).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangesReviewView {
    pub tabs: Vec<ReviewTabView>,
    /// The turn picker beside the tabs: "This turn" and the turns before it that still have a
    /// snapshot, newest first. Empty when no turn has one.
    pub turn_picks: Vec<ChangesBaseOptionView>,
    pub repositories: Vec<ReviewRepositoryView>,
    pub selected: Option<ReviewSelectedView>,
    pub progress: ReviewProgressView,
    /// The Commits tab's list and picked commit; present while it is the base.
    pub commits: Option<CommitsView>,
    /// How diffs are drawn on this device.
    pub options: DiffOptions,
    /// The find bar, while open.
    pub find: Option<BrowserFindView>,
}

/// `paths` grouped by directory, in the order each directory first appears; each directory lists
/// indices into `paths` in their order.
fn by_directory(paths: &[&str]) -> Vec<(String, Vec<usize>)> {
    let mut dirs: Vec<(String, Vec<usize>)> = Vec::new();
    let mut place: HashMap<&str, usize> = HashMap::new();
    for (index, path) in paths.iter().enumerate() {
        let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
        let at = *place.entry(dir).or_insert_with(|| {
            dirs.push((dir.to_owned(), Vec::new()));
            dirs.len() - 1
        });
        dirs[at].1.push(index);
    }
    dirs
}

/// The paths of `files` in the order a review lists them: directory by directory.
pub(crate) fn review_paths(files: &[FileDiff]) -> Vec<String> {
    let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    review_order(&paths)
}

/// `paths` in the order a review lists them.
pub(crate) fn review_order(paths: &[&str]) -> Vec<String> {
    by_directory(paths)
        .into_iter()
        .flat_map(|(_, files)| files)
        .map(|i| paths[i].to_owned())
        .collect()
}

/// A review's file list: `files` of the repository `key` by directory, the one at `shown` selected.
pub(crate) fn review_dirs(
    key: &str,
    files: &[ChangedFileView],
    shown: Option<&str>,
) -> Vec<ReviewDirView> {
    let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    by_directory(&paths)
        .into_iter()
        .map(|(dir, indices)| ReviewDirView {
            label: if dir.is_empty() {
                "Repository root".to_owned()
            } else {
                dir
            },
            files: indices
                .into_iter()
                .map(|i| {
                    let file = &files[i];
                    ReviewFileView {
                        key: key.to_owned(),
                        path: file.path.clone(),
                        name: file
                            .path
                            .rsplit_once('/')
                            .map_or(file.path.as_str(), |(_, name)| name)
                            .to_owned(),
                        kind_label: file.kind_label.clone(),
                        additions: file.additions,
                        deletions: file.deletions,
                        binary: file.binary,
                        selected: shown == Some(file.path.as_str()),
                        looked_at: file.looked_at,
                        check_label: if file.looked_at {
                            "Looked at"
                        } else {
                            "Not looked at"
                        }
                        .to_owned(),
                        can_mark: file.can_mark,
                    }
                })
                .collect(),
        })
        .collect()
}

/// One changed file; its hunks are in the view only while `expanded`.
pub(crate) fn changed_file_view(
    file: &FileDiff,
    expanded: bool,
    can_mark: bool,
) -> ChangedFileView {
    ChangedFileView {
        path: file.path.clone(),
        original_path: file.original_path.clone(),
        kind_label: file_kind_label(file.kind).to_owned(),
        additions: file.additions,
        deletions: file.deletions,
        binary: file.binary,
        submodule: file.submodule,
        expanded,
        has_hunks: !file.hunks.is_empty(),
        hunks: if expanded {
            hunk_views(&file.hunks, None)
        } else {
            Vec::new()
        },
        looked_at: file.looked_at,
        can_mark,
    }
}

/// The hunks of a file as lines with their numbers. `picked` is the (hunk, line) the comment box is
/// about, when it is in this file.
pub(crate) fn hunk_views(hunks: &[DiffHunk], picked: Option<(usize, usize)>) -> Vec<DiffHunkView> {
    hunks
        .iter()
        .enumerate()
        .map(|(h, hunk)| {
            let (mut old, mut new) = (hunk.old_start, hunk.new_start);
            DiffHunkView {
                header: hunk.header.clone(),
                lines: hunk
                    .lines
                    .iter()
                    .enumerate()
                    .map(|(l, line)| {
                        let (old_line, new_line) = match line.kind {
                            DiffLineKind::Context => {
                                let numbers = (Some(old), Some(new));
                                old += 1;
                                new += 1;
                                numbers
                            }
                            DiffLineKind::Added => {
                                let numbers = (None, Some(new));
                                new += 1;
                                numbers
                            }
                            DiffLineKind::Removed => {
                                let numbers = (Some(old), None);
                                old += 1;
                                numbers
                            }
                        };
                        DiffLineView {
                            kind: match line.kind {
                                DiffLineKind::Context => DiffLineKindView::Context,
                                DiffLineKind::Added => DiffLineKindView::Added,
                                DiffLineKind::Removed => DiffLineKindView::Removed,
                            },
                            text: line.text.clone(),
                            no_newline_at_eof: line.no_newline_at_eof,
                            old_line,
                            new_line,
                            picked: picked == Some((h, l)),
                            comments: Vec::new(),
                            find: Vec::new(),
                        }
                    })
                    .collect(),
                guide: None,
            }
        })
        .collect()
}

/// The line a comment is about: where it is in the diff.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CommentLine {
    key: String,
    path: String,
    hunk: usize,
    line: usize,
}

/// The push that waits for the user's yes (plan 01a29438).
#[derive(Debug)]
struct Held {
    push: HeldPush,
    repositories: Vec<PushConfirmation>,
}

/// Which action to repeat with the confirmation.
#[derive(Debug)]
enum HeldPush {
    Group { key: String, action: GroupAction },
    Ship,
}

/// "This push runs local Git hooks": what the daemon would not do without a yes. Nothing is
/// remembered: the next push asks again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushConfirmView {
    /// "This push runs local Git hooks".
    pub title: String,
    /// One per repository: "apex: pre-push".
    pub lines: Vec<String>,
    /// Why it is asked.
    pub note: String,
    /// "Run hooks and push", sent as `ChangesInput::ConfirmPush`.
    pub confirm_label: String,
    /// "Cancel", sent as `ChangesInput::CancelPush`.
    pub cancel_label: String,
}

fn confirm_view(held: &Held) -> PushConfirmView {
    PushConfirmView {
        title: "This push runs local Git hooks".to_owned(),
        lines: held
            .repositories
            .iter()
            .map(|found| format!("{}: {}", found.repository_name, found.hooks.join(", ")))
            .collect(),
        note: "A hook is a script on the daemon's machine. It runs with your account.".to_owned(),
        confirm_label: "Run hooks and push".to_owned(),
        cancel_label: "Cancel".to_owned(),
    }
}

/// The changes panel's model.
#[derive(Debug, Default)]
pub struct ChatChangesModel {
    chat_id: Option<ChatId>,
    online: bool,
    base: ChangesBaseChoice,
    generation: u64,
    loading: bool,
    changes: Option<ChatChanges>,
    error: Option<String>,
    collapsed: BTreeSet<String>,
    open_files: BTreeSet<(String, String)>,
    messages: BTreeMap<String, String>,
    draft: Option<bool>,
    busy: BTreeMap<CheckoutId, GroupAction>,
    shipping: bool,
    results: BTreeMap<String, GroupResultView>,
    /// The push waiting for a yes.
    held: Option<Held>,
    pane: ThreadPane,
    /// The file the review shows, as (group key, path); the first file while unset or gone.
    selected: Option<(String, String)>,
    /// The diff line the comment box is about.
    comment_line: Option<CommentLine>,
    comment_text: String,
    /// The absolute path [`ChangesInput::RevealPath`] asked for, waiting for the changes.
    reveal: Option<String>,
    /// The Commits tab: the list read, the checkout it is of, and what is being read.
    commits: Option<ChatCommits>,
    commits_checkout: Option<CheckoutId>,
    commits_generation: u64,
    commits_loading: bool,
    commits_error: Option<String>,
    /// The commit (full sha) the review shows, and its diff as a one-group changes.
    commit_pick: Option<String>,
    commit_generation: u64,
    commit_loading: bool,
    commit_changes: Option<ChatChanges>,
    /// How diffs are drawn on this device; hiding whitespace is asked of the daemon.
    options: DiffOptions,
    /// Find in diff (⌘F).
    find: ChangesFind,
    /// The Files view's tree, viewer and editor.
    files: ChatFilesModel,
}

/// The first seven characters of a sha.
fn short_sha(sha: &str) -> String {
    sha.chars().take(7).collect()
}

fn group_key(group: &RepoChanges) -> String {
    group
        .checkout_id
        .map_or_else(|| format!("path:{}", group.path), |id| id.to_string())
}

/// What a failed step is called.
fn step_label(step: GitActionStep) -> &'static str {
    match step {
        GitActionStep::Commit => "Commit",
        GitActionStep::Push => "Push",
        GitActionStep::PullRequest => "Pull request",
        GitActionStep::Link => "Link",
    }
}

/// A failed step as a sentence: "Could not push: rejected".
fn step_error(step: GitActionStep, message: &str) -> String {
    let what = match step {
        GitActionStep::Commit => "Could not commit",
        GitActionStep::Push => "Could not push",
        GitActionStep::PullRequest => "Could not open the pull request",
        GitActionStep::Link => "Could not link the other pull requests",
    };
    format!("{what}: {message}")
}

/// What `result` did, as lines and a failure.
fn result_view(result: &RepoActionResult) -> GroupResultView {
    let mut lines = Vec::new();
    if let Some(commit) = &result.committed {
        lines.push(format!("Committed {}: {}", commit.sha, commit.subject));
    }
    if result.pushed {
        lines.push("Pushed".to_owned());
    }
    if let Some(pr) = &result.pull_request {
        lines.push(format!("Pull request: {}", pr_label(&pr.url)));
    }
    if lines.is_empty() && result.error.is_none() {
        lines.push("Nothing to do".to_owned());
    }
    GroupResultView {
        lines,
        error: result
            .error
            .as_ref()
            .map(|e| step_error(e.step, &e.message)),
        failed_step: result.error.as_ref().map(|e| step_label(e.step).to_owned()),
        warnings: result.warnings.clone(),
    }
}

pub(crate) fn file_kind_label(kind: FileChangeKind) -> &'static str {
    match kind {
        FileChangeKind::Added => "Added",
        FileChangeKind::Modified => "Modified",
        FileChangeKind::Deleted => "Deleted",
        FileChangeKind::Renamed => "Renamed",
        FileChangeKind::Copied => "Copied",
        FileChangeKind::TypeChanged => "Type changed",
    }
}

impl ChatChangesModel {
    /// The model of conversation `chat_id` (none for a chat not started yet).
    #[must_use]
    pub fn new(chat_id: Option<ChatId>) -> Self {
        let mut model = Self {
            chat_id,
            ..Self::default()
        };
        model.files.set_chat(chat_id);
        model
    }

    /// Take the device's diff display options. Hiding whitespace changes what the daemon sends,
    /// so a change to it reads the changes (and the commit on show) again.
    pub(crate) fn set_options(&mut self, options: DiffOptions) -> Vec<Effect> {
        let refetch = options.hide_whitespace != self.options.hide_whitespace;
        self.options = options;
        let mut effects = Vec::new();
        if refetch && self.changes.is_some() {
            effects.extend(self.load());
        }
        if refetch {
            effects.extend(self.reload_commit());
        }
        effects
    }

    /// Read the commit on show again.
    fn reload_commit(&mut self) -> Vec<Effect> {
        let (Some(chat_id), Some(checkout_id), Some(sha)) = (
            self.chat_id.filter(|_| self.online),
            self.commits_checkout,
            self.commit_pick.clone(),
        ) else {
            return Vec::new();
        };
        self.commit_loading = true;
        self.commit_generation += 1;
        vec![Effect::LoadChatCommit {
            chat_id,
            checkout_id,
            sha,
            ignore_whitespace: self.options.hide_whitespace,
            generation: self.commit_generation,
        }]
    }

    /// The chat started: it is this chat's now.
    pub(crate) fn set_chat(&mut self, chat_id: ChatId) {
        if self.chat_id.is_none() {
            self.chat_id = Some(chat_id);
            self.files.set_chat(Some(chat_id));
        }
    }

    /// Whether a turn of the thread runs: the Files view cannot save meanwhile.
    pub(crate) const fn set_turn_running(&mut self, running: bool) {
        self.files.set_turn_running(running);
    }

    /// The device's "Show ignored files": the tree is read again when it changes.
    pub(crate) fn set_show_ignored(&mut self, show: bool) -> Vec<Effect> {
        if self.pane.shows_files() {
            self.files.set_show_ignored(show)
        } else {
            // Not on show: the next opening reads the tree with the new choice.
            let _ = self.files.set_show_ignored(show);
            Vec::new()
        }
    }

    /// Whether `path` of `checkout` has a change in the changes read.
    fn has_change(&self, checkout: ot_client::domain::CheckoutId, path: &str) -> bool {
        self.changes
            .iter()
            .flat_map(|c| &c.groups)
            .filter(|g| g.checkout_id == Some(checkout))
            .any(|g| g.diff.files.iter().any(|f| f.path == path))
    }

    /// What the thread shows: the app keeps it per thread.
    #[must_use]
    pub const fn pane(&self) -> ThreadPane {
        self.pane
    }

    /// Show `pane` again, as the thread was left (a thread not started has only the chat).
    pub(crate) const fn restore_pane(&mut self, pane: ThreadPane) {
        if self.chat_id.is_some() {
            self.pane = pane;
        }
    }

    /// The changes show.
    const fn open(&self) -> bool {
        self.pane.shows_changes()
    }

    /// Open the changes, keeping a split: a split with the browser beside the chat shows the
    /// changes there instead.
    const fn show(&mut self) {
        self.pane = match self.pane {
            ThreadPane::Chat | ThreadPane::Browser | ThreadPane::Files | ThreadPane::Devices => {
                ThreadPane::Changes
            }
            ThreadPane::Split { .. } => SidePane::Changes.split(),
            ThreadPane::Changes => ThreadPane::Changes,
        };
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        self.files.set_online(online);
        if !online {
            self.loading = false;
            self.busy.clear();
            self.shipping = false;
            self.reveal = None;
        }
    }

    fn load(&mut self) -> Vec<Effect> {
        let Some(chat_id) = self.chat_id.filter(|_| self.online) else {
            return Vec::new();
        };
        self.generation += 1;
        self.loading = true;
        vec![Effect::LoadChatChanges {
            chat_id,
            base: self.base.wire(),
            ignore_whitespace: self.options.hide_whitespace,
            generation: self.generation,
        }]
    }

    /// The chat's turns that still have a snapshot, newest first.
    fn snapshot_turns(&self) -> Vec<String> {
        self.changes
            .iter()
            .flat_map(|c| &c.snapshot_turns)
            .map(ToString::to_string)
            .collect()
    }

    /// Whether the turn `turn_id` can be diffed: its snapshot is still kept.
    /// A turn that edited files finished in the thread on screen: show its changes split with the
    /// chat, on that turn's base. Only from the chat alone; nothing here takes the keyboard.
    pub(crate) fn auto_open_turn(&mut self, turn_id: String) -> Vec<Effect> {
        if self.chat_id.is_none() || self.pane != ThreadPane::Chat {
            return Vec::new();
        }
        self.base = ChangesBaseChoice::Turn { turn_id };
        self.comment_line = None;
        self.selected = None;
        self.close_commit();
        self.reveal = None;
        self.pane = SidePane::Changes.split();
        self.load()
    }

    #[cfg(test)]
    pub(crate) fn base_choice(&self) -> ChangesBaseChoice {
        self.base.clone()
    }

    pub(crate) fn has_snapshot(&self, turn_id: &str) -> bool {
        self.changes
            .iter()
            .flat_map(|c| &c.snapshot_turns)
            .any(|id| id.to_string() == turn_id)
    }

    /// A turn's name in the base switch: "This turn" for the newest with a snapshot, else
    /// "Turn N" from its position in the chat (`seq_of`).
    fn turn_label(&self, turn_id: &str, seq_of: &dyn Fn(&str) -> Option<i64>) -> String {
        if self
            .snapshot_turns()
            .first()
            .is_some_and(|id| id == turn_id)
        {
            "This turn".to_owned()
        } else {
            seq_of(turn_id).map_or_else(|| "Earlier turn".to_owned(), |seq| format!("Turn {seq}"))
        }
    }

    /// The changes the review shows: the commit picked in the Commits tab, else what was read.
    fn shown(&self) -> Option<&ChatChanges> {
        if self.base == ChangesBaseChoice::Commits {
            self.commit_changes.as_ref()
        } else {
            self.changes.as_ref()
        }
    }

    /// The checkout the Commits tab lists: the first repository git could read.
    fn commits_target(&self) -> Option<&RepoChanges> {
        self.changes
            .iter()
            .flat_map(|c| &c.groups)
            .find(|g| g.checkout_id.is_some() && g.error.is_none() && !g.is_submodule)
    }

    fn load_commits(&mut self) -> Vec<Effect> {
        let Some(chat_id) = self.chat_id.filter(|_| self.online) else {
            return Vec::new();
        };
        let Some(checkout_id) = self.commits_target().and_then(|g| g.checkout_id) else {
            return Vec::new();
        };
        if self.commits_checkout != Some(checkout_id) {
            self.commits = None;
            self.commit_pick = None;
            self.commit_changes = None;
        }
        self.commits_checkout = Some(checkout_id);
        self.commits_generation += 1;
        self.commits_loading = true;
        vec![Effect::LoadChatCommits {
            chat_id,
            checkout_id,
            generation: self.commits_generation,
        }]
    }

    /// Show the commit `sha` of the list: read its diff.
    fn pick_commit(&mut self, sha: &str) -> Vec<Effect> {
        let (Some(chat_id), Some(checkout_id)) =
            (self.chat_id.filter(|_| self.online), self.commits_checkout)
        else {
            return Vec::new();
        };
        if !self
            .commits
            .iter()
            .flat_map(|c| &c.commits)
            .any(|c| c.sha == sha)
        {
            return Vec::new();
        }
        self.commit_pick = Some(sha.to_owned());
        self.commit_changes = None;
        self.commit_loading = true;
        self.commit_generation += 1;
        self.selected = None;
        self.comment_line = None;
        vec![Effect::LoadChatCommit {
            chat_id,
            checkout_id,
            sha: sha.to_owned(),
            ignore_whitespace: self.options.hide_whitespace,
            generation: self.commit_generation,
        }]
    }

    fn close_commit(&mut self) {
        self.commit_pick = None;
        self.commit_changes = None;
        self.commit_loading = false;
        self.selected = None;
        self.comment_line = None;
    }

    /// The commit's diff as the one group the review draws.
    fn commit_group(&self, diff: ot_client::RepoDiff) -> Option<ChatChanges> {
        let mut group = self
            .changes
            .iter()
            .flat_map(|c| &c.groups)
            .find(|g| g.checkout_id.is_some() && g.checkout_id == self.commits_checkout)?
            .clone();
        group.diff = diff;
        group.ahead = 0;
        group.behind = 0;
        group.pull_request = None;
        group.error = None;
        Some(ChatChanges {
            groups: vec![group],
            snapshot_turns: Vec::new(),
        })
    }

    /// The short sha of the commit the review shows, in the Commits tab.
    fn picked_short(&self) -> Option<String> {
        if self.base != ChangesBaseChoice::Commits {
            return None;
        }
        self.commit_pick.as_ref().map(|sha| short_sha(sha))
    }

    fn commits_view(&self) -> CommitsView {
        let list = self.commits.as_ref();
        let rows: Vec<CommitRowView> = list
            .iter()
            .flat_map(|c| &c.commits)
            .map(|commit| CommitRowView {
                sha: commit.sha.clone(),
                short_sha: short_sha(&commit.sha),
                subject: commit.subject.clone(),
                committed_at_ms: commit.committed_at.saturating_mul(1000),
                selected: self.commit_pick.as_deref() == Some(commit.sha.as_str()),
            })
            .collect();
        let at = self
            .commit_pick
            .as_ref()
            .and_then(|sha| rows.iter().position(|r| r.sha == *sha));
        let picked = at.map(|at| {
            let row = &rows[at];
            PickedCommitView {
                sha: row.sha.clone(),
                short_sha: row.short_sha.clone(),
                subject: row.subject.clone(),
                committed_at_ms: row.committed_at_ms,
                position_label: format!("{} of {}", at + 1, rows.len()),
                can_previous: at > 0,
                can_next: at + 1 < rows.len(),
                loading: self.commit_loading,
            }
        });
        let several = self.changes.as_ref().is_some_and(|c| {
            c.groups
                .iter()
                .filter(|g| g.checkout_id.is_some() && !g.is_submodule)
                .count()
                > 1
        });
        CommitsView {
            heading: match list {
                Some(c) if c.scope == CommitsScope::Branch => "Commits on this branch".to_owned(),
                Some(c) => format!("Recent commits on {}", c.default_branch),
                None => "Commits".to_owned(),
            },
            repository_name: self
                .commits_target()
                .filter(|_| several)
                .map(|g| g.name.clone()),
            loading: self.commits_loading,
            error: self.commits_error.clone(),
            empty_message: (rows.is_empty()
                && !self.commits_loading
                && self.commits_error.is_none())
            .then(|| {
                if list.is_some() {
                    "No commits".to_owned()
                } else {
                    "Loading commits…".to_owned()
                }
            }),
            rows,
            picked,
        }
    }

    fn group(&self, key: &str) -> Option<&RepoChanges> {
        self.shown()?.groups.iter().find(|g| group_key(g) == key)
    }

    fn name_of(&self, checkout_id: CheckoutId) -> String {
        self.changes
            .iter()
            .flat_map(|c| &c.groups)
            .find(|g| g.checkout_id == Some(checkout_id))
            .map_or_else(|| "the repository".to_owned(), |g| g.name.clone())
    }

    fn working(&self) -> bool {
        self.shipping || !self.busy.is_empty()
    }

    pub(crate) fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened => self.load(),
            Event::TurnSettled => {
                let mut effects = self.load();
                if self.pane.shows_files() {
                    effects.extend(self.files.turn_settled());
                }
                effects
            }
            Event::Files(event) => {
                let mut effects = self.files.update(event);
                if self.files.take_saved() {
                    // The file on disk changed: so did the changes.
                    effects.extend(self.load());
                }
                effects
            }
            Event::Input(input) => self.input(input),
            Event::Loaded {
                generation,
                outcome,
            } => {
                if generation != self.generation {
                    return Vec::new();
                }
                self.loading = false;
                let reveal = self.reveal.take();
                match outcome {
                    Ok(changes) => {
                        self.error = None;
                        self.changes = Some(changes);
                        let roots = self.files_roots();
                        self.files.set_roots(roots);
                        let mut effects =
                            reveal.map_or_else(Vec::new, |path| self.reveal_path(&path));
                        if self.pane.shows_files() {
                            effects.extend(self.files.opened());
                        }
                        if self.base == ChangesBaseChoice::Commits {
                            effects.extend(self.load_commits());
                        }
                        effects
                    }
                    Err(failure) => {
                        self.error = failure.display();
                        reveal.map_or_else(Vec::new, |_| {
                            Toast::action_failed("Could not open the diff", &failure)
                        })
                    }
                }
            }
            Event::ActionDone {
                checkout_id,
                action,
                outcome,
            } => self.action_done(checkout_id, action, outcome),
            Event::ShipDone { outcome } => self.ship_done(outcome),
            Event::CommitsLoaded {
                generation,
                outcome,
            } => {
                if generation != self.commits_generation {
                    return Vec::new();
                }
                self.commits_loading = false;
                match outcome {
                    Ok(commits) => {
                        self.commits_error = None;
                        let kept = self
                            .commit_pick
                            .as_ref()
                            .is_none_or(|pick| commits.commits.iter().any(|c| c.sha == *pick));
                        self.commits = Some(commits);
                        if !kept {
                            self.close_commit();
                        }
                    }
                    Err(failure) => self.commits_error = failure.display(),
                }
                Vec::new()
            }
            Event::CommitLoaded {
                generation,
                sha,
                outcome,
            } => {
                if generation != self.commit_generation
                    || self.commit_pick.as_deref() != Some(sha.as_str())
                {
                    return Vec::new();
                }
                self.commit_loading = false;
                match outcome {
                    Ok(diff) => {
                        self.commit_changes = self.commit_group(diff);
                        Vec::new()
                    }
                    Err(failure) => {
                        self.close_commit();
                        Toast::action_failed("Could not read the commit", &failure)
                    }
                }
            }
            Event::MarkDone { outcome } => match outcome {
                Ok(()) => Vec::new(),
                Err(failure) => {
                    // The mark shown never reached the daemon: read what it holds.
                    let mut effects = Toast::action_failed("Could not save the mark", &failure);
                    effects.extend(self.load());
                    effects
                }
            },
        }
    }

    /// The checkouts the Files view lists: the thread's repositories, not their submodules.
    fn files_roots(&self) -> Vec<FilesRoot> {
        self.changes
            .iter()
            .flat_map(|c| &c.groups)
            .filter(|g| !g.is_submodule)
            .filter_map(|g| {
                Some(FilesRoot {
                    checkout_id: g.checkout_id?,
                    name: g.name.clone(),
                    path: g.path.clone(),
                })
            })
            .collect()
    }

    /// Show `pane`, unless the Files view holds unsaved edits: it asks first, and the answer
    /// (`FilesInput::ConfirmDiscard`) comes back here.
    fn move_to(&mut self, pane: ThreadPane) -> Vec<Effect> {
        let leaving = self.pane.shows_files() && !pane.shows_files();
        if leaving && !self.files.allow_leaving(pane) {
            return Vec::new();
        }
        let entering = !self.pane.shows_files() && pane.shows_files();
        self.pane = pane;
        if entering {
            self.files.turn_settled()
        } else {
            Vec::new()
        }
    }

    /// Show the Files view (keeping a split) and read its tree.
    fn show_files(&mut self) -> Vec<Effect> {
        if self.chat_id.is_none() {
            return Vec::new();
        }
        let was = self.pane.shows_files();
        self.pane = match self.pane {
            ThreadPane::Split { .. } => SidePane::Files.split(),
            _ => ThreadPane::Files,
        };
        if was {
            Vec::new()
        } else {
            self.files.turn_settled()
        }
    }

    /// The repositories the changes list, by their working tree's path.
    pub(crate) fn roots(&self) -> impl Iterator<Item = (&str, &str)> {
        self.changes
            .iter()
            .flat_map(|c| &c.groups)
            .map(|g| (g.path.as_str(), g.name.as_str()))
    }

    /// Reveal the file at the absolute `path` in the changes read, or say why there is none.
    fn reveal_path(&mut self, path: &str) -> Vec<Effect> {
        let groups = self.changes.as_ref().map_or(&[][..], |c| &c.groups);
        let found = step_diff::locate(path, groups.iter().map(|g| g.path.as_str()))
            .map(|(index, relative)| (&groups[index], relative));
        let Some((group, relative)) = found else {
            return vec![Effect::Toast(
                Toast::info(format!("No change in {path}"))
                    .with_body("It is not in a repository the changes list."),
            )];
        };
        if let Some(error) = &group.error {
            return vec![Effect::Toast(Toast::error(
                format!("Could not read the changes of {}", group.name),
                error,
            ))];
        }
        // A file renamed since the edit is listed where it went.
        let file = group
            .diff
            .files
            .iter()
            .find(|f| f.path == relative)
            .or_else(|| {
                group
                    .diff
                    .files
                    .iter()
                    .find(|f| f.original_path.as_deref() == Some(relative.as_str()))
            });
        let Some(file) = file else {
            let why = match self.base {
                ChangesBaseChoice::MergeBase => {
                    "It was reverted, or its change is already in the default branch."
                }
                ChangesBaseChoice::Head => {
                    "It was reverted or committed. Compare the whole branch to see commits."
                }
                ChangesBaseChoice::Turn { .. } => "That turn left it as it found it.",
                ChangesBaseChoice::Commits => "It was reverted, or committed on another branch.",
            };
            return vec![Effect::Toast(
                Toast::info(format!("No change left in {relative}")).with_body(why),
            )];
        };
        let (key, path) = (group_key(group), file.path.clone());
        self.input(ChangesInput::Reveal { key, path })
    }

    /// Whether `file` of `group` can be marked: the group is a checkout git could read, the file
    /// has the fingerprint a mark is made at, and the daemon is reachable.
    fn markable(&self, group: &RepoChanges, file: &FileDiff) -> bool {
        self.base != ChangesBaseChoice::Commits
            && self.online
            && group.checkout_id.is_some()
            && group.error.is_none()
            && !file.fingerprint.is_empty()
    }

    /// Mark the file looked at, or take its mark off, and tell the daemon.
    fn toggle_looked_at(&mut self, key: &str, path: &str) -> Vec<Effect> {
        let Some(chat_id) = self.chat_id else {
            return Vec::new();
        };
        let Some(group) = self.group(key) else {
            return Vec::new();
        };
        let (Some(checkout_id), Some(file)) = (
            group.checkout_id,
            group.diff.files.iter().find(|f| f.path == path),
        ) else {
            return Vec::new();
        };
        if !self.markable(group, file) {
            return Vec::new();
        }
        let looked = !file.looked_at;
        let (path, fingerprint) = (file.path.clone(), file.fingerprint.clone());
        if let Some(file) = self
            .changes
            .as_mut()
            .and_then(|c| c.groups.iter_mut().find(|g| group_key(g) == key))
            .and_then(|g| g.diff.files.iter_mut().find(|f| f.path == path))
        {
            file.looked_at = looked;
        }
        vec![if looked {
            Effect::MarkChatFile {
                chat_id,
                checkout_id,
                path,
                fingerprint,
            }
        } else {
            Effect::UnmarkChatFile {
                chat_id,
                checkout_id,
                path,
            }
        }]
    }

    /// How many of the files that can be marked have been looked at.
    fn progress(&self) -> ReviewProgressView {
        let (mut looked, mut total) = (0_u32, 0_u32);
        for group in self.shown().iter().flat_map(|c| &c.groups) {
            if self.base == ChangesBaseChoice::Commits {
                break;
            }
            if group.checkout_id.is_none() || group.error.is_some() {
                continue;
            }
            for file in &group.diff.files {
                total += 1;
                looked += u32::from(file.looked_at);
            }
        }
        ReviewProgressView {
            looked,
            total,
            label: "Looked at".to_owned(),
            count_label: if total == 0 {
                "No files".to_owned()
            } else {
                format!("{looked} of {}", count_of(total, "file", "files"))
            },
            percent: (looked * 100).checked_div(total).unwrap_or(0),
        }
    }

    /// The (hunk, line) of the picked comment line when it is in the file (`key`, `path`).
    fn picked_in(&self, key: &str, path: &str) -> Option<(usize, usize)> {
        self.comment_line
            .as_ref()
            .filter(|c| c.key == key && c.path == path)
            .map(|c| (c.hunk, c.line))
    }

    /// The picked line with its file, as the comment block quotes it: (path, number, removed,
    /// repository when several, the line's text).
    fn comment_target(&self) -> Option<(String, u32, bool, Option<String>, String)> {
        let pick = self.comment_line.as_ref()?;
        let group = self.group(&pick.key)?;
        let file = group.diff.files.iter().find(|f| f.path == pick.path)?;
        let hunk = file.hunks.get(pick.hunk)?;
        let line = hunk.lines.get(pick.line)?;
        let views = hunk_views(&file.hunks, None);
        let view = views.get(pick.hunk)?.lines.get(pick.line)?;
        let removed = line.kind == DiffLineKind::Removed;
        let number = if removed {
            view.old_line
        } else {
            view.new_line
        }?;
        let several = self.changes.as_ref().is_some_and(|c| c.groups.len() > 1);
        Some((
            file.path.clone(),
            number,
            removed,
            several.then(|| group.name.clone()),
            line.text.clone(),
        ))
    }

    /// A full-width Changes view gives way to the chat.
    pub(crate) fn show_chat(&mut self) {
        if matches!(self.pane, ThreadPane::Changes | ThreadPane::Files) {
            self.pane = ThreadPane::Chat;
        }
    }

    /// The comment as a chip for the message, once there is a picked line and a text; the box is
    /// empty and the line let go. None while it cannot be added.
    pub fn take_comment(&mut self) -> Option<ReviewNote> {
        let (path, line, removed, repository, text) = self.comment_target()?;
        let note = ReviewNote {
            path,
            line,
            removed,
            repository,
            line_text: text,
            comment: std::mem::take(&mut self.comment_text),
            commit: self.picked_short(),
            end_line: None,
            in_file: false,
        };
        self.comment_line = None;
        // The question is asked in the chat.
        self.show_chat();
        Some(note)
    }

    /// The picked lines of the open file for a chip on the message, as a comment (`comment`: the
    /// box must hold one) or a quote. The pick is let go and the chat comes back.
    pub fn take_file_note(&mut self, comment: bool) -> Option<chat_files::FileSelection> {
        let selection = self.files.take_selection(comment)?;
        self.show_chat();
        Some(selection)
    }

    fn comment_view(&self, key: &str, path: &str) -> ReviewCommentView {
        let target = self
            .comment_target()
            .filter(|_| self.picked_in(key, path).is_some());
        ReviewCommentView {
            target: target
                .as_ref()
                .map(|(path, line, ..)| format!("{path}:{line}")),
            line_text: target.as_ref().map(|(.., text)| text.clone()),
            text: self.comment_text.clone(),
            placeholder: "What to ask about it (optional)".to_owned(),
            submit_label: "Ask about this line".to_owned(),
            can_submit: target.is_some(),
            submit_disabled_reason: target
                .is_none()
                .then(|| "Pick a line number in the diff first".to_owned()),
            editing: false,
        }
    }

    fn action_done(
        &mut self,
        checkout_id: CheckoutId,
        action: GroupAction,
        outcome: Result<RepoActionResult, ClientFailure>,
    ) -> Vec<Effect> {
        self.busy.remove(&checkout_id);
        let name = self.name_of(checkout_id);
        let key = checkout_id.to_string();
        let result = match outcome {
            Ok(result) => result,
            Err(failure) => {
                let title = match action {
                    GroupAction::Commit => format!("Could not commit in {name}"),
                    GroupAction::Push => format!("Could not push {name}"),
                    GroupAction::PullRequest => {
                        format!("Could not open the pull request in {name}")
                    }
                };
                return Toast::action_failed(title, &failure);
            }
        };
        if let Some(asked) = result.needs_confirmation {
            self.held = Some(Held {
                push: HeldPush::Group { key, action },
                repositories: vec![*asked],
            });
            return Vec::new();
        }
        let view = result_view(&result);
        self.results.insert(key.clone(), view);
        if action == GroupAction::Commit && result.error.is_none() {
            self.messages.remove(&key);
        }
        let mut effects = vec![Effect::Toast(self.action_toast(&name, action, &result))];
        effects.extend(self.load());
        effects
    }

    fn action_toast(&self, name: &str, action: GroupAction, result: &RepoActionResult) -> Toast {
        let key = format!("changes-{}", result.checkout_id);
        if let Some(error) = &result.error {
            let title = match error.step {
                GitActionStep::Commit => format!("Could not commit in {name}"),
                GitActionStep::Push => format!("Could not push {name}"),
                GitActionStep::PullRequest => format!("Could not open the pull request in {name}"),
                GitActionStep::Link => format!("Could not link the pull requests of {name}"),
            };
            return Toast::error(title, error.message.clone()).with_key(key);
        }
        match action {
            GroupAction::Commit => match &result.committed {
                Some(commit) => {
                    Toast::success(format!("Committed in {name}")).with_body(commit.subject.clone())
                }
                None => Toast::info(format!("Nothing to commit in {name}")),
            },
            GroupAction::Push => {
                if result.pushed {
                    Toast::success(format!("Pushed {name}"))
                } else {
                    Toast::info(format!("{name} is up to date"))
                }
            }
            GroupAction::PullRequest => match &result.pull_request {
                Some(pr) => pull_request_toast(pr.url.clone()),
                None => Toast::info(format!("No pull request opened in {name}")),
            },
        }
        .with_key(key)
    }

    fn ship_done(&mut self, outcome: Result<Vec<RepoActionResult>, ClientFailure>) -> Vec<Effect> {
        self.shipping = false;
        let results = match outcome {
            Ok(results) => results,
            Err(failure) => return Toast::action_failed("Could not ship the changes", &failure),
        };
        let (held, results): (Vec<_>, Vec<_>) = results
            .into_iter()
            .partition(|result| result.needs_confirmation.is_some());
        if !held.is_empty() {
            self.held = Some(Held {
                push: HeldPush::Ship,
                repositories: held
                    .into_iter()
                    .filter_map(|result| result.needs_confirmation.map(|asked| *asked))
                    .collect(),
            });
            // Nothing else was done, unless a hook appeared while shipping.
            if results.is_empty() {
                return Vec::new();
            }
        }
        for result in &results {
            self.results
                .insert(result.checkout_id.to_string(), result_view(result));
            if result.error.is_none() {
                self.messages.remove(&result.checkout_id.to_string());
            }
        }
        let toast = self.ship_toast(&results);
        let mut effects = vec![Effect::Toast(toast)];
        effects.extend(self.load());
        effects
    }

    fn ship_toast(&self, results: &[RepoActionResult]) -> Toast {
        let total = u32::try_from(results.len()).unwrap_or(u32::MAX);
        if total == 0 {
            return Toast::info("Nothing to ship").with_key("changes-ship");
        }
        let failed: Vec<String> = results
            .iter()
            .filter_map(|r| {
                r.error.as_ref().map(|e| {
                    format!(
                        "{}: {}",
                        self.name_of(r.checkout_id),
                        step_error(e.step, &e.message)
                    )
                })
            })
            .collect();
        let links: Vec<String> = results
            .iter()
            .filter_map(|r| r.pull_request.as_ref().map(|pr| pr.url.clone()))
            .collect();
        let opened = u32::try_from(links.len()).unwrap_or(u32::MAX);
        let ok = total - u32::try_from(failed.len()).unwrap_or(u32::MAX);
        let with_links = |toast: Toast| match links.first() {
            Some(first) => {
                let toast = toast.with_action(
                    if opened == 1 {
                        "Open PR"
                    } else {
                        "Open first PR"
                    },
                    ToastAction::OpenUrl { url: first.clone() },
                    true,
                );
                toast.with_action(
                    if opened == 1 {
                        "Copy link"
                    } else {
                        "Copy links"
                    },
                    ToastAction::Copy {
                        text: links.join("\n"),
                    },
                    false,
                )
            }
            None => toast,
        };
        let labels = links
            .iter()
            .map(|url| pr_label(url))
            .collect::<Vec<_>>()
            .join(", ");
        let toast = if failed.is_empty() {
            let mut toast = Toast::success(format!(
                "Shipped {}",
                count_of(total, "repository", "repositories")
            ));
            if !labels.is_empty() {
                toast = toast.with_body(labels);
            }
            with_links(toast)
        } else if ok == 0 {
            Toast::error("Could not ship the changes", failed.join("\n"))
        } else {
            let toast = Toast::warning(format!("Shipped {ok} of {total} repositories"))
                .with_body(failed.join("\n"));
            // One button for the links, one for the failures (both fit).
            if let Some(first) = links.first() {
                toast
                    .with_action("Open PR", ToastAction::OpenUrl { url: first.clone() }, true)
                    .with_action(
                        "Copy",
                        ToastAction::Copy {
                            text: failed.join("\n"),
                        },
                        false,
                    )
            } else {
                toast.with_action(
                    "Copy",
                    ToastAction::Copy {
                        text: failed.join("\n"),
                    },
                    false,
                )
            }
        };
        toast.with_key("changes-ship")
    }

    /// Why an action on `group` is not possible now, when it is not.
    fn blocked(&self, group: &RepoChanges) -> Option<String> {
        if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.base == ChangesBaseChoice::Commits {
            Some("A commit is read only".to_owned())
        } else if self.working() {
            Some("Working…".to_owned())
        } else if group.checkout_id.is_none() {
            Some("This submodule is not a registered checkout".to_owned())
        } else if group.error.is_some() {
            Some("Git could not read this repository".to_owned())
        } else {
            None
        }
    }

    fn commit_block(&self, group: &RepoChanges) -> Option<String> {
        self.blocked(group).or_else(|| {
            group
                .diff
                .files
                .is_empty()
                .then(|| "Nothing to commit".to_owned())
        })
    }

    fn push_block(&self, group: &RepoChanges) -> Option<String> {
        self.blocked(group).or_else(|| {
            if group.branch.is_none() {
                Some("Check out a branch first".to_owned())
            } else if group.ahead == 0 && group.upstream.is_some() {
                Some("Nothing to push".to_owned())
            } else {
                None
            }
        })
    }

    fn pull_request_block(&self, group: &RepoChanges) -> Option<String> {
        self.blocked(group).or_else(|| {
            if group.branch.is_none() {
                Some("Check out a branch first".to_owned())
            } else if group.pull_request.is_some() {
                Some("A pull request is already open".to_owned())
            } else {
                None
            }
        })
    }

    fn input(&mut self, input: ChangesInput) -> Vec<Effect> {
        let mut find = std::mem::take(&mut self.find);
        let handled = find.handle(&input, &|query| self.find_in(query));
        self.find = find;
        if let Some(show) = handled {
            if let Some(entry) = show {
                self.selected = Some(entry);
            }
            return Vec::new();
        }
        match input {
            ChangesInput::Refresh => self.load(),
            // Taken by the find above.
            ChangesInput::OpenFind
            | ChangesInput::SetFindQuery { .. }
            | ChangesInput::FindNext
            | ChangesInput::FindPrevious
            | ChangesInput::CloseFind => Vec::new(),
            ChangesInput::SetBase { base } => {
                if self.base == base {
                    return Vec::new();
                }
                self.base = base;
                self.comment_line = None;
                self.selected = None;
                if self.base != ChangesBaseChoice::Commits {
                    self.close_commit();
                }
                self.load()
            }
            ChangesInput::PickCommit { sha } => self.pick_commit(&sha),
            ChangesInput::CloseCommit => {
                self.close_commit();
                Vec::new()
            }
            ChangesInput::StepCommit { direction } => {
                let list: Vec<&str> = self
                    .commits
                    .iter()
                    .flat_map(|c| &c.commits)
                    .map(|c| c.sha.as_str())
                    .collect();
                let at = self
                    .commit_pick
                    .as_deref()
                    .and_then(|pick| list.iter().position(|sha| *sha == pick));
                let to = match (at, direction) {
                    (Some(at), StepDirection::Next) => at.checked_add(1),
                    (Some(at), StepDirection::Previous) => at.checked_sub(1),
                    (None, StepDirection::Next) => Some(0),
                    (None, StepDirection::Previous) => None,
                };
                let Some(sha) = to.and_then(|to| list.get(to)).map(|sha| (*sha).to_owned()) else {
                    return Vec::new();
                };
                if self.base != ChangesBaseChoice::Commits {
                    return Vec::new();
                }
                self.pick_commit(&sha)
            }
            ChangesInput::ToggleGroup { key } => {
                if !self.collapsed.remove(&key) {
                    self.collapsed.insert(key);
                }
                Vec::new()
            }
            ChangesInput::ToggleFile { key, path } => {
                let entry = (key, path);
                if !self.open_files.remove(&entry) {
                    self.open_files.insert(entry);
                }
                Vec::new()
            }
            ChangesInput::SetOpen { open } => {
                self.reveal = None;
                if !open {
                    // Closing the changes leaves a browser where it is.
                    if self.open() {
                        return self.move_to(ThreadPane::Chat);
                    }
                } else if self.chat_id.is_some() {
                    self.show();
                }
                Vec::new()
            }
            ChangesInput::SetPane { pane } => {
                self.reveal = None;
                let pane = if self.chat_id.is_some() {
                    pane
                } else {
                    ThreadPane::Chat
                };
                self.move_to(pane)
            }
            ChangesInput::Files { input } => {
                let confirmed = matches!(input, FilesInput::ConfirmDiscard);
                let mut effects = match input {
                    // Opening a file by a link, or from a thread not showing it, shows the view.
                    input @ (FilesInput::OpenPath { .. } | FilesInput::OpenFile { .. }) => {
                        let mut effects = self.show_files();
                        effects.extend(self.files.input(input));
                        effects
                    }
                    input => self.files.input(input),
                };
                if confirmed && let Some(pane) = self.files.take_confirmed_pane() {
                    effects.extend(self.move_to(pane));
                }
                if self.files.take_saved() {
                    effects.extend(self.load());
                }
                effects
            }
            ChangesInput::OpenFile { key, path } => {
                let Some(checkout) = self
                    .changes
                    .iter()
                    .flat_map(|c| &c.groups)
                    .find(|g| group_key(g) == key)
                    .and_then(|g| g.checkout_id)
                else {
                    return Vec::new();
                };
                let mut effects = self.show_files();
                effects.extend(self.files.input(FilesInput::OpenFile {
                    checkout: checkout.to_string(),
                    path,
                }));
                effects
            }
            ChangesInput::OpenFileDiff => {
                let Some((checkout, path)) = self
                    .files
                    .open_file()
                    .map(|(checkout, path)| (checkout, path.to_owned()))
                else {
                    return Vec::new();
                };
                let Some(key) = self
                    .changes
                    .iter()
                    .flat_map(|c| &c.groups)
                    .find(|g| g.checkout_id == Some(checkout))
                    .map(group_key)
                else {
                    return Vec::new();
                };
                if !self.has_change(checkout, &path) {
                    return Vec::new();
                }
                if !self.files.allow_leaving(SidePane::Changes.alone()) {
                    return Vec::new();
                }
                if self.base == ChangesBaseChoice::Commits {
                    self.base = ChangesBaseChoice::MergeBase;
                    self.close_commit();
                }
                self.input(ChangesInput::Reveal { key, path })
            }
            ChangesInput::Reveal { key, path } => {
                if self.chat_id.is_none() {
                    return Vec::new();
                }
                self.show();
                if self.base == ChangesBaseChoice::Commits {
                    self.base = ChangesBaseChoice::MergeBase;
                    self.close_commit();
                }
                self.collapsed.remove(&key);
                self.open_files.insert((key.clone(), path.clone()));
                self.selected = Some((key, path));
                Vec::new()
            }
            ChangesInput::RevealPath { path, turn_id } => {
                if let Some(turn_id) = turn_id {
                    self.base = ChangesBaseChoice::Turn { turn_id };
                    self.close_commit();
                } else if self.base == ChangesBaseChoice::Commits {
                    self.base = ChangesBaseChoice::MergeBase;
                    self.close_commit();
                }
                if self.online {
                    self.reveal = Some(path);
                    self.load()
                } else if self.changes.is_some() {
                    self.reveal_path(&path)
                } else {
                    vec![Effect::Toast(
                        Toast::warning("Could not open the diff").with_body(OFFLINE_REASON),
                    )]
                }
            }
            ChangesInput::SelectFile { key, path } => {
                self.selected = Some((key, path));
                Vec::new()
            }
            ChangesInput::StepFile { direction } => {
                if !self.open() {
                    return Vec::new();
                }
                let order = self.review_order();
                let at = self
                    .selection(&order)
                    .and_then(|sel| order.iter().position(|e| *e == sel));
                let to = match (at, direction) {
                    (Some(at), StepDirection::Next) => at.checked_add(1),
                    (Some(at), StepDirection::Previous) => at.checked_sub(1),
                    (None, _) => None,
                };
                if let Some(entry) = to.and_then(|to| order.get(to)) {
                    self.selected = Some(entry.clone());
                }
                Vec::new()
            }
            ChangesInput::SetCommitMessage { key, text } => {
                if text.is_empty() {
                    self.messages.remove(&key);
                } else {
                    self.messages.insert(key, text);
                }
                Vec::new()
            }
            ChangesInput::SetDraft { draft } => {
                self.draft = Some(draft);
                Vec::new()
            }
            ChangesInput::DismissResult { key } => {
                self.results.remove(&key);
                Vec::new()
            }
            ChangesInput::ToggleLookedAt { key, path } => self.toggle_looked_at(&key, &path),
            ChangesInput::ToggleSelectedLookedAt => {
                if !self.open() {
                    return Vec::new();
                }
                let order = self.review_order();
                match self.selection(&order) {
                    Some((key, path)) => self.toggle_looked_at(&key, &path),
                    None => Vec::new(),
                }
            }
            ChangesInput::PickCommentLine { hunk, line } => {
                let order = self.review_order();
                let Some((key, path)) = self.selection(&order) else {
                    return Vec::new();
                };
                let (hunk, line) = (hunk as usize, line as usize);
                let exists = self
                    .group(&key)
                    .and_then(|g| g.diff.files.iter().find(|f| f.path == path))
                    .and_then(|f| f.hunks.get(hunk))
                    .is_some_and(|h| line < h.lines.len());
                if exists {
                    let pick = CommentLine {
                        key,
                        path,
                        hunk,
                        line,
                    };
                    self.comment_line = if self.comment_line.as_ref() == Some(&pick) {
                        None
                    } else {
                        Some(pick)
                    };
                }
                Vec::new()
            }
            ChangesInput::SetCommentText { text } => {
                self.comment_text = text;
                Vec::new()
            }
            // The app adds the comment to the message: see `take_comment`.
            ChangesInput::SubmitComment
            | ChangesInput::SubmitFileComment
            | ChangesInput::QuoteFileSelection => Vec::new(),
            ChangesInput::Commit { key } => self.run(&key, GroupAction::Commit, false),
            ChangesInput::Push { key } => self.run(&key, GroupAction::Push, false),
            ChangesInput::OpenPullRequest { key } => {
                self.run(&key, GroupAction::PullRequest, false)
            }
            ChangesInput::ShipAll => self.ship(false),
            ChangesInput::ConfirmPush => match self.held.take() {
                None => Vec::new(),
                Some(held) => {
                    let effects = match &held.push {
                        HeldPush::Group { key, action } => self.run(key, *action, true),
                        HeldPush::Ship => self.ship(true),
                    };
                    // Refused now (offline, say): the question stays.
                    if effects.is_empty() {
                        self.held = Some(held);
                    }
                    effects
                }
            },
            ChangesInput::CancelPush => {
                self.held = None;
                Vec::new()
            }
        }
    }

    fn run(&mut self, key: &str, action: GroupAction, confirm_hooks: bool) -> Vec<Effect> {
        let (Some(chat_id), Some(group)) = (self.chat_id, self.group(key)) else {
            return Vec::new();
        };
        let block = match action {
            GroupAction::Commit => self.commit_block(group),
            GroupAction::Push => self.push_block(group),
            GroupAction::PullRequest => self.pull_request_block(group),
        };
        let (Some(checkout_id), None) = (group.checkout_id, block) else {
            return Vec::new();
        };
        let message = self
            .messages
            .get(key)
            .map(|m| m.trim().to_owned())
            .filter(|m| !m.is_empty());
        self.busy.insert(checkout_id, action);
        self.results.remove(key);
        self.held = None;
        vec![match action {
            GroupAction::Commit => Effect::CommitChat {
                chat_id,
                checkout_id,
                message,
            },
            GroupAction::Push => Effect::PushChat {
                chat_id,
                checkout_id,
                confirm_hooks,
            },
            GroupAction::PullRequest => Effect::OpenChatPullRequest {
                chat_id,
                checkout_id,
                draft: self.draft,
                confirm_hooks,
            },
        }]
    }

    fn ship_block(&self) -> Option<String> {
        if !self.online {
            return Some(OFFLINE_REASON.to_owned());
        }
        if self.base == ChangesBaseChoice::Commits {
            return Some("A commit is read only".to_owned());
        }
        if self.working() {
            return Some("Working…".to_owned());
        }
        let any = self.changes.iter().flat_map(|c| &c.groups).any(|g| {
            g.checkout_id.is_some()
                && g.error.is_none()
                && (!g.diff.files.is_empty()
                    || g.ahead > 0
                    || g.pull_request.is_none() && g.branch.is_some() && !g.diff.files.is_empty())
        });
        (!any).then(|| "Nothing to ship".to_owned())
    }

    /// Pull requests open as drafts unless the user said otherwise.
    fn draft(&self) -> bool {
        self.draft.unwrap_or(true)
    }

    /// "Ship as draft PR", "Ship all as draft PRs" with several repositories to ship, or
    /// "Shipping…" while it runs.
    fn ship_label(&self, repositories: u32) -> String {
        if self.shipping {
            return "Shipping…".to_owned();
        }
        match (repositories > 1, self.draft()) {
            (false, true) => "Ship as draft PR",
            (false, false) => "Ship as PR",
            (true, true) => "Ship all as draft PRs",
            (true, false) => "Ship all as PRs",
        }
        .to_owned()
    }

    fn ship(&mut self, confirm_hooks: bool) -> Vec<Effect> {
        let (Some(chat_id), None) = (self.chat_id, self.ship_block()) else {
            return Vec::new();
        };
        let messages: BTreeMap<CheckoutId, String> = self
            .messages
            .iter()
            .filter_map(|(key, text)| {
                let id = key.parse::<CheckoutId>().ok()?;
                let text = text.trim();
                (!text.is_empty()).then(|| (id, text.to_owned()))
            })
            .collect();
        self.shipping = true;
        self.results.clear();
        self.held = None;
        vec![Effect::ShipChat {
            chat_id,
            messages,
            draft: Some(self.draft()),
            confirm_hooks,
        }]
    }

    /// The panel as drawn.
    #[must_use]
    pub fn view(&self) -> ChangesView {
        self.view_with(&|_| None)
    }

    /// The panel as drawn, naming a turn "Turn N" by the `seq` `seq_of` gives for its id.
    #[must_use]
    pub fn view_with(&self, seq_of: &dyn Fn(&str) -> Option<i64>) -> ChangesView {
        let groups: Vec<ChangeGroupView> = self
            .shown()
            .iter()
            .flat_map(|c| &c.groups)
            .map(|g| self.group_view(g))
            .collect();
        let files_changed: u32 = groups
            .iter()
            .map(|g| u32::try_from(g.files.len()).unwrap_or(u32::MAX))
            .sum();
        let additions = groups.iter().map(|g| g.additions).sum();
        let deletions = groups.iter().map(|g| g.deletions).sum();
        let with_changes = u32::try_from(groups.iter().filter(|g| !g.files.is_empty()).count())
            .unwrap_or(u32::MAX);
        let summary = if files_changed == 0 {
            "No changes".to_owned()
        } else {
            format!(
                "{} changed in {}",
                count_of(files_changed, "file", "files"),
                count_of(with_changes, "repository", "repositories")
            )
        };
        let ship_block = self.ship_block();
        let review = self.review_view(&groups, files_changed, seq_of);
        ChangesView {
            visible: self.chat_id.is_some(),
            loading: self.loading,
            stale: !self.online && self.chat_id.is_some(),
            error: self.error.clone(),
            base: self.base.clone(),
            base_options: [
                ChangesBaseChoice::MergeBase,
                ChangesBaseChoice::Head,
                ChangesBaseChoice::Commits,
            ]
            .into_iter()
            .map(|base| ChangesBaseOptionView {
                label: base.label().to_owned(),
                selected: base == self.base,
                base,
            })
            .chain(self.turn_picks(seq_of))
            .collect(),
            empty_message: (groups.is_empty()
                && !self.loading
                && self.base != ChangesBaseChoice::Commits)
                .then(|| {
                    if self.changes.is_some() {
                        "This chat has no repositories".to_owned()
                    } else if self.error.is_some() {
                        String::new()
                    } else {
                        "Loading changes…".to_owned()
                    }
                })
                .filter(|m| !m.is_empty()),
            groups,
            summary,
            files_changed,
            additions,
            deletions,
            draft: self.draft(),
            can_ship_all: ship_block.is_none(),
            ship_all_disabled_reason: ship_block,
            shipping: self.shipping,
            ship_all_label: self.ship_label(with_changes),
            push_confirmation: self.held.as_ref().map(confirm_view),
            open: self.open(),
            pane: self.pane,
            can_split: true,
            review,
            progress: self.progress(),
            read_only: self.base == ChangesBaseChoice::Commits,
            files: self
                .files
                .view(&|checkout, path| self.has_change(checkout, path)),
        }
    }

    /// Every file in the order the review lists them: by repository, then directory.
    /// Every match of `query` in the loaded files, in the order the review lists them.
    fn find_in(&self, query: &str) -> Vec<FindMatch> {
        let order = self.review_order();
        let files = order.iter().filter_map(|(key, path)| {
            let file = self
                .group(key)?
                .diff
                .files
                .iter()
                .find(|f| f.path == *path)?;
            Some((key.as_str(), file))
        });
        crate::changes_find::find_matches(query, files)
    }

    fn review_order(&self) -> Vec<(String, String)> {
        let mut order = Vec::new();
        for group in self.shown().iter().flat_map(|c| &c.groups) {
            let key = group_key(group);
            let paths = review_paths(&group.diff.files);
            order.extend(paths.into_iter().map(|path| (key.clone(), path)));
        }
        order
    }

    /// The file the review shows: the one picked while it is still listed, else the first.
    fn selection(&self, order: &[(String, String)]) -> Option<(String, String)> {
        self.selected
            .as_ref()
            .filter(|entry| order.contains(entry))
            .or_else(|| order.first())
            .cloned()
    }

    /// One pick per turn that still has a snapshot, newest first.
    fn turn_picks(&self, seq_of: &dyn Fn(&str) -> Option<i64>) -> Vec<ChangesBaseOptionView> {
        self.snapshot_turns()
            .into_iter()
            .map(|turn_id| {
                let base = ChangesBaseChoice::Turn { turn_id };
                ChangesBaseOptionView {
                    label: match &base {
                        ChangesBaseChoice::Turn { turn_id } => self.turn_label(turn_id, seq_of),
                        other => other.label().to_owned(),
                    },
                    selected: base == self.base,
                    base,
                }
            })
            .collect()
    }

    fn review_view(
        &self,
        groups: &[ChangeGroupView],
        files_changed: u32,
        seq_of: &dyn Fn(&str) -> Option<i64>,
    ) -> Option<ChangesReviewView> {
        if !self.open() || self.chat_id.is_none() {
            return None;
        }
        let order = self.review_order();
        let selection = self.selection(&order);
        let found = if self.find.is_open() {
            self.find_in(self.find.query())
        } else {
            Vec::new()
        };
        let turn_picks = self.turn_picks(seq_of);
        // The tabs: the branch, what is uncommitted, the latest turn, and the turn picked from the
        // picker when it is an earlier one.
        let mut bases = vec![
            (ChangesBaseChoice::MergeBase, "All".to_owned()),
            (ChangesBaseChoice::Head, "Uncommitted".to_owned()),
        ];
        if let Some(latest) = turn_picks.first() {
            bases.push((latest.base.clone(), latest.label.clone()));
        }
        if let Some(pick) = turn_picks
            .iter()
            .skip(1)
            .find(|pick| pick.base == self.base)
        {
            bases.push((pick.base.clone(), pick.label.clone()));
        }
        bases.push((ChangesBaseChoice::Commits, "Commits".to_owned()));
        let commits_count = self
            .commits
            .as_ref()
            .map(|c| u32::try_from(c.commits.len()).unwrap_or(u32::MAX));
        let tabs = bases
            .into_iter()
            .map(|(base, label)| ReviewTabView {
                label,
                count: if base == ChangesBaseChoice::Commits {
                    (base == self.base).then_some(commits_count).flatten()
                } else {
                    (base == self.base && self.changes.is_some()).then_some(files_changed)
                },
                selected: base == self.base,
                base,
            })
            .collect();
        let multiple = groups.len() > 1;
        let repositories = groups
            .iter()
            .map(|group| {
                let shown = selection
                    .as_ref()
                    .filter(|(key, _)| *key == group.key)
                    .map(|(_, path)| path.as_str());
                let dirs = review_dirs(&group.key, &group.files, shown);
                ReviewRepositoryView {
                    key: group.key.clone(),
                    name: group.name.clone(),
                    branch_label: group.branch_label.clone(),
                    files_label: group.files_label.clone(),
                    additions: group.additions,
                    deletions: group.deletions,
                    show_heading: multiple,
                    dirs,
                }
            })
            .collect();
        let selected = selection.as_ref().and_then(|(key, path)| {
            let group = self.group(key)?;
            let file = group.diff.files.iter().find(|f| f.path == *path)?;
            let at = order.iter().position(|e| e.0 == *key && e.1 == *path)?;
            let mut hunks = hunk_views(&file.hunks, self.picked_in(key, path));
            let path_find = self.find.mark(&found, key, path, &mut hunks);
            Some(ReviewSelectedView {
                key: key.clone(),
                path: path.clone(),
                original_path: file.original_path.clone(),
                repository_name: group.name.clone(),
                kind_label: file_kind_label(file.kind).to_owned(),
                additions: file.additions,
                deletions: file.deletions,
                binary: file.binary,
                submodule: file.submodule,
                hunks,
                position_label: format!("{} of {}", at + 1, order.len()),
                can_previous: at > 0,
                can_next: at + 1 < order.len(),
                looked_at: file.looked_at,
                mark_label: if file.looked_at {
                    "Looked at"
                } else {
                    "Mark looked at"
                }
                .to_owned(),
                mark_shortcut: "V".to_owned(),
                can_mark: self.markable(group, file),
                comment: self.comment_view(key, path),
                path_find,
                find_opened: self.find.opened(key, path),
            })
        });
        Some(ChangesReviewView {
            tabs,
            turn_picks,
            repositories,
            selected,
            progress: self.progress(),
            commits: (self.base == ChangesBaseChoice::Commits).then(|| self.commits_view()),
            options: self.options,
            find: self.find.view(&found),
        })
    }

    fn group_view(&self, group: &RepoChanges) -> ChangeGroupView {
        let key = group_key(group);
        let files: Vec<ChangedFileView> = group
            .diff
            .files
            .iter()
            .map(|file| {
                let expanded = self.open_files.contains(&(key.clone(), file.path.clone()));
                changed_file_view(file, expanded, self.markable(group, file))
            })
            .collect();
        let additions = group.diff.files.iter().map(|f| f.additions).sum();
        let deletions = group.diff.files.iter().map(|f| f.deletions).sum();
        let sync_label = match (group.ahead, group.behind) {
            (0, 0) => None,
            (a, 0) => Some(format!("{a} ahead")),
            (0, b) => Some(format!("{b} behind")),
            (a, b) => Some(format!("{a} ahead, {b} behind")),
        };
        let commit_label = if files.is_empty() {
            "Commit".to_owned()
        } else {
            let count = u32::try_from(files.len()).unwrap_or(u32::MAX);
            format!("Commit {}", count_of(count, "file", "files"))
        };
        let commit_block = self.commit_block(group);
        let push_block = self.push_block(group);
        let pr_block = self.pull_request_block(group);
        ChangeGroupView {
            repository_id: group.repository_id.to_string(),
            checkout_id: group.checkout_id.map(|id| id.to_string()),
            name: group.name.clone(),
            path: group.path.clone(),
            is_submodule: group.is_submodule,
            branch: group.branch.clone(),
            branch_label: group
                .branch
                .clone()
                .unwrap_or_else(|| "Detached HEAD".to_owned()),
            upstream: group.upstream.clone(),
            ahead: group.ahead,
            behind: group.behind,
            sync_label,
            expanded: !self.collapsed.contains(&key),
            files_label: count_of(
                u32::try_from(files.len()).unwrap_or(u32::MAX),
                "file changed",
                "files changed",
            ),
            files,
            additions,
            deletions,
            truncated: group.diff.truncated,
            truncated_label: group
                .diff
                .truncated
                .then(|| "Some of the diff is left out for size.".to_owned()),
            note: group.diff.note.clone(),
            error: group.error.clone(),
            commit_message: self.messages.get(&key).cloned().unwrap_or_default(),
            commit_placeholder: "Leave empty and OpenThrottle writes it".to_owned(),
            commit_label,
            can_commit: commit_block.is_none(),
            commit_disabled_reason: commit_block,
            can_push: push_block.is_none(),
            push_disabled_reason: push_block,
            can_open_pull_request: pr_block.is_none(),
            pull_request_disabled_reason: pr_block,
            busy: group
                .checkout_id
                .and_then(|id| self.busy.get(&id))
                .map(|a| a.busy_label().to_owned()),
            pull_request: group.pull_request.as_ref().map(|pr| PullRequestLinkView {
                url: pr.url.clone(),
                label: pr_label(&pr.url),
                number: pr.number,
                open: crate::pull_request_detail::open_intent(
                    Some(pr.repository_id),
                    pr.number.and_then(|n| u64::try_from(n).ok()),
                    &pr.url,
                ),
            }),
            result: self.results.get(&key).cloned(),
            key,
        }
    }

    /// The repositories the chat's groups belong to, for tests and the rewind panel.
    #[must_use]
    pub fn repositories(&self) -> Vec<RepositoryId> {
        self.changes
            .iter()
            .flat_map(|c| &c.groups)
            .map(|g| g.repository_id)
            .collect()
    }
}

/// "Pull request opened", with Open PR and Copy link.
fn pull_request_toast(url: String) -> Toast {
    Toast::success("Pull request opened")
        .with_body(pr_label(&url))
        .with_action("Open PR", ToastAction::OpenUrl { url: url.clone() }, true)
        .with_action("Copy link", ToastAction::Copy { text: url }, false)
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{ChatPullRequest, ChatTurnId};
    use ot_client::{CommittedChange, DiffLine, FileDiff, GitActionError, RepoDiff};

    use super::*;
    use crate::client::FailureKind;

    fn file(path: &str) -> FileDiff {
        FileDiff {
            path: path.to_owned(),
            original_path: None,
            kind: FileChangeKind::Modified,
            binary: false,
            additions: 3,
            deletions: 1,
            hunks: vec![DiffHunk {
                old_start: 1,
                old_lines: 2,
                new_start: 1,
                new_lines: 4,
                header: "@@ -1,2 +1,4 @@".to_owned(),
                lines: vec![
                    DiffLine {
                        kind: DiffLineKind::Context,
                        text: "fn a() {".to_owned(),
                        no_newline_at_eof: false,
                    },
                    DiffLine {
                        kind: DiffLineKind::Added,
                        text: "    b();".to_owned(),
                        no_newline_at_eof: false,
                    },
                ],
            }],
            submodule: false,
            fingerprint: format!("fp-{path}"),
            looked_at: false,
        }
    }

    fn group(name: &str, files: &[&str]) -> RepoChanges {
        RepoChanges {
            repository_id: RepositoryId::new_v7(),
            checkout_id: Some(CheckoutId::new_v7()),
            path: format!("/work/{name}"),
            name: name.to_owned(),
            branch: Some("feat/x".to_owned()),
            upstream: None,
            ahead: 0,
            behind: 0,
            is_submodule: false,
            parent_checkout_id: None,
            diff: RepoDiff {
                base_ref: "abc".to_owned(),
                files: files.iter().map(|p| file(p)).collect(),
                truncated: false,
                note: None,
            },
            pull_request: None,
            error: None,
        }
    }

    fn open(chat: ChatId, groups: Vec<RepoChanges>) -> ChatChangesModel {
        let mut model = ChatChangesModel::new(Some(chat));
        model.set_online(true);
        let effects = model.update(Event::Opened);
        let Some(Effect::LoadChatChanges { generation, .. }) = effects.first() else {
            panic!("no load: {effects:?}");
        };
        model.update(Event::Loaded {
            generation: *generation,
            outcome: Ok(ChatChanges {
                groups,
                ..Default::default()
            }),
        });
        model
    }

    fn key(group: &RepoChanges) -> String {
        group
            .checkout_id
            .map(|id| id.to_string())
            .unwrap_or_default()
    }

    fn titles(effects: &[Effect]) -> Vec<String> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Toast(toast) => Some(toast.0.title.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn it_loads_on_open_and_after_a_turn_and_groups_each_repository() {
        let chat = ChatId::new_v7();
        let (a, b) = (
            group("apex", &["src/a.rs", "README.md"]),
            group("web", &["x.ts"]),
        );
        let mut model = open(chat, vec![a.clone(), b]);
        let view = model.view();
        assert!(view.visible);
        assert_eq!(view.groups.len(), 2);
        assert_eq!(view.summary, "3 files changed in 2 repositories");
        assert_eq!(view.files_changed, 3);
        assert_eq!((view.additions, view.deletions), (9, 3));
        assert_eq!(view.groups[0].branch_label, "feat/x");
        assert!(view.groups[0].expanded);
        // A turn ending reads them again.
        assert!(matches!(
            model.update(Event::TurnSettled).as_slice(),
            [Effect::LoadChatChanges { .. }]
        ));
        // A load from before the refresh is dropped.
        let stale = model.update(Event::Loaded {
            generation: 1,
            outcome: Ok(ChatChanges::default()),
        });
        assert!(stale.is_empty());
        assert_eq!(model.view().groups.len(), 2);
        // A chat not started yet shows nothing and loads nothing.
        let mut fresh = ChatChangesModel::new(None);
        fresh.set_online(true);
        assert!(fresh.update(Event::Opened).is_empty());
        assert!(!fresh.view().visible);
    }

    #[test]
    fn hunks_open_per_file_and_stay_data() {
        let chat = ChatId::new_v7();
        let a = group("apex", &["src/a.rs"]);
        let k = key(&a);
        let mut model = open(chat, vec![a]);
        assert!(model.view().groups[0].files[0].hunks.is_empty());
        assert!(model.view().groups[0].files[0].has_hunks);
        model.update(Event::Input(ChangesInput::ToggleFile {
            key: k.clone(),
            path: "src/a.rs".to_owned(),
        }));
        let file = &model.view().groups[0].files[0];
        assert!(file.expanded);
        assert_eq!(file.hunks[0].header, "@@ -1,2 +1,4 @@");
        assert_eq!(file.hunks[0].lines[1].kind, DiffLineKindView::Added);
        assert_eq!(file.hunks[0].lines[1].text, "    b();");
        model.update(Event::Input(ChangesInput::ToggleGroup { key: k }));
        assert!(!model.view().groups[0].expanded);
    }

    #[test]
    fn the_panel_opens_from_outside_and_a_file_reveals_its_hunks() {
        let chat = ChatId::new_v7();
        let a = group("apex", &["src/a.rs", "README.md"]);
        let k = key(&a);
        let mut model = open(chat, vec![a]);
        assert!(!model.view().open, "the panel starts folded");
        model.update(Event::Input(ChangesInput::SetOpen { open: true }));
        assert!(model.view().open);
        model.update(Event::Input(ChangesInput::SetOpen { open: false }));
        assert!(!model.view().open);

        // Revealing a file opens the panel, unfolds its group and opens just that file.
        model.update(Event::Input(ChangesInput::ToggleGroup { key: k.clone() }));
        assert!(!model.view().groups[0].expanded);
        model.update(Event::Input(ChangesInput::Reveal {
            key: k.clone(),
            path: "README.md".to_owned(),
        }));
        let view = model.view();
        assert!(view.open && view.groups[0].expanded);
        assert!(view.groups[0].files[1].expanded && !view.groups[0].files[0].expanded);
        // Revealing it again keeps it open (it is not a toggle).
        model.update(Event::Input(ChangesInput::Reveal {
            key: k,
            path: "README.md".to_owned(),
        }));
        assert!(model.view().groups[0].files[1].expanded);

        // A thread not started yet has no panel to open.
        let mut fresh = ChatChangesModel::new(None);
        fresh.update(Event::Input(ChangesInput::SetOpen { open: true }));
        assert!(!fresh.view().open);
    }

    #[test]
    fn the_base_switch_loads_again_with_that_base() {
        let chat = ChatId::new_v7();
        let mut model = open(chat, vec![group("apex", &["a"])]);
        let effects = model.update(Event::Input(ChangesInput::SetBase {
            base: ChangesBaseChoice::Head,
        }));
        assert!(matches!(
            effects.as_slice(),
            [Effect::LoadChatChanges {
                base: ChangesBase::Head,
                ..
            }]
        ));
        assert!(
            model
                .update(Event::Input(ChangesInput::SetBase {
                    base: ChangesBaseChoice::Head,
                }))
                .is_empty()
        );
    }

    #[test]
    fn commit_sends_the_typed_message_or_none_and_pushes_and_opens_per_group() {
        let chat = ChatId::new_v7();
        let a = group("apex", &["a"]);
        let b = group("web", &["b"]);
        let (ka, kb) = (key(&a), key(&b));
        let (ida, idb) = (a.checkout_id.expect("id"), b.checkout_id.expect("id"));
        let mut model = open(chat, vec![a, b]);
        model.update(Event::Input(ChangesInput::SetCommitMessage {
            key: ka.clone(),
            text: "  feat: share types ".to_owned(),
        }));
        assert_eq!(
            model.update(Event::Input(ChangesInput::Commit { key: ka.clone() })),
            [Effect::CommitChat {
                chat_id: chat,
                checkout_id: ida,
                message: Some("feat: share types".to_owned())
            }]
        );
        assert_eq!(model.view().groups[0].busy.as_deref(), Some("Committing…"));
        assert!(!model.view().groups[0].can_commit);
        // The other group is blocked too while one action runs.
        assert!(
            model
                .update(Event::Input(ChangesInput::Push { key: kb.clone() }))
                .is_empty()
        );
        let mut done = RepoActionResult::new(ida, model.repositories()[0]);
        done.committed = Some(CommittedChange {
            sha: "a1b2c3d".to_owned(),
            subject: "feat: share types".to_owned(),
        });
        let effects = model.update(Event::ActionDone {
            checkout_id: ida,
            action: GroupAction::Commit,
            outcome: Ok(done),
        });
        assert_eq!(titles(&effects), ["Committed in apex"]);
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadChatChanges { .. }))
        );
        let view = model.view();
        assert_eq!(
            view.groups[0].result.as_ref().map(|r| r.lines.clone()),
            Some(vec!["Committed a1b2c3d: feat: share types".to_owned()])
        );
        assert_eq!(view.groups[0].commit_message, "", "the message was used");
        // An empty message lets otd write one.
        assert_eq!(
            model.update(Event::Input(ChangesInput::Commit { key: kb.clone() })),
            [Effect::CommitChat {
                chat_id: chat,
                checkout_id: idb,
                message: None
            }]
        );
        model.update(Event::ActionDone {
            checkout_id: idb,
            action: GroupAction::Commit,
            outcome: Err(ClientFailure::new(FailureKind::Other, "locked")),
        });
        assert!(model.view().groups[1].busy.is_none());
        // Push needs a branch that is ahead or has no upstream.
        assert_eq!(
            model.update(Event::Input(ChangesInput::Push { key: ka })),
            [Effect::PushChat {
                chat_id: chat,
                checkout_id: ida,
                confirm_hooks: false,
            }]
        );
    }

    #[test]
    fn a_push_that_runs_hooks_asks_and_repeats_with_the_confirmation() {
        let chat = ChatId::new_v7();
        let (a, b) = (group("apex", &["a"]), group("lib", &["b"]));
        let (ka, ida, idb) = (
            key(&a),
            a.checkout_id.expect("id"),
            b.checkout_id.expect("id"),
        );
        let mut model = open(chat, vec![a, b]);
        let repositories = model.repositories();
        let held = |checkout, repository, name: &str| {
            let mut result = RepoActionResult::new(checkout, repository);
            result.needs_confirmation = Some(Box::new(PushConfirmation {
                repository_name: name.to_owned(),
                hooks: vec!["pre-push".to_owned()],
            }));
            result
        };

        model.update(Event::Input(ChangesInput::Push { key: ka }));
        let effects = model.update(Event::ActionDone {
            checkout_id: ida,
            action: GroupAction::Push,
            outcome: Ok(held(ida, repositories[0], "apex")),
        });
        assert_eq!(effects, [], "no toast: nothing happened");
        let asked = model.view().push_confirmation.expect("asked");
        assert_eq!(asked.lines, ["apex: pre-push"]);
        assert_eq!(
            model.update(Event::Input(ChangesInput::ConfirmPush)),
            [Effect::PushChat {
                chat_id: chat,
                checkout_id: ida,
                confirm_hooks: true,
            }]
        );
        assert_eq!(model.view().push_confirmation, None);
        model.update(Event::ActionDone {
            checkout_id: ida,
            action: GroupAction::Push,
            outcome: Err(ClientFailure::new(FailureKind::Other, "locked")),
        });

        // Ship all asks once, listing every repository.
        model.update(Event::Input(ChangesInput::ShipAll));
        model.update(Event::ShipDone {
            outcome: Ok(vec![
                held(ida, repositories[0], "apex"),
                held(idb, repositories[1], "lib"),
            ]),
        });
        let asked = model.view().push_confirmation.expect("asked");
        assert_eq!(asked.lines, ["apex: pre-push", "lib: pre-push"]);
        assert!(matches!(
            model.update(Event::Input(ChangesInput::ConfirmPush))[..],
            [Effect::ShipChat {
                confirm_hooks: true,
                ..
            }]
        ));

        // Cancel leaves it unmade, and nothing is remembered.
        model.update(Event::ShipDone {
            outcome: Ok(vec![held(ida, repositories[0], "apex")]),
        });
        assert_eq!(model.update(Event::Input(ChangesInput::CancelPush)), []);
        assert_eq!(model.view().push_confirmation, None);
        assert!(matches!(
            model.update(Event::Input(ChangesInput::ShipAll))[..],
            [Effect::ShipChat {
                confirm_hooks: false,
                ..
            }]
        ));
    }

    #[test]
    fn the_pull_request_toast_opens_and_copies_and_an_existing_one_blocks_a_second() {
        let chat = ChatId::new_v7();
        let a = group("apex", &["a"]);
        let (ka, ida) = (key(&a), a.checkout_id.expect("id"));
        let mut model = open(chat, vec![a]);
        assert_eq!(
            model.update(Event::Input(ChangesInput::SetDraft { draft: false })),
            []
        );
        assert_eq!(
            model.update(Event::Input(ChangesInput::OpenPullRequest {
                key: ka.clone()
            })),
            [Effect::OpenChatPullRequest {
                chat_id: chat,
                checkout_id: ida,
                draft: Some(false),
                confirm_hooks: false,
            }]
        );
        let repository = model.repositories()[0];
        let mut done = RepoActionResult::new(ida, repository);
        done.pushed = true;
        done.pull_request = Some(ChatPullRequest {
            repository_id: repository,
            url: "https://github.com/o/apex/pull/12".to_owned(),
            number: Some(12),
            merged_at: None,
        });
        let effects = model.update(Event::ActionDone {
            checkout_id: ida,
            action: GroupAction::PullRequest,
            outcome: Ok(done),
        });
        let toast = effects
            .iter()
            .find_map(|e| match e {
                Effect::Toast(t) => Some(t.0.clone()),
                _ => None,
            })
            .expect("toast");
        assert_eq!(toast.title, "Pull request opened");
        assert_eq!(toast.body.as_deref(), Some("o/apex#12"));
        let labels: Vec<&str> = toast.actions.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(labels, ["Open PR", "Copy link"]);
        // The reload brings the group's own pull request.
        let mut with_pr = group("apex", &["a"]);
        with_pr.checkout_id = Some(ida);
        with_pr.repository_id = repository;
        with_pr.pull_request = Some(ChatPullRequest {
            repository_id: repository,
            url: "https://github.com/o/apex/pull/12".to_owned(),
            number: Some(12),
            merged_at: None,
        });
        let generation = model.generation;
        model.update(Event::Loaded {
            generation,
            outcome: Ok(ChatChanges {
                groups: vec![with_pr],
                ..Default::default()
            }),
        });
        let view = model.view();
        let group = &view.groups[0];
        assert_eq!(
            group.pull_request.as_ref().map(|p| p.label.as_str()),
            Some("o/apex#12")
        );
        assert!(!group.can_open_pull_request);
        assert_eq!(
            group.pull_request_disabled_reason.as_deref(),
            Some("A pull request is already open")
        );
    }

    #[test]
    fn ship_all_sends_the_messages_and_reports_a_partial_failure_per_repository() {
        let chat = ChatId::new_v7();
        let a = group("apex", &["a"]);
        let b = group("web", &["b"]);
        let (ka, ida, idb) = (
            key(&a),
            a.checkout_id.expect("id"),
            b.checkout_id.expect("id"),
        );
        let mut model = open(chat, vec![a, b]);
        model.update(Event::Input(ChangesInput::SetCommitMessage {
            key: ka,
            text: "feat: x".to_owned(),
        }));
        let effects = model.update(Event::Input(ChangesInput::ShipAll));
        assert_eq!(
            effects,
            [Effect::ShipChat {
                chat_id: chat,
                messages: BTreeMap::from([(ida, "feat: x".to_owned())]),
                draft: Some(true),
                confirm_hooks: false,
            }]
        );
        assert!(model.view().shipping);
        assert!(!model.view().can_ship_all);
        let repos = model.repositories();
        let mut ok = RepoActionResult::new(ida, repos[0]);
        ok.committed = Some(CommittedChange {
            sha: "a1b2c3d".to_owned(),
            subject: "feat: x".to_owned(),
        });
        ok.pushed = true;
        ok.pull_request = Some(ChatPullRequest {
            repository_id: repos[0],
            url: "https://github.com/o/apex/pull/1".to_owned(),
            number: Some(1),
            merged_at: None,
        });
        let mut failed = RepoActionResult::new(idb, repos[1]);
        failed.committed = Some(CommittedChange {
            sha: "e4f5a6b".to_owned(),
            subject: "chore: changes".to_owned(),
        });
        failed.error = Some(GitActionError {
            step: GitActionStep::Push,
            message: "rejected".to_owned(),
        });
        let effects = model.update(Event::ShipDone {
            outcome: Ok(vec![ok, failed]),
        });
        assert_eq!(titles(&effects), ["Shipped 1 of 2 repositories"]);
        let view = model.view();
        assert!(!view.shipping);
        assert_eq!(
            view.groups[0].result.as_ref().and_then(|r| r.error.clone()),
            None
        );
        let second = view.groups[1].result.as_ref().expect("result");
        assert_eq!(second.error.as_deref(), Some("Could not push: rejected"));
        assert_eq!(second.failed_step.as_deref(), Some("Push"));
        assert_eq!(second.lines, ["Committed e4f5a6b: chore: changes"]);
        model.update(Event::Input(ChangesInput::DismissResult {
            key: idb.to_string(),
        }));
        assert!(model.view().groups[1].result.is_none());
    }

    #[test]
    fn a_submodule_without_a_checkout_and_a_group_with_an_error_have_no_actions() {
        let chat = ChatId::new_v7();
        let mut sub = group("lib", &["a"]);
        sub.checkout_id = None;
        sub.is_submodule = true;
        let mut broken = group("broken", &[]);
        broken.error = Some("not a git repository".to_owned());
        let model = open(chat, vec![sub, broken]);
        let view = model.view();
        assert!(view.groups[0].key.starts_with("path:"));
        assert_eq!(
            view.groups[0].commit_disabled_reason.as_deref(),
            Some("This submodule is not a registered checkout")
        );
        assert_eq!(
            view.groups[1].commit_disabled_reason.as_deref(),
            Some("Git could not read this repository")
        );
        assert!(!view.can_ship_all);
    }

    #[test]
    fn offline_every_action_is_disabled() {
        let chat = ChatId::new_v7();
        let mut model = open(chat, vec![group("apex", &["a"])]);
        model.set_online(false);
        let view = model.view();
        assert!(view.stale);
        assert_eq!(
            view.groups[0].commit_disabled_reason.as_deref(),
            Some(OFFLINE_REASON)
        );
        assert!(model.update(Event::Opened).is_empty());
    }

    #[test]
    fn a_failed_load_keeps_what_was_shown_and_says_why() {
        let chat = ChatId::new_v7();
        let mut model = open(chat, vec![group("apex", &["a"])]);
        let effects = model.update(Event::Input(ChangesInput::Refresh));
        let Some(Effect::LoadChatChanges { generation, .. }) = effects.first() else {
            panic!("no load");
        };
        model.update(Event::Loaded {
            generation: *generation,
            outcome: Err(ClientFailure::new(FailureKind::Other, "git is busy")),
        });
        let view = model.view();
        assert_eq!(view.error.as_deref(), Some("git is busy"));
        assert_eq!(view.groups.len(), 1);
    }

    fn review(model: &ChatChangesModel) -> ChangesReviewView {
        model.view().review.expect("the review is open")
    }

    fn paths(review: &ChangesReviewView) -> Vec<String> {
        review
            .repositories
            .iter()
            .flat_map(|r| &r.dirs)
            .flat_map(|d| &d.files)
            .map(|f| f.path.clone())
            .collect()
    }

    #[test]
    fn the_review_exists_only_while_the_panel_is_open_and_lists_every_file() {
        let chat = ChatId::new_v7();
        let a = group(
            "apex",
            &[
                "crates/a/x.rs",
                "README.md",
                "crates/a/y.rs",
                "crates/b/z.rs",
            ],
        );
        let mut model = open(chat, vec![a]);
        assert!(model.view().review.is_none());
        model.update(Event::Input(ChangesInput::SetOpen { open: true }));
        let review = review(&model);
        // Every file the panel lists is in the review, grouped by directory in first-seen order.
        assert_eq!(
            paths(&review),
            [
                "crates/a/x.rs",
                "crates/a/y.rs",
                "README.md",
                "crates/b/z.rs"
            ]
        );
        let labels: Vec<&str> = review.repositories[0]
            .dirs
            .iter()
            .map(|d| d.label.as_str())
            .collect();
        assert_eq!(labels, ["crates/a", "Repository root", "crates/b"]);
        let first = &review.repositories[0].dirs[0].files[0];
        assert_eq!(
            (first.name.as_str(), first.additions, first.deletions),
            ("x.rs", 3, 1)
        );
        // One repository: no heading.
        assert!(!review.repositories[0].show_heading);
    }

    #[test]
    fn several_repositories_are_grouped_by_repository_first() {
        let chat = ChatId::new_v7();
        let (a, b) = (
            group("apex", &["src/a.rs"]),
            group("web", &["src/b.ts", "x.ts"]),
        );
        let (ka, kb) = (key(&a), key(&b));
        let mut model = open(chat, vec![a, b]);
        model.update(Event::Input(ChangesInput::SetOpen { open: true }));
        let review = review(&model);
        assert_eq!(review.repositories.len(), 2);
        assert!(review.repositories.iter().all(|r| r.show_heading));
        assert_eq!(review.repositories[0].name, "apex");
        assert_eq!(review.repositories[1].key, kb);
        assert_eq!(review.repositories[0].key, ka);
        assert_eq!(review.repositories[1].dirs.len(), 2);
        assert_eq!(paths(&review), ["src/a.rs", "src/b.ts", "x.ts"]);
    }

    /// `open`, with `turns` (newest first) listed as having snapshots.
    fn open_with_turns(chat: ChatId, turns: &[ChatTurnId]) -> ChatChangesModel {
        let mut model = ChatChangesModel::new(Some(chat));
        model.set_online(true);
        let effects = model.update(Event::Opened);
        let Some(Effect::LoadChatChanges { generation, .. }) = effects.first() else {
            panic!("no load: {effects:?}");
        };
        model.update(Event::Loaded {
            generation: *generation,
            outcome: Ok(ChatChanges {
                groups: vec![group("apex", &["a"])],
                snapshot_turns: turns.to_vec(),
            }),
        });
        model.update(Event::Input(ChangesInput::SetOpen { open: true }));
        model
    }

    #[test]
    fn hiding_whitespace_reads_the_changes_again_asking_for_it_and_other_options_do_not() {
        let mut model = open_with_turns(ChatId::new_v7(), &[]);
        let layout = DiffOptions {
            layout: crate::diff_options::DiffLayout::Split,
            ..DiffOptions::default()
        };
        assert!(
            model.set_options(layout).is_empty(),
            "only whitespace refetches"
        );
        assert_eq!(review(&model).options, layout);
        let hidden = DiffOptions {
            hide_whitespace: true,
            ..layout
        };
        let effects = model.set_options(hidden);
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::LoadChatChanges {
                    ignore_whitespace: true,
                    ..
                }]
            ),
            "{effects:?}"
        );
        // Every later read keeps asking for it.
        let again = model.update(Event::Input(ChangesInput::Refresh));
        assert!(matches!(
            again.as_slice(),
            [Effect::LoadChatChanges {
                ignore_whitespace: true,
                ..
            }]
        ));
    }

    #[test]
    fn choosing_a_turn_base_reads_that_turn_and_the_latest_is_this_turn() {
        let (newest, older) = (ChatTurnId::new_v7(), ChatTurnId::new_v7());
        let mut model = open_with_turns(ChatId::new_v7(), &[newest, older]);
        let seq = |id: &str| (id == older.to_string()).then_some(2);
        let view = model.view_with(&seq).review.expect("open");
        let labels: Vec<&str> = view.tabs.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(labels, ["All", "Uncommitted", "This turn", "Commits"]);
        let picks: Vec<&str> = view.turn_picks.iter().map(|p| p.label.as_str()).collect();
        assert_eq!(picks, ["This turn", "Turn 2"]);
        let effects = model.update(Event::Input(ChangesInput::SetBase {
            base: view.turn_picks[1].base.clone(),
        }));
        let [Effect::LoadChatChanges { base, .. }] = effects.as_slice() else {
            panic!("no load: {effects:?}");
        };
        assert_eq!(*base, ChangesBase::Turn { turn_id: older });
        // An earlier turn gets a tab of its own while it is the one shown.
        let view = model.view_with(&seq).review.expect("open");
        let labels: Vec<&str> = view.tabs.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(
            labels,
            ["All", "Uncommitted", "This turn", "Turn 2", "Commits"]
        );
        assert!(view.tabs[3].selected);
    }

    #[test]
    fn a_step_diff_of_a_turn_with_a_snapshot_selects_its_base_and_file() {
        let turn = ChatTurnId::new_v7();
        let mut model = open_with_turns(ChatId::new_v7(), &[turn]);
        let effects = model.update(Event::Input(ChangesInput::RevealPath {
            path: "/work/apex/a".to_owned(),
            turn_id: Some(turn.to_string()),
        }));
        let Some(Effect::LoadChatChanges {
            base, generation, ..
        }) = effects.first()
        else {
            panic!("no load: {effects:?}");
        };
        assert_eq!(*base, ChangesBase::Turn { turn_id: turn });
        model.update(Event::Loaded {
            generation: *generation,
            outcome: Ok(ChatChanges {
                groups: vec![group("apex", &["a"])],
                snapshot_turns: vec![turn],
            }),
        });
        let view = model.view();
        assert_eq!(
            view.base,
            ChangesBaseChoice::Turn {
                turn_id: turn.to_string()
            }
        );
        assert_eq!(review(&model).selected.expect("revealed").path, "a");
    }

    #[test]
    fn the_tabs_are_all_and_uncommitted_with_no_snapshot() {
        let chat = ChatId::new_v7();
        let mut model = open(chat, vec![group("apex", &["a", "b"])]);
        model.update(Event::Input(ChangesInput::SetOpen { open: true }));
        let tabs = review(&model).tabs;
        let names: Vec<&str> = tabs.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(
            names,
            ["All", "Uncommitted", "Commits"],
            "no turn has a snapshot to diff"
        );
        assert_eq!(
            tabs.iter()
                .map(|t| (t.selected, t.count))
                .collect::<Vec<_>>(),
            [(true, Some(2)), (false, None), (false, None)]
        );
        let effects = model.update(Event::Input(ChangesInput::SetBase {
            base: tabs[1].base.clone(),
        }));
        assert!(matches!(
            effects.as_slice(),
            [Effect::LoadChatChanges {
                base: ChangesBase::Head,
                ..
            }]
        ));
        let tabs = review(&model).tabs;
        assert_eq!(
            tabs.iter().map(|t| t.selected).collect::<Vec<_>>(),
            [false, true, false]
        );
    }

    #[test]
    fn selection_defaults_to_the_first_file_and_steps_in_list_order_without_wrapping() {
        let chat = ChatId::new_v7();
        let a = group("apex", &["b/1.rs", "a.rs", "b/2.rs"]);
        let k = key(&a);
        let mut model = open(chat, vec![a]);
        // Stepping with the panel closed does nothing.
        model.update(Event::Input(ChangesInput::StepFile {
            direction: StepDirection::Next,
        }));
        model.update(Event::Input(ChangesInput::SetOpen { open: true }));
        let selected = review(&model).selected.expect("first file");
        assert_eq!(selected.path, "b/1.rs");
        assert_eq!(selected.position_label, "1 of 3");
        assert!(!selected.can_previous && selected.can_next);
        // Only the selected file carries hunks.
        assert!(!selected.hunks.is_empty());
        let step = |model: &mut ChatChangesModel, direction| {
            model.update(Event::Input(ChangesInput::StepFile { direction }));
            review(model).selected.expect("selected").path
        };
        // List order is by directory: b/1.rs, b/2.rs, a.rs.
        assert_eq!(step(&mut model, StepDirection::Next), "b/2.rs");
        assert_eq!(step(&mut model, StepDirection::Next), "a.rs");
        assert_eq!(step(&mut model, StepDirection::Next), "a.rs", "no wrapping");
        assert!(!review(&model).selected.expect("last").can_next);
        assert_eq!(step(&mut model, StepDirection::Previous), "b/2.rs");
        model.update(Event::Input(ChangesInput::SelectFile {
            key: k.clone(),
            path: "b/1.rs".to_owned(),
        }));
        assert_eq!(
            step(&mut model, StepDirection::Previous),
            "b/1.rs",
            "no wrapping"
        );
        // A selection that is gone falls back to the first file.
        model.update(Event::Input(ChangesInput::SelectFile {
            key: k,
            path: "gone.rs".to_owned(),
        }));
        assert_eq!(review(&model).selected.expect("first").path, "b/1.rs");
        // Revealing a file selects it.
        let a = &model.view().groups[0];
        let key = a.key.clone();
        model.update(Event::Input(ChangesInput::Reveal {
            key,
            path: "a.rs".to_owned(),
        }));
        assert_eq!(review(&model).selected.expect("revealed").path, "a.rs");
    }

    #[test]
    fn closing_the_panel_drops_the_review_and_an_empty_thread_has_no_selection() {
        let chat = ChatId::new_v7();
        let mut model = open(chat, vec![group("apex", &[])]);
        model.update(Event::Input(ChangesInput::SetOpen { open: true }));
        let empty = review(&model);
        assert!(empty.selected.is_none() && paths(&empty).is_empty());
        assert_eq!(
            empty.tabs.len(),
            3,
            "the tabs stay so the base can be switched back"
        );
        model.update(Event::Input(ChangesInput::SetOpen { open: false }));
        assert!(model.view().review.is_none());
    }

    fn input(model: &mut ChatChangesModel, input: ChangesInput) -> Vec<Effect> {
        model.update(Event::Input(input))
    }

    #[test]
    fn looked_at_marks_show_in_the_check_the_bar_and_toggle_with_v() {
        let chat = ChatId::new_v7();
        let a = group("apex", &["a.rs", "b.rs", "c.rs"]);
        let checkout = a.checkout_id.expect("checkout");
        let mut model = open(chat, vec![a]);
        input(&mut model, ChangesInput::SetOpen { open: true });
        let progress = review(&model).progress;
        assert_eq!((progress.looked, progress.total), (0, 3));
        assert_eq!(progress.count_label, "0 of 3 files");
        assert!(
            review(&model).repositories[0].dirs[0]
                .files
                .iter()
                .all(|f| !f.looked_at && f.can_mark)
        );

        // V marks the shown (first) file: the check, the bar and the daemon's call.
        let effects = input(&mut model, ChangesInput::ToggleSelectedLookedAt);
        assert_eq!(
            effects,
            [Effect::MarkChatFile {
                chat_id: chat,
                checkout_id: checkout,
                path: "a.rs".to_owned(),
                fingerprint: "fp-a.rs".to_owned(),
            }]
        );
        let shown = review(&model);
        assert_eq!(shown.progress.count_label, "1 of 3 files");
        assert_eq!(shown.progress.percent, 33);
        let first = &shown.repositories[0].dirs[0].files[0];
        assert!(first.looked_at);
        assert_eq!(first.check_label, "Looked at");
        let selected = shown.selected.expect("selected");
        assert_eq!(
            (
                selected.looked_at,
                selected.mark_label.as_str(),
                selected.mark_shortcut.as_str()
            ),
            (true, "Looked at", "V")
        );

        // V again takes it off.
        let effects = input(&mut model, ChangesInput::ToggleSelectedLookedAt);
        assert_eq!(
            effects,
            [Effect::UnmarkChatFile {
                chat_id: chat,
                checkout_id: checkout,
                path: "a.rs".to_owned(),
            }]
        );
        assert_eq!(review(&model).progress.looked, 0);
        // The check of another file marks that one.
        let key = model.view().groups[0].key.clone();
        let effects = input(
            &mut model,
            ChangesInput::ToggleLookedAt {
                key,
                path: "c.rs".to_owned(),
            },
        );
        assert!(
            matches!(effects.as_slice(), [Effect::MarkChatFile { path, .. }] if path == "c.rs")
        );
    }

    #[test]
    fn a_file_the_daemon_says_changed_again_is_not_looked_at_and_a_failed_mark_reloads() {
        let chat = ChatId::new_v7();
        let mut a = group("apex", &["a.rs"]);
        a.diff.files[0].looked_at = true;
        let mut model = open(chat, vec![a.clone()]);
        input(&mut model, ChangesInput::SetOpen { open: true });
        assert_eq!(review(&model).progress.looked, 1);
        // The next read comes back with a new fingerprint and no `looked_at`.
        let effects = model.update(Event::TurnSettled);
        let Some(Effect::LoadChatChanges { generation, .. }) = effects.first() else {
            panic!("no load");
        };
        a.diff.files[0].fingerprint = "fp-changed".to_owned();
        a.diff.files[0].looked_at = false;
        model.update(Event::Loaded {
            generation: *generation,
            outcome: Ok(ChatChanges {
                groups: vec![a],
                ..Default::default()
            }),
        });
        assert_eq!(review(&model).progress.looked, 0);
        assert!(!review(&model).selected.expect("selected").looked_at);
        // A mark the daemon refused reads the changes again.
        let failure = ClientFailure::new(FailureKind::Other, "no");
        let effects = model.update(Event::MarkDone {
            outcome: Err(failure),
        });
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadChatChanges { .. }))
        );
    }

    #[test]
    fn a_line_comment_becomes_a_quoted_block_with_the_file_and_line() {
        let chat = ChatId::new_v7();
        let mut model = open(chat, vec![group("apex", &["a.rs"])]);
        input(&mut model, ChangesInput::SetOpen { open: true });
        // Nothing picked: it cannot be added.
        let comment = review(&model).selected.expect("selected").comment;
        assert!(!comment.can_submit && comment.target.is_none());
        input(
            &mut model,
            ChangesInput::SetCommentText {
                text: "why?".to_owned(),
            },
        );
        assert_eq!(model.take_comment(), None);

        // Line 1 of the hunk is the added `    b();` at new line 2.
        input(
            &mut model,
            ChangesInput::PickCommentLine { hunk: 0, line: 1 },
        );
        let shown = review(&model).selected.expect("selected");
        assert!(shown.hunks[0].lines[1].picked);
        assert_eq!(shown.hunks[0].lines[1].new_line, Some(2));
        assert_eq!(shown.comment.target.as_deref(), Some("a.rs:2"));
        assert!(shown.comment.can_submit);
        let note = model.take_comment().expect("a comment");
        assert_eq!(
            (
                note.path.as_str(),
                note.line,
                note.line_text.as_str(),
                note.comment.as_str()
            ),
            ("a.rs", 2, "    b();", "why?")
        );
        // It is taken: the box is empty, the line let go, and the thread is back on its chat.
        assert_eq!(model.take_comment(), None);
        assert_eq!(model.pane(), ThreadPane::Chat);
        assert!(model.view().review.is_none());
        input(&mut model, ChangesInput::SetOpen { open: true });
        assert!(
            review(&model)
                .selected
                .expect("selected")
                .comment
                .target
                .is_none()
        );

        // Picking the same line twice lets it go.
        input(
            &mut model,
            ChangesInput::PickCommentLine { hunk: 0, line: 0 },
        );
        input(
            &mut model,
            ChangesInput::PickCommentLine { hunk: 0, line: 0 },
        );
        assert!(
            review(&model)
                .selected
                .expect("selected")
                .comment
                .target
                .is_none()
        );
    }

    #[test]
    fn asking_about_a_line_needs_no_comment_and_a_split_stays() {
        let chat = ChatId::new_v7();
        let mut model = open(chat, vec![group("apex", &["a.rs"])]);
        input(
            &mut model,
            ChangesInput::SetPane {
                pane: SidePane::Changes.split(),
            },
        );
        input(
            &mut model,
            ChangesInput::PickCommentLine { hunk: 0, line: 1 },
        );
        let comment = review(&model).selected.expect("selected").comment;
        assert_eq!(comment.submit_label, "Ask about this line");
        assert!(comment.can_submit, "the line alone is enough");
        let note = model.take_comment().expect("the reference");
        assert_eq!((note.line, note.comment.as_str()), (2, ""));
        // Beside the chat, the changes stay where they are.
        assert_eq!(model.pane(), SidePane::Changes.split());
    }

    #[test]
    fn the_switch_picks_chat_changes_or_the_split_and_opening_keeps_a_split() {
        let chat = ChatId::new_v7();
        let mut model = open(chat, vec![group("apex", &["a.rs"])]);
        assert_eq!(model.view().pane, ThreadPane::Chat);
        input(
            &mut model,
            ChangesInput::SetPane {
                pane: ThreadPane::Changes,
            },
        );
        let view = model.view();
        assert!(view.open && view.review.is_some() && view.can_split);
        input(
            &mut model,
            ChangesInput::SetPane {
                pane: SidePane::Changes.split(),
            },
        );
        // The toolbar's Changes and a changed file open the changes without undoing a split.
        input(&mut model, ChangesInput::SetOpen { open: true });
        assert_eq!(model.pane(), SidePane::Changes.split());
        input(&mut model, ChangesInput::SetOpen { open: false });
        assert_eq!(model.pane(), ThreadPane::Chat);
        assert!(model.view().review.is_none());

        // The browser is a pane of its own, alone or beside the chat; closing the changes leaves
        // it, and opening the changes from a browser split keeps the split.
        input(
            &mut model,
            ChangesInput::SetPane {
                pane: ThreadPane::Browser,
            },
        );
        assert!(!model.view().open && model.view().review.is_none());
        input(&mut model, ChangesInput::SetOpen { open: false });
        assert_eq!(model.pane(), ThreadPane::Browser);
        input(&mut model, ChangesInput::SetOpen { open: true });
        assert_eq!(model.pane(), ThreadPane::Changes);
        input(
            &mut model,
            ChangesInput::SetPane {
                pane: SidePane::Browser.split(),
            },
        );
        assert!(model.pane().shows_browser() && model.pane().shows_chat());
        input(&mut model, ChangesInput::SetOpen { open: true });
        assert_eq!(model.pane(), SidePane::Changes.split());

        // So is the Devices pane.
        for pane in [ThreadPane::Devices, SidePane::Devices.split()] {
            input(&mut model, ChangesInput::SetPane { pane });
            assert!(model.pane().shows_devices() && !model.view().open);
            assert_eq!(model.pane().shows_chat(), pane.is_split());
            assert_eq!(model.pane().narrow(), ThreadPane::Devices);
        }

        // A thread not started has only its chat.
        let mut new = ChatChangesModel::new(None);
        new.update(Event::Input(ChangesInput::SetPane {
            pane: ThreadPane::Changes,
        }));
        new.restore_pane(SidePane::Changes.split());
        assert_eq!(new.pane(), ThreadPane::Chat);
    }

    #[test]
    fn the_bar_says_how_many_files_commit_and_ship_opens_a_draft_by_default() {
        let chat = ChatId::new_v7();
        let mut model = open(chat, vec![group("apex", &["a.rs", "b.rs"])]);
        let view = model.view();
        assert_eq!(view.groups[0].commit_label, "Commit 2 files");
        assert_eq!(view.ship_all_label, "Ship as draft PR");
        let effects = model.update(Event::Input(ChangesInput::ShipAll));
        assert!(matches!(
            effects.as_slice(),
            [Effect::ShipChat {
                draft: Some(true),
                ..
            }]
        ));
        let mut two = open(
            chat,
            vec![group("apex", &["a.rs"]), group("web", &["b.rs"])],
        );
        two.update(Event::Input(ChangesInput::SetDraft { draft: false }));
        assert_eq!(two.view().ship_all_label, "Ship all as PRs");
    }

    /// Press an edit step's "Open diff" and answer the read it asks for with `groups`.
    fn reveal(model: &mut ChatChangesModel, path: &str, groups: Vec<RepoChanges>) -> Vec<Effect> {
        let effects = model.update(Event::Input(ChangesInput::RevealPath {
            path: path.to_owned(),
            turn_id: None,
        }));
        let Some(Effect::LoadChatChanges { generation, .. }) = effects.first() else {
            panic!("no load: {effects:?}");
        };
        model.update(Event::Loaded {
            generation: *generation,
            outcome: Ok(ChatChanges {
                groups,
                ..Default::default()
            }),
        })
    }

    #[test]
    fn a_path_opens_its_file_in_the_repository_that_holds_it() {
        let chat = ChatId::new_v7();
        let (a, mut b) = (
            group("apex", &["src/lib.rs"]),
            group("web", &["x.ts", "src/lib.rs"]),
        );
        // Nothing read yet: the press reads, then reveals.
        let mut model = ChatChangesModel::new(Some(chat));
        model.set_online(true);
        let groups = vec![a, b.clone()];
        assert!(reveal(&mut model, "/work/web/src/lib.rs", groups.clone()).is_empty());
        let view = model.view();
        assert!(view.open);
        let selected = view
            .review
            .and_then(|r| r.selected)
            .expect("a selected file");
        assert_eq!(
            (selected.key.as_str(), selected.path.as_str()),
            (key(&b).as_str(), "src/lib.rs")
        );
        assert!(!selected.hunks.is_empty());
        assert!(view.groups[1].files[1].expanded);
        assert!(!view.groups[0].files[0].expanded);

        // A file renamed since opens where it went.
        b.diff.files[0].original_path = Some("old.ts".to_owned());
        assert!(reveal(&mut model, "/work/web/old.ts", vec![b]).is_empty());
        let selected = model.view().review.and_then(|r| r.selected);
        assert_eq!(selected.map(|s| s.path).as_deref(), Some("x.ts"));
    }

    #[test]
    fn a_file_with_no_change_left_says_so_and_opens_nothing() {
        let chat = ChatId::new_v7();
        let groups = vec![group("apex", &["src/lib.rs"])];
        let mut model = open(chat, groups.clone());
        let effects = reveal(&mut model, "/work/apex/reverted.rs", groups.clone());
        assert_eq!(titles(&effects), ["No change left in reverted.rs"]);
        assert!(!model.view().open);

        // Offline, what was read last answers; with nothing read, the press says why not.
        model.set_online(false);
        let press = |model: &mut ChatChangesModel| {
            model.update(Event::Input(ChangesInput::RevealPath {
                path: "/work/apex/src/lib.rs".to_owned(),
                turn_id: None,
            }))
        };
        assert!(press(&mut model).is_empty());
        assert!(model.view().open);
        let mut unread = ChatChangesModel::new(Some(chat));
        assert_eq!(titles(&press(&mut unread)), ["Could not open the diff"]);
        assert!(!unread.view().open);
    }

    fn commits_of(shas: &[&str]) -> ChatCommits {
        ChatCommits {
            scope: CommitsScope::Branch,
            default_branch: "main".to_owned(),
            commits: shas
                .iter()
                .enumerate()
                .map(|(n, sha)| ot_client::ChatCommit {
                    sha: (*sha).to_owned(),
                    subject: format!("commit {n}"),
                    committed_at: 1_700_000_000 - i64::try_from(n).unwrap_or(0) * 60,
                })
                .collect(),
        }
    }

    /// A model on the Commits tab with the list `shas` read.
    fn on_commits(shas: &[&str]) -> (ChatChangesModel, ChatId, CheckoutId) {
        let chat = ChatId::new_v7();
        let a = group("apex", &["src/a.rs"]);
        let checkout = a.checkout_id.expect("a checkout");
        let mut model = open(chat, vec![a]);
        let effects = model.update(Event::Input(ChangesInput::SetOpen { open: true }));
        assert!(effects.is_empty());
        let effects = model.update(Event::Input(ChangesInput::SetBase {
            base: ChangesBaseChoice::Commits,
        }));
        let Some(Effect::LoadChatChanges { generation, .. }) = effects.first() else {
            panic!("no load: {effects:?}");
        };
        let effects = model.update(Event::Loaded {
            generation: *generation,
            outcome: Ok(ChatChanges {
                groups: vec![group("apex", &["src/a.rs"]).with_checkout(checkout)],
                ..Default::default()
            }),
        });
        let Some(Effect::LoadChatCommits { generation, .. }) = effects.first() else {
            panic!("no commits load: {effects:?}");
        };
        model.update(Event::CommitsLoaded {
            generation: *generation,
            outcome: Ok(commits_of(shas)),
        });
        (model, chat, checkout)
    }

    trait WithCheckout {
        fn with_checkout(self, id: CheckoutId) -> Self;
    }

    impl WithCheckout for RepoChanges {
        fn with_checkout(mut self, id: CheckoutId) -> Self {
            self.checkout_id = Some(id);
            self
        }
    }

    fn pick(model: &mut ChatChangesModel, sha: &str, files: &[&str]) {
        let effects = model.update(Event::Input(ChangesInput::PickCommit {
            sha: sha.to_owned(),
        }));
        let Some(Effect::LoadChatCommit {
            generation, sha, ..
        }) = effects.first()
        else {
            panic!("no commit load: {effects:?}");
        };
        model.update(Event::CommitLoaded {
            generation: *generation,
            sha: sha.clone(),
            outcome: Ok(ot_client::RepoDiff {
                base_ref: format!("{sha}^"),
                files: files.iter().map(|p| file(p)).collect(),
                truncated: false,
                note: None,
            }),
        });
    }

    #[test]
    fn the_commits_tab_lists_the_commits_and_picking_one_loads_its_diff_read_only() {
        let (mut model, _, _) = on_commits(&["aaaaaaaa11", "bbbbbbbb22"]);
        let view = model.view();
        assert!(view.read_only);
        let commits = view
            .review
            .as_ref()
            .and_then(|r| r.commits.as_ref())
            .expect("commits");
        assert_eq!(commits.heading, "Commits on this branch");
        assert_eq!(commits.rows.len(), 2);
        assert_eq!(commits.rows[0].short_sha, "aaaaaaa");
        assert!(commits.picked.is_none());
        let tab = view
            .review
            .as_ref()
            .and_then(|r| r.tabs.iter().find(|t| t.selected))
            .expect("a tab");
        assert_eq!((tab.label.as_str(), tab.count), ("Commits", Some(2)));

        pick(&mut model, "bbbbbbbb22", &["src/b.rs", "src/c.rs"]);
        let view = model.view();
        let review = view.review.as_ref().expect("review");
        let selected = review.selected.as_ref().expect("a file");
        assert_eq!(selected.path, "src/b.rs");
        assert!(!selected.can_mark);
        let picked = review
            .commits
            .as_ref()
            .and_then(|c| c.picked.as_ref())
            .expect("picked");
        assert_eq!(picked.position_label, "2 of 2");
        assert!(!view.groups[0].can_commit && !view.groups[0].can_push);
        assert!(!view.can_ship_all);
        // Back to the list.
        model.update(Event::Input(ChangesInput::CloseCommit));
        assert!(
            model
                .view()
                .review
                .expect("review")
                .commits
                .expect("commits")
                .picked
                .is_none()
        );
    }

    #[test]
    fn next_and_previous_step_through_the_list_and_stop_at_its_ends() {
        let (mut model, _, _) = on_commits(&["aaaaaaaa11", "bbbbbbbb22", "cccccccc33"]);
        let step = |model: &mut ChatChangesModel, direction| {
            model.update(Event::Input(ChangesInput::StepCommit { direction }))
        };
        // From the list, Next opens the newest.
        let effects = step(&mut model, StepDirection::Next);
        assert!(matches!(
            effects.as_slice(),
            [Effect::LoadChatCommit { sha, .. }] if sha == "aaaaaaaa11"
        ));
        pick(&mut model, "aaaaaaaa11", &["src/a.rs"]);
        assert!(step(&mut model, StepDirection::Previous).is_empty());
        let effects = step(&mut model, StepDirection::Next);
        assert!(matches!(
            effects.as_slice(),
            [Effect::LoadChatCommit { sha, .. }] if sha == "bbbbbbbb22"
        ));
        pick(&mut model, "cccccccc33", &["src/a.rs"]);
        assert!(step(&mut model, StepDirection::Next).is_empty());
        let effects = step(&mut model, StepDirection::Previous);
        assert!(matches!(
            effects.as_slice(),
            [Effect::LoadChatCommit { sha, .. }] if sha == "bbbbbbbb22"
        ));
        // A sha the list does not have is not opened.
        assert!(
            model
                .update(Event::Input(ChangesInput::PickCommit {
                    sha: "x".to_owned()
                }))
                .is_empty()
        );
    }

    #[test]
    fn a_comment_on_a_commits_line_names_the_commit() {
        let (mut model, _, _) = on_commits(&["aaaaaaaa11"]);
        pick(&mut model, "aaaaaaaa11", &["src/a.rs"]);
        model.update(Event::Input(ChangesInput::PickCommentLine {
            hunk: 0,
            line: 1,
        }));
        model.update(Event::Input(ChangesInput::SetCommentText {
            text: "why?".to_owned(),
        }));
        let note = model.take_comment().expect("a comment");
        assert_eq!(note.commit.as_deref(), Some("aaaaaaa"));
        let chip = crate::context_chips::ContextChip::ReviewComment { number: 1, note };
        assert!(chip.title().starts_with("aaaaaaa "));
        assert!(chip.prompt_block(false).contains("of commit aaaaaaa"));
        // The branch's own comments name none.
        let chat = ChatId::new_v7();
        let mut branch = open(chat, vec![group("apex", &["src/a.rs"])]);
        branch.update(Event::Input(ChangesInput::SetOpen { open: true }));
        branch.update(Event::Input(ChangesInput::PickCommentLine {
            hunk: 0,
            line: 1,
        }));
        assert_eq!(branch.take_comment().expect("a comment").commit, None);
    }

    fn find_label(model: &ChatChangesModel) -> String {
        review(model).find.expect("find bar").count_label
    }

    fn find_for(query: &str) -> ChatChangesModel {
        let a = group("apex", &["src/B.rs", "a.rs", "c.rs"]);
        let mut model = open(ChatId::new_v7(), vec![a]);
        input(&mut model, ChangesInput::SetOpen { open: true });
        input(&mut model, ChangesInput::OpenFind);
        input(
            &mut model,
            ChangesInput::SetFindQuery {
                text: query.to_owned(),
            },
        );
        model
    }

    #[test]
    fn find_matches_paths_and_lines_of_every_file_ignoring_case() {
        // "B" is in the first path and in every file's `b();` line: four matches, the path's first.
        let model = find_for("B");
        assert_eq!(find_label(&model), "1 of 4");
        let selected = review(&model).selected.expect("selected");
        assert_eq!(selected.path, "src/B.rs");
        assert_eq!(selected.path_find.len(), 1);
        assert!(selected.path_find[0].current);
        // The line's match is marked too, but the path's is the current one.
        let line = &selected.hunks[0].lines[1];
        assert_eq!(line.find.len(), 1);
        assert!(!line.find[0].current);
        assert_eq!(find_label(&find_for("zzz")), "No matches");
        assert_eq!(find_label(&find_for("")), "");
    }

    #[test]
    fn find_steps_across_files_and_wraps() {
        let mut model = find_for("b();");
        assert_eq!(find_label(&model), "1 of 3");
        let shown = |model: &ChatChangesModel| review(model).selected.expect("selected").path;
        assert_eq!(shown(&model), "src/B.rs");
        let line = &review(&model).selected.expect("selected").hunks[0].lines[1];
        assert_eq!(line.find.len(), 1);
        assert!(line.find[0].current);
        input(&mut model, ChangesInput::FindNext);
        assert_eq!(
            (find_label(&model).as_str(), shown(&model).as_str()),
            ("2 of 3", "a.rs")
        );
        input(&mut model, ChangesInput::FindNext);
        input(&mut model, ChangesInput::FindNext);
        assert_eq!(
            (find_label(&model).as_str(), shown(&model).as_str()),
            ("1 of 3", "src/B.rs")
        );
        input(&mut model, ChangesInput::FindPrevious);
        assert_eq!(
            (find_label(&model).as_str(), shown(&model).as_str()),
            ("3 of 3", "c.rs")
        );
        input(&mut model, ChangesInput::CloseFind);
        assert!(review(&model).find.is_none());
    }

    #[test]
    fn find_opens_a_collapsed_file_for_its_match_and_close_folds_it_back() {
        let mut model = find_for("b();");
        model.set_options(DiffOptions {
            collapsed: true,
            ..DiffOptions::default()
        });
        // The first match's file was opened by the find before the option was on; step on.
        input(&mut model, ChangesInput::FindNext);
        let selected = review(&model).selected.expect("selected");
        assert_eq!(selected.path, "a.rs");
        assert!(selected.find_opened);
        input(&mut model, ChangesInput::CloseFind);
        let selected = review(&model).selected.expect("selected");
        assert!(
            !selected.find_opened
                && selected
                    .hunks
                    .iter()
                    .all(|h| h.lines.iter().all(|l| l.find.is_empty()))
        );
    }
}
