//! One pull request's page (plan 01a2a1b0): Overview, Conversation, Checks, Commits and Files.
//!
//! The page asks `pullRequests.get` (and `pullRequests.capabilities`, for what the forge lets it
//! write) once when it opens and again after a write or a refresh. Every tab but Files is drawn
//! from that one [`PullRequestDetail`]. The files come by the page from `pullRequests.files`,
//! asked for at the same time ([`crate::pull_request_files`]). Files does not draw a diff of its own: the forge's patches are read into
//! the same `FileDiff` and `ChangesReviewView` the thread's Changes view and a task's review use,
//! so the file list, the diff, and the unified, split, whitespace and colourblind options are
//! those views' own.

use std::collections::{HashMap, HashSet};

use ot_client::domain::propose_merge_message;
use ot_client::domain::{
    Capability, CiJob, CiJobLog, CiJobStatus, CiPipeline, DraftReviewComment, DraftReviewCommentId,
    MergeMethod, MergeRequest, NewDraftReviewComment, PullRequestCapabilities,
    PullRequestCheckState, PullRequestComment, PullRequestDetail, PullRequestFile,
    PullRequestFilesPage, PullRequestMergeability, PullRequestPart, PullRequestReviewState,
    PullRequestReviewThread, PullRequestStack, PullRequestWrite, RepositoryId,
    RepositoryPullRequestState, ReviewGuide, ReviewLineSide, ReviewSubmission, ReviewVerdict,
    StackActionResult, StackLayerStatus, UnixMillis, ViewedFile,
};
use ot_client::{DiffHunk, DiffLine, DiffLineKind, FileChangeKind, FileDiff};

use crate::app::Intent;
use crate::chat_changes::{
    ChangedFileView, ChangesInput, ChangesReviewView, DiffLineKindView, DiffLineView,
    HunkGuideView, LineCommentView, ReviewCommentView, ReviewProgressView, ReviewRepositoryView,
    ReviewSelectedView, changed_file_view, file_kind_label, hunk_views, review_dirs, review_order,
};
use crate::client::{ClientFailure, StackActionKind};
use crate::common::{Tone, count_of};
use crate::diff_options::DiffOptions;
use crate::effect::Effect;
use crate::pull_request_files::{
    Answered, LoadedFile, LoadedFiles, PullRequestFileNoteView, PullRequestMoreFilesView,
};
use crate::pull_request_offline::{self, QueuedWrite, SavedPullRequest, SkipReason};
use crate::route_toolbar::UnderlineTabView;
use crate::stepper::StepDirection;

/// The key the Files tab's one repository is listed under.
const KEY: &str = "pull-request";

/// The page's tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PullRequestTab {
    #[default]
    Overview,
    Conversation,
    Checks,
    Commits,
    Files,
}

impl PullRequestTab {
    /// Every tab, in the order they are drawn.
    pub const ALL: [Self; 5] = [
        Self::Overview,
        Self::Conversation,
        Self::Checks,
        Self::Commits,
        Self::Files,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Conversation => "Conversation",
            Self::Checks => "Checks",
            Self::Commits => "Commits",
            Self::Files => "Files",
        }
    }
}

/// What the user can do on the page. A UI sends these through `Intent::PullRequest`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PullRequestInput {
    Refresh,
    /// The next page of files, or the one that failed again.
    LoadMoreFiles,
    SelectTab {
        tab: PullRequestTab,
    },
    /// The Files tab's file list and stepping, as the Changes view sends them.
    Review {
        input: ChangesInput,
    },
    /// The text of the new conversation comment.
    CommentText {
        text: String,
    },
    SubmitComment,
    /// Send the comment box's text as a review with this verdict, with no line comments. It
    /// waits for the daemon when the phone is away.
    SendReview {
        kind: PullRequestReviewKind,
    },
    StartReply {
        thread_id: String,
    },
    ReplyText {
        text: String,
    },
    SubmitReply,
    CancelReply,
    /// Mark a review thread resolved, or open again.
    SetResolved {
        thread_id: String,
        resolved: bool,
    },
    /// Put a draft line comment (`LineCommentView::id`) in the comment box to change it.
    EditDraft {
        id: String,
    },
    /// Delete a draft line comment.
    DeleteDraft {
        id: String,
    },
    /// Leave the draft in the comment box as it was.
    CancelDraftEdit,
    /// Pick what Submit review sends.
    SetReviewKind {
        kind: PullRequestReviewKind,
    },
    /// The review's summary text.
    SummaryText {
        text: String,
    },
    /// Send every current draft as one review.
    SubmitReview,
    /// Pick how to merge: `merge`, `squash` or `rebase` (`PullRequestMergeChoiceView::id`).
    SetMergeMethod {
        id: String,
    },
    /// The merge commit's title, as edited.
    MergeTitleText {
        text: String,
    },
    /// The merge commit's body, as edited.
    MergeBodyText {
        text: String,
    },
    /// Merge with the picked method and the message in the boxes.
    SubmitMerge,
    /// Turn auto-merge on or off.
    SetAutoMerge {
        on: bool,
    },
    /// Open a pull request that reverts this merged one (GitHub).
    Revert,
    /// Approve the workflow runs a fork's pull request left waiting (GitHub).
    ApproveRuns,
    /// Open the log of a CI job under the Checks tab's job list.
    OpenCiLog {
        job_id: String,
    },
    CloseCiLog,
    /// Restart a failed or cancelled CI job.
    RetryCiJob {
        job_id: String,
    },
    /// Merge every layer of the stack this pull request is in, bottom first.
    MergeStack,
    /// Rebase every layer of the stack onto its base now and push them.
    RebaseStack,
    /// Have the agent write the review guide (again, when the pull request has moved on).
    GenerateGuide,
    /// Start stepping through the guide from its first stop, on the Files tab.
    FollowGuide,
    /// Leave the guide; the Files tab goes back to the plain file list.
    StopGuide,
    /// The next or the previous stop of the guide.
    GuideStep {
        next: bool,
    },
    /// The stop at `index` in the guide's list.
    GuideGoto {
        index: u32,
    },
}

/// What a submitted review says about the pull request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PullRequestReviewKind {
    #[default]
    Comment,
    Approve,
    RequestChanges,
}

impl PullRequestReviewKind {
    const ALL: [Self; 3] = [Self::Comment, Self::Approve, Self::RequestChanges];

    const fn label(self) -> &'static str {
        match self {
            Self::Comment => "Comment",
            Self::Approve => "Approve",
            Self::RequestChanges => "Request changes",
        }
    }

    const fn verdict(self) -> ReviewVerdict {
        match self {
            Self::Comment => ReviewVerdict::Comment,
            Self::Approve => ReviewVerdict::Approve,
            Self::RequestChanges => ReviewVerdict::RequestChanges,
        }
    }
}

/// What can happen to the page.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The page came on screen for a pull request: read it, unless it is already loaded.
    Opened {
        repository_id: RepositoryId,
        number: u64,
    },
    Refresh,
    Input(PullRequestInput),
    Loaded {
        generation: u64,
        detail: Box<PullRequestDetail>,
        capabilities: Option<Box<PullRequestCapabilities>>,
    },
    LoadFailed {
        generation: u64,
        failure: ClientFailure,
    },
    /// One page of files was read, or could not be.
    FilesLoaded {
        ask: u64,
        outcome: Result<Box<PullRequestFilesPage>, ClientFailure>,
    },
    /// This machine holds no sign-in for the forge, so the page was read through the linked
    /// machine `machine` that does (plan 01a2a1b0): reviews go through it too.
    LoadedVia {
        generation: u64,
        machine: String,
        detail: Box<PullRequestDetail>,
        capabilities: Option<Box<PullRequestCapabilities>>,
    },
    /// No sign-in here and no linked machine holding one: `hint` says how to sign in.
    SignedOut {
        generation: u64,
        hint: String,
    },
    /// A write was answered.
    Written {
        outcome: Result<(), String>,
    },
    /// A revert was answered: the pull request it opened, which the app then opens.
    Reverted {
        repository_id: RepositoryId,
        outcome: Result<ot_client::domain::RevertedPullRequest, String>,
    },
    /// The draft line comments were read, or read again after one was added, changed or deleted.
    DraftsLoaded {
        repository_id: RepositoryId,
        number: u64,
        outcome: Result<Vec<DraftReviewComment>, String>,
    },
    /// The files marked viewed were read, or read again after a mark or an unmark. otd has
    /// already dropped a mark whose file a push changed and has taken in what the forge holds.
    ViewedLoaded {
        repository_id: RepositoryId,
        number: u64,
        outcome: Result<Vec<ViewedFile>, String>,
    },
    /// The stack the pull request is in was read; none when it stands alone.
    StackLoaded {
        repository_id: RepositoryId,
        number: u64,
        outcome: Result<Option<PullRequestStack>, String>,
    },
    /// The review guide otd keeps was read; none before one is written.
    GuideLoaded {
        repository_id: RepositoryId,
        number: u64,
        outcome: Result<Option<ReviewGuide>, String>,
    },
    /// The agent's guide was written, or why it was not.
    GuideWritten {
        repository_id: RepositoryId,
        number: u64,
        outcome: Result<ReviewGuide, String>,
    },
    /// The newest pipeline's jobs were read; none when the forge has no pipeline to show.
    CiLoaded {
        repository_id: RepositoryId,
        number: u64,
        outcome: Result<Option<CiPipeline>, String>,
    },
    /// The tail of a job's log was read.
    CiLogLoaded {
        repository_id: RepositoryId,
        number: u64,
        job_id: String,
        outcome: Result<CiJobLog, String>,
    },
    /// A retry was answered.
    CiRetried {
        repository_id: RepositoryId,
        number: u64,
        job_id: String,
        outcome: Result<CiJob, String>,
    },
    /// A write that waited for the daemon was answered.
    QueueAnswered {
        repository_id: RepositoryId,
        number: u64,
        at: UnixMillis,
        outcome: pull_request_offline::Outcome,
    },
    /// What waited has been sent, or the connection was lost on the way.
    QueueSent {
        lost: bool,
    },
    /// A Merge stack or Rebase stack was answered.
    StackDone {
        merge: bool,
        outcome: Result<StackActionResult, String>,
    },
}

/// One way to submit the review, in the bar's choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestReviewChoiceView {
    pub kind: PullRequestReviewKind,
    pub label: String,
    pub selected: bool,
    /// Why the forge cannot take this verdict.
    pub disabled_reason: Option<String>,
}

/// A draft whose line the pull request's head commit no longer has as it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutdatedDraftView {
    pub id: String,
    /// `src/lib.rs:12`.
    pub location: String,
    pub body: String,
}

/// The pending review: how many drafts wait, and Submit review.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestReviewBarView {
    /// "3 draft comments".
    pub count_label: String,
    pub choices: Vec<PullRequestReviewChoiceView>,
    pub summary: String,
    pub can_submit: bool,
    /// Why Submit review cannot be pressed.
    pub disabled_reason: Option<String>,
    /// "1 comment is outdated and stays here: its line changed in a newer push."
    pub outdated_note: Option<String>,
    pub outdated: Vec<OutdatedDraftView>,
}

/// One person with their review state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestReviewerView {
    pub login: String,
    pub state_label: String,
    pub tone: Tone,
}

/// A labelled fact of the Overview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestFactView {
    pub label: String,
    pub value: String,
    pub tone: Option<Tone>,
}

/// One comment, in the conversation or in a review thread.
#[derive(Clone, Debug, PartialEq)]
pub struct PullRequestCommentView {
    pub key: String,
    pub author: String,
    pub when: Option<String>,
    pub body: ot_markdown::Document,
}

/// The reply box under a review thread, while it is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestReplyView {
    pub text: String,
    pub can_send: bool,
}

/// A discussion on a line of the diff.
#[derive(Clone, Debug, PartialEq)]
pub struct PullRequestThreadItemView {
    pub id: String,
    /// `src/lib.rs:12`.
    pub location: String,
    pub resolved: bool,
    pub comments: Vec<PullRequestCommentView>,
    /// Reply and Resolve, each with why it cannot be used when it cannot.
    pub reply_disabled: Option<String>,
    pub resolve_label: Option<String>,
    pub resolve_disabled: Option<String>,
    pub reply: Option<PullRequestReplyView>,
}

/// The box for a new conversation comment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestNewCommentView {
    pub text: String,
    /// Approve and Request changes: the box's text as a review, which waits for the daemon when
    /// it is away.
    pub reviews: Vec<PullRequestReviewChoiceView>,
    pub can_send: bool,
    pub disabled_reason: Option<String>,
}

/// One check or CI job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestCheckView {
    pub name: String,
    pub state_label: String,
    pub tone: Tone,
    /// Its page on the forge.
    pub open: Option<Intent>,
}

/// One commit of the pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestCommitView {
    pub sha: String,
    pub short_sha: String,
    pub headline: String,
    pub author: Option<String>,
}

/// One way to merge, in the merge control's picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestMergeChoiceView {
    /// `merge`, `squash` or `rebase`.
    pub id: String,
    /// "Squash": short, as the button under the picker has the full name.
    pub label: String,
    pub selected: bool,
}

/// The merge control on the Overview tab; none once the pull request is not open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestMergeView {
    /// Only the methods the repository allows.
    pub choices: Vec<PullRequestMergeChoiceView>,
    /// What could not be read and a merge should not be made without ("The checks could not be
    /// read"); Merge itself stays the user's to press.
    pub caution: Option<String>,
    /// Why a method is missing, when the repository turned it off.
    pub methods_note: Option<String>,
    /// The commit title and body to send; a rebase makes no commit, so it shows neither.
    pub show_message: bool,
    pub title: String,
    pub body: String,
    /// "Agent credits are left out of this message."
    pub credits_note: Option<String>,
    /// "Squash and merge".
    pub merge_label: String,
    pub can_merge: bool,
    pub merge_disabled: Option<String>,
    pub auto_merge_label: String,
    pub auto_merge: bool,
    pub can_auto_merge: bool,
    /// Why auto-merge cannot be changed; the reason, never a hidden control.
    pub auto_merge_disabled: Option<String>,
}

/// One layer of the stack, bottom layer first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestStackLayerView {
    pub number_label: String,
    pub title: String,
    /// `feature → main`.
    pub branches: String,
    /// The pull request the page is on.
    pub current: bool,
    /// What the last Merge stack or Rebase stack did to it.
    pub status_label: Option<String>,
    pub status_tone: Tone,
    /// Why it stopped, or what happened to it.
    pub detail: Option<String>,
    /// Opens that layer's page; none for the current one.
    pub open: Option<Intent>,
}

/// The stack this pull request belongs to, with Merge stack and Rebase stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestStackView {
    /// `Stacked on main`.
    pub base_label: String,
    pub layers: Vec<PullRequestStackLayerView>,
    pub merge_label: String,
    pub can_merge: bool,
    pub merge_disabled: Option<String>,
    pub rebase_label: String,
    pub can_rebase: bool,
    pub rebase_disabled: Option<String>,
    /// "Merging 3 pull requests…" while one runs.
    pub running: Option<String>,
    /// What the last action did, in one line.
    pub summary: Option<String>,
    pub summary_tone: Tone,
}

/// The Overview tab.
#[derive(Clone, Debug, PartialEq)]
pub struct PullRequestOverviewView {
    pub description: Option<ot_markdown::Document>,
    pub facts: Vec<PullRequestFactView>,
    pub reviewers: Vec<PullRequestReviewerView>,
    /// Why what the reviewers said is unknown, when it could not be read.
    pub reviewers_note: Option<String>,
    pub labels: Vec<String>,
    pub merge: Option<PullRequestMergeView>,
    pub stack: Option<PullRequestStackView>,
}

/// The Conversation tab.
#[derive(Clone, Debug, PartialEq)]
pub struct PullRequestConversationView {
    pub comments: Vec<PullRequestCommentView>,
    /// Why the comments are unknown, when they could not be read.
    pub comments_note: Option<String>,
    pub threads: Vec<PullRequestThreadItemView>,
    /// Why there are no review threads to show, when the forge cannot give them or did not.
    pub threads_note: Option<String>,
    pub new_comment: PullRequestNewCommentView,
}

/// A button that does one thing on the forge, enabled or disabled with its reason (never hidden
/// when the forge cannot do it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestActionView {
    pub label: String,
    pub enabled: bool,
    /// Why it is disabled, or what it is waiting on.
    pub reason: Option<String>,
    /// While the action runs.
    pub busy: bool,
}

/// One CI job in the Checks tab's list by stage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestCiJobView {
    pub id: String,
    pub name: String,
    pub status_label: String,
    pub tone: Tone,
    /// "1m 34s", once it has run.
    pub duration: Option<String>,
    /// Its log is the one open below.
    pub open: bool,
    /// Retry is offered: the job failed or was cancelled.
    pub can_retry: bool,
    pub retrying: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestCiStageView {
    pub name: String,
    pub jobs: Vec<PullRequestCiJobView>,
}

/// The open job's log: its tail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestCiLogView {
    pub job_name: String,
    pub text: String,
    /// "Showing the last part of a longer log", when only the tail was read.
    pub note: Option<String>,
    /// The job is still running and the log is read again as it grows.
    pub live: bool,
    pub loading: bool,
    pub error: Option<String>,
}

/// A pipeline's jobs: GitLab runs CI as one, so the Checks tab lists them by stage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestCiView {
    pub summary: String,
    pub stages: Vec<PullRequestCiStageView>,
    pub log: Option<PullRequestCiLogView>,
    /// The pipeline's page on the forge.
    pub open: Option<Intent>,
    pub error: Option<String>,
}

/// The Checks tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestChecksView {
    /// The pipeline's jobs by stage, on a forge that runs one.
    pub ci: Option<PullRequestCiView>,
    /// "Approve and run": a fork's workflow runs wait for a maintainer.
    pub approve_runs: Option<PullRequestActionView>,
    pub summary: String,
    pub checks: Vec<PullRequestCheckView>,
    /// Why there are no checks to show, when the forge cannot give them or did not.
    pub note: Option<String>,
}

/// One stop in the review guide's list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestGuideStepView {
    /// `src/main.rs · hunk 2`.
    pub label: String,
    pub why: String,
    /// The risky spot, when the guide flags one.
    pub look_closely: Option<String>,
    /// The stop being followed.
    pub current: bool,
}

/// The review guide: its panel on the Files tab and its button in the page's header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestGuideView {
    /// What the guide says the change does.
    pub summary: Option<String>,
    /// `Written for 1a2b3c4 by claude · haiku, 2 minutes ago`; empty before one is written.
    pub status: String,
    /// The pull request has moved past the commit the guide was written for.
    pub stale: bool,
    /// The agent is writing it.
    pub writing: bool,
    pub error: Option<String>,
    /// `Generate review guide`, `Regenerate` or `Writing the guide…`.
    pub generate_label: String,
    pub can_generate: bool,
    pub generate_disabled: Option<String>,
    /// Follow guide, offered while a current guide is not being followed.
    pub can_follow: bool,
    pub following: bool,
    /// `Step 2 of 5`.
    pub step_label: String,
    pub can_previous: bool,
    pub can_next: bool,
    pub steps: Vec<PullRequestGuideStepView>,
    /// The page header's button: what it says.
    pub header_label: String,
}

/// The diff could not be read: why, over the files that are known, with "Try again".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestDiffMissingView {
    pub reason: String,
    /// It is being asked for again.
    pub retrying: bool,
    /// Asking again is possible (the daemon is there).
    pub can_retry: bool,
}

/// The Files tab: the same review the Changes view draws.
#[derive(Clone, Debug, PartialEq)]
pub struct PullRequestFilesView {
    /// The first files are on their way, and nothing is known of them yet.
    pub loading: bool,
    pub diff_missing: Option<PullRequestDiffMissingView>,
    pub review: Option<ChangesReviewView>,
    pub message: Option<String>,
    /// The row under the last file, while not all of them are loaded.
    pub more: Option<PullRequestMoreFilesView>,
    /// What happened to the files while they were read ("New commits were pushed, …").
    pub notice: Option<String>,
    /// Why the selected file has no diff to show.
    pub file_note: Option<PullRequestFileNoteView>,
    /// The guide's stop is in a file that is not loaded yet: said where its diff goes.
    pub waiting: Option<String>,
    /// The pending review; none while there are no drafts.
    pub bar: Option<PullRequestReviewBarView>,
    pub guide: PullRequestGuideView,
}

/// What the page has to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PullRequestPhase {
    /// Nothing is known yet and it is on its way: placeholders, and no claim about what it has.
    Loading,
    /// The pull request is known, as just read or as kept on the device.
    Loaded,
    /// Nothing is known and nothing is on its way: `error` says why.
    Failed,
}

/// The page as drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct PullRequestDetailView {
    /// The tabs' contents mean something only when this is `Loaded`.
    pub phase: PullRequestPhase,
    /// The automation runs about it, newest first; `None` when there is none.
    pub automation_runs: Option<crate::automation_runs::AutomationRunsAboutView>,
    /// It is being read, for the first time or again.
    pub loading: bool,
    /// Always there when the phase is `Failed`.
    pub error: Option<String>,
    /// `#15`.
    pub number_label: String,
    /// Empty until the pull request is known.
    pub title: String,
    pub state_label: String,
    pub state_tone: Tone,
    pub draft: bool,
    pub repository: String,
    /// `feature → main`.
    pub branches: Option<String>,
    pub byline: Option<String>,
    /// The pull request on its forge.
    pub open_on_forge: Option<Intent>,
    /// "Work on PR": a new thread in a worktree on this pull request's head.
    pub work_on: Option<Intent>,
    /// "Revert": on a merged pull request, opens a pull request that undoes it.
    pub revert: Option<PullRequestActionView>,
    pub tabs: Vec<UnderlineTabView>,
    /// What picking each tab sends, in the tabs' order.
    pub tab_picks: Vec<PullRequestTab>,
    pub tab: PullRequestTab,
    pub overview: PullRequestOverviewView,
    pub conversation: PullRequestConversationView,
    pub checks: PullRequestChecksView,
    pub commits: Vec<PullRequestCommitView>,
    /// Why the commits are unknown, when they could not be read.
    pub commits_note: Option<String>,
    pub files: PullRequestFilesView,
    pub busy: bool,
    /// The daemon is away: this is the copy kept on the device.
    pub offline: bool,
    /// When what the page shows was fetched ("Fetched 3 min ago"), once it has been.
    pub fetched_label: Option<String>,
    /// "Through studio": the linked machine this page and its review actions go through.
    pub via_label: Option<String>,
    /// With no sign-in here or on a linked machine: how to sign in. Review actions are disabled.
    pub signed_out: Option<String>,
    /// What waits for the daemon, for this pull request ("Comment waiting to send").
    pub pending: Vec<String>,
}

/// What Work on PR does: a new thread in a new worktree on the pull request's head.
#[must_use]
pub fn work_intent(repository_id: RepositoryId, number: u64) -> Intent {
    Intent::WorkOnPullRequest {
        repository_id: repository_id.to_string(),
        number,
    }
}

/// What opening a pull request does: its page in the app when its repository and number are known,
/// else its address in the browser.
#[must_use]
pub fn open_intent(repository_id: Option<RepositoryId>, number: Option<u64>, url: &str) -> Intent {
    match (repository_id, number.filter(|n| *n > 0)) {
        (Some(repository_id), Some(number)) => Intent::OpenPullRequest {
            repository_id: repository_id.to_string(),
            number,
        },
        _ => Intent::OpenUrl {
            url: url.to_owned(),
        },
    }
}

/// An open reply.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Reply {
    thread_id: String,
    text: String,
}

/// The line of the shown file the comment box is about: its hunk and place in it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Pick {
    path: String,
    hunk: usize,
    line: usize,
}

/// Where a diff line takes a comment: the old file's line for a removed one, else the new file's.
fn place(line: &DiffLineView) -> Option<(ReviewLineSide, u32)> {
    match line.kind {
        DiffLineKindView::Removed => line.old_line.map(|n| (ReviewLineSide::Left, n)),
        DiffLineKindView::Added | DiffLineKindView::Context => {
            line.new_line.map(|n| (ReviewLineSide::Right, n))
        }
    }
}

/// The open CI job's log.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CiLogState {
    job_id: String,
    log: Option<CiJobLog>,
    loading: bool,
    error: Option<String>,
}

/// How often a running job's log is read again.
const CI_LOG_POLL_MS: u64 = 3000;

/// How often the details or the files are read again on their own because they turned out to be
/// of two different commits.
const SETTLES_MAX: u8 = 3;

/// The page's state.
#[derive(Clone, Debug, Default)]
pub struct PullRequestPage {
    target: Option<(RepositoryId, u64)>,
    generation: u64,
    loading: bool,
    error: Option<String>,
    /// Without its files, which are in `files`.
    detail: Option<PullRequestDetail>,
    files: LoadedFiles,
    settles: u8,
    capabilities: Option<PullRequestCapabilities>,
    tab: PullRequestTab,
    /// The file the Files tab shows.
    selected: Option<String>,
    comment: String,
    reply: Option<Reply>,
    writing: bool,
    /// A revert is being opened.
    reverting: bool,
    /// The draft line comments kept by otd, oldest first.
    drafts: Vec<DraftReviewComment>,
    pick: Option<Pick>,
    /// The line comment box's text.
    text: String,
    editing: Option<DraftReviewCommentId>,
    /// A draft is being saved, changed or deleted.
    saving: bool,
    kind: PullRequestReviewKind,
    summary: String,
    /// The write in flight is the review.
    submitting: bool,
    /// The files marked viewed, as otd keeps them (and the forge, where it keeps the mark too).
    viewed: Vec<ViewedFile>,
    /// The merge method picked; the first allowed one until then.
    merge_method: Option<MergeMethod>,
    /// The merge commit's title and body as edited; the proposed ones until then.
    merge_title: Option<String>,
    merge_body: Option<String>,
    /// The write in flight is the merge.
    merging: bool,
    /// Settings › Threads: leave agent credits in the proposed message (off by default).
    keep_credits: bool,
    /// The review guide otd keeps for this pull request: the newest, whatever commit it is for.
    guide: Option<ReviewGuide>,
    /// The agent is writing the guide.
    guide_writing: bool,
    guide_error: Option<String>,
    /// The stop of the guide being followed.
    guide_at: Option<usize>,
    /// The newest pipeline's jobs, when the forge runs one.
    ci: Option<CiPipeline>,
    ci_error: Option<String>,
    /// The job whose log is open, with what was read of it.
    ci_log: Option<CiLogState>,
    /// The job a retry is restarting.
    ci_retrying: Option<String>,
    /// The stack this pull request is in, when it is in one.
    stack: Option<PullRequestStack>,
    /// A Merge stack (true) or Rebase stack (false) is running.
    stack_running: Option<bool>,
    /// What the last stack action did: whether it was a merge, and the answer.
    stack_result: Option<(bool, Result<StackActionResult, String>)>,
    /// The stack was read as gone (its layers merged) while its last answer is still shown.
    stack_gone: bool,
    /// The daemon is away: the page shows the copy on the device and writes that can wait are
    /// queued.
    offline: bool,
    /// When the detail on the page was fetched.
    fetched_at: Option<UnixMillis>,
    /// The linked machine the page is read and reviewed through, when this machine has no
    /// sign-in for the forge.
    via: Option<String>,
    /// Why the page cannot be read or acted on: no sign-in here or on any linked machine.
    signed_out: Option<String>,
    /// The pull requests opened before, kept on the device (newest first).
    saved: Vec<SavedPullRequest>,
    /// What was written while the daemon was away, in order.
    queue: Vec<QueuedWrite>,
    queue_sending: bool,
    /// What the sending in progress could not send.
    queue_skipped: Vec<(QueuedWrite, SkipReason)>,
}

const fn method_id(method: MergeMethod) -> &'static str {
    match method {
        MergeMethod::Merge => "merge",
        MergeMethod::Squash => "squash",
        MergeMethod::Rebase => "rebase",
    }
}

const fn method_name(method: MergeMethod) -> &'static str {
    match method {
        MergeMethod::Merge => "Merge commit",
        MergeMethod::Squash => "Squash and merge",
        MergeMethod::Rebase => "Rebase and merge",
    }
}

/// The method's name in the picker, which has the full one on the button under it.
const fn method_short_name(method: MergeMethod) -> &'static str {
    match method {
        MergeMethod::Merge => "Merge",
        MergeMethod::Squash => "Squash",
        MergeMethod::Rebase => "Rebase",
    }
}

impl PullRequestPage {
    /// The methods a merge may use: what the forge can do, narrowed to what the repository allows
    /// when the forge says. Squash comes first.
    fn merge_methods(&self) -> Vec<MergeMethod> {
        let can = self
            .capabilities
            .as_ref()
            .map(|c| c.merge_methods.clone())
            .unwrap_or_default();
        let allowed = self
            .detail
            .as_ref()
            .and_then(|d| d.allowed_merge_methods.clone());
        [MergeMethod::Squash, MergeMethod::Merge, MergeMethod::Rebase]
            .into_iter()
            .filter(|m| can.contains(m) && allowed.as_ref().is_none_or(|a| a.contains(m)))
            .collect()
    }

    /// The method the merge uses.
    fn chosen_method(&self) -> Option<MergeMethod> {
        let methods = self.merge_methods();
        self.merge_method
            .filter(|m| methods.contains(m))
            .or_else(|| methods.first().copied())
    }

    /// The message proposed for `method`, then the edits laid over it.
    fn merge_message(&self, method: MergeMethod, strip: bool) -> (String, String) {
        let Some(detail) = &self.detail else {
            return (String::new(), String::new());
        };
        let proposed = propose_merge_message(
            method,
            detail.number,
            &detail.title,
            detail.head.as_ref().map(|h| h.name.as_str()),
            &detail.commits,
            strip,
        );
        (
            self.merge_title.clone().unwrap_or(proposed.title),
            self.merge_body.clone().unwrap_or(proposed.body),
        )
    }

    /// Why a merge cannot be sent now, if it cannot.
    fn merge_blocked(&self, method: Option<MergeMethod>, title: &str) -> Option<String> {
        if let Some(reason) = self.blocked(|c| &c.merge) {
            return Some(reason);
        }
        let Some(method) = method else {
            return Some("This repository allows no merge method the forge can use".to_owned());
        };
        let detail = self.detail.as_ref()?;
        if detail.draft == Some(true) {
            return Some("This pull request is a draft: mark it ready first".to_owned());
        }
        if detail.mergeability == Some(PullRequestMergeability::Conflicting) {
            return Some(
                "It conflicts with the base branch: resolve the conflicts first".to_owned(),
            );
        }
        if method != MergeMethod::Rebase && title.trim().is_empty() {
            return Some("The commit title cannot be empty".to_owned());
        }
        if self.writing {
            return Some("Another change is in flight".to_owned());
        }
        None
    }

    fn merge_request(&self, strip: bool) -> Option<MergeRequest> {
        let method = self.chosen_method()?;
        let (title, body) = self.merge_message(method, strip);
        Some(MergeRequest {
            method,
            title,
            body,
            head_sha: self.head_sha().map(str::to_owned),
        })
    }

    fn merge_view(&self, strip: bool) -> Option<PullRequestMergeView> {
        let detail = self.detail.as_ref()?;
        if detail.state != RepositoryPullRequestState::Open {
            return None;
        }
        let methods = self.merge_methods();
        let chosen = self.chosen_method();
        let (title, body) = chosen.map_or_else(
            || (String::new(), String::new()),
            |m| self.merge_message(m, strip),
        );
        let can_merge_blocked = self.merge_blocked(chosen, &title);
        let missing: Vec<&str> = [MergeMethod::Squash, MergeMethod::Merge, MergeMethod::Rebase]
            .into_iter()
            .filter(|m| !methods.contains(m))
            .map(|m| match m {
                MergeMethod::Merge => "merge commits",
                MergeMethod::Squash => "squash",
                MergeMethod::Rebase => "rebase",
            })
            .collect();
        let auto_reason = self.blocked(|c| &c.auto_merge);
        let auto_on = detail.auto_merge == Some(true);
        let auto_blocked = auto_reason.clone().or_else(|| {
            (chosen.is_none() || self.writing).then(|| {
                if chosen.is_none() {
                    "No merge method is allowed here".to_owned()
                } else {
                    "Another change is in flight".to_owned()
                }
            })
        });
        Some(PullRequestMergeView {
            caution: merge_caution(detail),
            choices: methods
                .iter()
                .map(|m| PullRequestMergeChoiceView {
                    id: method_id(*m).to_owned(),
                    label: method_short_name(*m).to_owned(),
                    selected: Some(*m) == chosen,
                })
                .collect(),
            methods_note: if detail
                .missing_reason(PullRequestPart::MergeMethods)
                .is_some()
            {
                Some("Which methods this repository allows could not be read.".to_owned())
            } else {
                (!missing.is_empty() && !methods.is_empty())
                    .then(|| format!("Not offered here: {}.", missing.join(", ")))
            },
            show_message: chosen.is_some_and(|m| m != MergeMethod::Rebase),
            title,
            body,
            credits_note: (strip && chosen.is_some_and(|m| m != MergeMethod::Rebase)).then(|| {
                "Credits to an agent (Co-authored-by, Generated with) are left out of this \
                 message; the commits on the branch are not rewritten."
                    .to_owned()
            }),
            merge_label: chosen.map_or("Merge", method_name).to_owned(),
            can_merge: can_merge_blocked.is_none(),
            merge_disabled: can_merge_blocked,
            auto_merge_label: "Merge automatically when the checks pass".to_owned(),
            auto_merge: auto_on,
            can_auto_merge: auto_blocked.is_none(),
            auto_merge_disabled: auto_blocked,
        })
    }
}

impl PullRequestPage {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the proposed merge message keeps credits to an agent (the device's choice).
    pub const fn set_keep_credits(&mut self, keep: bool) {
        self.keep_credits = keep;
    }

    /// A page for a pull request this one is not on, as in the other pane of a split: the copy
    /// kept on the device, or one still to be read.
    pub(crate) fn elsewhere(&self, repository_id: RepositoryId, number: u64) -> Self {
        let mut page = Self {
            target: Some((repository_id, number)),
            offline: self.offline,
            saved: self
                .saved
                .iter()
                .filter(|s| s.repository_id == repository_id && s.number == number)
                .cloned()
                .collect(),
            ..Self::default()
        };
        page.show_saved();
        page.loading = page.detail.is_none() && !page.offline;
        if !page.offline && !page.files.known() {
            let _ = page.files.ask_first(None);
        }
        page.explain_missing_copy();
        page
    }

    const fn phase(&self) -> PullRequestPhase {
        if self.detail.is_some() {
            PullRequestPhase::Loaded
        } else if self.loading {
            PullRequestPhase::Loading
        } else {
            PullRequestPhase::Failed
        }
    }

    /// Offline with no copy on the device: say so.
    fn explain_missing_copy(&mut self) {
        if self.offline && self.target.is_some() && self.detail.is_none() {
            self.error = Some(
                "Not saved on this device: open this pull request once while online".to_owned(),
            );
        }
    }

    /// The pull request the page is on.
    #[must_use]
    pub const fn target(&self) -> Option<(RepositoryId, u64)> {
        self.target
    }

    fn load(&mut self) -> Vec<Effect> {
        let Some((repository_id, number)) = self.target else {
            return Vec::new();
        };
        if self.offline {
            return Vec::new();
        }
        self.error = None;
        self.settles = 0;
        vec![
            self.ask_detail(repository_id, number),
            self.ask_files(repository_id, number),
        ]
    }

    fn ask_detail(&mut self, repository_id: RepositoryId, number: u64) -> Effect {
        self.generation += 1;
        self.loading = true;
        Effect::LoadPullRequestDetail {
            repository_id,
            number,
            generation: self.generation,
        }
    }

    /// Ask for the first page of files, the way the page itself is read.
    fn ask_files(&mut self, repository_id: RepositoryId, number: u64) -> Effect {
        let via = self.via.clone();
        Effect::LoadPullRequestFiles {
            repository_id,
            number,
            cursor: None,
            ask: self.files.ask_first(via.clone()),
            via,
        }
    }

    /// Ask for the next page of files, unless there is none or one is on its way.
    fn load_more_files(&mut self) -> Vec<Effect> {
        let Some((repository_id, number)) = self.target.filter(|_| !self.offline) else {
            return Vec::new();
        };
        let Some((ask, cursor)) = self.files.ask_more() else {
            return Vec::new();
        };
        vec![Effect::LoadPullRequestFiles {
            repository_id,
            number,
            cursor: Some(cursor),
            via: self.files.via().map(str::to_owned),
            ask,
        }]
    }

    /// Take the details that were read, and what the files that were asked for need then.
    fn take_detail(
        &mut self,
        mut detail: PullRequestDetail,
        via: Option<String>,
        capabilities: Option<PullRequestCapabilities>,
    ) -> Vec<Effect> {
        let came_with_files = self.take_files_of(&mut detail);
        self.detail = Some(detail);
        self.capabilities = capabilities;
        self.via = via;
        self.signed_out = None;
        self.loading = false;
        self.error = None;
        self.fetched_at = Some(UnixMillis::now());
        self.remember();
        let Some((repository_id, number)) = self.target.filter(|_| !came_with_files) else {
            return Vec::new();
        };
        // Asked on this machine before the page turned out to go through another, or the reverse.
        if self.files.via() != self.via.as_deref() {
            return vec![self.ask_files(repository_id, number)];
        }
        if self.files_are_of_another_commit()
            && !self.files.loading_first()
            && self.settles < SETTLES_MAX
        {
            self.settles += 1;
            return vec![self.ask_files(repository_id, number)];
        }
        Vec::new()
    }

    /// Move the files out of `detail` when it has them, or says why it has not: an older otd, and
    /// the copy on the device.
    fn take_files_of(&mut self, detail: &mut PullRequestDetail) -> bool {
        let failed = detail
            .missing_reason(PullRequestPart::Files)
            .map(str::to_owned);
        let diff_missing = detail
            .missing_reason(PullRequestPart::Diff)
            .map(str::to_owned);
        if detail.files.is_empty() && failed.is_none() && diff_missing.is_none() {
            return false;
        }
        let page = PullRequestFilesPage {
            files: std::mem::take(&mut detail.files),
            total: detail.changed_files,
            head_sha: detail.head.as_ref().and_then(|head| head.sha.clone()),
            diff_missing,
            incomplete: detail.files_left_out.take(),
            ..PullRequestFilesPage::default()
        };
        self.files.install(page, failed);
        true
    }

    fn files_are_of_another_commit(&self) -> bool {
        self.files.known()
            && self
                .files
                .head_sha()
                .zip(self.head_sha())
                .is_some_and(|(files, page)| files != page)
    }

    fn take_files(
        &mut self,
        ask: u64,
        outcome: Result<Box<PullRequestFilesPage>, ClientFailure>,
    ) -> Vec<Effect> {
        // The file on show stays, though files that come before it in the list are added.
        let showing = self.shown_path(&self.order());
        let outcome = outcome.map(|page| *page).map_err(|failure| failure.message);
        match self.files.answered(ask, outcome) {
            Answered::Stale => return Vec::new(),
            Answered::Failed(why) => {
                if self.files_are_of_another_commit() {
                    self.files.give_up(why);
                } else {
                    self.error = Some(why);
                }
                return Vec::new();
            }
            Answered::Changed => self.remember(),
            Answered::Kept => {}
        }
        if self.waiting_for().is_none() {
            self.selected = showing.or_else(|| self.selected.take());
        }
        let Some((repository_id, number)) = self.target else {
            return Vec::new();
        };
        if self.files_are_of_another_commit() && !self.loading && self.settles < SETTLES_MAX {
            self.settles += 1;
            return vec![self.ask_detail(repository_id, number)];
        }
        if self.files.take_more_after() {
            return self.load_more_files();
        }
        self.load_guide_file()
    }

    /// The path the guide's stop is in, while that file is not loaded.
    fn waiting_for(&self) -> Option<&str> {
        let guide = self.guide.as_ref().filter(|_| !self.guide_stale())?;
        let path = guide.steps.get(self.guide_at?)?.path.as_str();
        (self.selected.as_deref() == Some(path)
            && self.files.get(path).is_none()
            && self.files.can_load_more())
        .then_some(path)
    }

    /// Load on until the file of the guide's stop is there.
    fn load_guide_file(&mut self) -> Vec<Effect> {
        if self.waiting_for().is_some() && !self.files.last_failed() {
            self.load_more_files()
        } else {
            Vec::new()
        }
    }

    /// The pull request has moved past the commit the guide was written for.
    fn guide_stale(&self) -> bool {
        self.guide
            .as_ref()
            .is_some_and(|guide| guide.is_stale(self.head_sha()))
    }

    /// Follow the guide at stop `index` (kept inside the guide), showing its file.
    fn go_to_guide_step(&mut self, index: usize) {
        let Some(guide) = self.guide.as_ref().filter(|_| !self.guide_stale()) else {
            return;
        };
        let Some(last) = guide.steps.len().checked_sub(1) else {
            return;
        };
        let at = index.min(last);
        self.selected = Some(guide.steps[at].path.clone());
        self.pick = None;
        self.guide_at = Some(at);
    }

    /// The guide's stops on `path`, marked on the hunks they name.
    fn annotate_guide(&self, hunks: &mut [crate::chat_changes::DiffHunkView], path: &str) {
        let Some(guide) = self.guide.as_ref().filter(|_| !self.guide_stale()) else {
            return;
        };
        let total = guide.steps.len();
        for (n, step) in guide
            .steps
            .iter()
            .enumerate()
            .filter(|(_, s)| s.path == path)
        {
            let Some(hunk) = usize::try_from(step.hunk)
                .ok()
                .and_then(|h| h.checked_sub(1))
                .and_then(|h| hunks.get_mut(h))
            else {
                continue;
            };
            // A hunk the guide visits twice keeps its first stop.
            if hunk.guide.is_none() {
                hunk.guide = Some(HunkGuideView {
                    step_label: format!("Step {} of {total}", n + 1),
                    why: step.why.clone(),
                    look_closely: step.look_closely.clone(),
                    current: self.guide_at == Some(n),
                });
            }
        }
    }

    fn guide_view(&self, now_ms: i64) -> PullRequestGuideView {
        let stale = self.guide_stale();
        let steps: Vec<PullRequestGuideStepView> = self
            .guide
            .iter()
            .flat_map(|g| g.steps.iter().enumerate())
            .map(|(n, step)| PullRequestGuideStepView {
                label: format!("{} · hunk {}", step.path, step.hunk),
                why: step.why.clone(),
                look_closely: step.look_closely.clone(),
                current: !stale && self.guide_at == Some(n),
            })
            .collect();
        let following = !stale && self.guide_at.is_some();
        let at = self.guide_at.filter(|_| !stale);
        let status = self.guide.as_ref().map_or_else(String::new, |g| {
            let short: String = g.head_sha.chars().take(7).collect();
            format!(
                "Written for {short} by {}, {}",
                g.generator,
                crate::automations::relative_time(now_ms, g.created_at.0)
            )
        });
        let generate_label = if self.guide_writing {
            "Writing the guide…"
        } else if self.guide.is_some() {
            "Regenerate"
        } else {
            "Generate review guide"
        };
        let no_diff =
            !self.files.can_load_more() && self.files.list().iter().all(|f| f.file.patch.is_none());
        let generate_disabled = if self.guide_writing {
            None
        } else if self.detail.is_none() {
            Some("The pull request has not loaded yet".to_owned())
        } else if self.diff_missing().is_some() {
            Some("The diff could not be read, so there is nothing to write a guide from".to_owned())
        } else if !self.files.known() {
            Some("The files have not loaded yet".to_owned())
        } else if no_diff {
            Some("The forge gave no diff to write a guide from".to_owned())
        } else {
            None
        };
        PullRequestGuideView {
            summary: self
                .guide
                .as_ref()
                .map(|g| g.summary.clone())
                .filter(|s| !s.is_empty()),
            status,
            stale,
            writing: self.guide_writing,
            error: self.guide_error.clone(),
            generate_label: generate_label.to_owned(),
            can_generate: !self.guide_writing && generate_disabled.is_none(),
            generate_disabled,
            can_follow: self.guide.is_some() && !stale && !following && !steps.is_empty(),
            following,
            step_label: at.map_or_else(String::new, |at| {
                format!("Step {} of {}", at + 1, steps.len())
            }),
            can_previous: at.is_some_and(|at| at > 0),
            can_next: at.is_some_and(|at| at + 1 < steps.len()),
            steps,
            header_label: if self.guide_writing {
                "Writing the guide…"
            } else if self.guide.is_some() && !stale {
                if following {
                    "Guide on"
                } else {
                    "Follow review guide"
                }
            } else if stale {
                "Regenerate review guide"
            } else {
                "Generate review guide"
            }
            .to_owned(),
        }
    }

    fn reload_drafts(&self) -> Vec<Effect> {
        self.target
            .map(|(repository_id, number)| Effect::LoadPullRequestDrafts {
                repository_id,
                number,
            })
            .into_iter()
            .collect()
    }

    /// Why the files' patches could not be read, if they could not.
    fn diff_missing(&self) -> Option<&str> {
        self.files.diff_missing()
    }

    /// The commit the files on show are of.
    fn files_head(&self) -> Option<&str> {
        self.files.head_sha().or_else(|| self.head_sha())
    }

    /// The commit the pull request is at now.
    fn head_sha(&self) -> Option<&str> {
        self.detail
            .as_ref()
            .and_then(|d| d.head.as_ref())
            .and_then(|h| h.sha.as_deref())
    }

    /// Whether `draft` was written at an earlier head commit than the pull request has now.
    fn outdated(&self, draft: &DraftReviewComment) -> bool {
        self.files_head().is_some_and(|head| head != draft.head_sha)
    }

    fn run_stack(&mut self, action: StackActionKind) -> Vec<Effect> {
        let Some((repository_id, number)) = self.target else {
            return Vec::new();
        };
        self.stack_running = Some(matches!(action, StackActionKind::Merge { .. }));
        self.stack_result = None;
        vec![Effect::RunPullRequestStack {
            repository_id,
            number,
            action,
        }]
    }

    /// Why Merge stack (`merge`) or Rebase stack cannot be pressed now, if it cannot.
    fn stack_blocked(&self, merge: bool) -> Option<String> {
        if self.stack.is_none() || self.stack_gone {
            return Some("This pull request is not in a stack".to_owned());
        }
        if self.stack_running.is_some() || self.writing {
            return Some("Something is already running on this pull request".to_owned());
        }
        if merge {
            self.blocked(|c| &c.merge)
        } else {
            None
        }
    }

    /// The stack, with what the last action did to each layer.
    fn stack_view(&self) -> Option<PullRequestStackView> {
        let stack = self.stack.as_ref()?;
        let repository_id = self.target.map(|(id, _)| id);
        let answer = self
            .stack_result
            .as_ref()
            .and_then(|(merge, outcome)| outcome.as_ref().ok().map(|r| (*merge, r)));
        let layers = stack
            .layers
            .iter()
            .map(|layer| {
                let result =
                    answer.and_then(|(_, r)| r.layers.iter().find(|l| l.number == layer.number));
                let (status_label, status_tone) = match result.map(|r| r.status) {
                    Some(StackLayerStatus::Merged) => (Some("Merged"), Tone::Success),
                    Some(StackLayerStatus::Rebased) => (Some("Rebased and pushed"), Tone::Success),
                    Some(StackLayerStatus::UpToDate) => (Some("Already up to date"), Tone::Neutral),
                    Some(StackLayerStatus::Conflict) => (Some("Conflict"), Tone::Danger),
                    Some(StackLayerStatus::Failed) => (Some("Stopped here"), Tone::Danger),
                    Some(StackLayerStatus::NotAttempted) => (Some("Not touched"), Tone::Neutral),
                    None => (None, Tone::Neutral),
                };
                let current = layer.number == stack.current;
                PullRequestStackLayerView {
                    number_label: format!("#{}", layer.number),
                    title: layer.title.clone(),
                    branches: format!("{} → {}", layer.branch, layer.base),
                    current,
                    status_label: status_label.map(str::to_owned),
                    status_tone,
                    detail: result.and_then(|r| r.detail.clone()),
                    open: (!current)
                        .then(|| open_intent(repository_id, Some(layer.number), &layer.url)),
                }
            })
            .collect();
        let (summary, summary_tone) = match &self.stack_result {
            Some((merge, Ok(result))) => (
                Some(result.summary(if *merge {
                    "Merge stack"
                } else {
                    "Rebase stack"
                })),
                if result.stopped_at.is_some() {
                    Tone::Danger
                } else {
                    Tone::Success
                },
            ),
            Some((_, Err(message))) => (Some(message.clone()), Tone::Danger),
            None => (None, Tone::Neutral),
        };
        let count = stack.layers.len();
        let merge_disabled = self.stack_blocked(true);
        let rebase_disabled = self.stack_blocked(false);
        Some(PullRequestStackView {
            base_label: format!("Stacked on {}", stack.base()),
            layers,
            merge_label: format!("Merge stack ({count})"),
            can_merge: merge_disabled.is_none(),
            merge_disabled,
            rebase_label: "Rebase stack".to_owned(),
            can_rebase: rebase_disabled.is_none(),
            rebase_disabled,
            running: self.stack_running.map(|merge| {
                if merge {
                    format!("Merging {count} pull requests, bottom first…")
                } else {
                    format!("Rebasing {count} pull requests onto their bases…")
                }
            }),
            summary,
            summary_tone,
        })
    }

    /// The pipeline's jobs by stage with the open job's log, when the forge has a pipeline.
    fn ci_view(&self) -> Option<PullRequestCiView> {
        let pipeline = self.ci.as_ref()?;
        let mut name_of_open = None;
        let stages: Vec<PullRequestCiStageView> = pipeline
            .stages
            .iter()
            .map(|stage| PullRequestCiStageView {
                name: stage.name.clone(),
                jobs: stage
                    .jobs
                    .iter()
                    .map(|job| {
                        let open = self.ci_log.as_ref().is_some_and(|o| o.job_id == job.id);
                        if open {
                            name_of_open = Some(job.name.clone());
                        }
                        let (status_label, tone) = match job.status {
                            CiJobStatus::Pending => ("Pending", Tone::Warning),
                            CiJobStatus::Running => ("Running", Tone::Active),
                            CiJobStatus::Passed => ("Passed", Tone::Success),
                            CiJobStatus::Failed => ("Failed", Tone::Danger),
                            CiJobStatus::Cancelled => ("Cancelled", Tone::Neutral),
                            CiJobStatus::Skipped => ("Skipped", Tone::Neutral),
                            CiJobStatus::Manual => ("Manual", Tone::Neutral),
                        };
                        PullRequestCiJobView {
                            id: job.id.clone(),
                            name: job.name.clone(),
                            status_label: status_label.to_owned(),
                            tone,
                            duration: job.duration_secs.map(duration_label),
                            open,
                            can_retry: job.status.can_retry(),
                            retrying: self.ci_retrying.as_deref() == Some(job.id.as_str()),
                        }
                    })
                    .collect(),
            })
            .collect();
        let jobs: Vec<&CiJob> = pipeline.stages.iter().flat_map(|s| &s.jobs).collect();
        let failed = jobs
            .iter()
            .filter(|j| j.status == CiJobStatus::Failed)
            .count();
        let active = jobs.iter().filter(|j| j.status.is_active()).count();
        let summary = if jobs.is_empty() {
            "The pipeline has no jobs".to_owned()
        } else if failed > 0 {
            format!("{failed} of {} jobs failed", jobs.len())
        } else if active > 0 {
            format!("{active} of {} jobs still running", jobs.len())
        } else {
            format!("{} jobs", jobs.len())
        };
        let log = self.ci_log.as_ref().map(|open| PullRequestCiLogView {
            job_name: name_of_open.unwrap_or_else(|| format!("Job {}", open.job_id)),
            text: open
                .log
                .as_ref()
                .map(|l| l.text.clone())
                .unwrap_or_default(),
            note: open
                .log
                .as_ref()
                .filter(|l| l.truncated)
                .map(|_| "Only the end of a longer log is shown".to_owned()),
            live: open.log.as_ref().is_some_and(|l| l.active),
            loading: open.loading,
            error: open.error.clone(),
        });
        Some(PullRequestCiView {
            summary,
            stages,
            log,
            open: pipeline
                .url
                .as_ref()
                .map(|url| Intent::OpenUrl { url: url.clone() }),
            error: self.ci_error.clone(),
        })
    }

    /// Show the copy of the pull request kept on the device, until the daemon answers.
    fn show_saved(&mut self) {
        let Some((repository_id, number)) = self.target else {
            return;
        };
        if let Some(saved) = self
            .saved
            .iter()
            .find(|s| s.repository_id == repository_id && s.number == number)
        {
            let mut detail = saved.detail.clone();
            self.capabilities.clone_from(&saved.capabilities);
            self.guide.clone_from(&saved.guide);
            self.fetched_at = Some(saved.fetched_at);
            let kept = count_u32(detail.files.len());
            if kept > 0 && detail.changed_files.is_some_and(|all| all > kept) {
                detail.files_left_out = Some(format!(
                    "Only the first {kept} files are saved on this device"
                ));
            }
            self.take_files_of(&mut detail);
            self.detail = Some(detail);
        }
    }

    /// Keep what the page shows on the device, newest first.
    fn remember(&mut self) {
        let (Some((repository_id, number)), Some(mut detail), Some(fetched_at)) =
            (self.target, self.detail.clone(), self.fetched_at)
        else {
            return;
        };
        if !self.files_are_of_another_commit() {
            detail.changed_files = self.files.total(detail.changed_files);
            detail.files = self.files.to_save();
        }
        self.saved
            .retain(|s| !(s.repository_id == repository_id && s.number == number));
        self.saved.insert(
            0,
            SavedPullRequest {
                repository_id,
                number,
                detail,
                capabilities: self.capabilities.clone(),
                guide: self.guide.clone(),
                fetched_at,
            },
        );
        self.saved.truncate(pull_request_offline::MAX_DETAILS);
    }

    /// The pull requests kept on the device, for the offline cache.
    #[must_use]
    pub fn saved(&self) -> Vec<SavedPullRequest> {
        self.saved.clone()
    }

    /// Take what the cache and the queue file kept.
    pub fn restore(&mut self, saved: Vec<SavedPullRequest>, queue: Vec<QueuedWrite>) {
        self.saved = saved;
        self.queue = queue;
    }

    fn save_queue(&self) -> Effect {
        Effect::SavePullRequestQueue(self.queue.clone())
    }

    /// The daemon went away or came back. On coming back, what waits is sent first, and a page
    /// with nothing to show is read.
    pub fn set_online(&mut self, online: bool) -> Vec<Effect> {
        self.offline = !online;
        if !online {
            if self.loading {
                // What was asked for went with the connection: its late failure is not news.
                self.generation += 1;
                self.loading = false;
            }
            self.files.cut_off();
            self.queue_sending = false;
            self.explain_missing_copy();
            return Vec::new();
        }
        let mut effects = Vec::new();
        if !self.queue.is_empty() && !self.queue_sending {
            self.queue_sending = true;
            effects.push(Effect::SendPullRequestQueue(self.queue.clone()));
        }
        // A page restored at launch counts as loading, but nothing was asked for it: there was
        // no daemon yet.
        if self.detail.is_none() || self.loading {
            effects.extend(self.load());
        }
        effects
    }

    /// The daemon is back and followed: read a page that shows an older copy again. One that is
    /// being read, or will be once what waited is sent, is left alone.
    pub(crate) fn reconnected(&mut self) -> Vec<Effect> {
        if self.loading || self.queue_sending {
            return Vec::new();
        }
        self.load()
    }

    /// Keep a write for the daemon.
    fn enqueue(&mut self, write: PullRequestWrite) -> Vec<Effect> {
        let Some((repository_id, number)) = self.target else {
            return Vec::new();
        };
        let at = self
            .queue
            .last()
            .map_or(UnixMillis::now(), |last| UnixMillis::now().max(last.at))
            .0
            + i64::from(!self.queue.is_empty());
        self.queue.push(QueuedWrite {
            repository_id,
            number,
            title: self
                .detail
                .as_ref()
                .map(|d| d.title.clone())
                .unwrap_or_default(),
            write,
            head_sha: self.head_sha().map(str::to_owned),
            at: UnixMillis(at),
        });
        self.comment.clear();
        self.reply = None;
        self.error = None;
        vec![self.save_queue()]
    }

    /// Why a review with `kind` cannot be sent from the comment box now.
    fn review_choice_blocked(&self, kind: PullRequestReviewKind) -> Option<String> {
        if let Some(reason) = self.blocked(|c| &c.review) {
            return Some(reason);
        }
        if let Some(reason) = self.kind_blocked(kind) {
            return Some(reason);
        }
        (kind != PullRequestReviewKind::Approve && self.comment.trim().is_empty())
            .then(|| "Write what you think first".to_owned())
    }

    fn write(&mut self, write: PullRequestWrite) -> Vec<Effect> {
        let Some((repository_id, number)) = self.target else {
            return Vec::new();
        };
        if self.offline {
            return if pull_request_offline::can_wait(&write) {
                self.enqueue(write)
            } else {
                self.error = Some("Offline: this needs the connection".to_owned());
                Vec::new()
            };
        }
        if let Some(hint) = &self.signed_out {
            self.error = Some(hint.clone());
            return Vec::new();
        }
        if self.writing {
            return Vec::new();
        }
        self.writing = true;
        vec![Effect::WritePullRequest {
            repository_id,
            number,
            write,
            via: self.via.clone(),
        }]
    }

    /// Why `capability` cannot be used now, if it cannot.
    fn blocked(
        &self,
        capability: impl Fn(&PullRequestCapabilities) -> &Capability,
    ) -> Option<String> {
        match &self.capabilities {
            Some(capabilities) => match capability(capabilities) {
                Capability::Supported => None,
                Capability::Unsupported(reason) => Some(reason.clone()),
            },
            None => Some("What this forge allows has not been read yet".to_owned()),
        }
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened {
                repository_id,
                number,
            } => {
                if self.target == Some((repository_id, number)) {
                    // Back on the page it was on: show what is there and read it again.
                    return self.load();
                }
                *self = Self {
                    target: Some((repository_id, number)),
                    generation: self.generation,
                    files: self.files.emptied(),
                    keep_credits: self.keep_credits,
                    offline: self.offline,
                    saved: std::mem::take(&mut self.saved),
                    queue: std::mem::take(&mut self.queue),
                    queue_sending: self.queue_sending,
                    queue_skipped: std::mem::take(&mut self.queue_skipped),
                    ..Self::default()
                };
                self.show_saved();
                self.explain_missing_copy();
                self.load()
            }
            Event::Refresh | Event::Input(PullRequestInput::Refresh) => self.load(),
            Event::Input(input) => self.input(input),
            Event::Loaded {
                generation,
                detail,
                capabilities,
            } => {
                if generation == self.generation {
                    return self.take_detail(*detail, None, capabilities.map(|c| *c));
                }
                Vec::new()
            }
            Event::FilesLoaded { ask, outcome } => self.take_files(ask, outcome),
            Event::LoadedVia {
                generation,
                machine,
                detail,
                capabilities,
            } => {
                if generation == self.generation {
                    let capabilities = capabilities
                        .map(|c| crate::pull_request_route::limit_to_reviews(*c, &machine));
                    return self.take_detail(*detail, Some(machine), capabilities);
                }
                Vec::new()
            }
            Event::SignedOut { generation, hint } => {
                if generation == self.generation {
                    self.loading = false;
                    self.via = None;
                    self.error = Some(hint.clone());
                    self.signed_out = Some(hint);
                }
                Vec::new()
            }
            Event::LoadFailed {
                generation,
                failure,
            } => {
                if generation == self.generation {
                    self.loading = false;
                    self.error = Some(failure.message);
                }
                Vec::new()
            }
            Event::Written { outcome } => {
                self.writing = false;
                let submitted = std::mem::take(&mut self.submitting);
                let merged = std::mem::take(&mut self.merging);
                match outcome {
                    Ok(()) => {
                        if merged {
                            self.merge_title = None;
                            self.merge_body = None;
                        }
                        if submitted {
                            self.summary.clear();
                            self.kind = PullRequestReviewKind::default();
                            self.pick = None;
                            self.text.clear();
                            self.editing = None;
                        } else {
                            self.comment.clear();
                            self.reply = None;
                        }
                        self.load()
                    }
                    Err(message) => {
                        self.error = Some(message);
                        // The drafts stay: the forge refused, and what is left is read again.
                        self.reload_drafts()
                    }
                }
            }
            Event::Reverted {
                repository_id,
                outcome,
            } => {
                self.reverting = false;
                if self.target.is_some_and(|(id, _)| id == repository_id)
                    && let Err(message) = outcome
                {
                    self.error = Some(message);
                }
                Vec::new()
            }
            Event::ViewedLoaded {
                repository_id,
                number,
                outcome,
            } => {
                if self.target == Some((repository_id, number)) {
                    match outcome {
                        Ok(viewed) => self.viewed = viewed,
                        Err(message) => self.error = Some(message),
                    }
                }
                Vec::new()
            }
            Event::StackLoaded {
                repository_id,
                number,
                outcome,
            } => {
                if self.target == Some((repository_id, number)) {
                    self.stack_gone = false;
                    match outcome {
                        Ok(Some(stack)) => self.stack = Some(stack),
                        // Merged layers leave the stack; what the action did stays on show.
                        Ok(None) if self.stack_result.is_some() => self.stack_gone = true,
                        // Not being able to read the stack hides it; the page still works.
                        Ok(None) | Err(_) => self.stack = None,
                    }
                }
                Vec::new()
            }
            Event::CiLoaded {
                repository_id,
                number,
                outcome,
            } => {
                if self.target == Some((repository_id, number)) {
                    match outcome {
                        Ok(pipeline) => {
                            self.ci = pipeline;
                            self.ci_error = None;
                        }
                        Err(message) => self.ci_error = Some(message),
                    }
                }
                Vec::new()
            }
            Event::CiLogLoaded {
                repository_id,
                number,
                job_id,
                outcome,
            } => {
                let Some((id, n)) = self.target else {
                    return Vec::new();
                };
                // A log of a job that is no longer open, or of another page, is dropped, which
                // also ends the reading of a running one.
                let Some(open) = self.ci_log.as_mut().filter(|o| o.job_id == job_id) else {
                    return Vec::new();
                };
                if (id, n) != (repository_id, number) {
                    return Vec::new();
                }
                open.loading = false;
                match outcome {
                    Ok(log) => {
                        open.error = None;
                        let again = log.active;
                        open.log = Some(log);
                        if again {
                            return vec![Effect::LoadPullRequestCiLog {
                                repository_id,
                                number,
                                job_id,
                                after_ms: CI_LOG_POLL_MS,
                            }];
                        }
                    }
                    Err(message) => open.error = Some(message),
                }
                Vec::new()
            }
            Event::CiRetried {
                repository_id,
                number,
                job_id,
                outcome,
            } => {
                if self.target != Some((repository_id, number)) {
                    return Vec::new();
                }
                if self.ci_retrying.as_deref() == Some(job_id.as_str()) {
                    self.ci_retrying = None;
                }
                match outcome {
                    Ok(_) => {
                        // The list is read again: the retried job shows as the new one.
                        self.ci_error = None;
                        return vec![Effect::LoadPullRequestCi {
                            repository_id,
                            number,
                        }];
                    }
                    Err(message) => self.ci_error = Some(message),
                }
                Vec::new()
            }
            Event::GuideLoaded {
                repository_id,
                number,
                outcome,
            } => {
                if self.target == Some((repository_id, number)) && !self.guide_writing {
                    match outcome {
                        Ok(guide) => {
                            self.guide = guide;
                            self.remember();
                            let stops = self.guide.as_ref().map_or(0, |g| g.steps.len());
                            if self.guide_at.is_some_and(|at| at >= stops) || self.guide_stale() {
                                self.guide_at = None;
                            }
                        }
                        Err(message) => self.guide_error = Some(message),
                    }
                }
                Vec::new()
            }
            Event::GuideWritten {
                repository_id,
                number,
                outcome,
            } => {
                if self.target != Some((repository_id, number)) {
                    return Vec::new();
                }
                self.guide_writing = false;
                match outcome {
                    Ok(guide) => {
                        self.guide = Some(guide);
                        self.remember();
                        self.guide_error = None;
                        self.go_to_guide_step(0);
                        return self.load_guide_file();
                    }
                    Err(message) => self.guide_error = Some(message),
                }
                Vec::new()
            }
            Event::QueueAnswered {
                repository_id,
                number,
                at,
                outcome,
            } => {
                if let Some(at_index) = self.queue.iter().position(|e| {
                    e.repository_id == repository_id && e.number == number && e.at == at
                }) {
                    let entry = self.queue.remove(at_index);
                    if let pull_request_offline::Outcome::Skipped(reason) = outcome {
                        self.queue_skipped.push((entry, reason));
                    }
                }
                vec![self.save_queue()]
            }
            Event::QueueSent { lost } => {
                self.queue_sending = false;
                let mut effects = vec![self.save_queue()];
                let skipped = std::mem::take(&mut self.queue_skipped);
                if !skipped.is_empty() {
                    effects.push(Effect::Toast(pull_request_offline::skipped_toast(&skipped)));
                }
                if !lost {
                    effects.extend(self.load());
                }
                effects
            }
            Event::StackDone { merge, outcome } => {
                self.stack_running = None;
                self.stack_result = Some((merge, outcome));
                // The branches or states moved: read the page and its stack again.
                self.load()
            }
            Event::DraftsLoaded {
                repository_id,
                number,
                outcome,
            } => {
                self.saving = false;
                if self.target == Some((repository_id, number)) {
                    match outcome {
                        Ok(drafts) => {
                            if self
                                .editing
                                .is_some_and(|id| !drafts.iter().any(|d| d.id == id))
                            {
                                self.editing = None;
                            }
                            self.drafts = drafts;
                        }
                        Err(message) => self.error = Some(message),
                    }
                }
                Vec::new()
            }
        }
    }

    fn input(&mut self, input: PullRequestInput) -> Vec<Effect> {
        match input {
            PullRequestInput::Refresh => return self.load(),
            PullRequestInput::LoadMoreFiles => return self.load_more_files(),
            PullRequestInput::SelectTab { tab } => self.tab = tab,
            PullRequestInput::OpenCiLog { job_id } => {
                let Some((repository_id, number)) = self.target else {
                    return Vec::new();
                };
                if self.ci_log.as_ref().is_some_and(|o| o.job_id == job_id) {
                    self.ci_log = None;
                    return Vec::new();
                }
                self.ci_log = Some(CiLogState {
                    job_id: job_id.clone(),
                    log: None,
                    loading: true,
                    error: None,
                });
                return vec![Effect::LoadPullRequestCiLog {
                    repository_id,
                    number,
                    job_id,
                    after_ms: 0,
                }];
            }
            PullRequestInput::CloseCiLog => self.ci_log = None,
            PullRequestInput::RetryCiJob { job_id } => {
                let Some((repository_id, number)) = self.target else {
                    return Vec::new();
                };
                let retryable = self
                    .ci
                    .iter()
                    .flat_map(|p| &p.stages)
                    .flat_map(|s| &s.jobs)
                    .any(|j| j.id == job_id && j.status.can_retry());
                if !retryable || self.ci_retrying.is_some() {
                    return Vec::new();
                }
                self.ci_retrying = Some(job_id.clone());
                return vec![Effect::RetryPullRequestCiJob {
                    repository_id,
                    number,
                    job_id,
                }];
            }
            PullRequestInput::Review { input } => return self.review_input(input),
            PullRequestInput::CommentText { text } => self.comment = text,
            PullRequestInput::SubmitComment => {
                let body = self.comment.trim().to_owned();
                if body.is_empty() || self.blocked(|c| &c.comment).is_some() {
                    return Vec::new();
                }
                return self.write(PullRequestWrite::Comment { body });
            }
            PullRequestInput::SendReview { kind } => {
                let body = self.comment.trim().to_owned();
                if self.review_choice_blocked(kind).is_some() || self.writing {
                    return Vec::new();
                }
                let review = ReviewSubmission {
                    verdict: kind.verdict(),
                    body,
                    comments: Vec::new(),
                    head_sha: self.head_sha().map(str::to_owned),
                };
                return self.write(PullRequestWrite::Review(review));
            }
            PullRequestInput::StartReply { thread_id } => {
                self.reply = Some(Reply {
                    thread_id,
                    text: String::new(),
                });
            }
            PullRequestInput::ReplyText { text } => {
                if let Some(reply) = &mut self.reply {
                    reply.text = text;
                }
            }
            PullRequestInput::CancelReply => self.reply = None,
            PullRequestInput::SubmitReply => {
                let Some(reply) = self.reply.clone() else {
                    return Vec::new();
                };
                let body = reply.text.trim().to_owned();
                if body.is_empty() || self.blocked(|c| &c.reply_to_thread).is_some() {
                    return Vec::new();
                }
                return self.write(PullRequestWrite::ReplyToThread {
                    thread_id: reply.thread_id,
                    body,
                });
            }
            PullRequestInput::EditDraft { id } => {
                if let Some(draft) = self.drafts.iter().find(|d| d.id.to_string() == id) {
                    self.text = draft.body.clone();
                    self.editing = Some(draft.id);
                    self.pick = None;
                }
            }
            PullRequestInput::CancelDraftEdit => {
                self.editing = None;
                self.text.clear();
            }
            PullRequestInput::DeleteDraft { id } => {
                let Some((repository_id, number)) = self.target else {
                    return Vec::new();
                };
                let Some(id) = self
                    .drafts
                    .iter()
                    .find(|d| d.id.to_string() == id)
                    .map(|d| d.id)
                else {
                    return Vec::new();
                };
                if self.saving {
                    return Vec::new();
                }
                if self.editing == Some(id) {
                    self.editing = None;
                    self.text.clear();
                }
                self.saving = true;
                return vec![Effect::DeletePullRequestDraft {
                    repository_id,
                    number,
                    id,
                }];
            }
            PullRequestInput::SetReviewKind { kind } => self.kind = kind,
            PullRequestInput::SummaryText { text } => self.summary = text,
            PullRequestInput::SubmitReview => {
                if self.review_blocked().is_some() {
                    return Vec::new();
                }
                let Some((repository_id, number)) = self.target else {
                    return Vec::new();
                };
                self.writing = true;
                self.submitting = true;
                let body = self.summary.trim();
                return vec![Effect::SubmitPullRequestReview {
                    repository_id,
                    number,
                    verdict: self.kind.verdict(),
                    body: (!body.is_empty()).then(|| body.to_owned()),
                }];
            }
            PullRequestInput::SetMergeMethod { id } => {
                let picked = self
                    .merge_methods()
                    .into_iter()
                    .find(|m| method_id(*m) == id);
                if picked.is_some() && picked != self.chosen_method() {
                    self.merge_method = picked;
                    // A message edited for one method does not carry to the next.
                    self.merge_title = None;
                    self.merge_body = None;
                }
            }
            PullRequestInput::MergeTitleText { text } => self.merge_title = Some(text),
            PullRequestInput::MergeBodyText { text } => self.merge_body = Some(text),
            PullRequestInput::SubmitMerge => {
                let Some(request) = self.merge_request(!self.keep_credits) else {
                    return Vec::new();
                };
                if self
                    .merge_blocked(Some(request.method), &request.title)
                    .is_some()
                {
                    return Vec::new();
                }
                self.merging = true;
                return self.write(PullRequestWrite::Merge(request));
            }
            PullRequestInput::Revert => {
                let (Some((repository_id, number)), Some(detail)) = (self.target, &self.detail)
                else {
                    return Vec::new();
                };
                if self.reverting
                    || self.writing
                    || detail.state != RepositoryPullRequestState::Merged
                    || self.blocked(|c| &c.revert).is_some()
                {
                    return Vec::new();
                }
                self.reverting = true;
                self.error = None;
                return vec![Effect::RevertPullRequest {
                    repository_id,
                    number,
                }];
            }
            PullRequestInput::ApproveRuns => {
                let Some(detail) = &self.detail else {
                    return Vec::new();
                };
                let head_sha = detail.head.as_ref().and_then(|h| h.sha.clone());
                let (Some(head_sha), true) = (
                    head_sha,
                    detail.awaiting_runs.unwrap_or(0) > 0
                        && self.blocked(|c| &c.approve_runs).is_none(),
                ) else {
                    return Vec::new();
                };
                return self.write(PullRequestWrite::ApproveWorkflowRuns { head_sha });
            }
            PullRequestInput::MergeStack => {
                if self.stack_blocked(true).is_some() {
                    return Vec::new();
                }
                return self.run_stack(StackActionKind::Merge {
                    method: self.chosen_method(),
                    strip_credits: !self.keep_credits,
                });
            }
            PullRequestInput::GenerateGuide => {
                let Some((repository_id, number)) = self.target else {
                    return Vec::new();
                };
                if self.guide_writing || self.detail.is_none() || self.diff_missing().is_some() {
                    return Vec::new();
                }
                self.guide_writing = true;
                self.guide_error = None;
                self.guide_at = None;
                self.tab = PullRequestTab::Files;
                return vec![Effect::GeneratePullRequestGuide {
                    repository_id,
                    number,
                }];
            }
            PullRequestInput::FollowGuide => {
                if self.guide.is_some() && !self.guide_stale() {
                    self.tab = PullRequestTab::Files;
                    self.go_to_guide_step(0);
                    return self.load_guide_file();
                }
            }
            PullRequestInput::StopGuide => self.guide_at = None,
            PullRequestInput::GuideStep { next } => {
                if let Some(at) = self.guide_at {
                    self.go_to_guide_step(if next {
                        at.saturating_add(1)
                    } else {
                        at.saturating_sub(1)
                    });
                    return self.load_guide_file();
                }
            }
            PullRequestInput::GuideGoto { index } => {
                if !self.guide_stale() {
                    self.go_to_guide_step(index as usize);
                    return self.load_guide_file();
                }
            }
            PullRequestInput::RebaseStack => {
                if self.stack_blocked(false).is_some() {
                    return Vec::new();
                }
                return self.run_stack(StackActionKind::Rebase);
            }
            PullRequestInput::SetAutoMerge { on } => {
                if self.blocked(|c| &c.auto_merge).is_some() {
                    return Vec::new();
                }
                if !on {
                    return self.write(PullRequestWrite::DisableAutoMerge);
                }
                let Some(request) = self.merge_request(!self.keep_credits) else {
                    return Vec::new();
                };
                return self.write(PullRequestWrite::EnableAutoMerge(request));
            }
            PullRequestInput::SetResolved {
                thread_id,
                resolved,
            } => {
                if self.blocked(|c| &c.resolve_thread).is_some() {
                    return Vec::new();
                }
                return self.write(if resolved {
                    PullRequestWrite::ResolveThread { thread_id }
                } else {
                    PullRequestWrite::UnresolveThread { thread_id }
                });
            }
        }
        Vec::new()
    }

    /// The paths of the files loaded, in the order the list has them.
    fn order(&self) -> Vec<String> {
        let paths: Vec<&str> = self
            .files
            .list()
            .iter()
            .map(|f| f.file.path.as_str())
            .collect();
        review_order(&paths)
    }

    /// The marks as they are looked up for every file: the hash of each marked path.
    fn marks(&self) -> HashMap<&str, &str> {
        self.viewed
            .iter()
            .map(|mark| (mark.path.as_str(), mark.hash.as_str()))
            .collect()
    }

    /// Whether `file` is marked viewed at the version it has now: a push that changed it gives
    /// another hash, so the mark no longer holds (otd drops it on the next read). Without the
    /// diff there is nothing to compare, and a mark is shown as otd keeps it.
    fn is_viewed(&self, file: &LoadedFile, marks: &HashMap<&str, &str>) -> bool {
        marks
            .get(file.file.path.as_str())
            .is_some_and(|hash| self.diff_missing().is_some() || *hash == file.hash)
    }

    /// Mark `path` viewed, or take the mark off, at once, and tell otd (which tells the forge).
    fn toggle_viewed(&mut self, path: &str) -> Vec<Effect> {
        let Some((repository_id, number)) = self.target else {
            return Vec::new();
        };
        if self.diff_missing().is_some() {
            return Vec::new();
        }
        let Some(file) = self.files.get(path) else {
            return Vec::new();
        };
        let hash = file.hash.clone();
        let path = path.to_owned();
        if self.is_viewed(file, &self.marks()) {
            self.viewed.retain(|mark| mark.path != path);
            vec![Effect::UnmarkPullRequestViewed {
                repository_id,
                number,
                path,
            }]
        } else {
            self.viewed.retain(|mark| mark.path != path);
            self.viewed.push(ViewedFile {
                repository_id,
                number,
                path: path.clone(),
                hash: hash.clone(),
                marked_at: ot_client::domain::UnixMillis(0),
            });
            vec![Effect::MarkPullRequestViewed {
                repository_id,
                number,
                path,
                hash,
            }]
        }
    }

    /// How many files are viewed, of all.
    fn viewed_progress(&self) -> ReviewProgressView {
        let marks = self.marks();
        let files = self.files.list();
        let mut looked = files.iter().filter(|f| self.is_viewed(f, &marks)).count();
        // otd checked the marks of the files that are not loaded here.
        if !self.files.complete() {
            let here: HashSet<&str> = files.iter().map(|f| f.file.path.as_str()).collect();
            looked += marks.keys().filter(|path| !here.contains(*path)).count();
        }
        let total = self.files_total().unwrap_or_else(|| count_u32(files.len()));
        let looked = count_u32(looked).min(total);
        ReviewProgressView {
            looked,
            total,
            label: "Viewed".to_owned(),
            count_label: if total == 0 {
                "No files".to_owned()
            } else {
                format!("{looked} of {}", count_of(total, "file", "files"))
            },
            percent: (looked * 100).checked_div(total).unwrap_or(0),
        }
    }

    /// How many files the pull request changes, as far as is known.
    fn files_total(&self) -> Option<u32> {
        self.files
            .total(self.detail.as_ref().and_then(|d| d.changed_files))
    }

    fn review_input(&mut self, input: ChangesInput) -> Vec<Effect> {
        match input {
            ChangesInput::SelectFile { path, .. } => self.selected = Some(path),
            ChangesInput::StepFile { direction } => {
                let order = self.order();
                let at = self
                    .shown_path(&order)
                    .and_then(|path| order.iter().position(|p| *p == path));
                let to = match (at, direction) {
                    (Some(at), StepDirection::Next) => at.checked_add(1),
                    (Some(at), StepDirection::Previous) => at.checked_sub(1),
                    (None, _) => None,
                };
                if let Some(path) = to.and_then(|to| order.get(to)) {
                    self.selected = Some(path.clone());
                }
            }
            ChangesInput::PickCommentLine { hunk, line } => {
                let Some(path) = self.shown_path(&self.order()) else {
                    return Vec::new();
                };
                let pick = Pick {
                    path,
                    hunk: hunk as usize,
                    line: line as usize,
                };
                if self.line_at(&pick).is_some() {
                    if self.editing.take().is_some() {
                        self.text.clear();
                    }
                    self.pick = (self.pick.as_ref() != Some(&pick)).then_some(pick);
                }
            }
            ChangesInput::ToggleLookedAt { path, .. } => return self.toggle_viewed(&path),
            ChangesInput::ToggleSelectedLookedAt => {
                if let Some(path) = self.shown_path(&self.order()) {
                    return self.toggle_viewed(&path);
                }
            }
            ChangesInput::SetCommentText { text } => self.text = text,
            ChangesInput::SubmitComment => return self.submit_draft(),
            _ => {}
        }
        Vec::new()
    }

    /// The line `pick` names in the patch: where a comment on it goes.
    fn line_at(&self, pick: &Pick) -> Option<(ReviewLineSide, u32)> {
        let file = self.files.get(&pick.path)?;
        let hunks = hunk_views(&file.diff.hunks, None);
        let line = hunks.get(pick.hunk)?.lines.get(pick.line)?;
        place(line)
    }

    /// Keep the comment box's text as a draft: a new one on the picked line, or the changed text.
    fn submit_draft(&mut self) -> Vec<Effect> {
        let body = self.text.trim().to_owned();
        let Some((repository_id, number)) = self.target else {
            return Vec::new();
        };
        if self.saving || body.is_empty() {
            return Vec::new();
        }
        if let Some(id) = self.editing {
            self.saving = true;
            self.text.clear();
            self.editing = None;
            return vec![Effect::EditPullRequestDraft {
                repository_id,
                number,
                id,
                body,
            }];
        }
        let (Some(pick), Some(head_sha)) =
            (self.pick.clone(), self.files_head().map(str::to_owned))
        else {
            return Vec::new();
        };
        let Some((side, line)) = self.line_at(&pick) else {
            return Vec::new();
        };
        self.saving = true;
        self.text.clear();
        self.pick = None;
        vec![Effect::AddPullRequestDraft {
            draft: NewDraftReviewComment {
                repository_id,
                number,
                head_sha,
                path: pick.path,
                line,
                side,
                body,
            },
        }]
    }

    /// The drafts at the head commit now: the ones a review sends.
    fn current_drafts(&self) -> Vec<&DraftReviewComment> {
        self.drafts.iter().filter(|d| !self.outdated(d)).collect()
    }

    /// Why Submit review cannot be pressed now.
    fn review_blocked(&self) -> Option<String> {
        if self.writing {
            return Some("Sending…".to_owned());
        }
        if let Some(reason) = self.blocked(|c| &c.review) {
            return Some(reason);
        }
        if let Some(reason) = self.kind_blocked(self.kind) {
            return Some(reason);
        }
        if self.current_drafts().is_empty() && self.summary.trim().is_empty() {
            return Some("Write a line comment or a summary first".to_owned());
        }
        None
    }

    fn kind_blocked(&self, kind: PullRequestReviewKind) -> Option<String> {
        let capabilities = self.capabilities.as_ref()?;
        (!capabilities.review_verdicts.contains(&kind.verdict()))
            .then(|| format!("This forge does not take \"{}\" in a review", kind.label()))
    }

    fn review_bar(&self) -> Option<PullRequestReviewBarView> {
        if self.drafts.is_empty() {
            return None;
        }
        let current = self.current_drafts().len();
        let outdated: Vec<OutdatedDraftView> = self
            .drafts
            .iter()
            .filter(|d| self.outdated(d))
            .map(|d| OutdatedDraftView {
                id: d.id.to_string(),
                location: format!("{}:{}", d.path, d.line),
                body: d.body.clone(),
            })
            .collect();
        let blocked = self.review_blocked();
        Some(PullRequestReviewBarView {
            count_label: count_of(count_u32(current), "draft comment", "draft comments"),
            choices: PullRequestReviewKind::ALL
                .iter()
                .map(|kind| PullRequestReviewChoiceView {
                    kind: *kind,
                    label: kind.label().to_owned(),
                    selected: *kind == self.kind,
                    disabled_reason: self.kind_blocked(*kind),
                })
                .collect(),
            summary: self.summary.clone(),
            can_submit: blocked.is_none(),
            disabled_reason: blocked,
            outdated_note: (!outdated.is_empty()).then(|| {
                format!(
                    "{} outdated: the pull request changed after you wrote {}. {} not sent.",
                    count_of(count_u32(outdated.len()), "comment is", "comments are"),
                    if outdated.len() == 1 { "it" } else { "them" },
                    if outdated.len() == 1 {
                        "It is"
                    } else {
                        "They are"
                    },
                )
            }),
            outdated,
        })
    }

    /// The comment box's `file:line` and what it does.
    fn comment_view(&self, path: &str) -> ReviewCommentView {
        let target = match self
            .editing
            .and_then(|id| self.drafts.iter().find(|d| d.id == id))
        {
            Some(draft) => Some(format!("{}:{}", draft.path, draft.line)),
            None => self
                .pick
                .as_ref()
                .filter(|pick| pick.path == path)
                .and_then(|pick| self.line_at(pick))
                .map(|(_, line)| format!("{path}:{line}")),
        };
        let editing = self.editing.is_some();
        let disabled = if self.saving {
            Some("Saving…")
        } else if target.is_none() {
            Some("Pick a line first")
        } else if self.text.trim().is_empty() {
            Some("Write a comment first")
        } else {
            None
        };
        ReviewCommentView {
            line_text: None,
            target,
            text: self.text.clone(),
            placeholder: "Pick a line number, then comment on it".to_owned(),
            submit_label: if editing {
                "Save comment"
            } else {
                "Add draft comment"
            }
            .to_owned(),
            can_submit: disabled.is_none(),
            submit_disabled_reason: disabled.map(str::to_owned),
            editing,
        }
    }

    /// The current drafts on `path`, under their lines.
    fn annotate(&self, hunks: &mut [crate::chat_changes::DiffHunkView], path: &str) {
        for line in hunks.iter_mut().flat_map(|h| &mut h.lines) {
            let Some((side, number)) = place(line) else {
                continue;
            };
            line.comments = self
                .drafts
                .iter()
                .filter(|d| {
                    d.path == path && d.side == side && d.line == number && !self.outdated(d)
                })
                .map(|d| LineCommentView {
                    id: d.id.to_string(),
                    body: d.body.clone(),
                    can_edit: true,
                    editing: self.editing == Some(d.id),
                })
                .collect();
        }
    }

    fn shown_path(&self, order: &[String]) -> Option<String> {
        if self.waiting_for().is_some() {
            return None;
        }
        self.selected
            .as_ref()
            .filter(|path| order.contains(path))
            .or_else(|| order.first())
            .cloned()
    }

    fn files_view(&self, options: DiffOptions, now_ms: i64) -> PullRequestFilesView {
        let nothing = PullRequestFilesView {
            loading: false,
            diff_missing: None,
            review: None,
            message: None,
            more: None,
            notice: None,
            file_note: None,
            waiting: None,
            bar: None,
            guide: self.guide_view(now_ms),
        };
        let Some(detail) = &self.detail else {
            return nothing;
        };
        let asking = self.loading || self.files.loading_first();
        let diff_missing = self
            .diff_missing()
            .map(|reason| PullRequestDiffMissingView {
                reason: reason.to_owned(),
                retrying: asking,
                can_retry: !self.offline && !asking,
            });
        let can_mark = diff_missing.is_none();
        let files = self.files.list();
        if files.is_empty() {
            let message = if diff_missing.is_some() || self.files.loading() {
                None
            } else if self.files.known() {
                Some("This pull request changes no files.")
            } else if self.offline {
                Some("The files of this pull request are not saved on this device.")
            } else {
                Some("The files of this pull request have not been read.")
            };
            return PullRequestFilesView {
                loading: self.files.loading() && diff_missing.is_none(),
                diff_missing,
                message: message.map(str::to_owned),
                bar: self.review_bar(),
                ..nothing
            };
        }
        let order = self.order();
        let shown = self.shown_path(&order);
        let marks = self.marks();
        let total = self.files_total();
        let views: Vec<ChangedFileView> = files
            .iter()
            .map(|file| ChangedFileView {
                looked_at: self.is_viewed(file, &marks),
                ..changed_file_view(&file.diff, false, can_mark)
            })
            .collect();
        let file_note = shown.as_ref().filter(|_| can_mark).and_then(|path| {
            let file = &self.files.get(path)?.file;
            Some(PullRequestFileNoteView {
                text: format!("{}.", file.patch_omitted.as_ref()?),
                open: file
                    .url
                    .clone()
                    .or_else(|| (!detail.url.is_empty()).then(|| detail.url.clone()))
                    .map(|url| Intent::OpenUrl { url }),
            })
        });
        // With no patch to draw, the notice stands where the diff would be.
        let selected = shown.as_ref().filter(|_| can_mark).and_then(|path| {
            let loaded = self.files.get(path)?;
            let at = order.iter().position(|p| p == path)?;
            let mut file = loaded.diff.clone();
            file.looked_at = self.is_viewed(loaded, &marks);
            if options.hide_whitespace {
                for hunk in &mut file.hunks {
                    hide_whitespace_changes(hunk);
                }
            }
            let picked = self
                .pick
                .as_ref()
                .filter(|p| p.path == *path)
                .map(|p| (p.hunk, p.line));
            let mut hunks = hunk_views(&file.hunks, picked);
            self.annotate(&mut hunks, path);
            self.annotate_guide(&mut hunks, path);
            Some(ReviewSelectedView {
                key: KEY.to_owned(),
                path: path.clone(),
                original_path: file.original_path.clone(),
                repository_name: String::new(),
                kind_label: file_kind_label(file.kind).to_owned(),
                additions: file.additions,
                deletions: file.deletions,
                binary: file.binary,
                submodule: false,
                hunks,
                position_label: format!(
                    "{} of {}",
                    at + 1,
                    total.unwrap_or_else(|| count_u32(order.len()))
                ),
                can_previous: at > 0,
                can_next: at + 1 < order.len(),
                looked_at: file.looked_at,
                mark_label: if file.looked_at {
                    "Viewed"
                } else {
                    "Mark viewed"
                }
                .to_owned(),
                mark_shortcut: "V".to_owned(),
                can_mark: true,
                comment: self.comment_view(path),
                path_find: Vec::new(),
                find_opened: false,
            })
        });
        let count = total.unwrap_or_else(|| count_u32(views.len()));
        PullRequestFilesView {
            loading: false,
            more: self
                .files
                .more_view(detail.changed_files, &detail.url, self.offline),
            notice: self.files.notice().map(str::to_owned),
            file_note,
            waiting: self.waiting_for().map(|path| {
                if self.files.loading() {
                    format!("Loading {path}…")
                } else {
                    format!("{path} is not loaded yet. Load more files to reach it.")
                }
            }),
            diff_missing,
            review: Some(ChangesReviewView {
                tabs: Vec::new(),
                turn_picks: Vec::new(),
                commits: None,
                repositories: vec![ReviewRepositoryView {
                    key: KEY.to_owned(),
                    name: String::new(),
                    branch_label: String::new(),
                    files_label: count_of(count, "file changed", "files changed"),
                    additions: views.iter().map(|f| f.additions).sum(),
                    deletions: views.iter().map(|f| f.deletions).sum(),
                    show_heading: false,
                    dirs: review_dirs(KEY, &views, shown.as_deref()),
                }],
                selected,
                progress: self.viewed_progress(),
                options,
                find: None,
            }),
            message: None,
            bar: self.review_bar(),
            guide: self.guide_view(now_ms),
        }
    }

    /// The page as drawn. `repository` names the pull request's repository, `now_ms` dates it, and
    /// `options` are the device's diff options.
    #[must_use]
    pub fn view(
        &self,
        repository: &str,
        now_ms: i64,
        options: DiffOptions,
    ) -> PullRequestDetailView {
        let number = self.target.map_or(0, |(_, number)| number);
        let detail = self.detail.clone().unwrap_or_default();
        let known = self.detail.is_some();
        let (state_label, state_tone) = match detail.state {
            RepositoryPullRequestState::Open => ("Open", Tone::Success),
            RepositoryPullRequestState::Merged => ("Merged", Tone::Active),
            RepositoryPullRequestState::Closed => ("Closed", Tone::Danger),
        };
        let threads = detail.review_threads.clone();
        let thread_count = threads.as_ref().map(|t| count_u32(t.len()));
        let conversation_count =
            count_u32(detail.comments.len()).saturating_add(thread_count.unwrap_or(0));
        // A part that could not be read has no count: 0 would say there is none.
        let read = |part| known && detail.missing_reason(part).is_none();
        let counts = |tab: PullRequestTab| match tab {
            PullRequestTab::Overview => None,
            PullRequestTab::Conversation => (read(PullRequestPart::Comments)
                && read(PullRequestPart::ReviewThreads))
            .then_some(conversation_count),
            PullRequestTab::Checks => detail.checks.as_ref().map(|c| count_u32(c.len())),
            PullRequestTab::Commits => {
                read(PullRequestPart::Commits).then(|| count_u32(detail.commits.len()))
            }
            PullRequestTab::Files => self.files_total(),
        };
        let tabs = PullRequestTab::ALL
            .iter()
            .map(|tab| UnderlineTabView::new(tab.label(), counts(*tab), *tab == self.tab))
            .collect();
        let byline = {
            let mut parts = Vec::new();
            if let Some(author) = &detail.author {
                parts.push(format!("by {author}"));
            }
            if let Some(at) = detail.updated_at.as_deref().and_then(time_ms) {
                parts.push(format!(
                    "updated {}",
                    crate::automations::relative_time(now_ms, at)
                ));
            }
            (!parts.is_empty()).then(|| parts.join(" · "))
        };
        let branches = match (&detail.head, &detail.base) {
            (Some(head), Some(base)) => Some(format!("{} → {}", head.name, base.name)),
            _ => None,
        };
        let phase = self.phase();
        PullRequestDetailView {
            phase,
            automation_runs: None,
            loading: self.loading,
            error: self.error.clone().or_else(|| {
                (phase == PullRequestPhase::Failed)
                    .then(|| "This pull request has not been read".to_owned())
            }),
            number_label: format!("#{number}"),
            title: detail.title.clone(),
            state_label: if known {
                state_label.to_owned()
            } else {
                String::new()
            },
            state_tone,
            draft: detail.draft == Some(true),
            repository: repository.to_owned(),
            branches,
            byline,
            open_on_forge: (!detail.url.is_empty()).then(|| Intent::OpenUrl {
                url: detail.url.clone(),
            }),
            work_on: self
                .target
                .map(|(repository_id, number)| work_intent(repository_id, number)),
            revert: self.revert_view(&detail),
            tabs,
            tab_picks: PullRequestTab::ALL.to_vec(),
            tab: self.tab,
            overview: PullRequestOverviewView {
                merge: self.merge_view(!self.keep_credits),
                stack: self.stack_view(),
                ..overview(&detail)
            },
            conversation: self.conversation(&detail, now_ms),
            checks: PullRequestChecksView {
                approve_runs: self.approve_runs_view(&detail),
                ci: self.ci_view(),
                ..checks(&detail)
            },
            commits: detail
                .commits
                .iter()
                .map(|c| PullRequestCommitView {
                    sha: c.sha.clone(),
                    short_sha: c.sha.chars().take(7).collect(),
                    headline: c.headline.clone(),
                    author: c.author.clone(),
                })
                .collect(),
            commits_note: unread_note(&detail, PullRequestPart::Commits),
            files: self.files_view(options, now_ms),
            busy: self.writing,
            offline: self.offline,
            fetched_label: self.fetched_at.map(|at| fetched_label(now_ms, at)),
            via_label: self
                .via
                .as_ref()
                .map(|machine| format!("Through {machine}: this Mac has no sign-in for the forge")),
            signed_out: self.signed_out.clone(),
            pending: self
                .queue
                .iter()
                .filter(|e| Some((e.repository_id, e.number)) == self.target)
                .map(QueuedWrite::label)
                .collect(),
        }
    }

    /// Revert, on a merged pull request: enabled where the forge can, else disabled with why.
    fn revert_view(&self, detail: &PullRequestDetail) -> Option<PullRequestActionView> {
        (detail.state == RepositoryPullRequestState::Merged).then(|| {
            let reason = self.blocked(|c| &c.revert);
            PullRequestActionView {
                label: "Revert".to_owned(),
                enabled: reason.is_none() && !self.reverting && !self.writing,
                reason,
                busy: self.reverting,
            }
        })
    }

    /// Approve and run, when runs wait for approval (or always, disabled with why, on a forge
    /// that has no such gate to approve).
    fn approve_runs_view(&self, detail: &PullRequestDetail) -> Option<PullRequestActionView> {
        if detail.state != RepositoryPullRequestState::Open {
            return None;
        }
        let waiting = detail.awaiting_runs.unwrap_or(0);
        let reason = self.blocked(|c| &c.approve_runs);
        if reason.is_none() && waiting == 0 {
            return None;
        }
        Some(PullRequestActionView {
            label: if waiting > 0 {
                format!("Approve and run ({waiting})")
            } else {
                "Approve and run".to_owned()
            },
            enabled: reason.is_none() && waiting > 0 && !self.writing,
            reason: reason.or_else(|| {
                Some(format!(
                    "{waiting} workflow run{} from a fork wait for approval",
                    if waiting == 1 { "" } else { "s" }
                ))
            }),
            busy: self.writing,
        })
    }

    fn conversation(&self, detail: &PullRequestDetail, now_ms: i64) -> PullRequestConversationView {
        let comment = |key: String, c: &PullRequestComment| comment_view(key, c, now_ms);
        let reply_disabled = self.blocked(|c| &c.reply_to_thread);
        let resolve_disabled = self.blocked(|c| &c.resolve_thread);
        let threads = detail
            .review_threads
            .iter()
            .flatten()
            .enumerate()
            .map(|(n, thread)| {
                let id = thread.id.clone().unwrap_or_default();
                let replying = self
                    .reply
                    .as_ref()
                    .filter(|r| !id.is_empty() && r.thread_id == id);
                PullRequestThreadItemView {
                    location: location(thread),
                    resolved: thread.resolved == Some(true),
                    comments: thread
                        .comments
                        .iter()
                        .enumerate()
                        .map(|(i, c)| comment(format!("thread-{n}-{i}"), c))
                        .collect(),
                    reply_disabled: if id.is_empty() {
                        Some("The forge gave this thread no id to reply to".to_owned())
                    } else {
                        reply_disabled.clone()
                    },
                    resolve_label: thread
                        .resolved
                        .map(|resolved| if resolved { "Reopen" } else { "Resolve" }.to_owned()),
                    resolve_disabled: if id.is_empty() {
                        Some("The forge gave this thread no id to resolve".to_owned())
                    } else {
                        resolve_disabled.clone()
                    },
                    reply: replying.map(|r| PullRequestReplyView {
                        text: r.text.clone(),
                        can_send: !r.text.trim().is_empty() && !self.writing,
                    }),
                    id,
                }
            })
            .collect();
        let comment_blocked = self.blocked(|c| &c.comment);
        PullRequestConversationView {
            comments: detail
                .comments
                .iter()
                .enumerate()
                .map(|(n, c)| comment(format!("comment-{n}"), c))
                .collect(),
            threads,
            comments_note: unread_note(detail, PullRequestPart::Comments),
            threads_note: unread_note(detail, PullRequestPart::ReviewThreads).or_else(|| {
                detail.review_threads.is_none().then(|| {
                    "This forge does not give the line discussions of a pull request.".to_owned()
                })
            }),
            new_comment: PullRequestNewCommentView {
                reviews: [
                    PullRequestReviewKind::Approve,
                    PullRequestReviewKind::RequestChanges,
                ]
                .into_iter()
                .map(|kind| PullRequestReviewChoiceView {
                    kind,
                    label: kind.label().to_owned(),
                    selected: false,
                    disabled_reason: self.review_choice_blocked(kind),
                })
                .collect(),
                can_send: comment_blocked.is_none()
                    && !self.comment.trim().is_empty()
                    && !self.writing,
                text: self.comment.clone(),
                disabled_reason: comment_blocked,
            },
        }
    }
}

/// "Fetched 3 min ago": when what a screen shows was read from the forge.
#[must_use]
pub fn fetched_label(now_ms: i64, at: UnixMillis) -> String {
    format!(
        "Fetched {}",
        crate::automations::relative_time(now_ms, at.0)
    )
}

/// Why `part` is not on the page, when it could not be read: unknown, never "none".
fn unread_note(detail: &PullRequestDetail, part: PullRequestPart) -> Option<String> {
    detail
        .missing_reason(part)
        .map(|reason| format!("Not known: {reason}."))
}

/// What a merge of `detail` would be made without having seen.
fn merge_caution(detail: &PullRequestDetail) -> Option<String> {
    let mut lines = Vec::new();
    let unread = detail.unread_before_merge();
    if !unread.is_empty() {
        let what = PullRequestPart::labels(&unread);
        let mut letters = what.chars();
        let first: String = letters
            .next()
            .into_iter()
            .flat_map(char::to_uppercase)
            .collect();
        lines.push(format!(
            "{first}{} could not be read. Look at them on the forge before you merge.",
            letters.as_str()
        ));
    }
    if detail.missing_reason(PullRequestPart::Commits).is_some() {
        lines.push("The commits could not be read, so the message leaves them out.".to_owned());
    }
    (!lines.is_empty()).then(|| lines.join(" "))
}

fn count_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn time_ms(text: &str) -> Option<i64> {
    text.parse::<jiff::Timestamp>()
        .ok()
        .map(jiff::Timestamp::as_millisecond)
}

fn location(thread: &PullRequestReviewThread) -> String {
    match (&thread.path, thread.line) {
        (Some(path), Some(line)) => format!("{path}:{line}"),
        (Some(path), None) => path.clone(),
        _ => "Not on a file".to_owned(),
    }
}

fn comment_view(key: String, comment: &PullRequestComment, now_ms: i64) -> PullRequestCommentView {
    PullRequestCommentView {
        key,
        author: comment
            .author
            .clone()
            .unwrap_or_else(|| "Someone".to_owned()),
        when: comment
            .created_at
            .as_deref()
            .and_then(time_ms)
            .map(|at| crate::automations::relative_time(now_ms, at)),
        body: ot_markdown::parse_for_view(&comment.body),
    }
}

fn overview(detail: &PullRequestDetail) -> PullRequestOverviewView {
    let approvals_unread = detail.missing_reason(PullRequestPart::Approvals).is_some();
    let mut facts = Vec::new();
    if let Some(mergeability) = detail.mergeability {
        let (value, tone) = match mergeability {
            PullRequestMergeability::Mergeable => {
                ("No conflicts with the base branch", Tone::Success)
            }
            PullRequestMergeability::Conflicting => {
                ("Conflicts with the base branch", Tone::Danger)
            }
            PullRequestMergeability::Unknown => ("The forge has not said yet", Tone::Neutral),
        };
        facts.push(PullRequestFactView {
            label: "Mergeable".to_owned(),
            value: value.to_owned(),
            tone: Some(tone),
        });
    }
    if let Some(status) = &detail.merge_status {
        facts.push(PullRequestFactView {
            label: "Merge status".to_owned(),
            value: status.clone(),
            tone: None,
        });
    }
    if let (Some(head), Some(base)) = (&detail.head, &detail.base) {
        facts.push(PullRequestFactView {
            label: "Branch".to_owned(),
            value: format!("{} into {}", head.name, base.name),
            tone: None,
        });
    }
    if let Some(author) = &detail.author {
        facts.push(PullRequestFactView {
            label: "Author".to_owned(),
            value: author.clone(),
            tone: None,
        });
    }
    PullRequestOverviewView {
        description: detail
            .description
            .as_deref()
            .filter(|d| !d.trim().is_empty())
            .map(ot_markdown::parse_for_view),
        facts,
        reviewers: detail
            .reviewers
            .iter()
            .map(|r| {
                let (state_label, tone) = match r.state {
                    // Asked, and whether they answered could not be read.
                    PullRequestReviewState::Requested if approvals_unread => {
                        ("Not known", Tone::Warning)
                    }
                    PullRequestReviewState::Requested => ("Review requested", Tone::Neutral),
                    PullRequestReviewState::Approved => ("Approved", Tone::Success),
                    PullRequestReviewState::ChangesRequested => ("Changes requested", Tone::Danger),
                    PullRequestReviewState::Commented => ("Commented", Tone::Active),
                    PullRequestReviewState::Dismissed => ("Dismissed", Tone::Neutral),
                };
                PullRequestReviewerView {
                    login: r.login.clone(),
                    state_label: state_label.to_owned(),
                    tone,
                }
            })
            .collect(),
        reviewers_note: unread_note(detail, PullRequestPart::Approvals),
        labels: detail.labels.clone(),
        merge: None,
        stack: None,
    }
}

/// "1m 34s", "41s".
fn duration_label(secs: u64) -> String {
    if secs >= 60 {
        format!("{}m {}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

fn checks(detail: &PullRequestDetail) -> PullRequestChecksView {
    let Some(checks) = &detail.checks else {
        return PullRequestChecksView {
            ci: None,
            approve_runs: None,
            summary: String::new(),
            checks: Vec::new(),
            note: Some(
                unread_note(detail, PullRequestPart::Checks).unwrap_or_else(|| {
                    "This forge does not give the checks of a pull request.".to_owned()
                }),
            ),
        };
    };
    let failed = checks
        .iter()
        .filter(|c| c.state == PullRequestCheckState::Failed)
        .count();
    let waiting = checks
        .iter()
        .filter(|c| {
            matches!(
                c.state,
                PullRequestCheckState::Pending | PullRequestCheckState::Running
            )
        })
        .count();
    let summary = if checks.is_empty() {
        String::new()
    } else if failed > 0 {
        format!("{failed} of {} checks failed", checks.len())
    } else if waiting > 0 {
        format!("{waiting} of {} checks still running", checks.len())
    } else {
        format!("All {} checks passed", checks.len())
    };
    PullRequestChecksView {
        ci: None,
        approve_runs: None,
        summary,
        note: checks
            .is_empty()
            .then(|| "No checks have run on this pull request.".to_owned()),
        checks: checks
            .iter()
            .map(|check| {
                let (state_label, tone) = match check.state {
                    PullRequestCheckState::Pending => ("Pending", Tone::Warning),
                    PullRequestCheckState::Running => ("Running", Tone::Active),
                    PullRequestCheckState::Passed => ("Passed", Tone::Success),
                    PullRequestCheckState::Failed => ("Failed", Tone::Danger),
                    PullRequestCheckState::Skipped => ("Skipped", Tone::Neutral),
                };
                PullRequestCheckView {
                    name: check.name.clone(),
                    state_label: state_label.to_owned(),
                    tone,
                    open: check
                        .url
                        .as_ref()
                        .map(|url| Intent::OpenUrl { url: url.clone() }),
                }
            })
            .collect(),
    }
}

// ----- patches -----

/// A forge's file with its patch as the diff the Changes view draws.
pub(crate) fn file_diff(file: &PullRequestFile) -> FileDiff {
    let hunks = file.patch.as_deref().map(parse_patch).unwrap_or_default();
    let counted = |kind| {
        hunks
            .iter()
            .flat_map(|h| &h.lines)
            .filter(|l| l.kind == kind)
            .count()
    };
    let kind = if file.old_path.is_some() {
        FileChangeKind::Renamed
    } else if hunks.len() == 1 && hunks[0].old_lines == 0 && hunks[0].old_start == 0 {
        FileChangeKind::Added
    } else if hunks.len() == 1 && hunks[0].new_lines == 0 && hunks[0].new_start == 0 {
        FileChangeKind::Deleted
    } else {
        FileChangeKind::Modified
    };
    FileDiff {
        path: file.path.clone(),
        original_path: file.old_path.clone(),
        kind,
        // No patch and no count of lines: the list says neither +0 nor −0.
        binary: file.patch_omitted.is_some()
            && file.additions.unwrap_or(0) + file.deletions.unwrap_or(0) == 0,
        additions: file
            .additions
            .unwrap_or_else(|| u32::try_from(counted(DiffLineKind::Added)).unwrap_or(u32::MAX)),
        deletions: file
            .deletions
            .unwrap_or_else(|| u32::try_from(counted(DiffLineKind::Removed)).unwrap_or(u32::MAX)),
        hunks,
        submodule: false,
        fingerprint: String::new(),
        looked_at: false,
    }
}

/// `-a,b` or `+c,d` as (start, lines); a count left out is 1.
fn range(text: &str) -> Option<(u32, u32)> {
    let text = text.trim_start_matches(['-', '+']);
    match text.split_once(',') {
        Some((start, lines)) => Some((start.parse().ok()?, lines.parse().ok()?)),
        None => Some((text.parse().ok()?, 1)),
    }
}

/// The hunks of a unified patch, with or without the `---` and `+++` lines before the first.
fn parse_patch(patch: &str) -> Vec<DiffHunk> {
    let mut hunks: Vec<DiffHunk> = Vec::new();
    for line in patch.lines() {
        if line.starts_with("@@") {
            let mut parts = line.split_whitespace();
            parts.next();
            let (old, new) = (
                parts.next().and_then(range).unwrap_or((0, 0)),
                parts.next().and_then(range).unwrap_or((0, 0)),
            );
            hunks.push(DiffHunk {
                old_start: old.0,
                old_lines: old.1,
                new_start: new.0,
                new_lines: new.1,
                header: line.to_owned(),
                lines: Vec::new(),
            });
            continue;
        }
        let Some(hunk) = hunks.last_mut() else {
            continue;
        };
        if line.starts_with('\\') {
            if let Some(last) = hunk.lines.last_mut() {
                last.no_newline_at_eof = true;
            }
            continue;
        }
        let (kind, text) = match line.chars().next() {
            Some('+') => (DiffLineKind::Added, &line[1..]),
            Some('-') => (DiffLineKind::Removed, &line[1..]),
            Some(' ') => (DiffLineKind::Context, &line[1..]),
            // A blank context line some tools trim.
            None => (DiffLineKind::Context, ""),
            Some(_) => continue,
        };
        hunk.lines.push(DiffLine {
            kind,
            text: text.to_owned(),
            no_newline_at_eof: false,
        });
    }
    hunks
}

/// Draw a removed line and the added line that replaces it as context when they differ only in
/// whitespace (what `git diff -w` leaves out for a checkout).
fn hide_whitespace_changes(hunk: &mut DiffHunk) {
    let squeeze = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: Vec<DiffLine> = Vec::with_capacity(hunk.lines.len());
    let mut at = 0;
    while at < hunk.lines.len() {
        if hunk.lines[at].kind == DiffLineKind::Context {
            out.push(hunk.lines[at].clone());
            at += 1;
            continue;
        }
        let removed = hunk.lines[at..]
            .iter()
            .take_while(|l| l.kind == DiffLineKind::Removed)
            .count();
        let added = hunk.lines[at + removed..]
            .iter()
            .take_while(|l| l.kind == DiffLineKind::Added)
            .count();
        let same = removed == added
            && removed > 0
            && (0..removed).all(|n| {
                squeeze(&hunk.lines[at + n].text) == squeeze(&hunk.lines[at + removed + n].text)
            });
        if same {
            for n in 0..added {
                let mut line = hunk.lines[at + removed + n].clone();
                line.kind = DiffLineKind::Context;
                out.push(line);
            }
        } else {
            out.extend(hunk.lines[at..at + removed + added].iter().cloned());
        }
        at += removed + added;
    }
    hunk.lines = out;
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{PullRequestCheck, PullRequestReviewer};

    use super::*;

    const PATCH: &str = "@@ -1,3 +1,3 @@ fn main\n keep\n-old\n+new\n tail\n\\ No newline at end of file\n@@ -10 +10,2 @@\n-x\n+y\n+z";

    fn all_supported() -> PullRequestCapabilities {
        PullRequestCapabilities {
            comment: Capability::Supported,
            review: Capability::Supported,
            review_verdicts: vec![
                ReviewVerdict::Comment,
                ReviewVerdict::Approve,
                ReviewVerdict::RequestChanges,
            ],
            reply_to_thread: Capability::Supported,
            resolve_thread: Capability::Supported,
            merge: Capability::Supported,
            merge_methods: vec![MergeMethod::Merge, MergeMethod::Squash, MergeMethod::Rebase],
            auto_merge: Capability::Supported,
            close: Capability::Supported,
            reopen: Capability::Supported,
            revert: Capability::Supported,
            approve_runs: Capability::Supported,
        }
    }

    fn repository() -> RepositoryId {
        RepositoryId::new_v7()
    }

    fn detail() -> PullRequestDetail {
        PullRequestDetail {
            awaiting_runs: None,
            number: 7,
            title: "Fix it".to_owned(),
            url: "https://github.com/o/r/pull/7".to_owned(),
            description: Some("Closes **#3**".to_owned()),
            author: Some("alice".to_owned()),
            labels: vec!["bug".to_owned()],
            reviewers: vec![PullRequestReviewer {
                login: "bob".to_owned(),
                state: PullRequestReviewState::Approved,
            }],
            review_threads: Some(vec![PullRequestReviewThread {
                id: Some("T1".to_owned()),
                path: Some("src/a.rs".to_owned()),
                line: Some(2),
                resolved: Some(false),
                comments: vec![PullRequestComment {
                    body: "why?".to_owned(),
                    ..PullRequestComment::default()
                }],
            }]),
            checks: Some(vec![PullRequestCheck {
                name: "build".to_owned(),
                state: PullRequestCheckState::Failed,
                url: Some("https://ci/1".to_owned()),
            }]),
            files: vec![
                PullRequestFile {
                    path: "src/a.rs".to_owned(),
                    patch: Some(PATCH.to_owned()),
                    additions: Some(3),
                    deletions: Some(2),
                    ..PullRequestFile::default()
                },
                PullRequestFile {
                    path: "b.png".to_owned(),
                    ..PullRequestFile::default()
                },
            ],
            ..PullRequestDetail::default()
        }
    }

    fn loaded() -> PullRequestPage {
        let mut page = PullRequestPage::new();
        let id = repository();
        let effects = page.update(Event::Opened {
            repository_id: id,
            number: 7,
        });
        assert!(asks(&effects));
        page.update(Event::Loaded {
            generation: page.generation,
            detail: Box::new(detail()),
            capabilities: Some(Box::new(all_supported())),
        });
        page
    }

    #[test]
    fn a_pull_request_opened_once_is_readable_offline_with_its_fetch_time() {
        let page = loaded();
        let id = page.target.expect("target").0;
        let saved = page.saved();
        assert_eq!(saved.len(), 1);
        assert!(!saved[0].detail.files.is_empty());

        // A new run of the app: the copy is restored, the daemon is away.
        let mut next = PullRequestPage::new();
        next.restore(saved, Vec::new());
        assert!(next.set_online(false).is_empty());
        let effects = next.update(Event::Opened {
            repository_id: id,
            number: 7,
        });
        assert!(effects.is_empty(), "nothing is asked of an absent daemon");
        let now = next.fetched_at.expect("fetch time").0 + 3 * 60 * 1000;
        let view = next.view("apex", now, DiffOptions::default());
        assert!(view.offline);
        assert_eq!(view.title, "Fix it");
        assert_eq!(view.fetched_label.as_deref(), Some("Fetched 3 min ago"));
        assert!(view.files.review.is_some());

        // One never opened says so instead of showing nothing.
        let other = RepositoryId::new_v7();
        next.update(Event::Opened {
            repository_id: other,
            number: 99,
        });
        let view = next.view("apex", now, DiffOptions::default());
        assert!(view.error.is_some_and(|e| e.contains("Not saved")));
    }

    fn opened() -> PullRequestPage {
        let mut page = PullRequestPage::new();
        page.update(Event::Opened {
            repository_id: repository(),
            number: 7,
        });
        page
    }

    fn drawn(page: &PullRequestPage) -> PullRequestDetailView {
        page.view("apex", 0, DiffOptions::default())
    }

    fn asks(effects: &[Effect]) -> bool {
        matches!(
            effects,
            [
                Effect::LoadPullRequestDetail { .. },
                Effect::LoadPullRequestFiles { cursor: None, .. }
            ]
        )
    }

    #[test]
    fn a_pull_request_not_loaded_yet_is_loading_and_claims_nothing() {
        let view = drawn(&opened());
        assert_eq!(view.phase, PullRequestPhase::Loading);
        assert!(view.loading);
        assert_eq!(view.error, None);
        assert_eq!(view.number_label, "#7");
        assert!(view.title.is_empty() && view.state_label.is_empty());
        assert!(view.tabs.iter().all(|tab| tab.count.is_none()));
        assert!(!view.files.guide.can_generate);
    }

    #[test]
    fn a_loaded_pull_request_with_nothing_in_it_is_loaded_and_a_refresh_keeps_it() {
        let mut page = opened();
        page.update(Event::Loaded {
            generation: page.generation,
            detail: Box::new(PullRequestDetail {
                number: 7,
                title: "Empty".to_owned(),
                ..PullRequestDetail::default()
            }),
            capabilities: None,
        });
        let view = drawn(&page);
        assert_eq!(view.phase, PullRequestPhase::Loaded);
        assert!(!view.loading);
        assert!(view.overview.description.is_none());
        assert!(view.overview.reviewers.is_empty() && view.overview.labels.is_empty());

        assert!(asks(&page.update(Event::Input(PullRequestInput::Refresh))));
        let view = drawn(&page);
        assert_eq!(view.phase, PullRequestPhase::Loaded);
        assert!(view.loading);
        assert_eq!(view.title, "Empty");

        // A refresh that fails keeps it too, with the reason.
        page.update(Event::LoadFailed {
            generation: page.generation,
            failure: ClientFailure::new(crate::client::FailureKind::Other, "HTTP 502"),
        });
        let view = drawn(&page);
        assert_eq!(view.phase, PullRequestPhase::Loaded);
        assert_eq!(view.error.as_deref(), Some("HTTP 502"));
    }

    #[test]
    fn a_first_load_that_fails_says_why_and_can_be_tried_again() {
        let mut page = opened();
        page.update(Event::LoadFailed {
            generation: page.generation,
            failure: ClientFailure::new(crate::client::FailureKind::Other, "HTTP 502"),
        });
        let view = drawn(&page);
        assert_eq!(view.phase, PullRequestPhase::Failed);
        assert!(!view.loading);
        assert_eq!(view.error.as_deref(), Some("HTTP 502"));

        assert!(asks(&page.update(Event::Input(PullRequestInput::Refresh))));
        let view = drawn(&page);
        assert_eq!(view.phase, PullRequestPhase::Loading);
        assert_eq!(view.error, None);

        // Failed is never without a reason.
        assert!(drawn(&PullRequestPage::new()).error.is_some());
    }

    #[test]
    fn a_first_load_cut_off_by_a_lost_connection_says_so_and_goes_on_when_it_is_back() {
        let mut page = opened();
        let cut_off = page.generation;
        page.set_online(false);
        page.update(Event::LoadFailed {
            generation: cut_off,
            failure: ClientFailure::new(crate::client::FailureKind::Other, "connection closed"),
        });
        let view = drawn(&page);
        assert_eq!(view.phase, PullRequestPhase::Failed);
        assert!(view.error.is_some_and(|e| e.contains("Not saved")));
        assert!(asks(&page.set_online(true)));
        assert_eq!(drawn(&page).phase, PullRequestPhase::Loading);
        assert!(page.reconnected().is_empty(), "it is being read already");
    }

    #[test]
    fn a_page_opened_before_the_daemon_was_there_is_read_once_it_is() {
        // At launch: the page's own request had no daemon to go to.
        let mut page = opened();
        assert!(asks(&page.set_online(true)));
        // One with an older copy is read again after a reconnect.
        let mut page = loaded();
        page.set_online(false);
        assert!(page.set_online(true).is_empty());
        assert!(asks(&page.reconnected()));
    }

    #[test]
    fn another_pull_request_is_never_drawn_with_this_ones_content() {
        let page = loaded();
        let view = drawn(&page.elsewhere(repository(), 8));
        assert_eq!(view.phase, PullRequestPhase::Loading);
        assert_eq!(view.number_label, "#8");
        assert!(view.title.is_empty());
        let (id, number) = page.target.expect("target");
        assert_eq!(drawn(&page.elsewhere(id, number)).title, "Fix it");
    }

    #[test]
    fn a_comment_and_a_review_written_offline_wait_and_go_on_reconnect() {
        let mut page = loaded();
        page.set_online(false);
        page.update(Event::Input(PullRequestInput::CommentText {
            text: "Looks fine".to_owned(),
        }));
        let effects = page.update(Event::Input(PullRequestInput::SubmitComment));
        assert!(matches!(
            effects.as_slice(),
            [Effect::SavePullRequestQueue(queue)] if queue.len() == 1
        ));
        page.update(Event::Input(PullRequestInput::CommentText {
            text: "Ship it".to_owned(),
        }));
        let effects = page.update(Event::Input(PullRequestInput::SendReview {
            kind: PullRequestReviewKind::Approve,
        }));
        assert!(matches!(
            effects.as_slice(),
            [Effect::SavePullRequestQueue(queue)] if queue.len() == 2
        ));
        let view = page.view("apex", 0, DiffOptions::default());
        assert_eq!(
            view.pending,
            ["Comment waiting to send", "Review waiting to send"]
        );
        // What cannot wait is refused, not queued.
        let effects = page.update(Event::Input(PullRequestInput::SetMergeMethod {
            id: "squash".to_owned(),
        }));
        assert!(effects.is_empty());

        let sent = page.set_online(true);
        let [Effect::SendPullRequestQueue(entries)] = sent.as_slice() else {
            panic!("the queue is sent: {sent:?}");
        };
        assert_eq!(entries.len(), 2);
        assert!(entries[0].at < entries[1].at);

        // The comment went; the review's pull request had moved on.
        let (first, second) = (entries[0].clone(), entries[1].clone());
        page.update(Event::QueueAnswered {
            repository_id: first.repository_id,
            number: first.number,
            at: first.at,
            outcome: pull_request_offline::Outcome::Sent,
        });
        page.update(Event::QueueAnswered {
            repository_id: second.repository_id,
            number: second.number,
            at: second.at,
            outcome: pull_request_offline::Outcome::Skipped(SkipReason::NewCommits),
        });
        let effects = page.update(Event::QueueSent { lost: false });
        assert!(page.queue.is_empty());
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::Toast(toast) if toast.0.title == "1 offline pull request change not sent"
        )));
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadPullRequestDetail { .. }))
        );
    }

    #[test]
    fn a_review_sent_online_carries_the_head_commit_and_no_line_comments() {
        let mut page = loaded();
        page.update(Event::Input(PullRequestInput::CommentText {
            text: "Not yet".to_owned(),
        }));
        let effects = page.update(Event::Input(PullRequestInput::SendReview {
            kind: PullRequestReviewKind::RequestChanges,
        }));
        let [
            Effect::WritePullRequest {
                write: PullRequestWrite::Review(review),
                ..
            },
        ] = effects.as_slice()
        else {
            panic!("a review is written: {effects:?}");
        };
        assert_eq!(review.verdict, ReviewVerdict::RequestChanges);
        assert_eq!(review.body, "Not yet");
        assert!(review.comments.is_empty());
    }

    #[test]
    fn a_patch_reads_into_hunks_with_their_numbers() {
        let hunks = parse_patch(PATCH);
        assert_eq!(hunks.len(), 2);
        assert_eq!((hunks[0].old_start, hunks[0].new_lines), (1, 3));
        assert_eq!(hunks[0].lines.len(), 4);
        assert!(hunks[0].lines[3].no_newline_at_eof);
        assert_eq!((hunks[1].old_lines, hunks[1].new_lines), (1, 2));
    }

    #[test]
    fn every_tab_is_drawn_from_the_one_detail() {
        let page = loaded();
        let view = page.view("apex", 0, DiffOptions::default());
        assert_eq!(view.title, "Fix it");
        assert_eq!(view.tabs.len(), 5);
        assert_eq!(view.overview.labels, ["bug"]);
        assert_eq!(view.overview.reviewers[0].state_label, "Approved");
        assert!(view.overview.description.is_some());
        assert_eq!(view.conversation.threads[0].location, "src/a.rs:2");
        assert_eq!(view.checks.summary, "1 of 1 checks failed");
        let review = view.files.review.expect("review");
        assert_eq!(
            review.repositories[0]
                .dirs
                .iter()
                .map(|d| d.files.len())
                .sum::<usize>(),
            2
        );
        assert_eq!(review.selected.expect("selected").path, "src/a.rs");
    }

    fn job(id: &str, name: &str, status: CiJobStatus) -> CiJob {
        CiJob {
            id: id.to_owned(),
            name: name.to_owned(),
            status,
            duration_secs: Some(94),
            url: None,
        }
    }

    fn with_pipeline(page: &mut PullRequestPage) {
        page.update(Event::CiLoaded {
            repository_id: page.target.expect("target").0,
            number: 7,
            outcome: Ok(Some(CiPipeline {
                url: Some("https://gitlab.com/a/b/-/pipelines/1".to_owned()),
                stages: vec![
                    ot_client::domain::CiStage {
                        name: "build".to_owned(),
                        jobs: vec![job("1", "compile", CiJobStatus::Passed)],
                    },
                    ot_client::domain::CiStage {
                        name: "test".to_owned(),
                        jobs: vec![
                            job("2", "unit", CiJobStatus::Failed),
                            job("3", "lint", CiJobStatus::Running),
                        ],
                    },
                ],
            })),
        });
    }

    #[test]
    fn ci_jobs_list_by_stage_and_only_a_failed_one_retries() {
        let mut page = loaded();
        assert!(page.view("", 0, DiffOptions::default()).checks.ci.is_none());
        with_pipeline(&mut page);
        let ci = page
            .view("", 0, DiffOptions::default())
            .checks
            .ci
            .expect("ci");
        assert_eq!(ci.summary, "1 of 3 jobs failed");
        assert_eq!(ci.stages.len(), 2);
        let test = &ci.stages[1];
        assert_eq!(test.name, "test");
        assert_eq!(
            (
                test.jobs[0].status_label.as_str(),
                test.jobs[0].duration.as_deref()
            ),
            ("Failed", Some("1m 34s"))
        );
        assert!(
            test.jobs[0].can_retry && !test.jobs[1].can_retry && !ci.stages[0].jobs[0].can_retry
        );
        // A job that cannot be retried sends nothing.
        assert!(
            page.update(Event::Input(PullRequestInput::RetryCiJob {
                job_id: "3".to_owned()
            }))
            .is_empty()
        );
        let effects = page.update(Event::Input(PullRequestInput::RetryCiJob {
            job_id: "2".to_owned(),
        }));
        assert!(matches!(
            effects.as_slice(),
            [Effect::RetryPullRequestCiJob { job_id, .. }] if job_id == "2"
        ));
        // Retried: the list is read again.
        let effects = page.update(Event::CiRetried {
            repository_id: page.target.expect("target").0,
            number: 7,
            job_id: "2".to_owned(),
            outcome: Ok(job("9", "unit", CiJobStatus::Pending)),
        });
        assert!(matches!(
            effects.as_slice(),
            [Effect::LoadPullRequestCi { .. }]
        ));
    }

    #[test]
    fn a_running_jobs_log_is_read_again_until_it_ends() {
        let mut page = loaded();
        with_pipeline(&mut page);
        let effects = page.update(Event::Input(PullRequestInput::OpenCiLog {
            job_id: "3".to_owned(),
        }));
        assert!(matches!(
            effects.as_slice(),
            [Effect::LoadPullRequestCiLog { after_ms: 0, .. }]
        ));
        let log = |active| CiJobLog {
            job_id: "3".to_owned(),
            text: "line".to_owned(),
            truncated: true,
            active,
        };
        let effects = page.update(Event::CiLogLoaded {
            repository_id: page.target.expect("target").0,
            number: 7,
            job_id: "3".to_owned(),
            outcome: Ok(log(true)),
        });
        assert!(matches!(
            effects.as_slice(),
            [Effect::LoadPullRequestCiLog { after_ms, .. }] if *after_ms > 0
        ));
        let shown = page
            .view("", 0, DiffOptions::default())
            .checks
            .ci
            .and_then(|ci| ci.log)
            .expect("log");
        assert_eq!((shown.job_name.as_str(), shown.live), ("lint", true));
        assert!(shown.note.is_some());
        // Closed: a late answer is dropped and ends the reading.
        page.update(Event::Input(PullRequestInput::CloseCiLog));
        assert!(
            page.update(Event::CiLogLoaded {
                repository_id: page.target.expect("target").0,
                number: 7,
                job_id: "3".to_owned(),
                outcome: Ok(log(true)),
            })
            .is_empty()
        );
    }

    #[test]
    fn a_viewed_file_is_marked_counted_and_unmarked() {
        let mut page = loaded();
        let marked = page.update(Event::Input(PullRequestInput::Review {
            input: ChangesInput::ToggleSelectedLookedAt,
        }));
        let [Effect::MarkPullRequestViewed { path, hash, .. }] = marked.as_slice() else {
            panic!("expected one mark, got {marked:?}");
        };
        assert_eq!(path, "src/a.rs");
        assert!(!hash.is_empty());
        let review = page
            .view("apex", 0, DiffOptions::default())
            .files
            .review
            .expect("review");
        let selected = review.selected.expect("selected");
        assert!(selected.looked_at && selected.can_mark);
        assert_eq!(review.progress.looked, 1);
        assert_eq!(review.progress.total, 2);

        // A push that changes the file gives another hash: the mark no longer holds.
        let mut changed = detail();
        changed.files[0].patch = Some("@@ -1 +1 @@\n-a\n+b".to_owned());
        page.update(Event::Loaded {
            generation: page.generation,
            detail: Box::new(changed),
            capabilities: Some(Box::new(all_supported())),
        });
        let review = page
            .view("apex", 0, DiffOptions::default())
            .files
            .review
            .expect("review");
        assert!(!review.selected.expect("selected").looked_at);
        assert_eq!(review.progress.looked, 0);

        // Marked again, then taken off.
        page.update(Event::Input(PullRequestInput::Review {
            input: ChangesInput::ToggleSelectedLookedAt,
        }));
        let off = page.update(Event::Input(PullRequestInput::Review {
            input: ChangesInput::ToggleSelectedLookedAt,
        }));
        assert!(matches!(
            off.as_slice(),
            [Effect::UnmarkPullRequestViewed { .. }]
        ));
    }

    #[test]
    fn files_step_and_select_like_the_changes_view() {
        let mut page = loaded();
        page.update(Event::Input(PullRequestInput::Review {
            input: ChangesInput::StepFile {
                direction: StepDirection::Next,
            },
        }));
        let view = page.view("apex", 0, DiffOptions::default());
        let selected = view
            .files
            .review
            .expect("review")
            .selected
            .expect("selected");
        assert_ne!(selected.path, "src/a.rs");
        assert!(selected.hunks.is_empty());
    }

    #[test]
    fn a_reply_and_a_resolve_are_writes_and_reload_the_page() {
        let mut page = loaded();
        page.update(Event::Input(PullRequestInput::StartReply {
            thread_id: "T1".to_owned(),
        }));
        page.update(Event::Input(PullRequestInput::ReplyText {
            text: " because ".to_owned(),
        }));
        let effects = page.update(Event::Input(PullRequestInput::SubmitReply));
        assert!(matches!(
            effects.as_slice(),
            [Effect::WritePullRequest {
                write: PullRequestWrite::ReplyToThread { thread_id, body },
                ..
            }] if thread_id == "T1" && body == "because"
        ));
        // A second press while it is sent does nothing.
        assert!(
            page.update(Event::Input(PullRequestInput::SubmitReply))
                .is_empty()
        );
        let effects = page.update(Event::Written { outcome: Ok(()) });
        assert!(asks(&effects));
        let effects = page.update(Event::Input(PullRequestInput::SetResolved {
            thread_id: "T1".to_owned(),
            resolved: true,
        }));
        assert!(matches!(
            effects.as_slice(),
            [Effect::WritePullRequest {
                write: PullRequestWrite::ResolveThread { .. },
                ..
            }]
        ));
    }

    #[test]
    fn a_forge_that_cannot_resolve_says_why_instead_of_hiding_it() {
        let mut page = loaded();
        let mut capabilities = all_supported();
        capabilities.resolve_thread = Capability::unsupported("Forgejo cannot resolve threads");
        page.capabilities = Some(capabilities);
        let view = page.view("apex", 0, DiffOptions::default());
        assert_eq!(
            view.conversation.threads[0].resolve_disabled.as_deref(),
            Some("Forgejo cannot resolve threads")
        );
        assert!(
            page.update(Event::Input(PullRequestInput::SetResolved {
                thread_id: "T1".to_owned(),
                resolved: true,
            }))
            .is_empty()
        );
    }

    #[test]
    fn a_page_read_through_a_linked_machine_names_it_and_limits_to_reviews() {
        let mut page = loaded();
        let generation = page.generation;
        let detail = page.detail.clone().expect("detail");
        page.update(Event::LoadedVia {
            generation,
            machine: "studio".to_owned(),
            detail: Box::new(detail),
            capabilities: Some(Box::new(all_supported())),
        });
        let view = page.view("apex", 0, DiffOptions::default());
        assert!(
            view.via_label
                .as_deref()
                .is_some_and(|l| l.contains("studio"))
        );
        assert_eq!(view.signed_out, None);
        // A review action carries the machine; a merge is disabled with the reason.
        let effects = page.update(Event::Input(PullRequestInput::SetResolved {
            thread_id: "T1".to_owned(),
            resolved: true,
        }));
        assert!(matches!(
            effects.as_slice(),
            [Effect::WritePullRequest { via: Some(machine), .. }] if machine == "studio"
        ));
        assert!(matches!(
            &page.capabilities.as_ref().expect("capabilities").merge,
            Capability::Unsupported(why) if why.contains("studio")
        ));
    }

    #[test]
    fn a_page_no_machine_can_read_says_how_to_sign_in_and_sends_nothing() {
        let mut page = loaded();
        let generation = page.generation;
        page.update(Event::SignedOut {
            generation,
            hint: "Sign in first".to_owned(),
        });
        let view = page.view("apex", 0, DiffOptions::default());
        assert_eq!(view.signed_out.as_deref(), Some("Sign in first"));
        assert_eq!(view.error.as_deref(), Some("Sign in first"));
        assert!(
            page.update(Event::Input(PullRequestInput::SetResolved {
                thread_id: "T1".to_owned(),
                resolved: true,
            }))
            .is_empty()
        );
    }

    #[test]
    fn a_forge_with_no_threads_or_checks_says_so() {
        let mut page = loaded();
        if let Some(detail) = &mut page.detail {
            detail.review_threads = None;
            detail.checks = None;
        }
        let view = page.view("apex", 0, DiffOptions::default());
        assert!(view.conversation.threads_note.is_some());
        assert!(view.checks.note.is_some());
    }

    fn loaded_without(parts: &[PullRequestPart]) -> PullRequestPage {
        let mut page = loaded();
        let mut detail = detail();
        for part in parts {
            detail.mark_missing(*part, "GitHub did not send it");
        }
        page.load();
        page.update(Event::Loaded {
            generation: page.generation,
            detail: Box::new(detail),
            capabilities: Some(Box::new(all_supported())),
        });
        page
    }

    #[test]
    fn a_missing_diff_is_told_on_the_files_tab_alone_and_can_be_tried_again() {
        let mut page = loaded_without(&[PullRequestPart::Diff]);
        let (view, whole) = (drawn(&page), drawn(&loaded()));
        assert_eq!(view.phase, PullRequestPhase::Loaded);
        assert_eq!(view.error, None);
        assert_eq!(view.overview, whole.overview);
        assert_eq!(view.conversation, whole.conversation);
        assert_eq!(view.checks, whole.checks);
        assert_eq!(view.commits, whole.commits);
        assert_eq!(view.tabs, whole.tabs, "the files are still counted");

        let missing = view.files.diff_missing.expect("a notice");
        assert_eq!(missing.reason, "GitHub did not send it");
        assert!(missing.can_retry && !missing.retrying);
        let review = view.files.review.expect("the files");
        assert!(review.selected.is_none(), "no diff that reads as empty");
        assert!(!view.files.guide.can_generate);
        assert!(
            page.update(Event::Input(PullRequestInput::GenerateGuide))
                .is_empty()
        );

        assert!(asks(&page.update(Event::Input(PullRequestInput::Refresh))));
        let missing = drawn(&page).files.diff_missing.expect("a notice");
        assert!(missing.retrying && !missing.can_retry);
        page.update(Event::Loaded {
            generation: page.generation,
            detail: Box::new(detail()),
            capabilities: Some(Box::new(all_supported())),
        });
        let files = drawn(&page).files;
        assert_eq!(files.diff_missing, None);
        assert!(files.review.is_some_and(|review| review.selected.is_some()));
    }

    #[test]
    fn parts_that_could_not_be_read_are_unknown_and_never_none_or_passed() {
        let page = loaded_without(&[
            PullRequestPart::Files,
            PullRequestPart::ReviewThreads,
            PullRequestPart::Comments,
            PullRequestPart::Approvals,
            PullRequestPart::Checks,
            PullRequestPart::Commits,
            PullRequestPart::MergeMethods,
        ]);
        let view = drawn(&page);
        assert!(view.tabs.iter().all(|tab| tab.count.is_none()));
        let unknown = Some("Not known: GitHub did not send it.");
        assert_eq!(view.checks.note.as_deref(), unknown);
        assert!(view.checks.summary.is_empty());
        assert_eq!(view.conversation.comments_note.as_deref(), unknown);
        assert_eq!(view.conversation.threads_note.as_deref(), unknown);
        assert_eq!(view.commits_note.as_deref(), unknown);
        assert_eq!(view.overview.reviewers_note.as_deref(), unknown);
        assert!(view.files.review.is_none() && view.files.diff_missing.is_some());
        assert_eq!(view.files.message, None, "not \"changes no files\"");

        let merge = view.overview.merge.expect("merge");
        let caution = merge.caution.expect("a caution");
        assert!(
            caution
                .starts_with("The checks, the approvals and the review threads could not be read."),
            "{caution}"
        );
        assert!(caution.contains("The commits could not be read"));
        assert!(
            merge
                .methods_note
                .is_some_and(|note| note.contains("could not be read"))
        );
        assert_eq!(
            drawn(&loaded()).overview.merge.expect("merge").caution,
            None
        );
    }

    #[test]
    fn a_reviewer_whose_answer_could_not_be_read_is_not_shown_as_waiting() {
        let mut page = loaded_without(&[PullRequestPart::Approvals]);
        if let Some(detail) = &mut page.detail {
            detail.reviewers[0].state = PullRequestReviewState::Requested;
        }
        assert_eq!(drawn(&page).overview.reviewers[0].state_label, "Not known");
    }

    #[test]
    fn a_viewed_mark_still_shows_while_the_diff_is_missing() {
        let mut page = loaded_without(&[PullRequestPart::Diff]);
        let (repository_id, number) = page.target.expect("target");
        page.viewed = vec![ViewedFile {
            repository_id,
            number,
            path: "src/a.rs".to_owned(),
            hash: "of the patch".to_owned(),
            marked_at: UnixMillis(0),
        }];
        assert_eq!(page.viewed_progress().looked, 1);
        assert!(page.toggle_viewed("src/a.rs").is_empty());
    }

    #[test]
    fn whitespace_only_changes_can_be_hidden() {
        let mut hunk = parse_patch("@@ -1,2 +1,2 @@\n-a  b\n+a b\n-c\n+d")
            .pop()
            .expect("hunk");
        hide_whitespace_changes(&mut hunk);
        let kinds: Vec<_> = hunk.lines.iter().map(|l| l.kind).collect();
        assert_eq!(
            kinds,
            [
                DiffLineKind::Context,
                DiffLineKind::Removed,
                DiffLineKind::Added
            ]
        );
    }

    fn with_head(page: &mut PullRequestPage, sha: &str) {
        let mut d = detail();
        d.head = Some(ot_client::domain::PullRequestRef {
            name: "feature".to_owned(),
            sha: Some(sha.to_owned()),
        });
        let mut capabilities = all_supported();
        capabilities.review_verdicts = vec![
            ReviewVerdict::Comment,
            ReviewVerdict::Approve,
            ReviewVerdict::RequestChanges,
        ];
        page.update(Event::Loaded {
            generation: page.generation,
            detail: Box::new(d),
            capabilities: Some(Box::new(capabilities)),
        });
    }

    fn stored(page: &PullRequestPage, head: &str, line: u32, body: &str) -> DraftReviewComment {
        let (repository_id, number) = page.target().expect("target");
        DraftReviewComment {
            id: DraftReviewCommentId::new_v7(),
            repository_id,
            number,
            head_sha: head.to_owned(),
            path: "src/a.rs".to_owned(),
            line,
            side: ReviewLineSide::Right,
            body: body.to_owned(),
            created_at: ot_client::domain::UnixMillis(1),
            updated_at: ot_client::domain::UnixMillis(1),
        }
    }

    fn drafts_loaded(page: &mut PullRequestPage, drafts: Vec<DraftReviewComment>) {
        let (repository_id, number) = page.target().expect("target");
        page.update(Event::DraftsLoaded {
            repository_id,
            number,
            outcome: Ok(drafts),
        });
    }

    #[test]
    fn a_line_comment_is_a_draft_until_the_review_is_submitted() {
        let mut page = loaded();
        with_head(&mut page, "aaa");
        // Pick the added line (hunk 0, line 2) and write on it.
        page.update(Event::Input(PullRequestInput::Review {
            input: ChangesInput::PickCommentLine { hunk: 0, line: 2 },
        }));
        let view = page.view("", 0, DiffOptions::default());
        let selected = view.files.review.expect("review").selected.expect("file");
        assert_eq!(selected.comment.target.as_deref(), Some("src/a.rs:2"));
        assert!(!selected.comment.can_submit);
        page.update(Event::Input(PullRequestInput::Review {
            input: ChangesInput::SetCommentText {
                text: "why?".to_owned(),
            },
        }));
        let effects = page.update(Event::Input(PullRequestInput::Review {
            input: ChangesInput::SubmitComment,
        }));
        // Only otd's draft is written: no forge write.
        let [Effect::AddPullRequestDraft { draft }] = effects.as_slice() else {
            panic!("expected one draft write, got {effects:?}");
        };
        assert_eq!(
            (draft.path.as_str(), draft.line, draft.head_sha.as_str()),
            ("src/a.rs", 2, "aaa")
        );
        assert_eq!(draft.side, ReviewLineSide::Right);
        let saved = stored(&page, "aaa", 2, "why?");
        drafts_loaded(&mut page, vec![saved]);
        let view = page.view("", 0, DiffOptions::default());
        let bar = view.files.bar.expect("bar");
        assert_eq!(bar.count_label, "1 draft comment");
        assert!(bar.can_submit);
        let lines = &view
            .files
            .review
            .expect("review")
            .selected
            .expect("file")
            .hunks[0]
            .lines;
        assert_eq!(lines[2].comments[0].body, "why?");
        assert!(lines[2].comments[0].can_edit);

        page.update(Event::Input(PullRequestInput::SetReviewKind {
            kind: PullRequestReviewKind::RequestChanges,
        }));
        page.update(Event::Input(PullRequestInput::SummaryText {
            text: " Needs work ".to_owned(),
        }));
        let effects = page.update(Event::Input(PullRequestInput::SubmitReview));
        assert!(matches!(
            effects.as_slice(),
            [Effect::SubmitPullRequestReview {
                verdict: ReviewVerdict::RequestChanges,
                body: Some(body),
                ..
            }] if body == "Needs work"
        ));
        // Written reads the page and the drafts again.
        let effects = page.update(Event::Written { outcome: Ok(()) });
        assert!(asks(&effects));
        assert_eq!(
            page.view("", 0, DiffOptions::default())
                .files
                .bar
                .map(|b| b.summary),
            Some(String::new())
        );
    }

    #[test]
    fn a_draft_from_an_older_push_is_kept_and_marked_outdated() {
        let mut page = loaded();
        with_head(&mut page, "bbb");
        let old = stored(&page, "aaa", 2, "old note");
        let fresh = stored(&page, "bbb", 2, "new note");
        drafts_loaded(&mut page, vec![old, fresh]);
        let view = page.view("", 0, DiffOptions::default());
        let bar = view.files.bar.expect("bar");
        // Only the current one counts and is drawn under its line.
        assert_eq!(bar.count_label, "1 draft comment");
        assert_eq!(bar.outdated.len(), 1);
        assert_eq!(bar.outdated[0].location, "src/a.rs:2");
        assert!(bar.outdated_note.is_some());
        let lines = &view
            .files
            .review
            .expect("review")
            .selected
            .expect("file")
            .hunks[0]
            .lines;
        assert_eq!(lines[2].comments.len(), 1);
        assert_eq!(lines[2].comments[0].body, "new note");
        // Only outdated ones left: nothing to send.
        let mut page = loaded();
        with_head(&mut page, "bbb");
        let old = stored(&page, "aaa", 2, "old note");
        drafts_loaded(&mut page, vec![old]);
        let bar = page
            .view("", 0, DiffOptions::default())
            .files
            .bar
            .expect("bar");
        assert!(!bar.can_submit);
        assert!(
            page.update(Event::Input(PullRequestInput::SubmitReview))
                .is_empty()
        );
    }

    #[test]
    fn a_draft_is_changed_and_deleted_in_otd() {
        let mut page = loaded();
        with_head(&mut page, "aaa");
        let saved = stored(&page, "aaa", 2, "first");
        let id = saved.id;
        drafts_loaded(&mut page, vec![saved]);
        page.update(Event::Input(PullRequestInput::EditDraft {
            id: id.to_string(),
        }));
        page.update(Event::Input(PullRequestInput::Review {
            input: ChangesInput::SetCommentText {
                text: "second".to_owned(),
            },
        }));
        let effects = page.update(Event::Input(PullRequestInput::Review {
            input: ChangesInput::SubmitComment,
        }));
        assert!(matches!(
            effects.as_slice(),
            [Effect::EditPullRequestDraft { body, .. }] if body == "second"
        ));
        let second = stored(&page, "aaa", 2, "second");
        drafts_loaded(&mut page, vec![second]);
        let id = page.drafts[0].id;
        let effects = page.update(Event::Input(PullRequestInput::DeleteDraft {
            id: id.to_string(),
        }));
        assert!(matches!(
            effects.as_slice(),
            [Effect::DeletePullRequestDraft { .. }]
        ));
    }

    fn merge_page(allowed: Option<Vec<MergeMethod>>) -> PullRequestPage {
        let mut page = loaded();
        let mut d = detail();
        d.state = RepositoryPullRequestState::Open;
        d.allowed_merge_methods = allowed;
        d.head = Some(ot_client::domain::PullRequestRef {
            name: "feature".to_owned(),
            sha: Some("abc".to_owned()),
        });
        d.commits = vec![ot_client::domain::PullRequestCommit {
            sha: "1".repeat(40),
            headline: "feat: it".to_owned(),
            body: "Co-authored-by: Claude <noreply@anthropic.com>\nCo-authored-by: Ada <ada@example.com>\nPlan-Id: p1\nTask-Id: t1".to_owned(),
            author: None,
        }];
        page.update(Event::Loaded {
            generation: page.generation,
            detail: Box::new(d),
            capabilities: Some(Box::new(all_supported())),
        });
        page
    }

    #[test]
    fn merge_offers_only_the_methods_the_repository_allows() {
        let page = merge_page(Some(vec![MergeMethod::Squash, MergeMethod::Merge]));
        let merge = page.view("", 0, DiffOptions::default()).overview.merge;
        let merge = merge.expect("an open pull request has a merge control");
        let ids: Vec<&str> = merge.choices.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["squash", "merge"]);
        let labels: Vec<&str> = merge.choices.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["Squash", "Merge"]);
        assert_eq!(merge.merge_label, "Squash and merge");
        assert!(merge.methods_note.is_some_and(|n| n.contains("rebase")));
        assert!(merge.can_merge);
    }

    #[test]
    fn the_proposed_squash_message_drops_agent_credits_and_can_be_edited_and_sent() {
        let mut page = merge_page(None);
        let merge = page.view("", 0, DiffOptions::default()).overview.merge;
        let merge = merge.expect("merge control");
        assert_eq!(merge.title, "Fix it (#7)");
        assert!(!merge.body.contains("Claude") && merge.body.contains("Ada"));
        assert!(merge.body.contains("Plan-Id: p1") && merge.body.contains("Task-Id: t1"));
        assert!(merge.credits_note.is_some());

        page.update(Event::Input(PullRequestInput::MergeTitleText {
            text: "Mine".to_owned(),
        }));
        let effects = page.update(Event::Input(PullRequestInput::SubmitMerge));
        let [
            Effect::WritePullRequest {
                write: PullRequestWrite::Merge(request),
                ..
            },
        ] = effects.as_slice()
        else {
            panic!("expected a merge, got {effects:?}");
        };
        assert_eq!(request.method, MergeMethod::Squash);
        assert_eq!(request.title, "Mine");
        assert!(!request.body.contains("Claude"));
        assert_eq!(request.head_sha.as_deref(), Some("abc"));

        page.set_keep_credits(true);
        let kept = page.view("", 0, DiffOptions::default()).overview.merge;
        assert!(kept.is_some_and(|m| m.body.contains("Claude") && m.credits_note.is_none()));
    }

    #[test]
    fn auto_merge_is_a_write_and_says_why_when_the_forge_cannot() {
        let mut page = merge_page(None);
        let effects = page.update(Event::Input(PullRequestInput::SetAutoMerge { on: true }));
        assert!(matches!(
            effects.as_slice(),
            [Effect::WritePullRequest {
                write: PullRequestWrite::EnableAutoMerge(_),
                ..
            }]
        ));
        page.update(Event::Written { outcome: Ok(()) });
        let effects = page.update(Event::Input(PullRequestInput::SetAutoMerge { on: false }));
        assert!(matches!(
            effects.as_slice(),
            [Effect::WritePullRequest {
                write: PullRequestWrite::DisableAutoMerge,
                ..
            }]
        ));

        let mut caps = all_supported();
        caps.auto_merge = Capability::unsupported("Forgejo has no auto-merge");
        let mut page = merge_page(None);
        page.capabilities = Some(caps);
        let merge = page.view("", 0, DiffOptions::default()).overview.merge;
        let merge = merge.expect("merge control");
        assert!(!merge.can_auto_merge);
        assert_eq!(
            merge.auto_merge_disabled.as_deref(),
            Some("Forgejo has no auto-merge")
        );
        let effects = page.update(Event::Input(PullRequestInput::SetAutoMerge { on: true }));
        assert!(effects.is_empty());
    }

    #[test]
    fn an_old_answer_is_dropped() {
        let mut page = loaded();
        let stale = page.generation - 1;
        page.update(Event::Loaded {
            generation: stale,
            detail: Box::new(PullRequestDetail {
                awaiting_runs: None,
                title: "Old".to_owned(),
                ..PullRequestDetail::default()
            }),
            capabilities: None,
        });
        assert_eq!(page.view("", 0, DiffOptions::default()).title, "Fix it");
    }
    fn guide_for(page: &PullRequestPage, head: &str) -> ReviewGuide {
        use ot_client::domain::{ReviewGuideStep, UnixMillis};
        let (repository_id, number) = page.target.unwrap_or((repository(), 7));
        ReviewGuide {
            repository_id,
            number,
            head_sha: head.to_owned(),
            generator: "claude · haiku".to_owned(),
            summary: "Fixes it".to_owned(),
            steps: vec![
                ReviewGuideStep {
                    path: "src/a.rs".to_owned(),
                    hunk: 2,
                    why: "the fix".to_owned(),
                    look_closely: Some("the new branch".to_owned()),
                },
                ReviewGuideStep {
                    path: "src/a.rs".to_owned(),
                    hunk: 1,
                    why: "the setup".to_owned(),
                    look_closely: None,
                },
            ],
            created_at: UnixMillis(1_000),
        }
    }

    fn at_head(head: &str) -> PullRequestPage {
        let mut page = loaded();
        if let Some(detail) = &mut page.detail {
            detail.head = Some(ot_client::domain::PullRequestRef {
                name: "fix".to_owned(),
                sha: Some(head.to_owned()),
            });
        }
        page
    }

    #[test]
    fn generating_a_guide_asks_otd_and_following_steps_through_its_hunks_in_order() {
        let mut page = at_head("aaa");
        let (repository_id, number) = page.target.unwrap_or((repository(), 7));
        let effects = page.update(Event::Input(PullRequestInput::GenerateGuide));
        assert_eq!(
            effects,
            [Effect::GeneratePullRequestGuide {
                repository_id,
                number
            }]
        );
        assert_eq!(page.tab, PullRequestTab::Files);
        assert!(page.view("", 0, DiffOptions::default()).files.guide.writing);
        // A second press while it is being written asks nothing more.
        assert!(
            page.update(Event::Input(PullRequestInput::GenerateGuide))
                .is_empty()
        );
        let guide = guide_for(&page, "aaa");
        page.update(Event::GuideWritten {
            repository_id,
            number,
            outcome: Ok(guide),
        });
        let view = page.view("", 0, DiffOptions::default());
        let panel = &view.files.guide;
        assert!(panel.following && !panel.stale && !panel.writing);
        assert_eq!(panel.step_label, "Step 1 of 2");
        assert_eq!((panel.can_previous, panel.can_next), (false, true));
        // Step 1 is hunk 2: it is marked, and is the current stop; hunk 1 is the later stop 2.
        let hunks = view
            .files
            .review
            .and_then(|r| r.selected)
            .map(|s| s.hunks)
            .unwrap_or_default();
        let marked: Vec<_> = hunks
            .iter()
            .map(|h| {
                h.guide
                    .as_ref()
                    .map(|g| (g.step_label.clone(), g.current, g.look_closely.is_some()))
            })
            .collect();
        assert_eq!(
            marked,
            [
                Some(("Step 2 of 2".to_owned(), false, false)),
                Some(("Step 1 of 2".to_owned(), true, true)),
            ]
        );
        page.update(Event::Input(PullRequestInput::GuideStep { next: true }));
        let panel = page.view("", 0, DiffOptions::default()).files.guide;
        assert_eq!(panel.step_label, "Step 2 of 2");
        assert!(panel.steps[1].current && !panel.can_next && panel.can_previous);
        page.update(Event::Input(PullRequestInput::StopGuide));
        assert!(
            !page
                .view("", 0, DiffOptions::default())
                .files
                .guide
                .following
        );
    }

    #[test]
    fn a_push_after_the_guide_marks_it_stale_and_stops_following() {
        let mut page = at_head("aaa");
        let (repository_id, number) = page.target.unwrap_or((repository(), 7));
        let guide = guide_for(&page, "aaa");
        page.update(Event::GuideLoaded {
            repository_id,
            number,
            outcome: Ok(Some(guide.clone())),
        });
        let panel = page.view("", 0, DiffOptions::default()).files.guide;
        assert!(panel.can_follow && !panel.stale);
        assert!(
            panel
                .status
                .starts_with("Written for aaa by claude · haiku")
        );
        page.update(Event::Input(PullRequestInput::FollowGuide));
        assert!(
            page.view("", 0, DiffOptions::default())
                .files
                .guide
                .following
        );
        // The pull request is read again at a newer commit.
        if let Some(head) = page.detail.as_mut().and_then(|d| d.head.as_mut()) {
            head.sha = Some("bbb".to_owned());
        }
        let view = page.view("", 0, DiffOptions::default());
        let panel = &view.files.guide;
        assert!(panel.stale && !panel.following && !panel.can_follow);
        assert_eq!(panel.generate_label, "Regenerate");
        assert_eq!(panel.header_label, "Regenerate review guide");
        let marked = view
            .files
            .review
            .and_then(|r| r.selected)
            .is_some_and(|s| s.hunks.iter().any(|h| h.guide.is_some()));
        assert!(!marked, "a stale guide marks no hunk");
        // Stepping a stale guide does nothing; Regenerate writes it again.
        page.update(Event::Input(PullRequestInput::GuideGoto { index: 1 }));
        assert!(
            !page
                .view("", 0, DiffOptions::default())
                .files
                .guide
                .following
        );
        assert_eq!(
            page.update(Event::Input(PullRequestInput::GenerateGuide))
                .len(),
            1
        );
    }

    #[test]
    fn a_guide_that_could_not_be_written_says_why() {
        let mut page = at_head("aaa");
        let (repository_id, number) = page.target.unwrap_or((repository(), 7));
        page.update(Event::Input(PullRequestInput::GenerateGuide));
        page.update(Event::GuideWritten {
            repository_id,
            number,
            outcome: Err("no guide written: text generation is off".to_owned()),
        });
        let panel = page.view("", 0, DiffOptions::default()).files.guide;
        assert!(!panel.writing && panel.can_generate);
        assert_eq!(
            panel.error.as_deref(),
            Some("no guide written: text generation is off")
        );
    }

    // ----- files by the page -----

    fn head(sha: &str) -> Option<ot_client::domain::PullRequestRef> {
        Some(ot_client::domain::PullRequestRef {
            name: "feature".to_owned(),
            sha: Some(sha.to_owned()),
        })
    }

    /// Files `from..to` of 250 at commit `sha`, the first of a page in the repository's root.
    fn files_page(sha: &str, from: usize, to: usize) -> PullRequestFilesPage {
        PullRequestFilesPage {
            files: (from..to)
                .map(|n| PullRequestFile {
                    path: if n % 100 == 0 {
                        format!("root{n}.rs")
                    } else {
                        format!("src/f{n:03}.rs")
                    },
                    patch: Some(format!("@@ -1 +1,2 @@\n a\n+{n}")),
                    additions: Some(1),
                    deletions: Some(0),
                    ..PullRequestFile::default()
                })
                .collect(),
            next: (to < 250).then(|| format!("{to}:{sha}")),
            total: Some(250),
            head_sha: Some(sha.to_owned()),
            ..PullRequestFilesPage::default()
        }
    }

    fn take_detail_at(page: &mut PullRequestPage, sha: &str) -> Vec<Effect> {
        page.update(Event::Loaded {
            generation: page.generation,
            detail: Box::new(PullRequestDetail {
                head: head(sha),
                files: Vec::new(),
                changed_files: Some(250),
                ..detail()
            }),
            capabilities: Some(Box::new(all_supported())),
        })
    }

    fn ask_of(effects: &[Effect]) -> u64 {
        effects
            .iter()
            .find_map(|effect| match effect {
                Effect::LoadPullRequestFiles { ask, .. } => Some(*ask),
                _ => None,
            })
            .expect("files asked for")
    }

    fn take_page(
        page: &mut PullRequestPage,
        asked: &[Effect],
        answer: PullRequestFilesPage,
    ) -> Vec<Effect> {
        page.update(Event::FilesLoaded {
            ask: ask_of(asked),
            outcome: Ok(Box::new(answer)),
        })
    }

    fn fail_page(page: &mut PullRequestPage, asked: &[Effect], why: &str) -> Vec<Effect> {
        page.update(Event::FilesLoaded {
            ask: ask_of(asked),
            outcome: Err(ClientFailure::new(crate::client::FailureKind::Invalid, why)),
        })
    }

    /// The page with its first 100 of 250 files, at commit `a`.
    fn first_of_many() -> PullRequestPage {
        let mut page = PullRequestPage::new();
        let asked = page.update(Event::Opened {
            repository_id: repository(),
            number: 7,
        });
        assert!(take_detail_at(&mut page, "a").is_empty());
        assert!(take_page(&mut page, &asked, files_page("a", 0, 100)).is_empty());
        page
    }

    fn files_tab(view: &PullRequestDetailView) -> Option<u32> {
        view.tabs.last().and_then(|tab| tab.count)
    }

    fn selected(view: &PullRequestDetailView) -> Option<&str> {
        let review = view.files.review.as_ref()?;
        Some(review.selected.as_ref()?.path.as_str())
    }

    fn press_more(page: &mut PullRequestPage) -> Vec<Effect> {
        page.update(Event::Input(PullRequestInput::LoadMoreFiles))
    }

    #[test]
    fn the_details_show_before_the_files_and_say_how_many_there_are() {
        let mut page = PullRequestPage::new();
        let asked = page.update(Event::Opened {
            repository_id: repository(),
            number: 7,
        });
        assert!(take_detail_at(&mut page, "a").is_empty());
        let view = drawn(&page);
        assert_eq!(view.phase, PullRequestPhase::Loaded);
        assert!(!view.loading);
        assert_eq!(files_tab(&view), Some(250));
        assert!(view.files.loading && view.files.message.is_none());
        assert!(!view.files.guide.can_generate);

        take_page(&mut page, &asked, files_page("a", 0, 100));
        let view = drawn(&page);
        assert!(!view.files.loading);
        assert_eq!(files_tab(&view), Some(250));
        let more = view.files.more.expect("more");
        assert_eq!(more.count_label, "100 of 250 files");
        assert_eq!(more.button_label.as_deref(), Some("Load more files"));
        assert!(more.can_load && view.files.guide.can_generate);
    }

    #[test]
    fn more_files_keep_the_open_file_the_marks_and_the_drafts() {
        let mut page = first_of_many();
        let (repository_id, number) = page.target.expect("target");
        // Nobody picked a file: the first one shows, and goes on showing.
        assert_eq!(selected(&drawn(&page)), Some("root0.rs"));
        page.update(Event::Input(PullRequestInput::Review {
            input: ChangesInput::SelectFile {
                key: KEY.to_owned(),
                path: "src/f005.rs".to_owned(),
            },
        }));
        page.update(Event::Input(PullRequestInput::Review {
            input: ChangesInput::ToggleSelectedLookedAt,
        }));
        // One marked on the forge, on a page not loaded yet, counts.
        page.viewed.push(ViewedFile {
            repository_id,
            number,
            path: "src/f240.rs".to_owned(),
            hash: files_page("a", 240, 241).files[0].viewed_hash(Some("a")),
            marked_at: UnixMillis(0),
        });
        drafts_loaded(&mut page, Vec::new());
        let draft = DraftReviewComment {
            path: "src/f005.rs".to_owned(),
            ..stored(&page, "a", 2, "why?")
        };
        drafts_loaded(&mut page, vec![draft]);
        let before = drawn(&page);
        let progress = before.files.review.as_ref().map(|r| r.progress.clone());
        assert_eq!(progress.map(|p| (p.looked, p.total)), Some((2, 250)));

        let asked = press_more(&mut page);
        assert!(matches!(
            asked.as_slice(),
            [Effect::LoadPullRequestFiles { cursor: Some(at), .. }] if at == "100:a"
        ));
        let more = drawn(&page).files.more.expect("more");
        assert!(more.loading && !more.can_load);
        assert!(press_more(&mut page).is_empty(), "one page at a time");
        take_page(&mut page, &asked, files_page("a", 100, 200));
        let asked = press_more(&mut page);
        take_page(&mut page, &asked, files_page("a", 200, 250));

        let after = drawn(&page);
        assert_eq!(after.files.more, None, "that was all");
        assert_eq!(files_tab(&after), Some(250));
        let (before, after) = (
            before.files.review.expect("review"),
            after.files.review.expect("review"),
        );
        assert_eq!(after.progress, before.progress);
        let (before, after) = (
            before.selected.expect("selected"),
            after.selected.expect("selected"),
        );
        assert_eq!(after.path, "src/f005.rs");
        assert!(after.looked_at);
        assert_eq!(after.hunks, before.hunks, "the draft is under its line");
        assert!(after.hunks[0].lines.iter().any(|l| !l.comments.is_empty()));
    }

    #[test]
    fn a_page_that_fails_keeps_the_files_and_is_tried_again_in_place() {
        let mut page = first_of_many();
        let asked = press_more(&mut page);
        fail_page(&mut page, &asked, "GitHub did not send the files");
        let view = drawn(&page);
        assert_eq!(view.error, None);
        assert_eq!(view.files.diff_missing, None);
        assert_eq!(selected(&view), Some("root0.rs"));
        let more = view.files.more.expect("more");
        assert_eq!(more.error.as_deref(), Some("GitHub did not send the files"));
        assert_eq!(more.button_label.as_deref(), Some("Try again"));

        let again = press_more(&mut page);
        assert!(matches!(
            again.as_slice(),
            [Effect::LoadPullRequestFiles { cursor: Some(at), .. }] if at == "100:a"
        ));
        take_page(&mut page, &again, files_page("a", 100, 200));
        let more = drawn(&page).files.more.expect("more");
        assert_eq!(
            (more.count_label.as_str(), more.error),
            ("200 of 250 files", None)
        );
    }

    #[test]
    fn a_first_page_that_fails_leaves_the_other_tabs_and_can_be_tried_again() {
        let mut page = PullRequestPage::new();
        let asked = page.update(Event::Opened {
            repository_id: repository(),
            number: 7,
        });
        take_detail_at(&mut page, "a");
        fail_page(&mut page, &asked, "HTTP 502");
        let view = drawn(&page);
        assert_eq!((view.phase, view.error), (PullRequestPhase::Loaded, None));
        assert_eq!(view.files.message, None, "not \"changes no files\"");
        assert!(
            view.files
                .diff_missing
                .is_some_and(|missing| missing.can_retry)
        );
        let asked = page.update(Event::Input(PullRequestInput::Refresh));
        assert!(asks(&asked));
        take_page(&mut page, &asked, files_page("a", 0, 100));
        assert!(drawn(&page).files.review.is_some());
    }

    #[test]
    fn a_push_between_two_pages_starts_again_and_reads_the_details_too() {
        let mut page = first_of_many();
        let asked = press_more(&mut page);
        let moved = PullRequestFilesPage {
            restarted: true,
            ..files_page("b", 0, 100)
        };
        let settling = take_page(&mut page, &asked, moved);
        assert!(matches!(
            settling.as_slice(),
            [Effect::LoadPullRequestDetail { .. }]
        ));
        let view = drawn(&page);
        assert!(view.files.notice.is_some_and(|n| n.contains("New commits")));
        assert_eq!(
            view.files.more.map(|more| more.count_label).as_deref(),
            Some("100 of 250 files")
        );
        assert!(
            page.files
                .list()
                .iter()
                .all(|file| file.hash == file.file.viewed_hash(Some("b")))
        );
        assert!(take_detail_at(&mut page, "b").is_empty());

        // The reverse: the details moved first, so the files are read again.
        let asked = take_detail_at(&mut page, "c");
        assert!(matches!(
            asked.as_slice(),
            [Effect::LoadPullRequestFiles { cursor: None, .. }]
        ));
        // A forge whose two answers never agree is not asked for ever.
        let mut rounds = 0;
        let mut asked = asked;
        while !asked.is_empty() {
            rounds += 1;
            assert!(rounds < 10);
            asked = match asked.as_slice() {
                [Effect::LoadPullRequestFiles { .. }] => {
                    take_page(&mut page, &asked, files_page("b", 0, 100))
                }
                _ => take_detail_at(&mut page, "c"),
            };
        }
    }

    #[test]
    fn a_refresh_keeps_the_pages_loaded_unless_the_files_changed() {
        let mut page = first_of_many();
        let asked = press_more(&mut page);
        take_page(&mut page, &asked, files_page("a", 100, 200));
        let asked = page.update(Event::Input(PullRequestInput::Refresh));
        // Pressed meanwhile: it goes on once the first page is there.
        assert!(press_more(&mut page).is_empty());
        take_detail_at(&mut page, "a");
        let more = take_page(&mut page, &asked, files_page("a", 0, 100));
        assert_eq!(page.files.list().len(), 200);
        assert!(matches!(
            more.as_slice(),
            [Effect::LoadPullRequestFiles { cursor: Some(at), .. }] if at == "200:a"
        ));
        take_page(&mut page, &more, files_page("a", 200, 250));

        // A late answer to an old question is nobody's.
        let asked = page.update(Event::Input(PullRequestInput::Refresh));
        page.update(Event::Input(PullRequestInput::Refresh));
        assert!(take_page(&mut page, &asked, files_page("z", 0, 100)).is_empty());
        assert_eq!(page.files.list().len(), 250);
    }

    #[test]
    fn a_file_without_a_patch_says_why_and_links_to_the_forge() {
        let mut page = first_of_many();
        let asked = page.update(Event::Input(PullRequestInput::Refresh));
        let mut answer = files_page("a", 0, 100);
        answer.files[0].patch = None;
        answer.files[0].patch_omitted = Some("GitHub leaves it out".to_owned());
        answer.files[0].url = Some("https://github.com/o/r/pull/7/files#diff-1".to_owned());
        take_page(&mut page, &asked, answer);
        let note = drawn(&page).files.file_note.expect("a note");
        assert_eq!(note.text, "GitHub leaves it out.");
        assert!(matches!(note.open, Some(Intent::OpenUrl { url }) if url.ends_with("#diff-1")));
        page.update(Event::Input(PullRequestInput::Review {
            input: ChangesInput::StepFile {
                direction: StepDirection::Next,
            },
        }));
        assert_eq!(drawn(&page).files.file_note, None);
    }

    #[test]
    fn a_guide_loads_on_to_the_file_of_its_stop() {
        let mut page = first_of_many();
        let mut guide = guide_for(&page, "a");
        guide.steps = vec![ot_client::domain::ReviewGuideStep {
            path: "src/f230.rs".to_owned(),
            hunk: 1,
            why: "the end".to_owned(),
            look_closely: None,
        }];
        page.guide = Some(guide);
        let asked = page.update(Event::Input(PullRequestInput::FollowGuide));
        let view = drawn(&page);
        assert_eq!(selected(&view), None);
        assert_eq!(view.files.waiting.as_deref(), Some("Loading src/f230.rs…"));
        let asked = take_page(&mut page, &asked, files_page("a", 100, 200));
        assert!(take_page(&mut page, &asked, files_page("a", 200, 250)).is_empty());
        let view = drawn(&page);
        assert_eq!(selected(&view), Some("src/f230.rs"));
        assert_eq!(view.files.waiting, None);
    }

    #[test]
    fn the_device_keeps_the_first_page_and_says_so_offline() {
        let mut page = first_of_many();
        let asked = press_more(&mut page);
        take_page(&mut page, &asked, files_page("a", 100, 200));
        page.remember();
        let (repository_id, number) = page.target.expect("target");
        let saved = page.saved();
        assert_eq!(saved[0].detail.files.len(), 100);
        let mut next = PullRequestPage::new();
        next.restore(saved, Vec::new());
        next.set_online(false);
        next.update(Event::Opened {
            repository_id,
            number,
        });
        let view = drawn(&next);
        assert_eq!(files_tab(&view), Some(250));
        let more = view.files.more.expect("more");
        assert_eq!(more.button_label, None);
        assert!(
            more.note
                .is_some_and(|note| note.contains("saved on this device"))
        );
    }

    #[test]
    fn files_go_through_the_linked_machine_the_page_goes_through() {
        let mut page = opened();
        let asked = page.update(Event::LoadedVia {
            generation: page.generation,
            machine: "studio".to_owned(),
            detail: Box::new(PullRequestDetail {
                files: Vec::new(),
                changed_files: Some(250),
                ..detail()
            }),
            capabilities: Some(Box::new(all_supported())),
        });
        assert!(matches!(
            asked.as_slice(),
            [Effect::LoadPullRequestFiles { via: Some(machine), cursor: None, .. }]
                if machine == "studio"
        ));
        take_page(&mut page, &asked, files_page("a", 0, 100));
        assert!(matches!(
            press_more(&mut page).as_slice(),
            [Effect::LoadPullRequestFiles { via: Some(machine), .. }] if machine == "studio"
        ));
    }

    /// A page of hundreds of files is drawn at every key press.
    #[test]
    fn drawing_a_thousand_files_is_quick() {
        let mut page = first_of_many();
        let asked = page.update(Event::Input(PullRequestInput::Refresh));
        let mut all = files_page("a", 0, 1000);
        all.next = None;
        for file in &mut all.files {
            file.patch = Some(format!(
                "@@ -1,300 +1,300 @@\n{}",
                "+line\n-line\n".repeat(300)
            ));
        }
        take_page(&mut page, &asked, all);
        let started = std::time::Instant::now();
        for _ in 0..10 {
            assert!(drawn(&page).files.review.is_some());
        }
        // Milliseconds each; reading the patches again would be seconds.
        let took = started.elapsed();
        assert!(took < std::time::Duration::from_secs(2), "{took:?}");
    }
}
