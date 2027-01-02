//! The few daemon calls the screen models use, as a trait, so every model and the driver are
//! tested against a fake (see [`crate::memory::MemoryDaemon`]) and run against the real client.

use ot_client::domain::{ChatGoal, GoalAction};
use ot_client::domain::{
    DraftReviewComment, DraftReviewCommentId, NewDraftReviewComment, PullRequestCapabilities,
    PullRequestDetail, PullRequestFilesPage, PullRequestFilter, PullRequestSearch, PullRequestSort,
    PullRequestSortOrder, PullRequestViewId, PullRequestWrite, ReviewVerdict, SavedPullRequestView,
    ViewedFile,
};
use ot_client::{
    ComposerDraft, ComposerDraftItem, ComposerDraftTarget, ComposerStash, ComposerStashContent,
};
use std::future::Future;
use std::sync::Arc;

use crate::composer::LinkedThreads;
use ot_client::PrunedBranch;
use ot_client::domain::{
    AccessDefaults, ActionSuggestion, AddedFolder, AgentCommand, AgentDefaults, AgentsOff,
    CloneEvent, CloneStart, CloneStatus, CreatedRepository, DiscoveryReport, ForgeKind, HideReason,
    Issue, IssueComment, IssueCounts, IssueFilter, IssueLabel, IssueMilestone, IssuePriority,
    IssueStateReason, IssueSummary, IssueTrackerKind, IssueTransition, IssueType, IssueUser,
    JiraProject, JobId, LinearTeam, LinkedWork, McpField, McpScope, McpTransport, NewIssue,
    NewProjectAction, NewProjectRemote, NewTaskReviewComment, ProjectAction, ProjectActionId,
    ProjectActionPatch, ProjectFolder, ProjectFolderId, PublishedRepository, RemoteOwner,
    RemoteRepository, RepositoryPullRequest, ResolvedSetting, ScopedSetting, SearchSource,
    SettingInspection, SettingKey, SettingsScope, SkillName, SkillScope, SkillVisibility,
    TaskReviewComment, TaskReviewCommentId, TaskReviewRound, ThreadModeDefaults, UnixMillis,
    WorkspaceImport, WorktreeCommandKind, WorktreeCommands, WorktreeSettingsPatch,
};
use ot_client::domain::{
    AgentClient, AgentClientId, AgentStatus, AgentTier, Attachment, AttachmentId, AutomationDraft,
    AutomationId, AutomationRun, AutomationRunId, AutomationSpec, AvatarMime, BrowserProfileId,
    ChainId, Chat, ChatBulkAction, ChatBulkResult, ChatChild, ChatCounts, ChatGroup, ChatGroupId,
    ChatId, ChatIssueLink, ChatListFilter, ChatListItem, ChatListView as ChatListKind, ChatRuleId,
    ChatTurn, ChatTurnId, Checkout, CheckoutId, Device, DeviceId, DevicePreset, DriverCapabilities,
    Loop, LoopId, NewAutomation, NewPlan, NewProject, OutputChunk, PermissionChoice, Plan, PlanId,
    PlanIssueLink, PlanMessage, PlanPatch, PlanRun, PlanSort, ProjectId, ProjectPatch,
    QuestionAnswers, QuestionAttachments, Repository, RepositoryId, RepositoryPatch,
    RepositoryRule, RepositoryRuleId, RuleSpec, RunId, RunStatus, SearchResults, Task, TaskId,
    TaskPatch, TurnEdit, UsageRange, WorkStatus,
};
use ot_client::domain::{ArtifactId, ArtifactKind, PreparedWorktreeId, WorkArtifact};
use ot_client::domain::{
    ContextItem, ContextItemId, ContextItemPatch, ContextOverrideMode, NewContextItem,
};
use ot_client::domain::{LoopCommands, LoopCommandsSetting, LoopListKind, SkillCallPath};
use ot_client::{
    AgentSessionChange, AllowedCommandGrant, AttachmentData, AutomationListChanged,
    AutomationListItem, AutomationPreview, AutomationRunStarted, AutomationWorktree,
    AutomationWorktreeSize, Base64Bytes, ChainDetail, ChainSettingsPatch, ChangesBase, ChatAppCall,
    ChatAppResolution, ChatChanges, ChatCommits, ChatSent, ChatSession, ChatStreamEvent,
    ChatTurnsPage, Conflict, ContextImage, ContextItemSummary, Cursor, DirectoryListing,
    EditFromResult, EntityChanged, FieldError, FileSearchParams, FileSearchResult,
    ForgeCredentialStatus, ForgeCredentialUpdate, IdMatch, IssueCredentialStatus,
    IssueCredentialUpdate, IssueList, IssuesStatus, KeepAwakeSetting, KeepAwakeSettingUpdate,
    LoopDelegated, LoopSettingsPatch, LoopStarted, LoopsOverview, McpCatalogEntry, McpDuplicates,
    McpImportPick, McpImportScan, McpImported, McpInstancePatch, McpInstanceRef, McpInstanceState,
    McpOAuthStarted, McpSecretSaved, ModelFetchEvent, ModelFetchStart, ModelStatus, NewMcpInstance,
    NewWorktree, OtApiClient, Page, PairingInvite, PathInfo, PathUpdate, Permission,
    PermissionStatus, PhoneAccess, PhoneAccessUpdate, PlanContext, PlanPage, PowerStatus,
    ProjectAvatar, ProjectSummary, RepoActionResult, ResolvedItem, RewindConfirm, RewindPreview,
    RewindResult, RunSettled, RunSubjectName, ScreenshotData, SettingEntry, SettingsOverrides,
    ShipMessages, SkillEntry, SkillUsageSummary, SourceControlStatus, TaskStatusChanged,
    TerminalEvent, TerminalForeground, TerminalId, TerminalOutput, TerminalSearchResult,
    TerminalSummary, TurnSettings, UsageSummary, WakeSetting, WakeSettingUpdate,
    WorktreeCleanupEntry, WorktreeCleanupEvent, WorktreeRemoval, WorktreeSettingsState, codes,
};
use ot_client::{AutomationStateEntry, AutomationStateOf, SavedValue};
use ot_client::{TaskChanges, TaskReview};
use tokio::sync::mpsc;
use uuid::Uuid;

/// How many output chunks one `output.list` page asks for. A full page means there is more.
pub const OUTPUT_PAGE: i64 = 1000;

/// Why a call failed, as far as a screen cares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    /// The daemon could not be reached or the connection broke: go offline and reconnect.
    Unreachable,
    /// No answer to this call in time. The daemon may be fine and only this call stuck, or the
    /// connection may have died without a word: [`Effect::CheckConnection`] finds out which.
    ///
    /// [`Effect::CheckConnection`]: crate::effect::Effect::CheckConnection
    TimedOut,
    NotFound,
    /// The daemon knows who is asking and says they may not.
    Forbidden,
    /// A rule refused a well-formed request (ADR-25); the message already says why in plain words.
    Conflict,
    /// The daemon refused a value (`INVALID`); the message says which and why.
    Invalid,
    /// The event cursor is older than the daemon keeps: reload everything.
    CursorTooOld,
    /// The daemon has no such method for this connection: it is older than the method, or the
    /// paired device lacks the scope that holds it (only a device's own methods are registered).
    MethodNotFound,
    /// One field of an automation is wrong: [`ClientFailure::field`] says which.
    Field,
    Other,
}

/// A failed call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientFailure {
    pub kind: FailureKind,
    pub message: String,
    /// For [`FailureKind::Field`]: the automation field at fault, so an editor shows `message`
    /// beside it.
    pub field: Option<FieldError>,
    /// For [`FailureKind::Conflict`]: the typed conflict, so a model can act on it (a folder that
    /// is not a repository offers to initialise it) instead of showing `message`.
    pub conflict: Option<Box<Conflict>>,
}

impl ClientFailure {
    #[must_use]
    pub fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            field: None,
            conflict: None,
        }
    }

    /// A conflict (ADR-25), with its plain sentence as the message.
    #[must_use]
    pub fn conflict(conflict: Conflict) -> Self {
        Self {
            kind: FailureKind::Conflict,
            message: crate::common::conflict_message(&conflict),
            field: None,
            conflict: Some(Box::new(conflict)),
        }
    }

    /// An automation field the daemon refused.
    #[must_use]
    pub fn field(error: FieldError) -> Self {
        Self {
            kind: FailureKind::Field,
            message: error.message.clone(),
            field: Some(error),
            conflict: None,
        }
    }

    #[must_use]
    pub fn unreachable(message: impl Into<String>) -> Self {
        Self::new(FailureKind::Unreachable, message)
    }

    #[must_use]
    pub fn is_unreachable(&self) -> bool {
        self.kind == FailureKind::Unreachable
    }

    /// The daemon never said whether it did the call: it is unreachable, or did not answer in
    /// time. For what is only put right by connecting again: a stream, or a queue that resends.
    #[must_use]
    pub fn is_unanswered(&self) -> bool {
        matches!(self.kind, FailureKind::Unreachable | FailureKind::TimedOut)
    }

    /// The message a screen should show, or `None` for an unreachable daemon: the app-level
    /// connection state already says so.
    pub(crate) fn display(&self) -> Option<String> {
        (!self.is_unreachable()).then(|| self.message.clone())
    }
}

impl std::fmt::Display for ClientFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ClientFailure {}

pub type Fallible<T> = Result<T, ClientFailure>;

/// What a clone names: a Git URL, or a forge's repository picked from a list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloneSource {
    /// A Git URL, or a forge's web page for a repository; the daemon works out the clone URL.
    Url(String),
    /// `owner/name` on a forge, cloned over SSH through that forge's CLI.
    Forge {
        kind: ForgeKind,
        host: Option<String>,
        owner: String,
        name: String,
    },
}

/// Where `repository.publish` puts a repository. Every field but `kind` falls back to the
/// daemon's default (the personal namespace, the repository's name, private).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishTarget {
    pub kind: ForgeKind,
    pub host: Option<String>,
    pub owner: Option<String>,
    pub name: Option<String>,
    pub private: Option<bool>,
}

/// Task status changes, as they arrive. The channel closing means the stream ended (the
/// connection broke, or the daemon went away).
pub type StatusStream = mpsc::UnboundedReceiver<TaskStatusChanged>;

/// One chat's live stream: stored events, text deltas and snapshots. The channel closing means
/// the stream ended.
pub type ChatStream = mpsc::UnboundedReceiver<ChatStreamEvent>;

/// One clone job's live events (`repository.subscribeClone`): a snapshot first, then progress and
/// output, then one last finished, failed or cancelled. The channel closing means the stream ended.
pub type CloneStream = mpsc::UnboundedReceiver<CloneEvent>;

/// The embedding model download's live events (`model.subscribeFetch`): a snapshot first, then
/// progress, then one last finished, failed or cancelled. The channel closing means the stream
/// ended.
/// The updater statuses (`updates.subscribe`).
pub type UpdatesStream = mpsc::UnboundedReceiver<ot_client::UpdateStatus>;
/// The published themes (`themes.subscribe`).
pub type ThemesStream = mpsc::UnboundedReceiver<ot_client::PublishedThemes>;
/// The machine's readings (`host.subscribe`).
pub type HostStream = mpsc::UnboundedReceiver<ot_client::HostStats>;
/// The host health notices that hold (`host.subscribeNotices`).
pub type HostNoticesStream = mpsc::UnboundedReceiver<Vec<ot_client::HostNotice>>;
/// New lines of `otd`'s log (`diagnostics.subscribeLogs`).
pub type LogStream = mpsc::UnboundedReceiver<Vec<ot_client::LogLine>>;
pub type ModelFetchStream = mpsc::UnboundedReceiver<ModelFetchEvent>;

/// The sidebar's live changes. The channel closing means the stream ended.
pub type ChatListStream = mpsc::UnboundedReceiver<ChatListItem>;
/// The automations list's live changes. The channel closing means the stream ended.
pub type AutomationListStream = mpsc::UnboundedReceiver<AutomationListChanged>;
/// A command run's log as it is written (`commandRuns.subscribeLog`). The channel closing without
/// a [`CommandLogEvent::Ended`](ot_client::CommandLogEvent::Ended) means the stream was cut.
pub type RunLogStream = mpsc::UnboundedReceiver<ot_client::CommandLogEvent>;
/// Project and repository changes, as they arrive; ends like [`StatusStream`].
pub type EntityStream = mpsc::UnboundedReceiver<EntityChanged>;

/// The terminal list's changes (`terminals.subscribe`).
pub type TerminalEventStream = mpsc::UnboundedReceiver<TerminalEvent>;

/// One terminal's output (`terminals.subscribeOutput`): a snapshot, then data, then its exit.
pub type TerminalOutputStream = mpsc::UnboundedReceiver<TerminalOutput>;

/// A thread's browser tabs as they change (`browser.tabs.subscribe`, plan 01a27bad).
pub type BrowserTabsStream = mpsc::UnboundedReceiver<ot_client::BrowserTabs>;

/// One tab's stream (`browser.tabs.stream`): attached, its state, frames, closed.
pub type BrowserTabStreamItems = mpsc::UnboundedReceiver<ot_client::BrowserTabStream>;

/// A device's screen (`devices.stream`, plan 01a2a1bd): attached, its state, frames, closed.
pub type DeviceStreamItems = mpsc::UnboundedReceiver<ot_client::HostDeviceStream>;

/// A thread's device tabs as they change (`devices.tabs.subscribe`, plan 01a2a1bd).
pub type DeviceTabsStream = mpsc::UnboundedReceiver<ot_client::HostDeviceTabs>;

/// Something done with a device (plan 01a2a1bd), one `devices.*` method each.
#[derive(Clone, Debug, PartialEq)]
pub enum DeviceCall {
    /// Boot it. Only on the machine otd runs on.
    Start {
        device_id: String,
    },
    /// Wait until it is ready.
    Attach {
        device_id: String,
    },
    /// Shut it down. Only on the machine otd runs on.
    Stop {
        device_id: String,
    },
    Input {
        device_id: String,
        input: ot_client::HostDeviceInput,
    },
    Button {
        device_id: String,
        button: ot_client::HostDeviceButton,
    },
    /// Turn it a quarter.
    Rotate {
        device_id: String,
        rotation: ot_client::HostDeviceRotation,
    },
    /// Fold it, or unfold it.
    Fold {
        device_id: String,
        folded: bool,
    },
    /// What can be changed about it, and how it stands.
    Controls {
        device_id: String,
    },
    Change {
        device_id: String,
        change: ot_client::HostDeviceChange,
    },
    /// The accessibility tree of its app in front.
    Inspect {
        device_id: String,
    },
    Screenshot {
        device_id: String,
    },
    /// The stream `viewer` names is shown at another size.
    Resize {
        viewer: u64,
        size: ot_client::HostDeviceSize,
    },
    /// Open a tab of the device in a thread, and show it.
    OpenTab {
        chat_id: ChatId,
        device_id: String,
        name: String,
        kind: ot_client::HostDeviceKind,
    },
    /// Close a thread's tab of the device, which keeps running.
    CloseTab {
        chat_id: ChatId,
        device_id: String,
    },
    SelectTab {
        chat_id: ChatId,
        device_id: String,
    },
    /// Take control of a device the thread's agent uses.
    TakeControl {
        chat_id: ChatId,
        device_id: String,
    },
    HandBack {
        chat_id: ChatId,
        device_id: String,
    },
}

impl DeviceCall {
    /// Take `later`, the call after this one, into this one when one call does for both, so that a
    /// slow device is not sent every step of what is long over: the last of several moves or sizes,
    /// text and scrolling added up. `later` comes back when it does not.
    pub(crate) fn absorb(&mut self, later: Self) -> Option<Self> {
        use ot_client::{HostDeviceInput as Input, HostDeviceTouch as Touch};
        match (&mut *self, later) {
            (
                Self::Input { device_id, input },
                Self::Input {
                    device_id: same,
                    input: next,
                },
            ) if *device_id == same => {
                match (&mut *input, &next) {
                    (Input::Text { text }, Input::Text { text: more }) => text.push_str(more),
                    (
                        Input::Touch {
                            phase: Touch::Move, ..
                        },
                        Input::Touch {
                            phase: Touch::Move, ..
                        },
                    ) => *input = next,
                    (
                        Input::Scroll { x, y, dx, dy },
                        Input::Scroll {
                            x: at_x,
                            y: at_y,
                            dx: more_x,
                            dy: more_y,
                        },
                    ) => {
                        (*x, *y) = (*at_x, *at_y);
                        *dx += more_x;
                        *dy += more_y;
                    }
                    _ => {
                        return Some(Self::Input {
                            device_id: same,
                            input: next,
                        });
                    }
                }
                None
            }
            (
                Self::Resize { viewer, size },
                Self::Resize {
                    viewer: same,
                    size: next,
                },
            ) if *viewer == same => {
                *size = next;
                None
            }
            (_, later) => Some(later),
        }
    }
}

/// What a [`DeviceCall`] answered.
#[derive(Clone, Debug, PartialEq)]
pub enum DeviceAnswer {
    Done,
    /// The device after `Start` or `Attach`.
    Device(ot_client::HostDevice),
    Screenshot(ot_client::HostDeviceScreenshot),
    Controls(ot_client::HostDeviceControls),
    Inspection(ot_client::HostDeviceInspection),
    /// The thread's tabs after `OpenTab`, `CloseTab` or `SelectTab`.
    Tabs(ot_client::HostDeviceTabs),
}

/// A thread's or run's agent tabs as they change (`browser.agentTabs.subscribe`, plan 01a27bad).
pub type AgentTabsStream = mpsc::UnboundedReceiver<ot_client::BrowserAgentTabs>;

/// The user taking control of an agent's tab, handing it back, or their input to it while held
/// (plan 01a27bad): one `browser.agentTabs.*` method each.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentTabCall {
    TakeControl {
        owner: ot_client::BrowserAgentOwner,
        target_id: String,
    },
    HandBack {
        owner: ot_client::BrowserAgentOwner,
        target_id: String,
    },
    /// Input in the page's own CSS pixels: `viewport` is the page's size.
    Input {
        owner: ot_client::BrowserAgentOwner,
        target_id: String,
        viewport: ot_client::BrowserViewport,
        input: ot_client::BrowserInput,
    },
}

// The floats are coordinates and sizes, never NaN.
impl Eq for AgentTabCall {}

/// A change to the browser profiles (plan 01a27bad-f70c), one `browserProfiles.*` method each.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserProfileChange {
    /// Add a profile in its default folder.
    Create {
        name: String,
    },
    Rename {
        id: BrowserProfileId,
        name: String,
    },
    /// Make it what threads that pick none, and loop runs, use.
    SetDefault {
        id: BrowserProfileId,
    },
    /// Quit its browser, remove its folder and forget it. Never the default profile.
    Delete {
        id: BrowserProfileId,
    },
}

/// A change to a thread's browser tabs (plan 01a27bad), one `browser.tabs.*` method each.
#[derive(Clone, Debug, PartialEq)]
pub enum BrowserTabCall {
    /// The thread's tabs as they are.
    List {
        chat_id: ChatId,
    },
    Open {
        chat_id: ChatId,
        url: String,
    },
    /// Select the tab that shows `url` already ([`crate::browser_pane::tab_showing`]), or open it.
    /// `reload` is handed back with a tab found.
    Reveal {
        chat_id: ChatId,
        url: String,
        reload: bool,
    },
    Close {
        tab_id: ot_client::domain::BrowserTabId,
    },
    Select {
        tab_id: ot_client::domain::BrowserTabId,
    },
    Navigate {
        tab_id: ot_client::domain::BrowserTabId,
        url: String,
    },
    Back {
        tab_id: ot_client::domain::BrowserTabId,
    },
    Forward {
        tab_id: ot_client::domain::BrowserTabId,
    },
    Reload {
        tab_id: ot_client::domain::BrowserTabId,
    },
    Stop {
        tab_id: ot_client::domain::BrowserTabId,
    },
    Input {
        tab_id: ot_client::domain::BrowserTabId,
        viewport: ot_client::BrowserViewport,
        input: ot_client::BrowserInput,
    },
    Resize {
        tab_id: ot_client::domain::BrowserTabId,
        viewer: u64,
        viewport: ot_client::BrowserViewport,
    },
    Find {
        tab_id: ot_client::domain::BrowserTabId,
        query: String,
        index: u32,
    },
    /// `browser.tabs.capture`: a region of the page marked for a chip, for its crop.
    Capture {
        tab_id: ot_client::domain::BrowserTabId,
        viewport: ot_client::BrowserViewport,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    },
    /// `browser.tabs.pick`: the element picker at a point of the page.
    Pick {
        tab_id: ot_client::domain::BrowserTabId,
        viewport: ot_client::BrowserViewport,
        action: ot_client::BrowserPickAction,
        x: f64,
        y: f64,
    },
    /// `browser.tabs.recordStart`: record the tab's frames.
    RecordStart {
        tab_id: ot_client::domain::BrowserTabId,
    },
    /// `browser.tabs.recordStop`: stop and save the recording.
    RecordStop {
        tab_id: ot_client::domain::BrowserTabId,
    },
}

/// What a [`BrowserTabCall`] answered.
#[derive(Clone, Debug, PartialEq)]
pub enum BrowserTabAnswer {
    Done,
    /// The thread's tabs: listed, or after a close or a select.
    Tabs(ot_client::BrowserTabs),
    /// The tab `Open` made.
    Opened(ot_client::BrowserTab),
    /// The thread's tabs with the one `Reveal` found selected.
    Revealed {
        tabs: ot_client::BrowserTabs,
        reload: bool,
    },
    /// What `Find` found, for that tab and query.
    Found {
        tab_id: ot_client::domain::BrowserTabId,
        query: String,
        found: ot_client::BrowserFound,
    },
    /// What `Capture` answered, for that tab.
    Captured {
        tab_id: ot_client::domain::BrowserTabId,
        captured: ot_client::BrowserCaptured,
    },
    /// What `Pick` answered, for that tab and action.
    Picked {
        tab_id: ot_client::domain::BrowserTabId,
        action: ot_client::BrowserPickAction,
        picked: ot_client::BrowserPicked,
    },
    /// `RecordStart` began a recording of that tab.
    RecordStarted {
        tab_id: ot_client::domain::BrowserTabId,
        started: ot_client::BrowserRecordingStarted,
    },
    /// `RecordStop` saved that tab's recording.
    Recorded {
        tab_id: ot_client::domain::BrowserTabId,
        recording: ot_client::BrowserRecording,
    },
}

mod linked;

/// What a stack action does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StackActionKind {
    /// Merge every layer, bottom first.
    Merge {
        method: Option<ot_client::domain::MergeMethod>,
        strip_credits: bool,
    },
    /// Rebase every layer onto its base and push.
    Rebase,
}

/// The daemon calls the screen models use.
pub trait AppClient: Send + Sync + 'static {
    fn ping(&self) -> impl Future<Output = Fallible<()>> + Send;
    /// One page of plans with their tasks' statuses and the per-status counts (`plan.page`).
    #[allow(clippy::too_many_arguments)]
    fn plan_page(
        &self,
        after: Option<Cursor>,
        limit: Option<u32>,
        statuses: Option<Vec<WorkStatus>>,
        project_id: Option<ProjectId>,
        title: Option<String>,
        sort: Option<PlanSort>,
        no_project: bool,
        repository_id: Option<RepositoryId>,
    ) -> impl Future<Output = Fallible<PlanPage>> + Send;
    fn plan_get(&self, id: PlanId) -> impl Future<Output = Fallible<Option<Plan>>> + Send;
    /// Which of `ids` name a plan or a task (`item.resolve`), in request order; the rest are
    /// left out.
    fn resolve_items(
        &self,
        ids: Vec<Uuid>,
    ) -> impl Future<Output = Fallible<Vec<ResolvedItem>>> + Send;
    /// Create a plan (`plan.create`): "Create plan from issue" makes one, then links the issue.
    fn plan_create(&self, plan: NewPlan) -> impl Future<Output = Fallible<Plan>> + Send;
    /// Delete a plan (`plan.delete`): a plan made from an issue whose link failed.
    fn plan_delete(&self, id: PlanId) -> impl Future<Output = Fallible<()>> + Send;
    /// Link an issue to a plan by key or URL (`plan.linkIssue`); the plan's links.
    fn plan_link_issue(
        &self,
        plan_id: PlanId,
        reference: String,
    ) -> impl Future<Output = Fallible<Vec<PlanIssueLink>>> + Send;
    /// Unlink an issue from a plan (`plan.unlinkIssue`); the plan's links.
    fn plan_unlink_issue(
        &self,
        plan_id: PlanId,
        repository_id: RepositoryId,
        key: String,
    ) -> impl Future<Output = Fallible<Vec<PlanIssueLink>>> + Send;
    /// A plan's linked issues (`plan.issueLinks`).
    fn plan_issue_links(
        &self,
        plan_id: PlanId,
    ) -> impl Future<Output = Fallible<Vec<PlanIssueLink>>> + Send;
    /// Set or clear a plan's project and repository (`plan.update`).
    fn plan_update(
        &self,
        id: PlanId,
        patch: PlanPatch,
    ) -> impl Future<Output = Fallible<Plan>> + Send;
    fn task_list_by_plan(
        &self,
        plan_id: PlanId,
    ) -> impl Future<Output = Fallible<Vec<Task>>> + Send;
    /// Every project with its repository ids and plan count, pinned ones first (`project.list`);
    /// archived ones only with `include_archived`.
    fn project_list(
        &self,
        include_archived: bool,
    ) -> impl Future<Output = Fallible<Vec<ProjectSummary>>> + Send;
    /// Pin or unpin a project (`project.pin`, `project.unpin`).
    fn project_set_pinned(
        &self,
        id: ProjectId,
        pinned: bool,
    ) -> impl Future<Output = Fallible<ProjectSummary>> + Send;
    /// Archive or unarchive a project (`project.archive`, `project.unarchive`).
    fn project_set_archived(
        &self,
        id: ProjectId,
        archived: bool,
    ) -> impl Future<Output = Fallible<ProjectSummary>> + Send;
    fn project_create(
        &self,
        project: NewProject,
    ) -> impl Future<Output = Fallible<ProjectSummary>> + Send;
    fn project_update(
        &self,
        id: ProjectId,
        patch: ProjectPatch,
    ) -> impl Future<Output = Fallible<ProjectSummary>> + Send;
    fn project_delete(&self, id: ProjectId) -> impl Future<Output = Fallible<()>> + Send;
    fn project_link_repository(
        &self,
        project_id: ProjectId,
        repository_id: RepositoryId,
    ) -> impl Future<Output = Fallible<ProjectSummary>> + Send;
    fn project_unlink_repository(
        &self,
        project_id: ProjectId,
        repository_id: RepositoryId,
    ) -> impl Future<Output = Fallible<ProjectSummary>> + Send;
    fn project_set_avatar(
        &self,
        id: ProjectId,
        mime: AvatarMime,
        data: Vec<u8>,
    ) -> impl Future<Output = Fallible<ProjectSummary>> + Send;
    fn project_clear_avatar(&self, id: ProjectId) -> impl Future<Output = Fallible<()>> + Send;
    /// The avatar image and its version; `None` when the project has none.
    fn project_avatar(
        &self,
        id: ProjectId,
    ) -> impl Future<Output = Fallible<Option<ProjectAvatar>>> + Send;
    /// Every repository by name; archived ones only with `include_archived`.
    fn repository_list(
        &self,
        include_archived: bool,
    ) -> impl Future<Output = Fallible<Vec<Repository>>> + Send;
    /// Per repository, archived ones included: its checkout counts and where its plans stand.
    fn repository_activity(
        &self,
    ) -> impl Future<Output = Fallible<Vec<ot_client::RepositoryActivity>>> + Send;
    /// What the last pull of the repository's default branch did (`repository.pullStatus`).
    fn repository_pull_status(
        &self,
        repository_id: RepositoryId,
    ) -> impl Future<Output = Fallible<ot_client::RepositoryPullStatus>> + Send;
    /// Start pulling it (`repository.pullNow`).
    fn repository_pull_now(
        &self,
        repository_id: RepositoryId,
    ) -> impl Future<Output = Fallible<ot_client::RepositoryPullStatus>> + Send;
    /// The skills on disk a run in the repository could load (`repository.skills`).
    fn repository_skills(
        &self,
        repository_id: RepositoryId,
    ) -> impl Future<Output = Fallible<ot_client::RepositorySkills>> + Send;
    /// One skill's files and one file of it (`repository.readSkill`).
    fn repository_read_skill(
        &self,
        repository_id: RepositoryId,
        skill_path: String,
        file: Option<String>,
    ) -> impl Future<Output = Fallible<ot_client::SkillFolder>> + Send;
    fn repository_update(
        &self,
        id: RepositoryId,
        patch: RepositoryPatch,
    ) -> impl Future<Output = Fallible<Repository>> + Send;
    fn repository_archive(
        &self,
        id: RepositoryId,
    ) -> impl Future<Output = Fallible<Repository>> + Send;
    fn repository_unarchive(
        &self,
        id: RepositoryId,
    ) -> impl Future<Output = Fallible<Repository>> + Send;
    fn repository_delete(&self, id: RepositoryId) -> impl Future<Output = Fallible<()>> + Send;
    /// Register a folder on the daemon's host (`repository.addFolder`). A folder that is not a git
    /// repository fails with `Conflict::NotARepository` unless `initialise` is set.
    fn repository_add_folder(
        &self,
        path: String,
        initialise: bool,
    ) -> impl Future<Output = Fallible<AddedFolder>> + Send;
    /// Clone a repository as a daemon job (`repository.clone`); `None` for `destination` means
    /// `<repositories root>/<owner>/<name>`.
    fn repository_clone(
        &self,
        source: CloneSource,
        destination: Option<String>,
    ) -> impl Future<Output = Fallible<CloneStart>> + Send;
    /// A clone job as it stands (`repository.cloneStatus`).
    fn repository_clone_status(
        &self,
        job_id: JobId,
    ) -> impl Future<Output = Fallible<CloneStatus>> + Send;
    /// Stop a clone (`repository.cloneCancel`).
    fn repository_clone_cancel(
        &self,
        job_id: JobId,
    ) -> impl Future<Output = Fallible<CloneStatus>> + Send;
    /// Follow a clone job (`repository.subscribeClone`).
    fn subscribe_clone(&self, job_id: JobId) -> impl Future<Output = Fallible<CloneStream>> + Send;
    /// Start a new project: a folder with a first commit, registered, and with `remote` published
    /// (`repository.create`).
    fn repository_create(
        &self,
        name: String,
        destination: Option<String>,
        remote: Option<NewProjectRemote>,
    ) -> impl Future<Output = Fallible<CreatedRepository>> + Send;
    /// Publish a local-only repository to a forge (`repository.publish`). A partial failure is
    /// `Conflict::PublishIncomplete`; asking again resumes.
    fn repository_publish(
        &self,
        repository_id: RepositoryId,
        target: PublishTarget,
    ) -> impl Future<Output = Fallible<PublishedRepository>> + Send;
    /// What the signed-in account of a forge can see (`sourceControl.listRemoteRepositories`).
    fn list_remote_repositories(
        &self,
        kind: ForgeKind,
        host: Option<String>,
        owner: Option<String>,
        query: Option<String>,
    ) -> impl Future<Output = Fallible<Vec<RemoteRepository>>> + Send;
    /// Where the account can create repositories (`sourceControl.listOwners`).
    fn list_owners(
        &self,
        kind: ForgeKind,
        host: Option<String>,
    ) -> impl Future<Output = Fallible<Vec<RemoteOwner>>> + Send;
    /// The child directories of a folder on the daemon's host (`fs.listDirectories`); the host's
    /// home folder for `None`.
    fn list_directories(
        &self,
        path: Option<String>,
    ) -> impl Future<Output = Fallible<DirectoryListing>> + Send;
    /// Fuzzy-search the files and folders of registered checkouts (`files.search`), for the
    /// composer's `@` menu. An unknown checkout is `NotFound`.
    fn search_files(
        &self,
        params: FileSearchParams,
    ) -> impl Future<Output = Fallible<FileSearchResult>> + Send;
    /// Every linked machine's threads, newest first, or why it could not be asked
    /// (`ot_client::machines`). Empty with no linked machine.
    fn linked_threads(&self) -> impl Future<Output = Vec<LinkedThreads>> + Send;
    /// Checkouts with whether each is busy: one repository's, or every registered one (the chat
    /// composer's targets) when `repository_id` is `None`.
    /// The skills a chat's agent can run as `/` commands (`skills.available`): those of `driver`
    /// in `checkout_ids` and the user's home, sorted by slug.
    fn skills_available(
        &self,
        checkout_ids: Vec<CheckoutId>,
        driver: String,
    ) -> impl Future<Output = Fallible<Vec<SkillEntry>>> + Send;
    /// The `/` commands `driver`'s CLI last reported in those checkouts (`commands.available`).
    fn commands_available(
        &self,
        checkout_ids: Vec<CheckoutId>,
        driver: String,
    ) -> impl Future<Output = Fallible<Vec<AgentCommand>>> + Send;
    /// The body of one of those skills, without its frontmatter (`skills.read`).
    fn skills_read(
        &self,
        checkout_ids: Vec<CheckoutId>,
        driver: String,
        slug: String,
    ) -> impl Future<Output = Fallible<String>> + Send;
    fn checkout_list(
        &self,
        repository_id: Option<RepositoryId>,
    ) -> impl Future<Output = Fallible<Vec<Checkout>>> + Send;
    /// Make the clone `id` its repository's primary checkout; the old primary becomes a clone
    /// (`checkout.makePrimary`).
    fn checkout_make_primary(
        &self,
        id: CheckoutId,
    ) -> impl Future<Output = Fallible<Checkout>> + Send;
    fn run_list(&self, plan_id: PlanId) -> impl Future<Output = Fallible<Vec<PlanRun>>> + Send;
    fn run_get(&self, id: RunId) -> impl Future<Output = Fallible<Option<PlanRun>>> + Send;
    /// Queue a run of the plan on `driver` (the daemon's default when none) and `model`.
    fn run_start(
        &self,
        plan_id: PlanId,
        model: Option<String>,
        driver: Option<String>,
    ) -> impl Future<Output = Fallible<PlanRun>> + Send;
    fn run_request_cancel(&self, id: RunId) -> impl Future<Output = Fallible<PlanRun>> + Send;
    /// End an open run as `status` by hand (`run.settle`), with no commit or pull request, and say
    /// why. A run that is already settled comes back as it is.
    fn run_settle(
        &self,
        id: RunId,
        status: RunStatus,
        reason: Option<String>,
    ) -> impl Future<Output = Fallible<PlanRun>> + Send;
    /// Mark a `FAILED` run recovered by hand (`run.settle` as `COMPLETED` with the pull request
    /// its work shipped as; otd reads the head commit from the run's worktree). `changed` is false
    /// when the run was not a failed one and nothing was recorded.
    fn run_mark_recovered(
        &self,
        id: RunId,
        pr_number: i64,
    ) -> impl Future<Output = Fallible<RunSettled>> + Send;
    /// Output chunks of the plan with an id above `after`, oldest first, at most `limit`.
    fn output_list(
        &self,
        plan_id: PlanId,
        after: Option<i64>,
        limit: i64,
    ) -> impl Future<Output = Fallible<Vec<OutputChunk>>> + Send;
    /// Output chunks of one task of the plan (`output.list` with its `taskId`), oldest first, at
    /// most `limit`.
    fn task_output_list(
        &self,
        plan_id: PlanId,
        task_id: TaskId,
        limit: i64,
    ) -> impl Future<Output = Fallible<Vec<OutputChunk>>> + Send;
    /// The screenshots recorded for a task (`ledger.listForTask`, its `screenshot` artifacts),
    /// oldest first.
    fn task_screenshots(
        &self,
        task_id: TaskId,
    ) -> impl Future<Output = Fallible<Vec<WorkArtifact>>> + Send;
    /// A screenshot's image (`ledger.screenshot`), to draw on its task.
    fn screenshot_get(
        &self,
        id: ArtifactId,
    ) -> impl Future<Output = Fallible<ScreenshotData>> + Send;
    /// The plan's messages, oldest first (`message.list`). The daemon cannot filter them by the
    /// task they were delivered to, so a screen that wants one task's picks them client-side.
    fn message_list(
        &self,
        plan_id: PlanId,
    ) -> impl Future<Output = Fallible<Vec<PlanMessage>>> + Send;
    /// A task's commits and one's diff, the newest's without `sha` (`task.changes`).
    fn task_changes(
        &self,
        id: TaskId,
        sha: Option<String>,
        ignore_whitespace: bool,
    ) -> impl Future<Output = Fallible<TaskChanges>> + Send;
    /// A task's review comments (`taskReview.get`).
    fn task_review_get(&self, id: TaskId) -> impl Future<Output = Fallible<TaskReview>> + Send;
    /// Write a draft comment (`taskReview.addComment`).
    fn task_review_add_comment(
        &self,
        id: TaskId,
        comment: NewTaskReviewComment,
    ) -> impl Future<Output = Fallible<TaskReviewComment>> + Send;
    /// Change a draft comment (`taskReview.updateComment`).
    fn task_review_update_comment(
        &self,
        id: TaskReviewCommentId,
        body: String,
    ) -> impl Future<Output = Fallible<TaskReviewComment>> + Send;
    /// Delete a draft comment (`taskReview.deleteComment`).
    fn task_review_send(
        &self,
        id: TaskId,
    ) -> impl Future<Output = Fallible<TaskReviewRound>> + Send;

    fn task_review_approve(&self, id: TaskId) -> impl Future<Output = Fallible<Task>> + Send;

    fn task_review_delete_comment(
        &self,
        id: TaskReviewCommentId,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// Move one task to `status` (`task.update`).
    fn task_set_status(
        &self,
        id: TaskId,
        status: WorkStatus,
    ) -> impl Future<Output = Fallible<Task>> + Send;
    /// `search.query`. Without `wait_for_model`, an embedding model that is not loaded yet means
    /// a keyword-only answer at once, with `model_loading` set. Archived chats are left out
    /// unless `include_archived`.
    fn search_query(
        &self,
        query: String,
        wait_for_model: bool,
        include_archived: bool,
    ) -> impl Future<Output = Fallible<SearchResults>> + Send;
    /// [`Self::search_query`] over chats only (the sidebar's filter).
    fn search_chats(
        &self,
        query: String,
        wait_for_model: bool,
        include_archived: bool,
    ) -> impl Future<Output = Fallible<SearchResults>> + Send;
    /// Plans and tasks whose id matches `query` (a full or partial id), plans first. A query
    /// that is not an id gives an empty list. `limit` defaults to 8 (at most 50).
    fn resolve_ids(
        &self,
        query: String,
        limit: Option<u32>,
    ) -> impl Future<Output = Fallible<Vec<IdMatch>>> + Send;
    /// Paired phones, oldest first (a phone sees only itself).
    fn device_list(&self) -> impl Future<Output = Fallible<Vec<Device>>> + Send;
    /// A one-time pairing code for a new phone. Only a local client may ask.
    fn pairing_begin(
        &self,
        preset: DevicePreset,
    ) -> impl Future<Output = Fallible<PairingInvite>> + Send;
    /// Change what a paired device may do; its open connections close.
    fn device_set_access(
        &self,
        id: DeviceId,
        preset: DevicePreset,
    ) -> impl Future<Output = Fallible<Device>> + Send;
    fn device_revoke(&self, id: DeviceId) -> impl Future<Output = Fallible<()>> + Send;
    /// Devices waiting to be let in by their code (plan 01a2a1cb, R4). An admin device or a
    /// local client sees them; any other is refused.
    fn access_requests(
        &self,
    ) -> impl Future<Output = Fallible<Vec<ot_client::AccessRequest>>> + Send;
    /// Approve the request showing `code`; its device gets `preset`.
    fn access_approve(
        &self,
        code: String,
        preset: DevicePreset,
    ) -> impl Future<Output = Fallible<Device>> + Send;
    /// Turn a waiting request down.
    fn access_deny(&self, id: String) -> impl Future<Output = Fallible<()>> + Send;
    /// The linked machines this device may take a token for (plan 01a2a1cb, R3).
    fn machine_offers(&self)
    -> impl Future<Output = Fallible<Vec<ot_client::MachineOffer>>> + Send;
    /// Ask the daemon to have each of `names` mint a token for this device.
    fn machine_accept_offers(
        &self,
        names: Vec<String>,
    ) -> impl Future<Output = Fallible<Vec<ot_client::OfferResult>>> + Send;
    /// Turn offers down for good.
    fn machine_decline_offers(
        &self,
        names: Vec<String>,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// The machines this daemon is linked to (plan 01a2a1cb, R11).
    fn machines(&self) -> impl Future<Output = Fallible<Vec<ot_client::LinkedMachine>>> + Send;
    /// The links being made by code. Refused to a caller without `admin`.
    fn machine_links(&self) -> impl Future<Output = Fallible<Vec<ot_client::PendingLink>>> + Send;
    /// Link a machine by its pairing code.
    fn machine_link(
        &self,
        target: String,
        name: Option<String>,
    ) -> impl Future<Output = Fallible<ot_client::LinkedMachine>> + Send;
    /// Ask the machine at `address` to let this daemon in, by a short code.
    fn machine_request_link(
        &self,
        address: String,
        name: Option<String>,
    ) -> impl Future<Output = Fallible<ot_client::PendingLink>> + Send;
    fn machine_cancel_link(&self, id: String) -> impl Future<Output = Fallible<()>> + Send;
    fn machine_rename(
        &self,
        name: String,
        new_name: String,
    ) -> impl Future<Output = Fallible<ot_client::LinkedMachine>> + Send;
    /// Unlink a machine. Whether the other side revoked this daemon's token.
    fn machine_unlink(&self, name: String) -> impl Future<Output = Fallible<bool>> + Send;
    /// The host aliases in `~/.ssh/config` on the daemon's machine (plan 01a2a1cb, R9).
    fn ssh_aliases(&self) -> impl Future<Output = Fallible<Vec<String>>> + Send;
    /// Check an SSH host without changing it.
    fn ssh_test(&self, target: String)
    -> impl Future<Output = Fallible<ot_client::SshTest>> + Send;
    /// Open the first sign-in to an SSH host in a terminal.
    fn ssh_login(&self, target: String) -> impl Future<Output = Fallible<TerminalSummary>> + Send;
    /// Add an SSH host as a linked machine.
    fn ssh_add(
        &self,
        target: String,
        name: Option<String>,
    ) -> impl Future<Output = Fallible<ot_client::LinkedMachine>> + Send;
    /// This daemon's name as every device shows it (plan 01a2a1cb, R10).
    fn environment_get(&self) -> impl Future<Output = Fallible<ot_client::Environment>> + Send;
    /// Rename this daemon for every device; `None` goes back to the host's name.
    fn environment_rename(
        &self,
        name: Option<String>,
    ) -> impl Future<Output = Fallible<ot_client::Environment>> + Send;
    /// Rename a device (it may rename itself).
    fn device_rename(
        &self,
        id: DeviceId,
        name: String,
    ) -> impl Future<Output = Fallible<Device>> + Send;
    /// Whether the daemon serves phones, and where.
    fn phone_access(&self) -> impl Future<Output = Fallible<PhoneAccess>> + Send;
    /// Turn phone access on or off or re-point it. Only a local client may.
    fn set_phone_access(
        &self,
        update: PhoneAccessUpdate,
    ) -> impl Future<Output = Fallible<PhoneAccess>> + Send;
    /// The relay setting ("Reach this Mac from anywhere") and whether the daemon is connected to it.
    fn relay_access(&self) -> impl Future<Output = Fallible<ot_client::RelayAccess>> + Send;
    /// Turn the relay on or off, or change its address. Only a local client may.
    fn set_relay(
        &self,
        update: ot_client::RelayUpdate,
    ) -> impl Future<Output = Fallible<ot_client::RelayAccess>> + Send;
    /// The embedding model on disk and any download of it (`model.status`).
    fn model_status(&self) -> impl Future<Output = Fallible<ModelStatus>> + Send;
    /// Download the embedding model as a daemon job, or join the one running (`model.fetch`).
    fn model_fetch(&self) -> impl Future<Output = Fallible<ModelFetchStart>> + Send;
    /// Stop the download (`model.fetchCancel`).
    fn model_fetch_cancel(&self) -> impl Future<Output = Fallible<ModelStatus>> + Send;
    /// Follow the download (`model.subscribeFetch`).
    fn subscribe_model_fetch(&self) -> impl Future<Output = Fallible<ModelFetchStream>> + Send;
    /// The background text generation setting, providers and recent generations.
    fn textgen(&self) -> impl Future<Output = Fallible<ot_client::TextGenState>> + Send;
    /// Change the text generation choice and/or save or delete a key. Only a local client may.
    fn set_textgen(
        &self,
        update: ot_client::TextGenUpdate,
    ) -> impl Future<Output = Fallible<ot_client::TextGenState>> + Send;
    /// Generate one title with `config`.
    fn test_textgen(
        &self,
        config: ot_client::TextGenConfig,
    ) -> impl Future<Output = Fallible<ot_client::TextGenTest>> + Send;
    /// `localModels.get`: the local models endpoint and its presets (plan 22da6d99).
    fn agent_models(
        &self,
    ) -> impl Future<Output = Fallible<Vec<ot_client::domain::AgentModels>>> + Send;
    fn save_agent_model(
        &self,
        driver: String,
        id: String,
        name: Option<String>,
        context_window: Option<u64>,
    ) -> impl Future<Output = Fallible<Vec<ot_client::domain::AgentModels>>> + Send;
    fn remove_agent_model(
        &self,
        driver: String,
        id: String,
    ) -> impl Future<Output = Fallible<Vec<ot_client::domain::AgentModels>>> + Send;
    fn local_models(&self) -> impl Future<Output = Fallible<ot_client::LocalEndpointState>> + Send;
    /// `localModels.set`: save the endpoint and/or its key.
    fn set_local_models(
        &self,
        update: ot_client::LocalEndpointUpdate,
    ) -> impl Future<Output = Fallible<ot_client::LocalEndpointState>> + Send;
    /// `localModels.test`: the models an endpoint serves, asked with `config` unsaved.
    fn test_local_models(
        &self,
        config: ot_client::LocalEndpointConfig,
    ) -> impl Future<Output = Fallible<ot_client::LocalModelsTest>> + Send;
    /// `browser.status`: the browser profile, the installed browser and whether it runs (plan 01a25310).
    fn browser_status(&self) -> impl Future<Output = Fallible<ot_client::BrowserStatus>> + Send;
    /// `browser.status` for one browser profile (plan 01a27bad-f70c): its folder and whether
    /// its browser runs.
    fn browser_profile_status(
        &self,
        id: BrowserProfileId,
    ) -> impl Future<Output = Fallible<ot_client::BrowserStatus>> + Send;
    /// `browser.open`: open a profile (`None`: the default one) in a visible browser window, to
    /// sign in to a site.
    fn open_browser(
        &self,
        profile: Option<BrowserProfileId>,
    ) -> impl Future<Output = Fallible<ot_client::BrowserOpened>> + Send;
    /// `browser.clearProfile`: delete a profile's contents (`None`: the default one's). The daemon
    /// refuses while its browser runs.
    fn clear_browser_profile(
        &self,
        profile: Option<BrowserProfileId>,
    ) -> impl Future<Output = Fallible<ot_client::BrowserStatus>> + Send;
    /// `browserProfiles.list`: every browser profile, oldest first, one of them the default.
    fn browser_profiles(
        &self,
    ) -> impl Future<Output = Fallible<Vec<ot_client::BrowserProfile>>> + Send;
    /// `browserProfiles.create`, `rename`, `setDefault` or `delete`; answers with every profile
    /// as it stands afterwards.
    fn change_browser_profile(
        &self,
        change: BrowserProfileChange,
    ) -> impl Future<Output = Fallible<Vec<ot_client::BrowserProfile>>> + Send;
    /// `sessionImport.scan`: the picker's rows (plan 01a29eb2).
    fn session_import_scan(
        &self,
    ) -> impl Future<Output = Fallible<ot_client::SessionImportScan>> + Send;
    /// `sessionImport.start`.
    fn session_import_start(
        &self,
        request: ot_client::SessionImportRequest,
    ) -> impl Future<Output = Fallible<ot_client::SessionImportProgress>> + Send;
    /// `sessionImport.progress`.
    fn session_import_progress(
        &self,
    ) -> impl Future<Output = Fallible<ot_client::SessionImportProgress>> + Send;
    /// `sessionImport.cancel`.
    fn session_import_cancel(
        &self,
    ) -> impl Future<Output = Fallible<ot_client::SessionImportProgress>> + Send;
    /// `sessionImport.dismissCard`.
    fn session_import_dismiss_card(&self) -> impl Future<Output = Fallible<()>> + Send;
    /// `browser.importSources`: the browsers sign-ins can be imported from (plan 01a27bad-f70c).
    fn browser_import_sources(
        &self,
    ) -> impl Future<Output = Fallible<Vec<ot_client::BrowserImportSource>>> + Send;
    /// `browser.importSites`: a source's sites with their cookie counts.
    fn browser_import_sites(
        &self,
        browser: String,
        profile: String,
    ) -> impl Future<Output = Fallible<ot_client::BrowserImportSites>> + Send;
    /// `browser.importCookies`: copy the cookies of `hosts` from a source into a browser profile.
    fn browser_import_cookies(
        &self,
        profile: BrowserProfileId,
        browser: String,
        source_profile: String,
        hosts: Vec<String>,
    ) -> impl Future<Output = Fallible<ot_client::BrowserImported>> + Send;
    /// `browser.pages.create`: a new standalone Browser page (plan 01a27bad); its id stands for a
    /// thread's in `browser.tabs.*`.
    fn create_browser_page(&self) -> impl Future<Output = Fallible<ChatId>> + Send;
    /// `browser.pages.remove`: a Browser page and its tabs.
    fn remove_browser_page(&self, page_id: ChatId) -> impl Future<Output = Fallible<bool>> + Send;
    /// `browser.tabs.subscribe`: a thread's tabs now and on every change (plan 01a27bad).
    fn subscribe_browser_tabs(
        &self,
        chat_id: ChatId,
    ) -> impl Future<Output = Fallible<BrowserTabsStream>> + Send;
    /// `browser.tabs.stream`: show a tab at `viewport`, opening it in the browser if need be.
    fn stream_browser_tab(
        &self,
        tab_id: ot_client::domain::BrowserTabId,
        viewport: ot_client::BrowserViewport,
    ) -> impl Future<Output = Fallible<BrowserTabStreamItems>> + Send;
    /// One of the other `browser.tabs.*` methods.
    fn browser_tab_call(
        &self,
        call: BrowserTabCall,
    ) -> impl Future<Output = Fallible<BrowserTabAnswer>> + Send;
    /// `secrets.status`: how `otd` signs in to 1Password (plan 01a2c5bb).
    fn secrets_status(&self)
    -> impl Future<Output = Fallible<ot_client::OnePasswordStatus>> + Send;
    /// `secrets.set`.
    fn set_secrets(
        &self,
        update: ot_client::OnePasswordUpdate,
    ) -> impl Future<Output = Fallible<ot_client::OnePasswordStatus>> + Send;
    /// `secrets.refresh`: forget what was read from 1Password.
    fn refresh_secrets(
        &self,
    ) -> impl Future<Output = Fallible<ot_client::OnePasswordStatus>> + Send;
    /// `secrets.check`: whether a reference can be read. 1Password may ask the user meanwhile.
    fn check_secret_reference(
        &self,
        reference: String,
    ) -> impl Future<Output = Fallible<ot_client::SecretCheck>> + Send;
    /// `devices.status`: whether each kind of device can be used (plan 01a2a1bd).
    fn devices_status(&self)
    -> impl Future<Output = Fallible<ot_client::HostDevicesStatus>> + Send;
    /// `devices.sources.list`: the machines whose devices are used over SSH.
    fn device_sources(
        &self,
    ) -> impl Future<Output = Fallible<Vec<ot_client::HostDeviceSource>>> + Send;
    /// `devices.sources.test`: connect to one, added or not, and say what is there.
    fn test_device_source(
        &self,
        target: String,
    ) -> impl Future<Output = Fallible<Vec<ot_client::HostDeviceSourceCheck>>> + Send;
    /// `devices.sources.add`.
    fn add_device_source(
        &self,
        target: String,
    ) -> impl Future<Output = Fallible<ot_client::HostDeviceSource>> + Send;
    /// `devices.sources.remove`.
    fn remove_device_source(&self, target: String) -> impl Future<Output = Fallible<()>> + Send;
    /// `devices.versions.check`: the tools and helpers of every machine.
    fn device_versions(
        &self,
    ) -> impl Future<Output = Fallible<Vec<ot_client::HostDeviceVersions>>> + Send;
    /// `devices.versions.update`: `false` while it still goes on.
    fn update_device_helper(
        &self,
        place: crate::devices_settings::DeviceHelperPlace,
    ) -> impl Future<Output = Fallible<bool>> + Send;
    /// `devices.list`: the simulators, emulators and phones of otd's machine, and of those added.
    fn devices(&self) -> impl Future<Output = Fallible<Vec<ot_client::HostDevice>>> + Send;
    /// `devices.stream`: show a running device's screen at most at `size`.
    fn stream_device(
        &self,
        device_id: String,
        size: ot_client::HostDeviceSize,
    ) -> impl Future<Output = Fallible<DeviceStreamItems>> + Send;
    /// `devices.tabs.subscribe`: a thread's device tabs now and on every change.
    fn subscribe_device_tabs(
        &self,
        chat_id: ChatId,
    ) -> impl Future<Output = Fallible<DeviceTabsStream>> + Send;
    /// One of the other `devices.*` methods.
    fn device_call(&self, call: DeviceCall) -> impl Future<Output = Fallible<DeviceAnswer>> + Send;
    /// `browser.agentTabs.subscribe`: a thread's or run's agent tabs now and on every change.
    fn subscribe_agent_tabs(
        &self,
        owner: ot_client::BrowserAgentOwner,
    ) -> impl Future<Output = Fallible<AgentTabsStream>> + Send;
    /// `browser.agentTabs.stream`: watch one of `owner`'s agent tabs at most at `viewport`.
    fn stream_agent_tab(
        &self,
        owner: ot_client::BrowserAgentOwner,
        target_id: String,
        viewport: ot_client::BrowserViewport,
    ) -> impl Future<Output = Fallible<BrowserTabStreamItems>> + Send;
    /// `browser.agentTabs.resize` for the stream `viewer` names.
    fn resize_agent_tab(
        &self,
        viewer: u64,
        viewport: ot_client::BrowserViewport,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// `browser.agentTabs.takeControl`, `handBack` or `input`.
    fn agent_tab_call(&self, call: AgentTabCall) -> impl Future<Output = Fallible<()>> + Send;
    /// `agentClient.list`: the outside agents connected to otd (OT plan 01a23a7f).
    fn agent_clients(&self) -> impl Future<Output = Fallible<Vec<AgentClient>>> + Send;
    /// `agentClient.issuer`: where browser sign-in is served; `None` when it is off.
    fn agent_client_issuer(&self) -> impl Future<Output = Fallible<Option<String>>> + Send;
    /// `agentClient.issue`: make a token for a new agent.
    fn issue_agent_client(
        &self,
        client: ot_client::NewAgentClient,
    ) -> impl Future<Output = Fallible<ot_client::IssuedAgentClient>> + Send;
    /// `agentClient.setTier`.
    fn set_agent_client_tier(
        &self,
        id: AgentClientId,
        tier: AgentTier,
    ) -> impl Future<Output = Fallible<AgentClient>> + Send;
    /// `agentClient.renew`: a new token; the old one stops working.
    fn renew_agent_client(
        &self,
        id: AgentClientId,
    ) -> impl Future<Output = Fallible<ot_client::IssuedAgentClient>> + Send;
    /// `agentClient.revoke`.
    fn revoke_agent_client(&self, id: AgentClientId) -> impl Future<Output = Fallible<()>> + Send;
    /// The "wake this Mac for scheduled runs" setting and the wake registered for it.
    fn wake_setting(&self) -> impl Future<Output = Fallible<WakeSetting>> + Send;
    /// Turn the wake on or off. Only a local client may.
    fn set_wake_setting(
        &self,
        update: WakeSettingUpdate,
    ) -> impl Future<Output = Fallible<WakeSetting>> + Send;
    /// The "keep this Mac awake" setting and whether the Mac is being kept awake for it.
    fn keep_awake_setting(&self) -> impl Future<Output = Fallible<KeepAwakeSetting>> + Send;
    /// Turn it on or off. Only a local client may.
    /// How `otd` paces its background work now (`power.get`).
    fn power_status(&self) -> impl Future<Output = Fallible<PowerStatus>> + Send;
    fn set_keep_awake_setting(
        &self,
        update: KeepAwakeSettingUpdate,
    ) -> impl Future<Output = Fallible<KeepAwakeSetting>> + Send;
    /// How otd's macOS privacy permissions stand (`permissions.get`).
    fn permissions(&self) -> impl Future<Output = Fallible<Vec<PermissionStatus>>> + Send;
    /// Reset otd's entry for a permission, ask macOS and read it again (`permissions.request`).
    /// Only a local client may.
    fn request_permission(
        &self,
        permission: Permission,
    ) -> impl Future<Output = Fallible<PermissionStatus>> + Send;
    /// A scope's worktree settings with where each value comes from (OT plan 4ae66d2c).
    fn worktree_settings(
        &self,
        scope: SettingsScope,
    ) -> impl Future<Output = Fallible<WorktreeSettingsState>> + Send;
    /// Change some of a scope's worktree settings; `INVALID` values are refused.
    fn set_worktree_settings(
        &self,
        scope: SettingsScope,
        patch: WorktreeSettingsPatch,
    ) -> impl Future<Output = Fallible<WorktreeSettingsState>> + Send;
    /// Clear a scope's overrides.
    fn reset_worktree_settings(
        &self,
        scope: SettingsScope,
    ) -> impl Future<Output = Fallible<WorktreeSettingsState>> + Send;
    /// What Settings > Source control shows for a scope (`sourceControl.status`); `refresh` asks
    /// the forge CLIs again instead of using the daemon's short cache.
    fn source_control_status(
        &self,
        scope: SettingsScope,
        refresh: bool,
    ) -> impl Future<Output = Fallible<SourceControlStatus>> + Send;
    /// Every project and repository that stores settings of its own (`settings.overrides`).
    fn settings_overrides(&self) -> impl Future<Output = Fallible<SettingsOverrides>> + Send;
    /// Where a setting's value at a scope comes from (`settings.inspect`).
    fn inspect_setting(
        &self,
        setting: ScopedSetting,
        scope: SettingsScope,
    ) -> impl Future<Output = Fallible<SettingInspection>> + Send;
    /// Clear a setting in every project and repository, and how many had one
    /// (`settings.clearOverrides`). Only a local client may.
    fn clear_setting_overrides(
        &self,
        setting: ScopedSetting,
    ) -> impl Future<Output = Fallible<u32>> + Send;
    /// A setting's effective value for a repository, where it came from and the project the
    /// repository follows (`settings.resolve`).
    fn resolve_repository_setting(
        &self,
        repository_id: RepositoryId,
        key: SettingKey,
    ) -> impl Future<Output = Fallible<ResolvedSetting>> + Send;
    /// One setting as a scope stores it (`settings.get`): its own value, or the default.
    fn get_setting(
        &self,
        scope: SettingsScope,
        key: SettingKey,
    ) -> impl Future<Output = Fallible<SettingEntry>> + Send;
    /// The login shell a terminal runs while `terminal.shell` is unset, from `system.info`.
    fn login_shell(&self) -> impl Future<Output = Fallible<Option<String>>> + Send;
    /// Override one setting at a scope (`settings.set`). A linked machine takes the keys
    /// `SettingKey::admin_device_may_write` names; any other, only from a local client.
    fn set_setting(
        &self,
        scope: SettingsScope,
        key: SettingKey,
        value: serde_json::Value,
    ) -> impl Future<Output = Fallible<SettingEntry>> + Send;
    /// Make one setting inherit again at a scope (`settings.clear`), by
    /// whoever may set it.
    fn clear_setting(
        &self,
        scope: SettingsScope,
        key: SettingKey,
    ) -> impl Future<Output = Fallible<SettingEntry>> + Send;
    /// Save a forge login (`forge.setCredential`). Only a local client may.
    fn set_forge_credential(
        &self,
        update: ForgeCredentialUpdate,
    ) -> impl Future<Output = Fallible<ForgeCredentialStatus>> + Send;
    /// Delete a forge login (`forge.clearCredential`). Only a local client may.
    fn clear_forge_credential(
        &self,
        kind: ForgeKind,
        host: String,
        repository_id: Option<RepositoryId>,
    ) -> impl Future<Output = Fallible<ForgeCredentialStatus>> + Send;
    /// A repository's pull requests from its forge (`pullRequests.list`). A forge that cannot be
    /// asked is `Invalid` with what to do.
    fn pull_requests(
        &self,
        repository_id: RepositoryId,
        query: String,
    ) -> impl Future<Output = Fallible<Vec<RepositoryPullRequest>>> + Send;
    /// A page of the pull requests across every repository (`pullRequests.search`): filtered,
    /// ordered, and with the repositories that could not be read named. `cursor` is the page
    /// before's `next`; `refresh` asks the forges even when the daemon kept the page.
    fn pull_request_search(
        &self,
        filter: PullRequestFilter,
        sort: PullRequestSort,
        order: PullRequestSortOrder,
        cursor: Option<String>,
        refresh: bool,
    ) -> impl Future<Output = Fallible<PullRequestSearch>> + Send;
    /// One pull request without its files (`pullRequests.get`); an older otd gives them too.
    fn pull_request_detail(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> impl Future<Output = Fallible<PullRequestDetail>> + Send;
    /// One page of a pull request's files (`pullRequests.files`), the first without a `cursor`.
    fn pull_request_files(
        &self,
        repository_id: RepositoryId,
        number: u64,
        cursor: Option<String>,
    ) -> impl Future<Output = Fallible<PullRequestFilesPage>> + Send;
    /// The same through the linked machine `machine`.
    fn linked_pull_request_files(
        &self,
        machine: String,
        repository_id: RepositoryId,
        number: u64,
        cursor: Option<String>,
    ) -> impl Future<Output = Fallible<PullRequestFilesPage>> + Send;
    /// What the repository's forge can write to a pull request (`pullRequests.capabilities`).
    fn pull_request_capabilities(
        &self,
        repository_id: RepositoryId,
    ) -> impl Future<Output = Fallible<PullRequestCapabilities>> + Send;
    /// Whether this machine holds a sign-in for the repository's forge (`pullRequests.access`).
    fn pull_request_access(
        &self,
        repository_id: RepositoryId,
    ) -> impl Future<Output = Fallible<ot_client::domain::ForgeAccess>> + Send;
    /// A pull request read through the first linked machine that holds a sign-in for its
    /// repository (`crate::pull_request_route`); `None` when no machine does.
    fn linked_pull_request(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> impl Future<Output = Fallible<Option<crate::pull_request_route::LinkedPullRequest>>> + Send;
    /// A review action on a pull request, done through the linked machine `machine`.
    fn linked_pull_request_write(
        &self,
        machine: String,
        repository_id: RepositoryId,
        number: u64,
        write: PullRequestWrite,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// One write to a pull request (`pullRequests.write`). Only a local client may.
    fn pull_request_write(
        &self,
        repository_id: RepositoryId,
        number: u64,
        write: PullRequestWrite,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// Open a pull request that reverts a merged one (`pullRequests.revert`). Only a local client
    /// may.
    fn pull_request_revert(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> impl Future<Output = Fallible<ot_client::domain::RevertedPullRequest>> + Send;
    /// A pull request's CI jobs, one job's log or a retry (`pullRequests.ci`).
    fn pull_request_ci(
        &self,
        repository_id: RepositoryId,
        number: u64,
        action: ot_client::domain::CiAction,
    ) -> impl Future<Output = Fallible<ot_client::domain::CiOutcome>> + Send;
    /// The newest review guide kept for a pull request (`pullRequests.guide`).
    fn pull_request_guide(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> impl Future<Output = Fallible<Option<ot_client::domain::ReviewGuide>>> + Send;
    /// Have the agent write the review guide at the head commit now (`pullRequests.generateGuide`).
    fn generate_pull_request_guide(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> impl Future<Output = Fallible<ot_client::domain::ReviewGuide>> + Send;
    /// The stack a pull request belongs to (`pullRequests.stack`); none when it stands alone.
    fn pull_request_stack(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> impl Future<Output = Fallible<Option<ot_client::domain::PullRequestStack>>> + Send;
    /// Merge the whole stack, or rebase it now (`pullRequests.mergeStack`, `pullRequests.rebaseStack`).
    fn pull_request_stack_action(
        &self,
        repository_id: RepositoryId,
        number: u64,
        action: StackActionKind,
    ) -> impl Future<Output = Fallible<ot_client::domain::StackActionResult>> + Send;
    /// Submit the draft line comments as one review (`pullRequests.submitReview`).
    fn pull_request_submit_review(
        &self,
        repository_id: RepositoryId,
        number: u64,
        verdict: ReviewVerdict,
        body: Option<String>,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// The saved views (`pullRequests.views`).
    fn pull_request_views(
        &self,
    ) -> impl Future<Output = Fallible<Vec<SavedPullRequestView>>> + Send;
    /// Save a view, or replace the one `id` names (`pullRequests.saveView`).
    fn save_pull_request_view(
        &self,
        id: Option<PullRequestViewId>,
        name: String,
        filter: PullRequestFilter,
        sort: PullRequestSort,
        order: PullRequestSortOrder,
    ) -> impl Future<Output = Fallible<SavedPullRequestView>> + Send;
    /// Delete a saved view (`pullRequests.deleteView`).
    fn delete_pull_request_view(
        &self,
        id: PullRequestViewId,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// Put the saved views in the given order (`pullRequests.reorderViews`); the views as ordered.
    fn reorder_pull_request_views(
        &self,
        ids: Vec<PullRequestViewId>,
    ) -> impl Future<Output = Fallible<Vec<SavedPullRequestView>>> + Send;
    /// A pull request's draft line comments (`pullRequests.drafts`).
    fn pull_request_drafts(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> impl Future<Output = Fallible<Vec<DraftReviewComment>>> + Send;
    /// Add a draft line comment (`pullRequests.addDraft`).
    fn add_pull_request_draft(
        &self,
        draft: NewDraftReviewComment,
    ) -> impl Future<Output = Fallible<DraftReviewComment>> + Send;
    /// Change a draft's text (`pullRequests.editDraft`).
    fn edit_pull_request_draft(
        &self,
        id: DraftReviewCommentId,
        body: String,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// Delete a draft (`pullRequests.deleteDraft`).
    fn delete_pull_request_draft(
        &self,
        id: DraftReviewCommentId,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// A pull request's viewed marks (`pullRequests.viewed`).
    fn pull_request_viewed(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> impl Future<Output = Fallible<Vec<ViewedFile>>> + Send;
    /// Mark a file viewed at a hash (`pullRequests.markViewed`).
    fn mark_pull_request_viewed(
        &self,
        repository_id: RepositoryId,
        number: u64,
        path: String,
        hash: String,
    ) -> impl Future<Output = Fallible<ViewedFile>> + Send;
    /// Take a viewed mark off (`pullRequests.unmarkViewed`); whether there was one.
    fn unmark_pull_request_viewed(
        &self,
        repository_id: RepositoryId,
        number: u64,
        path: String,
    ) -> impl Future<Output = Fallible<bool>> + Send;
    /// A repository's issues from its tracker (`issues.list`). A tracker that cannot be asked
    /// (not signed in, no login saved, no team or project bound) is `Invalid` with what to do.
    fn issues_list(
        &self,
        repository_id: RepositoryId,
        filter: IssueFilter,
    ) -> impl Future<Output = Fallible<IssueList>> + Send;
    /// One issue with its body and comments (`issues.get`).
    fn issues_get(
        &self,
        repository_id: RepositoryId,
        key: String,
    ) -> impl Future<Output = Fallible<Issue>> + Send;
    /// Comment on an issue as the signed-in account (`issues.comment`).
    fn issues_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        body: String,
    ) -> impl Future<Output = Fallible<IssueComment>> + Send;
    /// The moves an issue can make from its state (`issues.transitions`).
    fn issues_transitions(
        &self,
        repository_id: RepositoryId,
        key: String,
    ) -> impl Future<Output = Fallible<Vec<IssueTransition>>> + Send;
    /// Make one of those moves, by its id (`issues.transition`); the issue afterwards. A close
    /// may carry a `reason`, and a duplicate the original's number or key (`duplicate_of`).
    fn issues_transition(
        &self,
        repository_id: RepositoryId,
        key: String,
        transition: String,
        reason: Option<IssueStateReason>,
        duplicate_of: Option<String>,
    ) -> impl Future<Output = Fallible<IssueSummary>> + Send;
    /// The tracker's labels (`issues.labels`); `refresh` skips the daemon's five-minute cache.
    fn issues_labels(
        &self,
        repository_id: RepositoryId,
        refresh: bool,
    ) -> impl Future<Output = Fallible<Vec<IssueLabel>>> + Send;
    /// The people an issue can be assigned to (`issues.assignableUsers`).
    fn issues_assignable_users(
        &self,
        repository_id: RepositoryId,
        refresh: bool,
    ) -> impl Future<Output = Fallible<Vec<IssueUser>>> + Send;
    /// The repository's milestones (`issues.milestones`).
    fn issues_milestones(
        &self,
        repository_id: RepositoryId,
        refresh: bool,
    ) -> impl Future<Output = Fallible<Vec<IssueMilestone>>> + Send;
    /// The tracker's issue types (`issues.types`).
    fn issues_types(
        &self,
        repository_id: RepositoryId,
        refresh: bool,
    ) -> impl Future<Output = Fallible<Vec<IssueType>>> + Send;
    /// Replace an issue's assignees (`issues.setAssignees`, by id or `@me`); the issue afterwards.
    fn issues_set_assignees(
        &self,
        repository_id: RepositoryId,
        key: String,
        assignees: Vec<String>,
    ) -> impl Future<Output = Fallible<Issue>> + Send;
    /// Replace an issue's labels (`issues.setLabels`, by name); the issue afterwards.
    fn issues_set_labels(
        &self,
        repository_id: RepositoryId,
        key: String,
        labels: Vec<String>,
    ) -> impl Future<Output = Fallible<Issue>> + Send;
    /// The tracker's priorities (`issues.priorities`).
    fn issues_priorities(
        &self,
        repository_id: RepositoryId,
        refresh: bool,
    ) -> impl Future<Output = Fallible<Vec<IssuePriority>>> + Send;
    /// Set (or with `None` clear) an issue's priority (`issues.setPriority`).
    fn issues_set_priority(
        &self,
        repository_id: RepositoryId,
        key: String,
        priority_id: Option<String>,
    ) -> impl Future<Output = Fallible<Issue>> + Send;
    /// How many issues each tab of the repository's list holds (`issues.counts`).
    fn issues_counts(
        &self,
        repository_id: RepositoryId,
    ) -> impl Future<Output = Fallible<IssueCounts>> + Send;
    /// What OpenThrottle has linked to each of up to 100 issue keys (`issues.linkedWork`).
    fn issues_linked_work(
        &self,
        repository_id: RepositoryId,
        keys: Vec<String>,
    ) -> impl Future<Output = Fallible<Vec<LinkedWork>>> + Send;
    /// Set (or with `None` clear) an issue's type (`issues.setType`).
    fn issues_set_type(
        &self,
        repository_id: RepositoryId,
        key: String,
        type_id: Option<String>,
    ) -> impl Future<Output = Fallible<Issue>> + Send;
    /// Set (or with `None` clear) an issue's milestone (`issues.setMilestone`).
    fn issues_set_milestone(
        &self,
        repository_id: RepositoryId,
        key: String,
        milestone_id: Option<String>,
    ) -> impl Future<Output = Fallible<Issue>> + Send;
    /// Agents' reports about OpenThrottle, newest first (`agentFeedback.list`).
    fn agent_feedback(
        &self,
    ) -> impl Future<Output = Fallible<Vec<ot_client::domain::AgentFeedback>>> + Send;
    /// File a report as it reads (`agentFeedback.approve`). Only a local client may.
    fn agent_feedback_approve(
        &self,
        id: ot_client::domain::AgentFeedbackId,
    ) -> impl Future<Output = Fallible<ot_client::domain::AgentFeedback>> + Send;
    /// Send nothing (`agentFeedback.decline`). Only a local client may.
    fn agent_feedback_decline(
        &self,
        id: ot_client::domain::AgentFeedbackId,
    ) -> impl Future<Output = Fallible<ot_client::domain::AgentFeedback>> + Send;
    /// File feedback on apex itself (`feedback.file`).
    fn feedback_file(
        &self,
        feedback: ot_client::domain::NewFeedback,
    ) -> impl Future<Output = Fallible<ot_client::domain::FiledFeedback>> + Send;
    /// Make a thread for an agent to investigate a problem with apex (`triage.prepare`).
    fn triage_prepare(
        &self,
        title: String,
        body: String,
        driver: Option<String>,
    ) -> impl Future<Output = Fallible<ot_client::TriagePrepared>> + Send;
    /// File an issue (`issues.create`); the issue as filed.
    fn issues_create(
        &self,
        repository_id: RepositoryId,
        issue: NewIssue,
    ) -> impl Future<Output = Fallible<IssueSummary>> + Send;
    /// Change an issue's title and/or body (`issues.update`); the issue afterwards.
    fn issues_update(
        &self,
        repository_id: RepositoryId,
        key: String,
        title: Option<String>,
        body: Option<String>,
    ) -> impl Future<Output = Fallible<Issue>> + Send;
    /// Change a comment's body (`issues.updateComment`); the comment afterwards.
    fn issues_update_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        comment_id: String,
        body: String,
    ) -> impl Future<Output = Fallible<IssueComment>> + Send;
    /// Delete a comment (`issues.deleteComment`).
    fn issues_delete_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        comment_id: String,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// Hide a comment with a reason (`issues.hideComment`).
    fn issues_hide_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        comment_id: String,
        reason: HideReason,
    ) -> impl Future<Output = Fallible<IssueComment>> + Send;
    /// Show a hidden comment again (`issues.unhideComment`).
    fn issues_unhide_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        comment_id: String,
    ) -> impl Future<Output = Fallible<IssueComment>> + Send;
    /// Pin an issue (`issues.pin`); the issue afterwards.
    fn issues_pin(
        &self,
        repository_id: RepositoryId,
        key: String,
    ) -> impl Future<Output = Fallible<Issue>> + Send;
    /// Unpin an issue (`issues.unpin`); the issue afterwards.
    fn issues_unpin(
        &self,
        repository_id: RepositoryId,
        key: String,
    ) -> impl Future<Output = Fallible<Issue>> + Send;
    /// Delete an issue (`issues.delete`). It cannot be undone.
    fn issues_delete(
        &self,
        repository_id: RepositoryId,
        key: String,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// What Settings > Issues shows for a scope (`issues.status`).
    fn issues_status(
        &self,
        scope: SettingsScope,
    ) -> impl Future<Output = Fallible<IssuesStatus>> + Send;
    /// Save a tracker login (`issues.setCredential`). Only a local client may.
    fn issues_set_credential(
        &self,
        update: IssueCredentialUpdate,
    ) -> impl Future<Output = Fallible<IssueCredentialStatus>> + Send;
    /// Delete a tracker login (`issues.clearCredential`). Only a local client may.
    fn issues_clear_credential(
        &self,
        kind: IssueTrackerKind,
        site: Option<String>,
        repository_id: Option<RepositoryId>,
    ) -> impl Future<Output = Fallible<IssueCredentialStatus>> + Send;
    /// The Linear teams the saved API key can see (`issues.linearTeams`).
    fn issues_linear_teams(
        &self,
        repository_id: Option<RepositoryId>,
    ) -> impl Future<Output = Fallible<Vec<LinearTeam>>> + Send;
    /// The Jira projects the saved login for the resolved site can see (`issues.jiraProjects`).
    fn issues_jira_projects(
        &self,
        scope: SettingsScope,
    ) -> impl Future<Output = Fallible<Vec<JiraProject>>> + Send;
    /// What worktree cleanup would do now, removing nothing.
    fn worktree_cleanup_preview(
        &self,
        scope: SettingsScope,
    ) -> impl Future<Output = Fallible<Vec<WorktreeCleanupEntry>>> + Send;
    /// Run one cleanup pass now (`worktrees.cleanupNow`).
    fn worktree_cleanup_now(
        &self,
        scope: SettingsScope,
    ) -> impl Future<Output = Fallible<Vec<WorktreeCleanupEntry>>> + Send;
    /// A page of the recorded cleanup decisions, newest first (`worktrees.cleanupLog`).
    fn worktree_cleanup_log(
        &self,
        scope: SettingsScope,
        after: Option<Cursor>,
        limit: Option<u32>,
    ) -> impl Future<Output = Fallible<Page<WorktreeCleanupEvent>>> + Send;
    /// The sizes that are known at once, and where a Reclaim is (`storage.summary`).
    fn storage_summary(&self) -> impl Future<Output = Fallible<ot_client::StorageSummary>> + Send;
    /// What the data takes on disk, the folders included (`storage.usage`).
    fn storage_usage(&self) -> impl Future<Output = Fallible<ot_client::StorageUsage>> + Send;
    /// The updater status (`updates.status`).
    /// "Update everything" on the linked machine `machine`: its agent CLIs, then its otd, with
    /// `track` sent first. Each step goes to `report`; the last one is the outcome.
    fn update_machine(
        &self,
        machine: String,
        track: String,
        report: Box<dyn Fn(crate::update_everything::MachineProgress) + Send + Sync>,
    ) -> impl Future<Output = ()> + Send;
    /// A connection to the linked machine `machine`, for Settings' environment choice. Only a client
    /// on this daemon's own machine is given its credentials.
    fn connect_machine(&self, machine: String) -> impl Future<Output = Fallible<Arc<Self>>> + Send
    where
        Self: Sized;
    /// Send the release track to the linked machine `machine`.
    fn push_update_track(
        &self,
        machine: String,
        track: String,
    ) -> impl Future<Output = Fallible<()>> + Send;
    fn updates_status(&self) -> impl Future<Output = Fallible<ot_client::UpdateStatus>> + Send;
    /// Read the feed now (`updates.check`).
    fn updates_check(
        &self,
        track: Option<String>,
    ) -> impl Future<Output = Fallible<ot_client::UpdateStatus>> + Send;
    /// Install the downloaded update (`updates.apply`).
    ///
    /// `now` stops the commands it would wait for.
    fn updates_apply(
        &self,
        now: bool,
    ) -> impl Future<Output = Fallible<ot_client::UpdateStatus>> + Send;
    /// Follow the updater (`updates.subscribe`): the status now, then on every change.
    fn subscribe_updates(&self) -> impl Future<Output = Fallible<UpdatesStream>> + Send;

    /// Follow the themes otd publishes (`themes.subscribe`): the list now, then on every change.
    fn subscribe_themes(&self) -> impl Future<Output = Fallible<ThemesStream>> + Send;
    /// A published theme's file (`themes.read`).
    fn theme_read(
        &self,
        id: String,
    ) -> impl Future<Output = Fallible<ot_client::PublishedThemeFile>> + Send;
    /// A piece of a published theme's image (`themes.image`).
    fn theme_image(
        &self,
        id: String,
        offset: u64,
    ) -> impl Future<Output = Fallible<ot_client::ThemeImageChunk>> + Send;
    /// Follow the machine's readings (`host.subscribe`).
    fn subscribe_host(&self) -> impl Future<Output = Fallible<HostStream>> + Send;
    /// Follow the host health notices (`host.subscribeNotices`).
    fn subscribe_host_notices(&self) -> impl Future<Output = Fallible<HostNoticesStream>> + Send;
    /// Stop an agent run a memory notice names (`host.stopRun`).
    fn stop_host_run(&self, pid: u32) -> impl Future<Output = Fallible<()>> + Send;
    /// Where `otd` writes its logs (`system.info`).
    fn log_dir(&self) -> impl Future<Output = Fallible<Option<String>>> + Send;
    /// A page of `otd`'s log (`diagnostics.logs`).
    fn diagnostics_logs(
        &self,
        query: ot_client::LogQuery,
    ) -> impl Future<Output = Fallible<ot_client::LogPage>> + Send;
    /// Follow new log lines (`diagnostics.subscribeLogs`).
    fn subscribe_diagnostics_logs(
        &self,
        follow: ot_client::LogFollow,
    ) -> impl Future<Output = Fallible<LogStream>> + Send;
    fn diagnostics_failures(
        &self,
        range: ot_client::TimeRange,
    ) -> impl Future<Output = Fallible<ot_client::Failures>> + Send;
    fn diagnostics_traces(
        &self,
        range: ot_client::TimeRange,
    ) -> impl Future<Output = Fallible<ot_client::TraceReport>> + Send;
    fn diagnostics_history(
        &self,
        range: ot_client::TimeRange,
    ) -> impl Future<Output = Fallible<ot_client::ResourceHistory>> + Send;
    fn diagnostics_processes(
        &self,
    ) -> impl Future<Output = Fallible<ot_client::ProcessList>> + Send;
    fn diagnostics_stop_process(
        &self,
        pid: u32,
        started_at_ms: u64,
    ) -> impl Future<Output = Fallible<()>> + Send;
    fn diagnostics_export_state(
        &self,
    ) -> impl Future<Output = Fallible<ot_client::TraceExportState>> + Send;
    fn diagnostics_export_test(
        &self,
    ) -> impl Future<Output = Fallible<ot_client::TraceExportTest>> + Send;
    /// What a retention setting's value would delete now (`storage.retentionPreview`).
    fn storage_retention_preview(
        &self,
        key: SettingKey,
        value: serde_json::Value,
    ) -> impl Future<Output = Fallible<ot_client::RetentionPreview>> + Send;
    /// Prune, checkpoint and vacuum (`storage.reclaim`).
    fn storage_reclaim(&self)
    -> impl Future<Output = Fallible<ot_client::StorageReclaimed>> + Send;
    /// The per-run worktrees automation runs left, with git's view of each
    /// (`automation.worktrees`).
    fn automation_worktrees(
        &self,
    ) -> impl Future<Output = Fallible<Vec<AutomationWorktree>>> + Send;
    /// Sizes of some of them, measured by the daemon (`automation.worktreeSizes`).
    fn automation_worktree_sizes(
        &self,
        ids: Vec<CheckoutId>,
    ) -> impl Future<Output = Fallible<Vec<AutomationWorktreeSize>>> + Send;
    /// Remove worktrees; `force` only for ones the user confirmed by name
    /// (`automation.removeWorktrees`).
    fn remove_automation_worktrees(
        &self,
        ids: Vec<CheckoutId>,
        force: bool,
    ) -> impl Future<Output = Fallible<WorktreeRemoval>> + Send;
    /// Remove every clean one (`automation.removeCleanWorktrees`).
    fn remove_clean_automation_worktrees(
        &self,
        automation: Option<AutomationId>,
    ) -> impl Future<Output = Fallible<WorktreeRemoval>> + Send;
    /// Delete merged or empty `automation/...` branches nothing uses (`automation.pruneBranches`).
    fn prune_automation_branches(&self)
    -> impl Future<Output = Fallible<Vec<PrunedBranch>>> + Send;
    /// Every MCP server with where it is enabled (`mcp.list`, OT plan c95247a4).
    fn mcp_list_servers(&self) -> impl Future<Output = Fallible<Vec<McpInstanceState>>> + Send;
    /// The built-in MCP presets and which runtimes this machine lacks (`mcp.catalog`).
    fn mcp_list_catalog(&self) -> impl Future<Output = Fallible<Vec<McpCatalogEntry>>> + Send;
    /// Add an MCP server (`mcp.add`). Only a local client may.
    fn mcp_add_server(
        &self,
        instance: NewMcpInstance,
    ) -> impl Future<Output = Fallible<McpInstanceState>> + Send;
    /// Change an MCP server's name, transport or allowed tools (`mcp.update`).
    fn mcp_update_server(
        &self,
        instance: McpInstanceRef,
        patch: McpInstancePatch,
    ) -> impl Future<Output = Fallible<McpInstanceState>> + Send;
    /// Save a secret field's value (`mcp.setSecret`); the answer is only its masked hint.
    fn mcp_save_secret(
        &self,
        instance: McpInstanceRef,
        field: McpField,
        value: String,
    ) -> impl Future<Output = Fallible<McpSecretSaved>> + Send;
    fn mcp_remove_server(
        &self,
        instance: McpInstanceRef,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// Turn a server on or off globally or for a repository; `None` clears a repository's
    /// override (`mcp.setEnabled`).
    fn mcp_set_server_enabled(
        &self,
        instance: McpInstanceRef,
        scope: McpScope,
        enabled: Option<bool>,
    ) -> impl Future<Output = Fallible<McpInstanceState>> + Send;
    /// Start an OAuth sign-in (`mcp.oauthStart`): the URL to open in the default browser.
    fn mcp_start_sign_in(
        &self,
        instance: McpInstanceRef,
    ) -> impl Future<Output = Fallible<McpOAuthStarted>> + Send;
    /// Forget an OAuth server's tokens (`mcp.oauthSignOut`).
    fn mcp_sign_out(
        &self,
        instance: McpInstanceRef,
    ) -> impl Future<Output = Fallible<McpInstanceState>> + Send;
    /// Set or clear the user's own OAuth client (`mcp.oauthClient`); the secret is write-only.
    fn mcp_set_oauth_client(
        &self,
        instance: McpInstanceRef,
        client_id: Option<String>,
        client_secret: Option<String>,
    ) -> impl Future<Output = Fallible<McpInstanceState>> + Send;
    /// A repository's MCP config files and the servers in them (`mcp.importScan`).
    fn mcp_import_scan(
        &self,
        repository: RepositoryId,
    ) -> impl Future<Output = Fallible<McpImportScan>> + Send;
    /// Copies of one MCP server (`mcp.findDuplicates`, OT plan 01a29ee7).
    fn mcp_find_duplicates(&self) -> impl Future<Output = Fallible<McpDuplicates>> + Send;
    /// Merge them (`mcp.mergeDuplicates`).
    fn mcp_merge_duplicates(&self) -> impl Future<Output = Fallible<McpDuplicates>> + Send;
    /// Import the picked servers from a repository's MCP config files (`mcp.import`).
    fn mcp_import_servers(
        &self,
        repository: RepositoryId,
        picks: Vec<McpImportPick>,
    ) -> impl Future<Output = Fallible<Vec<McpImported>>> + Send;
    /// A repository's own transport for a server, or with `None` the server's own again
    /// (`mcp.setRepositoryTransport`, OT plan 01a23a7f).
    fn mcp_set_repository_transport(
        &self,
        instance: McpInstanceRef,
        repository: RepositoryId,
        transport: Option<McpTransport>,
    ) -> impl Future<Output = Fallible<McpInstanceState>> + Send;
    /// Every skill someone hid or showed (`skills.list`, OT plan 01a23a7f).
    fn skills_list(&self) -> impl Future<Output = Fallible<Vec<SkillVisibility>>> + Send;
    /// Every skill on this Mac, across sources and repositories (`skills.catalog`).
    fn skills_catalog(&self) -> impl Future<Output = Fallible<ot_client::SkillCatalog>> + Send;
    /// How `file` differs between two copies of a skill (`skills.compareCopies`).
    fn skills_compare_copies(
        &self,
        name: String,
        from: String,
        to: String,
        file: String,
    ) -> impl Future<Output = Fallible<ot_client::SkillFileComparison>> + Send;
    /// Hide or show a skill for a scope (`skills.setHidden`); the answer is the whole list.
    fn skills_set_hidden(
        &self,
        name: SkillName,
        scope: SkillScope,
        hidden: Option<bool>,
    ) -> impl Future<Output = Fallible<Vec<SkillVisibility>>> + Send;
    /// Status changes of every plan, replayed from `since` (an event id) when given.
    fn subscribe_status(
        &self,
        since: Option<i64>,
    ) -> impl Future<Output = Fallible<StatusStream>> + Send;

    // ----- usage (plan ed3dae8b) -----

    /// Agent usage over `range`, optionally for one provider (`usage.summary`).
    fn usage_summary(
        &self,
        range: UsageRange,
        provider: Option<String>,
    ) -> impl Future<Output = Fallible<UsageSummary>> + Send;
    /// Skill calls per skill over the last `days` calendar days, optionally of one agent, in one
    /// repository or made one way (`usage.skills`).
    fn usage_skills(
        &self,
        days: u32,
        agent: Option<String>,
        repository: Option<RepositoryId>,
        path: Option<SkillCallPath>,
    ) -> impl Future<Output = Fallible<SkillUsageSummary>> + Send;
    /// One skill's calls over the last `days` calendar days, and each day's (`usage.skill`).
    fn usage_skill(
        &self,
        skill: String,
        days: u32,
    ) -> impl Future<Output = Fallible<ot_client::SkillUsageDetail>> + Send;
    /// A page of a skill's calls in the last `days` calendar days, newest first: the first, or
    /// the one after `after` (`usage.skillCalls`).
    fn usage_skill_calls(
        &self,
        skill: String,
        days: u32,
        after: Option<Cursor>,
    ) -> impl Future<Output = Fallible<ot_client::Page<ot_client::domain::SkillCallEntry>>> + Send;
    /// What the user said about reading each agent's usage (`usage.consent.get`).
    fn usage_consents(
        &self,
    ) -> impl Future<Output = Fallible<Vec<ot_client::domain::UsageConsent>>> + Send;
    /// Allow or refuse one of them; answers with every agent's (`usage.consent.set`).
    fn set_usage_consent(
        &self,
        agent: String,
        kind: ot_client::domain::UsageConsentKind,
        allowed: bool,
    ) -> impl Future<Output = Fallible<Vec<ot_client::domain::UsageConsent>>> + Send;
    /// How each model is priced and mapped (`usage.prices.list`).
    fn usage_prices(
        &self,
    ) -> impl Future<Output = Fallible<Vec<ot_client::domain::UsageModelPricing>>> + Send;
    /// Price a model, or forget its price; answers with every model's (`usage.prices.set`,
    /// `usage.prices.remove`).
    fn set_usage_price(
        &self,
        provider: String,
        model: String,
        price: Option<ot_client::domain::UsagePrice>,
    ) -> impl Future<Output = Fallible<Vec<ot_client::domain::UsageModelPricing>>> + Send;
    /// Count a model's calls as another's, or as its own again (`usage.mappings.set`,
    /// `usage.mappings.remove`).
    fn set_usage_mapping(
        &self,
        provider: String,
        model: String,
        target: Option<String>,
    ) -> impl Future<Output = Fallible<Vec<ot_client::domain::UsageModelPricing>>> + Send;
    /// What is left of each subscription, as last read (`usage.limits.get`).
    fn usage_limits(&self) -> impl Future<Output = Fallible<ot_client::UsageLimits>> + Send;
    /// The same after asking `agent`, or every agent and HTTP source (`usage.limits.refresh`).
    fn refresh_usage_limits(
        &self,
        agent: Option<String>,
    ) -> impl Future<Output = Fallible<ot_client::UsageLimits>> + Send;
    /// The HTTP quota sources (`usage.sources.list`).
    fn usage_sources(
        &self,
    ) -> impl Future<Output = Fallible<Vec<ot_client::domain::UsageSource>>> + Send;
    /// Add one, or change the one `id` names; answers with every one (`usage.sources.set`).
    fn set_usage_source(
        &self,
        id: Option<ot_client::domain::UsageSourceId>,
        draft: ot_client::UsageSourceDraft,
    ) -> impl Future<Output = Fallible<Vec<ot_client::domain::UsageSource>>> + Send;
    /// Forget one and its token; answers with the others (`usage.sources.remove`).
    fn remove_usage_source(
        &self,
        id: ot_client::domain::UsageSourceId,
    ) -> impl Future<Output = Fallible<Vec<ot_client::domain::UsageSource>>> + Send;
    /// Ask one now and keep nothing (`usage.sources.test`).
    fn test_usage_source(
        &self,
        id: Option<ot_client::domain::UsageSourceId>,
        draft: ot_client::UsageSourceDraft,
    ) -> impl Future<Output = Fallible<ot_client::UsageSourceTest>> + Send;
    /// Scan transcripts now; `true` once the scan finished (`usage.refresh`).
    fn usage_refresh(&self) -> impl Future<Output = Fallible<bool>> + Send;

    // ----- chat (ADR-24) -----

    /// What each agent driver offers: models, efforts, access modes, target limits.
    fn chat_capabilities(&self) -> impl Future<Output = Fallible<Vec<DriverCapabilities>>> + Send;
    /// The default permission modes of new threads (`chat.accessDefaults`).
    fn chat_access_defaults(&self) -> impl Future<Output = Fallible<AccessDefaults>> + Send;
    /// The default agents of new threads (`chat.agentDefaults`).
    fn chat_agent_defaults(&self) -> impl Future<Output = Fallible<AgentDefaults>> + Send;
    /// The agents that are switched off, and where (`chat.agentsOff`).
    fn chat_agents_off(&self) -> impl Future<Output = Fallible<AgentsOff>> + Send;
    /// Start making the worktree of a message still being typed, or with none delete what `draft`
    /// has (`chat.worktree.prepare`).
    fn chat_worktree_prepare(
        &self,
        draft: String,
        worktree: Option<NewWorktree>,
    ) -> impl Future<Output = Fallible<Option<PreparedWorktreeId>>> + Send;
    /// Where new threads start, by setting and by each repository's `project.json`
    /// (`chat.threadModeDefaults`).
    fn chat_thread_mode_defaults(
        &self,
    ) -> impl Future<Output = Fallible<ThreadModeDefaults>> + Send;
    /// Each registered agent CLI: installed, version, login and the account a run would bill
    /// (`agents.list`; the daemon caches it for about a minute).
    fn agents_list(&self) -> impl Future<Output = Fallible<Vec<AgentStatus>>> + Send;
    // ----- chains (OT plan 01a25266) -----

    /// Every chain, each whole (`chain.list`).
    fn chain_list(&self) -> impl Future<Output = Fallible<Vec<ChainDetail>>> + Send;
    /// Create a chain of plans as the user, not started (`chain.create`).
    fn chain_create(
        &self,
        name: String,
        plan_ids: Vec<PlanId>,
    ) -> impl Future<Output = Fallible<ChainDetail>> + Send;
    /// Append plans (`chain.add`); a plan already in it, or held elsewhere, refuses the whole call.
    fn chain_add(
        &self,
        id: ChainId,
        plan_ids: Vec<PlanId>,
    ) -> impl Future<Output = Fallible<ChainDetail>> + Send;
    /// Add plans stacked on `parent` (`None`: starting from `main`), after its children
    /// (`chain.addUnder`).
    fn chain_add_under(
        &self,
        id: ChainId,
        plan_ids: Vec<PlanId>,
        parent: Option<PlanId>,
    ) -> impl Future<Output = Fallible<ChainDetail>> + Send;
    /// Move a queued entry, with what stacks on it, under `parent` (`None`: `main`)
    /// (`chain.setParent`).
    fn chain_set_parent(
        &self,
        id: ChainId,
        plan_id: PlanId,
        parent: Option<PlanId>,
    ) -> impl Future<Output = Fallible<ChainDetail>> + Send;
    fn chain_remove(
        &self,
        id: ChainId,
        plan_id: PlanId,
    ) -> impl Future<Output = Fallible<ChainDetail>> + Send;
    /// The queued entries in a new order, naming each exactly once (`chain.reorder`).
    fn chain_reorder(
        &self,
        id: ChainId,
        plan_ids: Vec<PlanId>,
    ) -> impl Future<Output = Fallible<ChainDetail>> + Send;
    fn chain_retry(
        &self,
        id: ChainId,
        plan_id: PlanId,
    ) -> impl Future<Output = Fallible<ChainDetail>> + Send;
    fn chain_clear_finished(
        &self,
        id: ChainId,
    ) -> impl Future<Output = Fallible<ChainDetail>> + Send;
    fn chain_update_settings(
        &self,
        id: ChainId,
        patch: ChainSettingsPatch,
    ) -> impl Future<Output = Fallible<ChainDetail>> + Send;
    fn chain_start(&self, id: ChainId) -> impl Future<Output = Fallible<ChainDetail>> + Send;
    fn chain_pause(&self, id: ChainId) -> impl Future<Output = Fallible<ChainDetail>> + Send;
    fn chain_stop(&self, id: ChainId) -> impl Future<Output = Fallible<ChainDetail>> + Send;
    /// Delete a chain with no entry running; its loops stay (`chain.delete`).
    fn chain_delete(&self, id: ChainId) -> impl Future<Output = Fallible<()>> + Send;
    /// Propose a chain under loop `parent` as the user (`chain.delegate`): it inherits the
    /// parent's driver, model and effort, and starts unless the parent's auto-start children is
    /// off.
    fn chain_delegate(
        &self,
        parent: LoopId,
        name: String,
        plan_ids: Vec<PlanId>,
    ) -> impl Future<Output = Fallible<ChainDetail>> + Send;

    // ----- loops (OT plan 01a25266) -----

    /// Every loop and chain the Loops view draws, in one call (`loop.overview`).
    fn loop_overview(&self) -> impl Future<Output = Fallible<LoopsOverview>> + Send;
    /// Start a plan's loop as the user, with the plan's own settings (`loop.start`).
    fn loop_start(&self, plan_id: PlanId) -> impl Future<Output = Fallible<LoopStarted>> + Send;
    /// Start a loop for each plan, in the order given, in one call (`loop.startMany`).
    fn loop_start_many(
        &self,
        plan_ids: Vec<PlanId>,
    ) -> impl Future<Output = Fallible<Vec<ot_client::LoopStartOutcome>>> + Send;
    /// Start a paused, failed or stopped loop again (`loop.resume`).
    fn loop_resume(&self, id: LoopId) -> impl Future<Output = Fallible<LoopStarted>> + Send;
    /// Stop a loop, and with `stop_children` every loop and chain it delegated (`loop.stop`).
    fn loop_stop(
        &self,
        id: LoopId,
        stop_children: bool,
    ) -> impl Future<Output = Fallible<Loop>> + Send;
    /// Delete a loop that is not active (`loop.delete`).
    fn loop_delete(&self, id: LoopId) -> impl Future<Output = Fallible<()>> + Send;
    fn loop_update_settings(
        &self,
        id: LoopId,
        patch: LoopSettingsPatch,
    ) -> impl Future<Output = Fallible<Loop>> + Send;
    /// Propose a loop of `plan_id` under loop `parent` as the user (`loop.delegate`).
    fn loop_delegate(
        &self,
        parent: LoopId,
        plan_id: PlanId,
    ) -> impl Future<Output = Fallible<LoopDelegated>> + Send;
    /// The same, looked up afresh: PATH re-resolved and the cache bypassed (`agents.refresh`).
    fn agents_refresh(&self) -> impl Future<Output = Fallible<Vec<AgentStatus>>> + Send;
    /// Update one agent CLI (`agents.update`).
    fn agents_update(
        &self,
        driver: String,
    ) -> impl Future<Output = Fallible<ot_client::domain::AgentUpdateResult>> + Send;
    /// The PATH the daemon runs with and where it came from (`path.get`).
    fn path_get(&self) -> impl Future<Output = Fallible<PathInfo>> + Send;
    /// Add and remove `extra_path` folders; the daemon applies the new PATH at once (`path.set`).
    /// Only a local client may.
    fn path_set(&self, update: PathUpdate) -> impl Future<Output = Fallible<PathInfo>> + Send;
    /// One page of the sidebar (`chat.list`).
    /// `view` picks the active, the settled or the archived list; `filter` narrows and orders it
    /// (the daemon does, not the client: the list pages).
    fn chat_list(
        &self,
        after: Option<Cursor>,
        limit: Option<u32>,
        view: ChatListKind,
        filter: ChatListFilter,
    ) -> impl Future<Output = Fallible<Page<ChatListItem>>> + Send;
    /// How many chats the unfiltered Active tab holds, settled included (`chat.count`).
    fn chat_count(&self) -> impl Future<Output = Fallible<u32>> + Send;
    /// How many chats each thread-list tab holds under a title, project and repository filter
    /// (`chat.counts`).
    fn chat_counts(
        &self,
        title: Option<String>,
        project_id: Option<ProjectId>,
        repository_id: Option<RepositoryId>,
    ) -> impl Future<Output = Fallible<ChatCounts>> + Send;
    fn chat_get(&self, id: ChatId) -> impl Future<Output = Fallible<Option<ChatListItem>>> + Send;
    /// A plan's chat: its newest chat that is not deleted, or none (`chat.forPlan`).
    fn chat_for_plan(
        &self,
        plan_id: PlanId,
    ) -> impl Future<Output = Fallible<Option<ChatListItem>>> + Send;
    /// The chats `chat_id`'s agent delegated, with their state (`chat.children`, plan 01a2344c).
    fn chat_children(
        &self,
        chat_id: ChatId,
    ) -> impl Future<Output = Fallible<Vec<ChatChild>>> + Send;
    /// Create a chat with no turn yet on `targets` (`chat.create`), the driver's defaults for
    /// the rest. Without a title its first prompt names it.
    fn chat_create(
        &self,
        title: Option<String>,
        targets: Vec<CheckoutId>,
    ) -> impl Future<Output = Fallible<Chat>> + Send;
    /// Link an issue to a chat by key or URL (`chat.linkIssue`); the chat's links.
    fn chat_link_issue(
        &self,
        chat_id: ChatId,
        reference: String,
    ) -> impl Future<Output = Fallible<Vec<ChatIssueLink>>> + Send;
    /// Unlink an issue from a chat (`chat.unlinkIssue`); the chat's links.
    fn chat_unlink_issue(
        &self,
        chat_id: ChatId,
        repository_id: RepositoryId,
        key: String,
    ) -> impl Future<Output = Fallible<Vec<ChatIssueLink>>> + Send;
    /// The recordings the retention setting removed that a chat may link to
    /// (`chat.removedCaptures`).
    fn chat_removed_captures(
        &self,
        chat_id: ChatId,
    ) -> impl Future<Output = Fallible<Vec<String>>> + Send;
    /// A chat's linked issues (`chat.issueLinks`).
    fn chat_issue_links(
        &self,
        chat_id: ChatId,
    ) -> impl Future<Output = Fallible<Vec<ChatIssueLink>>> + Send;
    fn chat_rename(&self, id: ChatId, title: String)
    -> impl Future<Output = Fallible<Chat>> + Send;
    /// Write the chat's title again (`chat.regenerateTitle`); fails with why it could not.
    fn chat_regenerate_title(&self, id: ChatId) -> impl Future<Output = Fallible<Chat>> + Send;
    fn chat_pin(&self, id: ChatId, pinned: bool) -> impl Future<Output = Fallible<Chat>> + Send;
    /// Unlink a pull request from a chat for good (`chat.unlinkPullRequest`).
    fn chat_unlink_pull_request(
        &self,
        id: ChatId,
        url: String,
    ) -> impl Future<Output = Fallible<Chat>> + Send;
    /// Whether pull request activity wakes a chat (`chat.wakeOnPr`).
    fn chat_wake_on_pr(&self, id: ChatId) -> impl Future<Output = Fallible<bool>> + Send;
    /// Switch that on or off (`chat.setWakeOnPr`).
    fn chat_set_wake_on_pr(
        &self,
        id: ChatId,
        on: bool,
    ) -> impl Future<Output = Fallible<bool>> + Send;
    /// Put the pinned chats in the order of `ids`; returns the pinned ids in their new order
    /// (`chat.pinReorder`).
    fn chat_pin_reorder(
        &self,
        ids: Vec<ChatId>,
    ) -> impl Future<Output = Fallible<Vec<ChatId>>> + Send;
    /// The sidebar's groups, in display order (`chat.groups`).
    fn chat_groups(&self) -> impl Future<Output = Fallible<Vec<ChatGroup>>> + Send;
    fn chat_group_create(&self, name: String) -> impl Future<Output = Fallible<ChatGroup>> + Send;
    fn chat_group_rename(
        &self,
        id: ChatGroupId,
        name: String,
    ) -> impl Future<Output = Fallible<ChatGroup>> + Send;
    fn chat_group_delete(&self, id: ChatGroupId) -> impl Future<Output = Fallible<()>> + Send;
    fn chat_group_reorder(
        &self,
        ids: Vec<ChatGroupId>,
    ) -> impl Future<Output = Fallible<Vec<ChatGroup>>> + Send;
    /// Pin or unpin a group (`chat.groupPin`).
    fn chat_group_pin(
        &self,
        id: ChatGroupId,
        pinned: bool,
    ) -> impl Future<Output = Fallible<ChatGroup>> + Send;
    /// Move a chat into a group, or out of its group with `None` (`chat.setGroup`).
    fn chat_set_group(
        &self,
        id: ChatId,
        group_id: Option<ChatGroupId>,
    ) -> impl Future<Output = Fallible<Chat>> + Send;
    fn chat_delete(&self, id: ChatId) -> impl Future<Output = Fallible<Chat>> + Send;
    fn chat_restore(&self, id: ChatId) -> impl Future<Output = Fallible<Chat>> + Send;
    fn chat_archive(&self, id: ChatId) -> impl Future<Output = Fallible<Chat>> + Send;
    fn chat_unarchive(&self, id: ChatId) -> impl Future<Output = Fallible<Chat>> + Send;
    /// Move a chat from the active list to the settled one (`chat.settle`). With
    /// `if_not_active_since`, here and in the three below, a chat that had a turn or changed its
    /// resting state after that time is left alone (`Conflict::ChatActiveSince`).
    fn chat_settle(
        &self,
        id: ChatId,
        if_not_active_since: Option<UnixMillis>,
    ) -> impl Future<Output = Fallible<Chat>> + Send;
    /// Bring a settled chat back to the active list (`chat.unsettle`).
    fn chat_unsettle(
        &self,
        id: ChatId,
        if_not_active_since: Option<UnixMillis>,
    ) -> impl Future<Output = Fallible<Chat>> + Send;
    /// Move a chat to the snoozed list until `until`, or until something wakes it
    /// (`chat.snooze`).
    fn chat_snooze(
        &self,
        id: ChatId,
        until: Option<UnixMillis>,
        if_not_active_since: Option<UnixMillis>,
    ) -> impl Future<Output = Fallible<Chat>> + Send;
    /// Bring a snoozed chat back to the active list (`chat.wake`).
    fn chat_wake(
        &self,
        id: ChatId,
        if_not_active_since: Option<UnixMillis>,
    ) -> impl Future<Output = Fallible<Chat>> + Send;
    /// Resume a usage-limited chat a minute after its limit resets (`chat.resumeAtReset`).
    fn chat_resume_at_reset(&self, id: ChatId) -> impl Future<Output = Fallible<Chat>> + Send;
    /// Drop a chat's pending resume (`chat.cancelResume`).
    fn chat_cancel_resume(&self, id: ChatId) -> impl Future<Output = Fallible<Chat>> + Send;
    /// Opt a chat in or out of settling by itself (`chat.setAutoSettle`).
    fn chat_set_auto_settle(
        &self,
        id: ChatId,
        auto_settle: bool,
    ) -> impl Future<Output = Fallible<Chat>> + Send;
    /// Give a chat the browser toolset, or take it away (`chat.setBrowser`).
    fn chat_set_browser(
        &self,
        id: ChatId,
        browser: bool,
    ) -> impl Future<Output = Fallible<Chat>> + Send;
    /// Let a chat's agent use devices, or stop it (`chat.setDevices`).
    fn chat_set_devices(
        &self,
        id: ChatId,
        devices: bool,
    ) -> impl Future<Output = Fallible<Chat>> + Send;
    /// Pick the browser profile a thread uses, `None` for the default (`chat.setBrowserProfile`).
    fn chat_set_browser_profile(
        &self,
        id: ChatId,
        profile: Option<BrowserProfileId>,
    ) -> impl Future<Output = Fallible<Chat>> + Send;
    fn chat_mark_read(&self, id: ChatId) -> impl Future<Output = Fallible<Chat>> + Send;
    /// Do one thing to many chats (`chat.bulk`): the answer names those left unchanged.
    fn chat_bulk(
        &self,
        ids: Vec<ChatId>,
        action: ChatBulkAction,
        group_id: Option<ChatGroupId>,
        until: Option<UnixMillis>,
        from_group_id: Option<ChatGroupId>,
    ) -> impl Future<Output = Fallible<ChatBulkResult>> + Send;
    fn chat_mark_unread(&self, id: ChatId) -> impl Future<Output = Fallible<Chat>> + Send;
    /// A new chat holding a copy of `chat_id`'s history (`chat.fork`).
    fn chat_fork(&self, chat_id: ChatId) -> impl Future<Output = Fallible<Chat>> + Send;
    /// Where the chat was moved to, or came from (`chat.continuation`).
    fn chat_continuation(
        &self,
        chat_id: ChatId,
    ) -> impl Future<Output = Fallible<Option<ot_client::ChatContinuation>>> + Send;
    /// Which linked machines could take the chat (`chat.continueTargets`).
    fn chat_continue_targets(
        &self,
        chat_id: ChatId,
    ) -> impl Future<Output = Fallible<Vec<ot_client::ContinueTarget>>> + Send;
    /// Move the idle chat to a linked machine (`chat.continueOn`).
    fn chat_continue_on(
        &self,
        chat_id: ChatId,
        machine: String,
    ) -> impl Future<Output = Fallible<ot_client::ContinueResult>> + Send;
    /// Begin a fresh agent session in the chat (`chat.clear`).
    fn chat_clear(
        &self,
        chat_id: ChatId,
    ) -> impl Future<Output = Fallible<AgentSessionChange>> + Send;
    /// Send the turn that compacts the chat's agent session (`chat.compact`).
    fn chat_compact(&self, chat_id: ChatId) -> impl Future<Output = Fallible<ChatTurn>> + Send;
    /// Resume the chat's agent session in a new CLI process (`chat.restart`).
    fn chat_restart(
        &self,
        chat_id: ChatId,
    ) -> impl Future<Output = Fallible<AgentSessionChange>> + Send;
    /// A window of a chat's turns with their events, oldest first.
    fn chat_turns(
        &self,
        chat_id: ChatId,
        before: Option<i64>,
        limit: Option<u32>,
    ) -> impl Future<Output = Fallible<ChatTurnsPage>> + Send;
    /// The turns of a chat that match `query`, with their match counts (`chat.find`).
    fn chat_find(
        &self,
        chat_id: ChatId,
        query: String,
    ) -> impl Future<Output = Fallible<ot_api::ChatFindResult>> + Send;
    fn chat_send(
        &self,
        chat_id: Option<ChatId>,
        prompt: String,
        driver: Option<String>,
        settings: Option<TurnSettings>,
        attachments: Vec<AttachmentId>,
    ) -> impl Future<Output = Fallible<ChatSent>> + Send;
    /// Store an image for a chat message (`attachment.upload`); its record, to send by id.
    fn attachment_upload(
        &self,
        file_name: String,
        data: Vec<u8>,
    ) -> impl Future<Output = Fallible<Attachment>> + Send;
    /// Start a chunked upload (`attachment.uploadBegin`); the id the attachment will have.
    fn attachment_upload_begin(
        &self,
        file_name: String,
        byte_size: u64,
    ) -> impl Future<Output = Fallible<AttachmentId>> + Send;
    /// Send the upload's next piece (`attachment.uploadChunk`).
    fn attachment_upload_chunk(
        &self,
        id: AttachmentId,
        offset: u64,
        data: Vec<u8>,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// Store what was sent (`attachment.uploadFinish`).
    fn attachment_upload_finish(
        &self,
        id: AttachmentId,
    ) -> impl Future<Output = Fallible<Attachment>> + Send;
    /// A piece of an attachment from `offset` (`attachment.read`).
    fn attachment_read(
        &self,
        id: AttachmentId,
        offset: u64,
    ) -> impl Future<Output = Fallible<AttachmentData>> + Send;

    /// Drop an upload (`attachment.uploadCancel`).
    fn attachment_upload_cancel(
        &self,
        id: AttachmentId,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// A sent image's record and bytes, for a turn's thumbnail.
    fn attachment_get(
        &self,
        id: AttachmentId,
    ) -> impl Future<Output = Fallible<AttachmentData>> + Send;
    /// The user's recent prompts across threads (`composer.prompts.recent`).
    fn composer_prompts_recent(&self) -> impl Future<Output = Fallible<Vec<String>>> + Send;
    /// The likely next message after `turn_id` (`composer.suggest`).
    fn composer_suggest(
        &self,
        turn_id: ChatTurnId,
    ) -> impl Future<Output = Fallible<Option<String>>> + Send;
    /// The stashed drafts, newest first (`composer.stash.list`).
    fn composer_stash_list(&self) -> impl Future<Output = Fallible<Vec<ComposerStash>>> + Send;
    /// Put a draft away (`composer.stash.add`).
    fn composer_stash_add(
        &self,
        content: ComposerStashContent,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// Take a stash back, stashing `replacement` in its place (`composer.stash.take`).
    fn composer_stash_take(
        &self,
        id: ot_client::domain::ComposerStashId,
        replacement: Option<ComposerStashContent>,
    ) -> impl Future<Output = Fallible<ComposerStash>> + Send;
    /// Delete a stash (`composer.stash.delete`).
    fn composer_stash_delete(
        &self,
        id: ot_client::domain::ComposerStashId,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// The saved draft of `target`'s composer (`composer.draft.get`).
    fn composer_draft_get(
        &self,
        target: ComposerDraftTarget,
    ) -> impl Future<Output = Fallible<Option<ComposerDraft>>> + Send;
    /// Keep the draft, or delete it when empty (`composer.draft.save`).
    fn composer_draft_save(
        &self,
        target: ComposerDraftTarget,
        text: String,
        items: Vec<ComposerDraftItem>,
        worktree: Option<Vec<RepositoryId>>,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// The HTML kept as visual `id` (`visual.get`): a `show_visual` call's HTML with its local
    /// images inlined.
    fn visual_get(&self, id: String) -> impl Future<Output = Fallible<String>> + Send;
    /// The id of the kept visual tool call `call_id` of chat `chat_id` showed
    /// (`visual.forToolCall`); `None` when that call is not a kept visual.
    fn visual_for_tool_call(
        &self,
        chat_id: ChatId,
        call_id: String,
    ) -> impl Future<Output = Fallible<Option<String>>> + Send;
    fn chat_cancel(
        &self,
        chat_id: ChatId,
    ) -> impl Future<Output = Fallible<Option<ChatTurn>>> + Send;
    /// What "Allow on every run of <automation>" offers on a pending permission request
    /// (`chat.permission.automationOffer`, plan 01a2804e); none when the turn is not the automation's.
    fn chat_permission_automation_offer(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
    ) -> impl Future<Output = Fallible<Option<ot_client::AutomationGrantOffer>>> + Send;
    /// The hooks a pending permission request's `git push` would run
    /// (`chat.permission.pushHooks`, plan 01a29438).
    fn chat_permission_push_hooks(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
    ) -> impl Future<Output = Fallible<Vec<ot_client::PushConfirmation>>> + Send;
    /// What "Always allow in this repository" offers on a pending permission request
    /// (`chat.permission.repositoryOffer`, plan 01a29438).
    fn chat_permission_repository_offer(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
    ) -> impl Future<Output = Fallible<Option<ot_client::RepositoryGrantOffer>>> + Send;
    /// The repository's "always allow" rules (`repository.rules.list`).
    fn repository_rules_list(
        &self,
        repository_id: RepositoryId,
    ) -> impl Future<Output = Fallible<Vec<RepositoryRule>>> + Send;
    /// Revoke one of them (`repository.rules.revoke`).
    fn repository_rules_revoke(
        &self,
        repository_id: RepositoryId,
        rule_id: RepositoryRuleId,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// Answer a pending permission prompt (`chat.permission.respond`).
    fn chat_permission_respond(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
        decision: PermissionChoice,
        message: Option<String>,
        rule: Option<RuleSpec>,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// Revoke one of the thread's "always allow" rules (`chat.rules.revoke`).
    fn chat_rules_revoke(
        &self,
        chat_id: ChatId,
        rule_id: ChatRuleId,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// Answer a clarifying question (`chat.question.answer`); `None` declines it.
    /// Give or refuse a secret the agent asked for (`chat.secrets.answer`, plan 01a2c5bb).
    fn chat_secrets_answer(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
        answer: ot_client::SecretAnswer,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// Put secrets in private files of a thread (`chat.secrets.add`).
    fn chat_secrets_add(
        &self,
        chat_id: ChatId,
        secrets: Vec<ot_client::NewChatSecret>,
    ) -> impl Future<Output = Fallible<Vec<ot_client::domain::ChatSecretFile>>> + Send;
    /// Start a thread whose first message comes with secrets (`chat.startWithSecrets`).
    fn chat_start_with_secrets(
        &self,
        prompt: String,
        driver: Option<String>,
        settings: TurnSettings,
        attachments: Vec<AttachmentId>,
        secrets: Vec<ot_client::NewChatSecret>,
    ) -> impl Future<Output = Fallible<ChatSent>> + Send;
    /// Whether the daemon has the two above, from `system.info`.
    fn takes_secrets(&self) -> impl Future<Output = Fallible<bool>> + Send;
    /// Delete a secret's private file (`chat.secrets.remove`).
    fn chat_secrets_remove(
        &self,
        id: ot_client::domain::ChatSecretId,
    ) -> impl Future<Output = Fallible<()>> + Send;
    fn chat_question_answer(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
        answers: Option<QuestionAnswers>,
        attachments: QuestionAttachments,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// The MCP Apps tool calls show (`chat.app.resolveMany`, plan 01a2344c): one answer per call,
    /// in order, each an app, none, or why it could not be resolved.
    fn chat_app_resolve_many(
        &self,
        chat_id: ChatId,
        calls: Vec<ChatAppCall>,
    ) -> impl Future<Output = Fallible<Vec<ChatAppResolution>>> + Send;
    /// Call a tool on the server of a tool call's app, for the app (`chat.app.callTool`).
    fn chat_app_call_tool(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        call_id: String,
        tool: String,
        arguments: serde_json::Map<String, serde_json::Value>,
    ) -> impl Future<Output = Fallible<serde_json::Value>> + Send;
    fn chat_queue_edit(
        &self,
        turn_id: ChatTurnId,
        edit: TurnEdit,
    ) -> impl Future<Output = Fallible<ChatTurn>> + Send;
    fn chat_queue_remove(&self, turn_id: ChatTurnId) -> impl Future<Output = Fallible<()>> + Send;
    /// Hand a queued message to the running turn (`chat.steer`).
    fn chat_steer(&self, turn_id: ChatTurnId) -> impl Future<Output = Fallible<ChatTurn>> + Send;
    fn chat_queue_send_now(
        &self,
        turn_id: ChatTurnId,
    ) -> impl Future<Output = Fallible<ChatTurn>> + Send;
    /// What the session drawer shows for a chat (`chat.session`, OT plan 180bae08).
    fn chat_session(&self, chat_id: ChatId) -> impl Future<Output = Fallible<ChatSession>> + Send;
    /// Follow one chat, replaying stored events after `since` first.
    fn subscribe_chat(
        &self,
        chat_id: ChatId,
        since: Option<i64>,
    ) -> impl Future<Output = Fallible<ChatStream>> + Send;
    /// Follow the sidebar. Every change arrives whichever `view` is named.
    fn subscribe_chat_list(
        &self,
        view: ChatListKind,
    ) -> impl Future<Output = Fallible<ChatListStream>> + Send;
    /// Project and repository changes, replayed from `since` (an event id, shared with the status
    /// events) when given.
    fn subscribe_entities(
        &self,
        since: Option<i64>,
    ) -> impl Future<Output = Fallible<EntityStream>> + Send;

    // ----- automation runs (plan 9be2c046) -----

    /// Every automation that is not deleted, newest first (`automation.list`).
    fn automation_list(&self) -> impl Future<Output = Fallible<Vec<AutomationListItem>>> + Send;
    fn automation_get(
        &self,
        id: AutomationId,
    ) -> impl Future<Output = Fallible<Option<AutomationListItem>>> + Send;
    fn automation_create(
        &self,
        automation: NewAutomation,
    ) -> impl Future<Output = Fallible<AutomationListItem>> + Send;
    fn automation_update(
        &self,
        id: AutomationId,
        automation: AutomationDraft,
    ) -> impl Future<Output = Fallible<AutomationListItem>> + Send;
    fn automation_duplicate(
        &self,
        id: AutomationId,
    ) -> impl Future<Output = Fallible<AutomationListItem>> + Send;
    fn automation_set_enabled(
        &self,
        id: AutomationId,
        enabled: bool,
    ) -> impl Future<Output = Fallible<AutomationListItem>> + Send;
    fn automation_approve(
        &self,
        id: AutomationId,
    ) -> impl Future<Output = Fallible<AutomationListItem>> + Send;
    fn automation_delete(
        &self,
        id: AutomationId,
    ) -> impl Future<Output = Fallible<AutomationListItem>> + Send;
    /// `item` is the issue or pull request to run on, for an automation they start.
    fn automation_run_now(
        &self,
        id: AutomationId,
        item: Option<String>,
    ) -> impl Future<Output = Fallible<AutomationRunStarted>> + Send;
    /// One page of an automation's run history, newest first.
    fn automation_runs(
        &self,
        automation_id: AutomationId,
        after: Option<Cursor>,
        limit: Option<u32>,
    ) -> impl Future<Output = Fallible<Page<AutomationRun>>> + Send;
    /// One page of every automation's runs about `subject`, or with `tag`, newest first.
    fn automation_runs_where(
        &self,
        subject: Option<RunSubjectName>,
        tag: Option<String>,
        after: Option<Cursor>,
        limit: u32,
    ) -> impl Future<Output = Fallible<Page<AutomationRun>>> + Send;
    /// Every tag a run has (`automation.runTags`).
    fn automation_run_tags(&self) -> impl Future<Output = Fallible<Vec<String>>> + Send;
    /// The next fire times of a timing, for the editor.
    fn automation_preview(
        &self,
        spec: AutomationSpec,
        timezone: String,
    ) -> impl Future<Output = Fallible<AutomationPreview>> + Send;
    /// What each allowed command grants on `driver` (`automation.allowedCommandForms`, plan
    /// 01a2804e), for the automation editor.
    fn automation_allowed_command_forms(
        &self,
        driver: String,
        commands: Vec<String>,
    ) -> impl Future<Output = Fallible<Vec<AllowedCommandGrant>>> + Send;
    /// Follow the automations list (`automation.subscribeList`).
    fn subscribe_automation_list(
        &self,
    ) -> impl Future<Output = Fallible<AutomationListStream>> + Send;

    // ----- an automation's command runs (plan 735b50a9) -----

    /// One command run with its steps, questions and threads (`commandRuns.get`).
    fn command_run(
        &self,
        run_id: AutomationRunId,
    ) -> impl Future<Output = Fallible<ot_client::CommandRunDetail>> + Send;
    /// What started it (`commandRuns.event`).
    fn command_run_event(
        &self,
        run_id: AutomationRunId,
    ) -> impl Future<Output = Fallible<ot_client::CommandRunEvent>> + Send;
    fn command_step_output(
        &self,
        run_id: AutomationRunId,
        name: String,
    ) -> impl Future<Output = Fallible<ot_client::CommandStepOutput>> + Send;
    /// The page of its log that ends at the offset `before`.
    fn command_run_log(
        &self,
        run_id: AutomationRunId,
        before: u64,
    ) -> impl Future<Output = Fallible<ot_client::CommandLogPage>> + Send;
    /// Follow its log from the offset `from`, or from its last page.
    fn follow_command_run_log(
        &self,
        run_id: AutomationRunId,
        from: Option<u64>,
    ) -> impl Future<Output = Fallible<RunLogStream>> + Send;
    fn cancel_automation_run(
        &self,
        run_id: AutomationRunId,
    ) -> impl Future<Output = Fallible<AutomationRun>> + Send;
    fn resume_command_run(
        &self,
        run_id: AutomationRunId,
    ) -> impl Future<Output = Fallible<AutomationRun>> + Send;
    /// Start a run over: answers with the new run.
    fn start_command_run_over(
        &self,
        run_id: AutomationRunId,
    ) -> impl Future<Output = Fallible<AutomationRun>> + Send;
    /// Answer a run's question with one of its choices (`commandRuns.answer`).
    fn answer_command_question(
        &self,
        run_id: AutomationRunId,
        name: String,
        choice: String,
        note: Option<String>,
    ) -> impl Future<Output = Fallible<()>> + Send;

    // ----- webhook automations (plan 01a2a1b8) -----

    /// `automation.createWebhook`: the automation, and the one time its URL and secret show.
    fn automation_create_webhook(
        &self,
        automation: NewAutomation,
        webhook: ot_client::domain::WebhookConfig,
    ) -> impl Future<Output = Fallible<ot_client::WebhookCreated>> + Send;
    /// `automation.updateWebhook`.
    fn automation_update_webhook(
        &self,
        id: AutomationId,
        automation: AutomationDraft,
        webhook: ot_client::domain::WebhookConfig,
    ) -> impl Future<Output = Fallible<AutomationListItem>> + Send;
    /// `automation.webhook`: the settings and relay, never the secret or token.
    fn automation_webhook(
        &self,
        id: AutomationId,
    ) -> impl Future<Output = Fallible<Option<ot_client::WebhookInfo>>> + Send;
    fn automation_rotate_webhook_token(
        &self,
        id: AutomationId,
    ) -> impl Future<Output = Fallible<ot_client::WebhookRotated>> + Send;
    fn automation_rotate_webhook_secret(
        &self,
        id: AutomationId,
    ) -> impl Future<Output = Fallible<ot_client::WebhookRotated>> + Send;
    /// The automation's recorded deliveries, newest first (`automation.deliveries`).
    fn automation_deliveries(
        &self,
        automation_id: AutomationId,
    ) -> impl Future<Output = Fallible<Vec<ot_client::domain::WebhookDelivery>>> + Send;
    /// `automation.testDelivery`: a sample through the filters and template.
    fn automation_test_delivery(
        &self,
        automation_id: AutomationId,
        headers: Vec<(String, String)>,
        payload: String,
    ) -> impl Future<Output = Fallible<ot_client::WebhookTestResult>> + Send;
    /// `automation.itemSource`: the service, account and labels of what `trigger` would watch.
    fn automation_item_source(
        &self,
        repository_id: RepositoryId,
        trigger: ot_client::domain::AutomationRunTrigger,
    ) -> impl Future<Output = Fallible<ot_client::ItemSourceInfo>> + Send;
    /// What the automation's scripts keep between runs, by key (`automation.state.list`).
    fn automation_saved_state(
        &self,
        automation_id: AutomationId,
    ) -> impl Future<Output = Fallible<Vec<AutomationStateEntry>>> + Send;
    /// One key's value, `None` when there is no such key (`automation.state.get`).
    fn automation_saved_value(
        &self,
        automation_id: AutomationId,
        key: String,
    ) -> impl Future<Output = Fallible<Option<SavedValue>>> + Send;
    fn delete_automation_saved_value(
        &self,
        automation_id: AutomationId,
        key: String,
    ) -> impl Future<Output = Fallible<()>> + Send;
    fn clear_automation_saved_state(
        &self,
        automation_id: AutomationId,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// A ping each time the automation's deliveries change (`automation.subscribeDeliveries`).
    fn subscribe_deliveries(
        &self,
        automation_id: AutomationId,
    ) -> impl Future<Output = Fallible<mpsc::UnboundedReceiver<()>>> + Send;
    /// The webhook relay setting and connection (`webhookRelay.get`).
    fn webhook_relay(&self)
    -> impl Future<Output = Fallible<ot_client::WebhookRelayStatus>> + Send;
    /// Change the relay URL (`webhookRelay.set`); empty is the default.
    fn set_webhook_relay(
        &self,
        update: ot_client::WebhookRelayUpdate,
    ) -> impl Future<Output = Fallible<ot_client::WebhookRelayStatus>> + Send;
    /// Dismiss the gap notice, or one automation's sender-update notice (`webhookRelay.dismiss`).
    fn dismiss_webhook_relay(
        &self,
        automation_id: Option<AutomationId>,
    ) -> impl Future<Output = Fallible<ot_client::WebhookRelayStatus>> + Send;

    // ----- project actions and their terminals (plan 69db36ec) -----
    fn actions_list(
        &self,
        repository_id: RepositoryId,
    ) -> impl Future<Output = Fallible<Vec<ProjectAction>>> + Send;
    /// Candidate actions from the primary checkout's `package.json` (`actions.suggest`).
    fn actions_suggest(
        &self,
        repository_id: RepositoryId,
    ) -> impl Future<Output = Fallible<Vec<ActionSuggestion>>> + Send;
    fn actions_create(
        &self,
        action: NewProjectAction,
    ) -> impl Future<Output = Fallible<ProjectAction>> + Send;
    fn actions_update(
        &self,
        id: ProjectActionId,
        patch: ProjectActionPatch,
    ) -> impl Future<Output = Fallible<ProjectAction>> + Send;
    fn actions_delete(&self, id: ProjectActionId) -> impl Future<Output = Fallible<()>> + Send;
    fn actions_reorder(
        &self,
        repository_id: RepositoryId,
        ids: Vec<ProjectActionId>,
    ) -> impl Future<Output = Fallible<Vec<ProjectAction>>> + Send;
    /// Run an action in a checkout: the running terminal for it, or a new one.
    fn actions_run(
        &self,
        action_id: ProjectActionId,
        checkout_id: CheckoutId,
        chat_id: Option<ChatId>,
    ) -> impl Future<Output = Fallible<TerminalSummary>> + Send;
    /// A repository's `.openthrottle/project.json` as it reads now (`projectConfig.get`).
    fn project_config(
        &self,
        repository_id: RepositoryId,
    ) -> impl Future<Output = Fallible<ot_client::domain::ProjectConfig>> + Send;
    /// Approve the shared action that hashes to `hash` (`actions.approveShared`). It and the next
    /// three answer the repository's list.
    fn actions_approve_shared(
        &self,
        repository_id: RepositoryId,
        name: String,
        hash: String,
    ) -> impl Future<Output = Fallible<Vec<ProjectAction>>> + Send;
    /// Withdraw a shared action's approval (`actions.revokeShared`).
    fn actions_revoke_shared(
        &self,
        repository_id: RepositoryId,
        name: String,
    ) -> impl Future<Output = Fallible<Vec<ProjectAction>>> + Send;
    /// Hide or show a shared action (`actions.setSharedHidden`).
    fn actions_set_shared_hidden(
        &self,
        repository_id: RepositoryId,
        name: String,
        hidden: bool,
    ) -> impl Future<Output = Fallible<Vec<ProjectAction>>> + Send;
    /// Give a shared action a personal shortcut, or none (`actions.setSharedShortcut`).
    fn actions_set_shared_shortcut(
        &self,
        repository_id: RepositoryId,
        name: String,
        shortcut: Option<ot_client::domain::ActionShortcut>,
    ) -> impl Future<Output = Fallible<Vec<ProjectAction>>> + Send;
    /// Open the login shell in a new terminal, in the checkout's folder or the home folder.
    /// `chat_id` is the thread it is opened from.
    fn terminals_open(
        &self,
        checkout_id: Option<CheckoutId>,
        chat_id: Option<ChatId>,
    ) -> impl Future<Output = Fallible<TerminalSummary>> + Send;
    fn terminals_list(&self) -> impl Future<Output = Fallible<Vec<TerminalSummary>>> + Send;
    fn terminals_restart(
        &self,
        id: TerminalId,
    ) -> impl Future<Output = Fallible<TerminalSummary>> + Send;
    fn terminals_input(
        &self,
        id: TerminalId,
        data: Vec<u8>,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// `terminals.search`: the regex `query` over the terminal's scrollback and screen.
    fn terminals_search(
        &self,
        id: TerminalId,
        query: String,
        case_sensitive: bool,
        max_matches: Option<u32>,
    ) -> impl Future<Output = Fallible<TerminalSearchResult>> + Send;
    fn terminals_resize(
        &self,
        id: TerminalId,
        rows: u16,
        cols: u16,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// `terminals.clear`: drop the terminal's scrollback and everything above its cursor's line.
    /// The cleared screen reaches every output subscriber as a replacing snapshot.
    fn terminals_clear(&self, id: TerminalId) -> impl Future<Output = Fallible<()>> + Send;
    fn terminals_stop(
        &self,
        id: TerminalId,
    ) -> impl Future<Output = Fallible<TerminalSummary>> + Send;
    fn terminals_dismiss(&self, id: TerminalId) -> impl Future<Output = Fallible<()>> + Send;
    /// Whether closing `id` would end a job the user started (plan 01a2445b).
    fn terminals_foreground(
        &self,
        id: TerminalId,
    ) -> impl Future<Output = Fallible<TerminalForeground>> + Send;
    fn subscribe_terminals(&self) -> impl Future<Output = Fallible<TerminalEventStream>> + Send;
    /// `from`: how much of the output the client already holds (plan 01a2445b), for a catch-up
    /// instead of the rendered screen.
    fn subscribe_terminal_output(
        &self,
        id: TerminalId,
        from: Option<u64>,
    ) -> impl Future<Output = Fallible<TerminalOutputStream>> + Send;

    // ----- project context (plan 3ec070a7) -----
    /// A project's context items in order, without their text (`project.context.list`).
    fn project_context_list(
        &self,
        project_id: ProjectId,
    ) -> impl Future<Output = Fallible<Vec<ContextItemSummary>>> + Send;
    /// What a plan's prompts get (`plan.context.effective`).
    fn plan_context(&self, plan_id: PlanId) -> impl Future<Output = Fallible<PlanContext>> + Send;
    /// Make a plan depart from its project's default for an item, or (`None`) return it to it.
    fn plan_context_override(
        &self,
        plan_id: PlanId,
        item_id: ContextItemId,
        mode: Option<ContextOverrideMode>,
    ) -> impl Future<Output = Fallible<PlanContext>> + Send;
    /// Move one of a plan's own items to its project (`plan.context.promote`); the plan keeps it.
    fn plan_context_promote(
        &self,
        plan_id: PlanId,
        item_id: ContextItemId,
    ) -> impl Future<Output = Fallible<PlanContext>> + Send;
    /// A design's image (`project.context.image`); `None` when it has none.
    fn project_context_image(
        &self,
        id: ContextItemId,
    ) -> impl Future<Output = Fallible<Option<ContextImage>>> + Send;
    /// An item with its text (`project.context.get`).
    fn project_context_get(
        &self,
        id: ContextItemId,
    ) -> impl Future<Output = Fallible<Option<ContextItem>>> + Send;
    fn project_context_create(
        &self,
        item: NewContextItem,
    ) -> impl Future<Output = Fallible<ContextItem>> + Send;
    fn project_context_update(
        &self,
        id: ContextItemId,
        patch: ContextItemPatch,
    ) -> impl Future<Output = Fallible<ContextItem>> + Send;
    fn project_context_delete(
        &self,
        id: ContextItemId,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// `ids` names every item of the project once.
    fn project_context_reorder(
        &self,
        project_id: ProjectId,
        ids: Vec<ContextItemId>,
    ) -> impl Future<Output = Fallible<Vec<ContextItemSummary>>> + Send;
    fn project_context_set_image(
        &self,
        id: ContextItemId,
        data: Vec<u8>,
    ) -> impl Future<Output = Fallible<ContextItem>> + Send;
    fn project_context_clear_image(
        &self,
        id: ContextItemId,
    ) -> impl Future<Output = Fallible<ContextItem>> + Send;
    /// Fetch a URL again, or start summarizing a thread again (`project.context.refresh`).
    fn project_context_refresh(
        &self,
        id: ContextItemId,
    ) -> impl Future<Output = Fallible<ContextItem>> + Send;
    fn project_context_cancel_refresh(
        &self,
        id: ContextItemId,
    ) -> impl Future<Output = Fallible<ContextItem>> + Send;

    // ----- project folders (OT plan a2a61f62) -----
    /// A project's folders, oldest first (`project.listFolders`).
    fn project_list_folders(
        &self,
        project_id: ProjectId,
    ) -> impl Future<Output = Fallible<Vec<ProjectFolder>>> + Send;
    /// Add a folder to a project (`project.addFolder`).
    fn project_add_folder(
        &self,
        project_id: ProjectId,
        path: String,
    ) -> impl Future<Output = Fallible<ProjectFolder>> + Send;
    /// Import a `.code-workspace` file (`project.importWorkspace`).
    fn project_import_workspace(
        &self,
        project_id: ProjectId,
        path: String,
    ) -> impl Future<Output = Fallible<WorkspaceImport>> + Send;
    /// Remove a folder, unlinking the repositories only it held (`project.removeFolder`).
    fn project_remove_folder(
        &self,
        project_id: ProjectId,
        folder_id: ProjectFolderId,
    ) -> impl Future<Output = Fallible<ProjectSummary>> + Send;
    /// Scan the project's root folders again (`project.rescanFolders`).
    fn project_rescan_folders(
        &self,
        project_id: ProjectId,
    ) -> impl Future<Output = Fallible<Vec<DiscoveryReport>>> + Send;

    // ----- per-repository changes of a chat, and its thread's repositories -----
    /// What the chat changed, one group per repository (`chat.changes`).
    fn chat_changes(
        &self,
        chat_id: ChatId,
        base: Option<ChangesBase>,
        ignore_whitespace: bool,
    ) -> impl Future<Output = Fallible<ChatChanges>> + Send;
    /// The commits of one checkout: the branch's own, or the newest of the default branch
    /// (`chat.commits`).
    fn chat_commits(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
    ) -> impl Future<Output = Fallible<ChatCommits>> + Send;
    /// One folder of a checkout's files (`chat.files.list`).
    fn chat_files_list(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        dir: Option<String>,
        show_ignored: bool,
    ) -> impl Future<Output = Fallible<ot_client::ChatFileList>> + Send;
    /// A file of a checkout: its text, or what kind of file it is (`chat.files.read`).
    fn chat_files_read(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
    ) -> impl Future<Output = Fallible<ot_client::ChatFileContent>> + Send;
    /// Save text over a file read at `fingerprint` (`chat.files.write`).
    fn chat_files_write(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
        text: String,
        fingerprint: String,
        overwrite: bool,
    ) -> impl Future<Output = Fallible<ot_client::ChatFileWritten>> + Send;
    /// A piece of a file from `offset` (`chat.files.bytes`).
    fn chat_files_bytes(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
        offset: u64,
    ) -> impl Future<Output = Fallible<ot_client::ChatFileChunk>> + Send;
    /// What one commit changed, against its first parent (`chat.commitChanges`).
    fn chat_commit_changes(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        sha: String,
        ignore_whitespace: bool,
    ) -> impl Future<Output = Fallible<ot_client::RepoDiff>> + Send;
    /// Mark a changed file looked at, at the version `fingerprint` names (`chat.changes.mark`).
    fn chat_mark_file(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
        fingerprint: String,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// Take a file's looked-at mark off (`chat.changes.unmark`).
    fn chat_unmark_file(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
    ) -> impl Future<Output = Fallible<()>> + Send;
    /// Commit one checkout's changes (`chat.commit`).
    fn chat_commit(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        message: Option<String>,
    ) -> impl Future<Output = Fallible<RepoActionResult>> + Send;
    /// Push one checkout's branch (`chat.push`).
    fn chat_push(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        confirm_hooks: bool,
    ) -> impl Future<Output = Fallible<RepoActionResult>> + Send;
    /// Open the chat's pull request in one checkout's repository (`chat.openPullRequest`).
    fn chat_open_pull_request(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        draft: Option<bool>,
        confirm_hooks: bool,
    ) -> impl Future<Output = Fallible<RepoActionResult>> + Send;
    /// Commit, push and open a pull request for every changed repository (`chat.shipAll`).
    fn chat_ship_all(
        &self,
        chat_id: ChatId,
        messages: Option<ShipMessages>,
        draft: Option<bool>,
        confirm_hooks: bool,
    ) -> impl Future<Output = Fallible<Vec<RepoActionResult>>> + Send;
    /// Queue repositories for the thread's next turn (`chat.addRepositories`).
    fn chat_add_repositories(
        &self,
        chat_id: ChatId,
        repository_ids: Vec<RepositoryId>,
        base: Option<String>,
    ) -> impl Future<Output = Fallible<Chat>> + Send;
    /// Undo a queued addition (`chat.removePendingRepository`).
    fn chat_remove_pending_repository(
        &self,
        chat_id: ChatId,
        repository_id: RepositoryId,
    ) -> impl Future<Output = Fallible<Chat>> + Send;
    /// What rewinding to a turn would do (`chat.rewindPreview`).
    fn chat_rewind_preview(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
    ) -> impl Future<Output = Fallible<RewindPreview>> + Send;
    /// Rewind every repository of the chat to before a turn (`chat.rewind`).
    fn chat_rewind(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        confirm: RewindConfirm,
    ) -> impl Future<Output = Fallible<RewindResult>> + Send;

    /// Take the conversation back to before a message (`chat.editFrom`).
    fn chat_edit_from(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        stash: Option<ComposerStashContent>,
        restore: Option<RewindConfirm>,
    ) -> impl Future<Output = Fallible<EditFromResult>> + Send;
    /// Bring back what the last edit hid (`chat.undoEdit`).
    fn chat_undo_edit(&self, chat_id: ChatId) -> impl Future<Output = Fallible<()>> + Send;
    /// Pause, resume or clear the thread's goal (`chat.goal.control`).
    fn chat_goal_control(
        &self,
        chat_id: ChatId,
        action: GoalAction,
    ) -> impl Future<Output = Fallible<Option<ChatGoal>>> + Send;
    /// Keep what the composer held for a sent turn (`composer.sent.save`).
    fn composer_sent_save(
        &self,
        turn_id: ChatTurnId,
        content: ComposerStashContent,
    ) -> impl Future<Output = Fallible<()>> + Send;

    // ----- a repository's own worktree commands -----
    /// The `create` and `remove` commands of `.openthrottle/worktree.json` (`worktree.commands`).
    fn worktree_commands(
        &self,
        repository_id: RepositoryId,
    ) -> impl Future<Output = Fallible<WorktreeCommands>> + Send;
    /// Approve the command whose text hashes to `hash` (`worktree.approveCommand`).
    fn worktree_approve_command(
        &self,
        repository_id: RepositoryId,
        kind: WorktreeCommandKind,
        hash: String,
    ) -> impl Future<Output = Fallible<WorktreeCommands>> + Send;
    /// Withdraw an approval (`worktree.revokeCommand`).
    fn worktree_revoke_command(
        &self,
        repository_id: RepositoryId,
        kind: WorktreeCommandKind,
    ) -> impl Future<Output = Fallible<WorktreeCommands>> + Send;

    // ----- a repository's loop commands -----
    /// The repository's browser sites and their approval (`browser.sites`).
    fn browser_sites(
        &self,
        repository_id: RepositoryId,
    ) -> impl Future<Output = Fallible<ot_client::domain::BrowserSites>> + Send;
    /// Approve the site list that hashes to `hash` (`browser.approveSites`).
    fn browser_approve_sites(
        &self,
        repository_id: RepositoryId,
        hash: String,
    ) -> impl Future<Output = Fallible<ot_client::domain::BrowserSites>> + Send;
    /// Withdraw the approval of the site list (`browser.revokeSites`).
    fn browser_revoke_sites(
        &self,
        repository_id: RepositoryId,
    ) -> impl Future<Output = Fallible<ot_client::domain::BrowserSites>> + Send;
    /// The MCP servers a run recorded (`run.mcpServers`).
    fn run_mcp_servers(
        &self,
        run_id: RunId,
    ) -> impl Future<Output = Fallible<Vec<ot_client::domain::RunMcpServer>>> + Send;
    /// The setting and the committed file's lists with their approval (`loopCommands.get`).
    fn loop_commands(
        &self,
        repository_id: RepositoryId,
    ) -> impl Future<Output = Fallible<LoopCommands>> + Send;
    /// Replace the setting (`loopCommands.set`).
    fn loop_commands_set(
        &self,
        repository_id: RepositoryId,
        setting: LoopCommandsSetting,
    ) -> impl Future<Output = Fallible<LoopCommands>> + Send;
    /// Approve the file's list whose commands hash to `hash` (`loopCommands.approve`).
    fn loop_commands_approve(
        &self,
        repository_id: RepositoryId,
        list: LoopListKind,
        hash: String,
    ) -> impl Future<Output = Fallible<LoopCommands>> + Send;
    /// Withdraw an approval (`loopCommands.withdraw`).
    fn loop_commands_withdraw(
        &self,
        repository_id: RepositoryId,
        list: LoopListKind,
    ) -> impl Future<Output = Fallible<LoopCommands>> + Send;
    /// Approve the file's `verify` block whose commands and `about` hash to `hash`
    /// (`loopCommands.approveVerify`).
    fn loop_commands_approve_verify(
        &self,
        repository_id: RepositoryId,
        hash: String,
    ) -> impl Future<Output = Fallible<LoopCommands>> + Send;
    /// Withdraw the `verify` block's approval (`loopCommands.withdrawVerify`).
    fn loop_commands_withdraw_verify(
        &self,
        repository_id: RepositoryId,
    ) -> impl Future<Output = Fallible<LoopCommands>> + Send;
}

/// Makes (and re-makes) the connection to a daemon.
pub trait Connector: Send + Sync + 'static {
    type Client: AppClient;
    fn connect(&self) -> impl Future<Output = Fallible<Arc<Self::Client>>> + Send;

    /// Where and as whom a paired client reaches the daemon over the network, for the Browser
    /// pane's preview tunnels (plan 01a27bad). `None` for a client on otd's own machine, which
    /// loads local pages directly.
    fn tunnel_endpoint(&self) -> Option<ot_client::TunnelEndpoint> {
        None
    }

    /// How each address tried by the last [`connect`](Self::connect) went, stage by stage, with no
    /// token in it (plan 01a2a1cb, R8). Empty for a connector that does not record them.
    fn attempts(&self) -> Vec<ot_client::Attempt> {
        Vec::new()
    }

    /// Try every address once, without keeping the connection, for Settings › Paired devices' Test
    /// connection.
    fn test_connection(&self) -> impl Future<Output = Vec<ot_client::Attempt>> + Send {
        async { Vec::new() }
    }

    /// The kind of route the current connection runs over (LAN, Tailscale, …); `None` for a
    /// daemon on this machine (plan 01a2a1cb, R7).
    fn route(&self) -> Option<ot_client::route::RouteKind> {
        None
    }

    /// While on a route that is not the best, probe the better ones: a new connection when one
    /// answers within [`ot_client::route::FAILBACK_FACTOR`] times the current route's time, or
    /// better. The caller moves its subscriptions to it the way a reconnect does.
    fn failback(&self) -> impl Future<Output = Option<Arc<Self::Client>>> + Send {
        async { None }
    }
}

fn failure(err: ot_client::ClientError) -> ClientFailure {
    failure_of(&err)
}

/// The refusal otd sends for a `since` older than the events it keeps, mapped as any call error
/// is: the in-memory fake raises it through here so it cannot drift from the real mapping.
pub(crate) fn cursor_too_old_failure() -> ClientFailure {
    let refusal = ot_api::ApiError::EventCursorTooOld(
        "that event cursor is older than the daemon keeps".to_owned(),
    );
    failure_of(&ot_client::ClientError::Call(refusal.into()))
}

/// What a screen says of [`FailureKind::TimedOut`]. The call may have been carried out.
const TIMED_OUT: &str = "OpenThrottle took too long to answer. It may still be working on it.";

/// What a failed call means to a screen.
pub(crate) fn failure_of(err: &ot_client::ClientError) -> ClientFailure {
    use ot_client::ClientError;
    match err {
        ClientError::Call(call) => {
            if let Some(field) = FieldError::from_error(call) {
                return ClientFailure::field(field);
            }
            let message = ot_client::refusal_text(call);
            if let Some(conflict) = Conflict::from_error(call) {
                return ClientFailure::conflict(conflict);
            }
            let kind = match call.code() {
                codes::NOT_FOUND => FailureKind::NotFound,
                codes::FORBIDDEN => FailureKind::Forbidden,
                codes::EVENT_CURSOR_TOO_OLD => FailureKind::CursorTooOld,
                codes::INVALID => FailureKind::Invalid,
                codes::METHOD_NOT_FOUND => FailureKind::MethodNotFound,
                _ => FailureKind::Other,
            };
            ClientFailure::new(kind, message)
        }
        ClientError::ParseError(err) => ClientFailure::new(FailureKind::Other, err.to_string()),
        ClientError::RequestTimeout => ClientFailure::new(FailureKind::TimedOut, TIMED_OUT),
        other => ClientFailure::unreachable(other.to_string()),
    }
}

/// The linked machine `name`, connected.
async fn linked_machine(
    client: &ot_client::Client,
    name: &str,
) -> Fallible<(String, ot_client::Client)> {
    crate::pull_request_route::connect(client, Some(name))
        .await
        .pop()
        .ok_or_else(|| ClientFailure::unreachable(format!("{name} did not answer")))
}

/// The normalized remote of a repository on this machine, which names it on another one.
async fn remote_of(client: &ot_client::Client, repository_id: RepositoryId) -> Fallible<String> {
    AppClient::repository_list(client, true)
        .await?
        .into_iter()
        .find(|repository| repository.id == repository_id)
        .and_then(|repository| repository.remote_url)
        .ok_or_else(|| {
            ClientFailure::new(
                FailureKind::Invalid,
                "This repository has no remote, so no other machine can share its pull requests",
            )
        })
}

/// The repository or project a scope names, as the calls that take either want them.
const fn scope_ids(scope: SettingsScope) -> (Option<RepositoryId>, Option<ProjectId>) {
    match scope {
        SettingsScope::Global => (None, None),
        SettingsScope::Project(id) => (None, Some(id)),
        SettingsScope::Repository(id) => (Some(id), None),
    }
}

impl AppClient for ot_client::Client {
    async fn ping(&self) -> Fallible<()> {
        OtApiClient::ping(self).await.map(|_| ()).map_err(failure)
    }

    #[allow(clippy::too_many_arguments)]
    async fn plan_page(
        &self,
        after: Option<Cursor>,
        limit: Option<u32>,
        statuses: Option<Vec<WorkStatus>>,
        project_id: Option<ProjectId>,
        title: Option<String>,
        sort: Option<PlanSort>,
        no_project: bool,
        repository_id: Option<RepositoryId>,
    ) -> Fallible<PlanPage> {
        OtApiClient::plan_page(
            self,
            after,
            limit,
            statuses,
            project_id,
            title,
            sort,
            no_project.then_some(true),
            repository_id,
        )
        .await
        .map_err(failure)
    }

    async fn plan_get(&self, id: PlanId) -> Fallible<Option<Plan>> {
        OtApiClient::plan_get(self, id).await.map_err(failure)
    }

    async fn resolve_items(&self, ids: Vec<Uuid>) -> Fallible<Vec<ResolvedItem>> {
        OtApiClient::item_resolve(self, ids).await.map_err(failure)
    }

    async fn plan_create(&self, plan: NewPlan) -> Fallible<Plan> {
        OtApiClient::plan_create(self, plan).await.map_err(failure)
    }

    async fn plan_delete(&self, id: PlanId) -> Fallible<()> {
        OtApiClient::plan_delete(self, id).await.map_err(failure)
    }

    async fn plan_link_issue(
        &self,
        plan_id: PlanId,
        reference: String,
    ) -> Fallible<Vec<PlanIssueLink>> {
        OtApiClient::plan_link_issue(self, plan_id, reference)
            .await
            .map_err(failure)
    }

    async fn plan_unlink_issue(
        &self,
        plan_id: PlanId,
        repository_id: RepositoryId,
        key: String,
    ) -> Fallible<Vec<PlanIssueLink>> {
        OtApiClient::plan_unlink_issue(self, plan_id, repository_id, key)
            .await
            .map_err(failure)
    }

    async fn plan_issue_links(&self, plan_id: PlanId) -> Fallible<Vec<PlanIssueLink>> {
        OtApiClient::plan_issue_links(self, plan_id)
            .await
            .map_err(failure)
    }

    async fn plan_update(&self, id: PlanId, patch: PlanPatch) -> Fallible<Plan> {
        OtApiClient::plan_update(self, id, patch)
            .await
            .map_err(failure)
    }

    async fn task_list_by_plan(&self, plan_id: PlanId) -> Fallible<Vec<Task>> {
        OtApiClient::task_list_by_plan(self, plan_id)
            .await
            .map_err(failure)
    }

    async fn project_list(&self, include_archived: bool) -> Fallible<Vec<ProjectSummary>> {
        OtApiClient::project_list(self, Some(include_archived))
            .await
            .map_err(failure)
    }

    async fn project_set_pinned(&self, id: ProjectId, pinned: bool) -> Fallible<ProjectSummary> {
        if pinned {
            OtApiClient::project_pin(self, id).await
        } else {
            OtApiClient::project_unpin(self, id).await
        }
        .map_err(failure)
    }

    async fn project_set_archived(
        &self,
        id: ProjectId,
        archived: bool,
    ) -> Fallible<ProjectSummary> {
        if archived {
            OtApiClient::project_archive(self, id).await
        } else {
            OtApiClient::project_unarchive(self, id).await
        }
        .map_err(failure)
    }

    async fn project_create(&self, project: NewProject) -> Fallible<ProjectSummary> {
        OtApiClient::project_create(self, project)
            .await
            .map_err(failure)
    }

    async fn project_update(&self, id: ProjectId, patch: ProjectPatch) -> Fallible<ProjectSummary> {
        OtApiClient::project_update(self, id, patch)
            .await
            .map_err(failure)
    }

    async fn project_delete(&self, id: ProjectId) -> Fallible<()> {
        OtApiClient::project_delete(self, id).await.map_err(failure)
    }

    async fn project_link_repository(
        &self,
        project_id: ProjectId,
        repository_id: RepositoryId,
    ) -> Fallible<ProjectSummary> {
        OtApiClient::project_link_repository(self, project_id, repository_id)
            .await
            .map_err(failure)
    }

    async fn project_unlink_repository(
        &self,
        project_id: ProjectId,
        repository_id: RepositoryId,
    ) -> Fallible<ProjectSummary> {
        OtApiClient::project_unlink_repository(self, project_id, repository_id)
            .await
            .map_err(failure)
    }

    async fn project_set_avatar(
        &self,
        id: ProjectId,
        mime: AvatarMime,
        data: Vec<u8>,
    ) -> Fallible<ProjectSummary> {
        OtApiClient::project_set_avatar(self, id, mime.as_str().to_owned(), Base64Bytes(data))
            .await
            .map_err(failure)
    }

    async fn project_clear_avatar(&self, id: ProjectId) -> Fallible<()> {
        OtApiClient::project_clear_avatar(self, id)
            .await
            .map_err(failure)
    }

    async fn project_avatar(&self, id: ProjectId) -> Fallible<Option<ProjectAvatar>> {
        OtApiClient::project_avatar(self, id).await.map_err(failure)
    }

    async fn repository_list(&self, include_archived: bool) -> Fallible<Vec<Repository>> {
        OtApiClient::repository_list(self, Some(include_archived))
            .await
            .map_err(failure)
    }

    async fn repository_activity(&self) -> Fallible<Vec<ot_client::RepositoryActivity>> {
        OtApiClient::repository_activity(self)
            .await
            .map_err(failure)
    }

    async fn repository_pull_status(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<ot_client::RepositoryPullStatus> {
        OtApiClient::repository_pull_status(self, repository_id)
            .await
            .map_err(failure)
    }

    async fn repository_pull_now(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<ot_client::RepositoryPullStatus> {
        OtApiClient::repository_pull_now(self, repository_id)
            .await
            .map_err(failure)
    }

    async fn repository_skills(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<ot_client::RepositorySkills> {
        OtApiClient::repository_skills(self, repository_id)
            .await
            .map_err(failure)
    }

    async fn repository_read_skill(
        &self,
        repository_id: RepositoryId,
        skill_path: String,
        file: Option<String>,
    ) -> Fallible<ot_client::SkillFolder> {
        OtApiClient::repository_read_skill(self, repository_id, skill_path, file)
            .await
            .map_err(failure)
    }

    async fn repository_update(
        &self,
        id: RepositoryId,
        patch: RepositoryPatch,
    ) -> Fallible<Repository> {
        OtApiClient::repository_update(self, id, patch)
            .await
            .map_err(failure)
    }

    async fn repository_archive(&self, id: RepositoryId) -> Fallible<Repository> {
        OtApiClient::repository_archive(self, id)
            .await
            .map_err(failure)
    }

    async fn repository_unarchive(&self, id: RepositoryId) -> Fallible<Repository> {
        OtApiClient::repository_unarchive(self, id)
            .await
            .map_err(failure)
    }

    async fn repository_delete(&self, id: RepositoryId) -> Fallible<()> {
        OtApiClient::repository_delete(self, id)
            .await
            .map_err(failure)
    }

    async fn repository_add_folder(&self, path: String, initialise: bool) -> Fallible<AddedFolder> {
        OtApiClient::repository_add_folder(self, path, initialise.then_some(true))
            .await
            .map_err(failure)
    }

    async fn repository_clone(
        &self,
        source: CloneSource,
        destination: Option<String>,
    ) -> Fallible<CloneStart> {
        let (url, kind, host, owner, name) = match source {
            CloneSource::Url(url) => (Some(url), None, None, None, None),
            CloneSource::Forge {
                kind,
                host,
                owner,
                name,
            } => (None, Some(kind), host, Some(owner), Some(name)),
        };
        OtApiClient::repository_clone(self, url, kind, host, owner, name, destination)
            .await
            .map_err(failure)
    }

    async fn repository_clone_status(&self, job_id: JobId) -> Fallible<CloneStatus> {
        OtApiClient::repository_clone_status(self, job_id)
            .await
            .map_err(failure)
    }

    async fn repository_clone_cancel(&self, job_id: JobId) -> Fallible<CloneStatus> {
        OtApiClient::repository_clone_cancel(self, job_id)
            .await
            .map_err(failure)
    }

    async fn subscribe_clone(&self, job_id: JobId) -> Fallible<CloneStream> {
        let mut events = OtApiClient::repository_subscribe_clone(self, job_id)
            .await
            .map_err(failure)?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(event)) = events.next().await {
                if tx.send(event).is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }

    async fn repository_create(
        &self,
        name: String,
        destination: Option<String>,
        remote: Option<NewProjectRemote>,
    ) -> Fallible<CreatedRepository> {
        OtApiClient::repository_create(self, name, destination, remote)
            .await
            .map_err(failure)
    }

    async fn repository_publish(
        &self,
        repository_id: RepositoryId,
        target: PublishTarget,
    ) -> Fallible<PublishedRepository> {
        OtApiClient::repository_publish(
            self,
            repository_id,
            target.kind,
            target.host,
            target.owner,
            target.name,
            target.private,
        )
        .await
        .map_err(failure)
    }

    async fn list_remote_repositories(
        &self,
        kind: ForgeKind,
        host: Option<String>,
        owner: Option<String>,
        query: Option<String>,
    ) -> Fallible<Vec<RemoteRepository>> {
        OtApiClient::source_control_list_remote_repositories(self, kind, host, owner, query)
            .await
            .map_err(failure)
    }

    async fn list_owners(
        &self,
        kind: ForgeKind,
        host: Option<String>,
    ) -> Fallible<Vec<RemoteOwner>> {
        OtApiClient::source_control_list_owners(self, kind, host)
            .await
            .map_err(failure)
    }

    async fn list_directories(&self, path: Option<String>) -> Fallible<DirectoryListing> {
        OtApiClient::fs_list_directories(self, path)
            .await
            .map_err(failure)
    }

    async fn search_files(&self, params: FileSearchParams) -> Fallible<FileSearchResult> {
        OtApiClient::files_search(self, params)
            .await
            .map_err(failure)
    }

    async fn linked_threads(&self) -> Vec<LinkedThreads> {
        linked::threads(self).await
    }

    async fn skills_available(
        &self,
        checkout_ids: Vec<CheckoutId>,
        driver: String,
    ) -> Fallible<Vec<SkillEntry>> {
        OtApiClient::skills_available(self, checkout_ids, driver)
            .await
            .map_err(failure)
    }

    async fn commands_available(
        &self,
        checkout_ids: Vec<CheckoutId>,
        driver: String,
    ) -> Fallible<Vec<AgentCommand>> {
        OtApiClient::commands_available(self, checkout_ids, driver)
            .await
            .map_err(failure)
    }

    async fn skills_read(
        &self,
        checkout_ids: Vec<CheckoutId>,
        driver: String,
        slug: String,
    ) -> Fallible<String> {
        OtApiClient::skills_read(self, checkout_ids, driver, slug)
            .await
            .map_err(failure)
    }

    async fn checkout_list(&self, repository_id: Option<RepositoryId>) -> Fallible<Vec<Checkout>> {
        OtApiClient::checkout_list(self, repository_id)
            .await
            .map_err(failure)
    }

    async fn checkout_make_primary(&self, id: CheckoutId) -> Fallible<Checkout> {
        OtApiClient::checkout_make_primary(self, id)
            .await
            .map_err(failure)
    }

    async fn run_list(&self, plan_id: PlanId) -> Fallible<Vec<PlanRun>> {
        OtApiClient::run_list(self, plan_id).await.map_err(failure)
    }

    async fn run_get(&self, id: RunId) -> Fallible<Option<PlanRun>> {
        OtApiClient::run_get(self, id).await.map_err(failure)
    }

    async fn run_start(
        &self,
        plan_id: PlanId,
        model: Option<String>,
        driver: Option<String>,
    ) -> Fallible<PlanRun> {
        OtApiClient::run_start(self, plan_id, model, None, driver)
            .await
            .map_err(failure)
    }

    async fn run_request_cancel(&self, id: RunId) -> Fallible<PlanRun> {
        OtApiClient::run_request_cancel(self, id)
            .await
            .map_err(failure)
    }

    async fn run_settle(
        &self,
        id: RunId,
        status: RunStatus,
        reason: Option<String>,
    ) -> Fallible<PlanRun> {
        OtApiClient::run_settle(self, id, status, None, None, reason)
            .await
            .map(|settled| settled.run)
            .map_err(failure)
    }

    async fn run_mark_recovered(&self, id: RunId, pr_number: i64) -> Fallible<RunSettled> {
        OtApiClient::run_settle(self, id, RunStatus::Completed, None, Some(pr_number), None)
            .await
            .map_err(failure)
    }

    async fn output_list(
        &self,
        plan_id: PlanId,
        after: Option<i64>,
        limit: i64,
    ) -> Fallible<Vec<OutputChunk>> {
        OtApiClient::output_list(self, plan_id, after, None::<TaskId>, Some(limit))
            .await
            .map_err(failure)
    }

    async fn task_screenshots(&self, task_id: TaskId) -> Fallible<Vec<WorkArtifact>> {
        let artifacts = OtApiClient::ledger_list_for_task(self, task_id)
            .await
            .map_err(failure)?;
        Ok(artifacts
            .into_iter()
            .filter(|artifact| artifact.kind == ArtifactKind::Screenshot)
            .collect())
    }

    async fn screenshot_get(&self, id: ArtifactId) -> Fallible<ScreenshotData> {
        OtApiClient::ledger_screenshot(self, id)
            .await
            .map_err(failure)
    }

    async fn task_output_list(
        &self,
        plan_id: PlanId,
        task_id: TaskId,
        limit: i64,
    ) -> Fallible<Vec<OutputChunk>> {
        OtApiClient::output_list(self, plan_id, None, Some(task_id), Some(limit))
            .await
            .map_err(failure)
    }

    async fn message_list(&self, plan_id: PlanId) -> Fallible<Vec<PlanMessage>> {
        OtApiClient::message_list(self, plan_id, None)
            .await
            .map_err(failure)
    }

    async fn task_changes(
        &self,
        id: TaskId,
        sha: Option<String>,
        ignore_whitespace: bool,
    ) -> Fallible<TaskChanges> {
        OtApiClient::task_changes(self, id, sha, Some(ignore_whitespace))
            .await
            .map_err(failure)
    }

    async fn task_review_get(&self, id: TaskId) -> Fallible<TaskReview> {
        OtApiClient::task_review_get(self, id)
            .await
            .map_err(failure)
    }

    async fn task_review_add_comment(
        &self,
        id: TaskId,
        comment: NewTaskReviewComment,
    ) -> Fallible<TaskReviewComment> {
        OtApiClient::task_review_add_comment(self, id, comment)
            .await
            .map_err(failure)
    }

    async fn task_review_update_comment(
        &self,
        id: TaskReviewCommentId,
        body: String,
    ) -> Fallible<TaskReviewComment> {
        OtApiClient::task_review_update_comment(self, id, body)
            .await
            .map_err(failure)
    }

    async fn task_review_send(&self, id: TaskId) -> Fallible<TaskReviewRound> {
        OtApiClient::task_review_send(self, id)
            .await
            .map_err(failure)
    }

    async fn task_review_approve(&self, id: TaskId) -> Fallible<Task> {
        OtApiClient::task_review_approve(self, id)
            .await
            .map_err(failure)
    }

    async fn task_review_delete_comment(&self, id: TaskReviewCommentId) -> Fallible<()> {
        OtApiClient::task_review_delete_comment(self, id)
            .await
            .map_err(failure)
    }

    async fn task_set_status(&self, id: TaskId, status: WorkStatus) -> Fallible<Task> {
        OtApiClient::task_update(self, id, TaskPatch::status(status))
            .await
            .map_err(failure)
    }

    async fn search_query(
        &self,
        query: String,
        wait_for_model: bool,
        include_archived: bool,
    ) -> Fallible<SearchResults> {
        OtApiClient::search_query(
            self,
            query,
            None,
            None,
            Some(wait_for_model),
            Some(include_archived),
        )
        .await
        .map_err(failure)
    }

    async fn search_chats(
        &self,
        query: String,
        wait_for_model: bool,
        include_archived: bool,
    ) -> Fallible<SearchResults> {
        OtApiClient::search_query(
            self,
            query,
            Some(50),
            Some(vec![SearchSource::Chat]),
            Some(wait_for_model),
            Some(include_archived),
        )
        .await
        .map_err(failure)
    }

    async fn resolve_ids(&self, query: String, limit: Option<u32>) -> Fallible<Vec<IdMatch>> {
        OtApiClient::id_resolve(self, query, limit)
            .await
            .map_err(failure)
    }

    async fn device_list(&self) -> Fallible<Vec<Device>> {
        OtApiClient::device_list(self).await.map_err(failure)
    }

    async fn pairing_begin(&self, preset: DevicePreset) -> Fallible<PairingInvite> {
        OtApiClient::pairing_begin(self, Some(preset.scopes()))
            .await
            .map_err(failure)
    }

    async fn device_set_access(&self, id: DeviceId, preset: DevicePreset) -> Fallible<Device> {
        OtApiClient::device_set_scopes(self, id, preset.scopes())
            .await
            .map_err(failure)
    }

    async fn device_revoke(&self, id: DeviceId) -> Fallible<()> {
        OtApiClient::device_revoke(self, id).await.map_err(failure)
    }

    async fn access_requests(&self) -> Fallible<Vec<ot_client::AccessRequest>> {
        OtApiClient::pairing_requests(self).await.map_err(failure)
    }

    async fn access_approve(&self, code: String, preset: DevicePreset) -> Fallible<Device> {
        OtApiClient::pairing_approve(self, code, Some(preset.scopes()))
            .await
            .map_err(failure)
    }

    async fn access_deny(&self, id: String) -> Fallible<()> {
        OtApiClient::pairing_deny(self, id).await.map_err(failure)
    }

    async fn machine_offers(&self) -> Fallible<Vec<ot_client::MachineOffer>> {
        OtApiClient::machines_offers(self).await.map_err(failure)
    }

    async fn machine_accept_offers(
        &self,
        names: Vec<String>,
    ) -> Fallible<Vec<ot_client::OfferResult>> {
        OtApiClient::machines_accept_offers(self, names)
            .await
            .map_err(failure)
    }

    async fn machine_decline_offers(&self, names: Vec<String>) -> Fallible<()> {
        OtApiClient::machines_decline_offers(self, names)
            .await
            .map_err(failure)
    }

    async fn machines(&self) -> Fallible<Vec<ot_client::LinkedMachine>> {
        OtApiClient::machines_list(self).await.map_err(failure)
    }

    async fn machine_links(&self) -> Fallible<Vec<ot_client::PendingLink>> {
        OtApiClient::machines_pending(self).await.map_err(failure)
    }

    async fn machine_link(
        &self,
        target: String,
        name: Option<String>,
    ) -> Fallible<ot_client::LinkedMachine> {
        OtApiClient::machines_link(self, target, name)
            .await
            .map_err(failure)
    }

    async fn machine_request_link(
        &self,
        address: String,
        name: Option<String>,
    ) -> Fallible<ot_client::PendingLink> {
        OtApiClient::machines_request_link(self, address, name)
            .await
            .map_err(failure)
    }

    async fn machine_cancel_link(&self, id: String) -> Fallible<()> {
        OtApiClient::machines_cancel_link(self, id)
            .await
            .map_err(failure)
    }

    async fn machine_rename(
        &self,
        name: String,
        new_name: String,
    ) -> Fallible<ot_client::LinkedMachine> {
        OtApiClient::machines_rename(self, name, new_name)
            .await
            .map_err(failure)
    }

    async fn machine_unlink(&self, name: String) -> Fallible<bool> {
        OtApiClient::machines_unlink(self, name)
            .await
            .map_err(failure)
    }

    async fn ssh_aliases(&self) -> Fallible<Vec<String>> {
        OtApiClient::machines_ssh_aliases(self)
            .await
            .map_err(failure)
    }

    async fn ssh_test(&self, target: String) -> Fallible<ot_client::SshTest> {
        OtApiClient::machines_test_ssh(self, target)
            .await
            .map_err(failure)
    }

    async fn ssh_login(&self, target: String) -> Fallible<TerminalSummary> {
        OtApiClient::machines_ssh_login(self, target)
            .await
            .map_err(failure)
    }

    async fn ssh_add(
        &self,
        target: String,
        name: Option<String>,
    ) -> Fallible<ot_client::LinkedMachine> {
        OtApiClient::machines_add_ssh(self, target, name)
            .await
            .map_err(failure)
    }

    async fn environment_get(&self) -> Fallible<ot_client::Environment> {
        OtApiClient::environment_get(self).await.map_err(failure)
    }

    async fn environment_rename(&self, name: Option<String>) -> Fallible<ot_client::Environment> {
        OtApiClient::environment_rename(self, name)
            .await
            .map_err(failure)
    }

    async fn device_rename(&self, id: DeviceId, name: String) -> Fallible<Device> {
        OtApiClient::device_rename(self, id, name)
            .await
            .map_err(failure)
    }

    async fn phone_access(&self) -> Fallible<PhoneAccess> {
        OtApiClient::phone_access_get(self).await.map_err(failure)
    }

    async fn relay_access(&self) -> Fallible<ot_client::RelayAccess> {
        OtApiClient::relay_get(self).await.map_err(failure)
    }

    async fn set_relay(&self, update: ot_client::RelayUpdate) -> Fallible<ot_client::RelayAccess> {
        OtApiClient::relay_set(self, update).await.map_err(failure)
    }

    async fn model_status(&self) -> Fallible<ModelStatus> {
        OtApiClient::model_status(self).await.map_err(failure)
    }

    async fn model_fetch(&self) -> Fallible<ModelFetchStart> {
        OtApiClient::model_fetch(self).await.map_err(failure)
    }

    async fn model_fetch_cancel(&self) -> Fallible<ModelStatus> {
        OtApiClient::model_fetch_cancel(self).await.map_err(failure)
    }

    async fn subscribe_model_fetch(&self) -> Fallible<ModelFetchStream> {
        let mut events = OtApiClient::model_subscribe_fetch(self)
            .await
            .map_err(failure)?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(event)) = events.next().await {
                // otd stops sending after these without closing the subscription: end it here,
                // so the stream's end reaches the app.
                let last = match &event {
                    ModelFetchEvent::Snapshot { status } => !status.fetching,
                    ModelFetchEvent::Progress { .. } => false,
                    ModelFetchEvent::Finished
                    | ModelFetchEvent::Failed { .. }
                    | ModelFetchEvent::Cancelled => true,
                };
                if tx.send(event).is_err() || last {
                    break;
                }
            }
        });
        Ok(rx)
    }

    async fn set_phone_access(&self, update: PhoneAccessUpdate) -> Fallible<PhoneAccess> {
        OtApiClient::phone_access_set(self, update)
            .await
            .map_err(failure)
    }

    async fn textgen(&self) -> Fallible<ot_client::TextGenState> {
        OtApiClient::textgen_get(self).await.map_err(failure)
    }

    async fn set_textgen(
        &self,
        update: ot_client::TextGenUpdate,
    ) -> Fallible<ot_client::TextGenState> {
        OtApiClient::textgen_set(self, update)
            .await
            .map_err(failure)
    }

    async fn test_textgen(
        &self,
        config: ot_client::TextGenConfig,
    ) -> Fallible<ot_client::TextGenTest> {
        OtApiClient::textgen_test(self, Some(config))
            .await
            .map_err(failure)
    }

    async fn agent_models(&self) -> Fallible<Vec<ot_client::domain::AgentModels>> {
        OtApiClient::agent_models_list(self).await.map_err(failure)
    }

    async fn save_agent_model(
        &self,
        driver: String,
        id: String,
        name: Option<String>,
        context_window: Option<u64>,
    ) -> Fallible<Vec<ot_client::domain::AgentModels>> {
        OtApiClient::agent_models_save(self, driver, id, name, context_window)
            .await
            .map_err(failure)
    }

    async fn remove_agent_model(
        &self,
        driver: String,
        id: String,
    ) -> Fallible<Vec<ot_client::domain::AgentModels>> {
        OtApiClient::agent_models_remove(self, driver, id)
            .await
            .map_err(failure)
    }

    async fn local_models(&self) -> Fallible<ot_client::LocalEndpointState> {
        OtApiClient::local_models_get(self).await.map_err(failure)
    }

    async fn set_local_models(
        &self,
        update: ot_client::LocalEndpointUpdate,
    ) -> Fallible<ot_client::LocalEndpointState> {
        OtApiClient::local_models_set(self, update)
            .await
            .map_err(failure)
    }

    async fn test_local_models(
        &self,
        config: ot_client::LocalEndpointConfig,
    ) -> Fallible<ot_client::LocalModelsTest> {
        OtApiClient::local_models_test(self, Some(config))
            .await
            .map_err(failure)
    }

    async fn browser_status(&self) -> Fallible<ot_client::BrowserStatus> {
        OtApiClient::browser_status(self, None)
            .await
            .map_err(failure)
    }

    async fn browser_profile_status(
        &self,
        id: BrowserProfileId,
    ) -> Fallible<ot_client::BrowserStatus> {
        OtApiClient::browser_status(self, Some(id))
            .await
            .map_err(failure)
    }

    async fn open_browser(
        &self,
        profile: Option<BrowserProfileId>,
    ) -> Fallible<ot_client::BrowserOpened> {
        OtApiClient::browser_open(self, profile)
            .await
            .map_err(failure)
    }

    async fn clear_browser_profile(
        &self,
        profile: Option<BrowserProfileId>,
    ) -> Fallible<ot_client::BrowserStatus> {
        OtApiClient::browser_clear_profile(self, profile)
            .await
            .map_err(failure)
    }

    async fn browser_profiles(&self) -> Fallible<Vec<ot_client::BrowserProfile>> {
        OtApiClient::browser_profiles_list(self)
            .await
            .map_err(failure)
    }

    async fn change_browser_profile(
        &self,
        change: BrowserProfileChange,
    ) -> Fallible<Vec<ot_client::BrowserProfile>> {
        match change {
            BrowserProfileChange::Create { name } => OtApiClient::browser_profiles_create(
                self,
                ot_client::NewBrowserProfile { name, folder: None },
            )
            .await
            .map(drop),
            BrowserProfileChange::Rename { id, name } => {
                OtApiClient::browser_profiles_rename(self, id, name)
                    .await
                    .map(drop)
            }
            BrowserProfileChange::SetDefault { id } => {
                OtApiClient::browser_profiles_set_default(self, id)
                    .await
                    .map(drop)
            }
            BrowserProfileChange::Delete { id } => {
                return OtApiClient::browser_profiles_delete(self, id)
                    .await
                    .map_err(failure);
            }
        }
        .map_err(failure)?;
        OtApiClient::browser_profiles_list(self)
            .await
            .map_err(failure)
    }

    async fn session_import_scan(&self) -> Fallible<ot_client::SessionImportScan> {
        OtApiClient::session_import_scan(self)
            .await
            .map_err(failure)
    }

    async fn session_import_start(
        &self,
        request: ot_client::SessionImportRequest,
    ) -> Fallible<ot_client::SessionImportProgress> {
        OtApiClient::session_import_start(self, request)
            .await
            .map_err(failure)
    }

    async fn session_import_progress(&self) -> Fallible<ot_client::SessionImportProgress> {
        OtApiClient::session_import_progress(self)
            .await
            .map_err(failure)
    }

    async fn session_import_cancel(&self) -> Fallible<ot_client::SessionImportProgress> {
        OtApiClient::session_import_cancel(self)
            .await
            .map_err(failure)
    }

    async fn session_import_dismiss_card(&self) -> Fallible<()> {
        OtApiClient::session_import_dismiss_card(self)
            .await
            .map_err(failure)
    }

    async fn browser_import_sources(&self) -> Fallible<Vec<ot_client::BrowserImportSource>> {
        OtApiClient::browser_import_sources(self)
            .await
            .map_err(failure)
    }

    async fn browser_import_sites(
        &self,
        browser: String,
        profile: String,
    ) -> Fallible<ot_client::BrowserImportSites> {
        OtApiClient::browser_import_sites(self, browser, profile)
            .await
            .map_err(failure)
    }

    async fn browser_import_cookies(
        &self,
        profile: BrowserProfileId,
        browser: String,
        source_profile: String,
        hosts: Vec<String>,
    ) -> Fallible<ot_client::BrowserImported> {
        OtApiClient::browser_import_cookies(self, Some(profile), browser, source_profile, hosts)
            .await
            .map_err(failure)
    }

    async fn create_browser_page(&self) -> Fallible<ChatId> {
        OtApiClient::browser_pages_create(self)
            .await
            .map_err(failure)
    }

    async fn remove_browser_page(&self, page_id: ChatId) -> Fallible<bool> {
        OtApiClient::browser_pages_remove(self, page_id)
            .await
            .map_err(failure)
    }

    async fn subscribe_browser_tabs(&self, chat_id: ChatId) -> Fallible<BrowserTabsStream> {
        let mut items = OtApiClient::browser_tabs_subscribe(self, chat_id)
            .await
            .map_err(failure)?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(item)) = items.next().await {
                if tx.send(item).is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }

    async fn stream_browser_tab(
        &self,
        tab_id: ot_client::domain::BrowserTabId,
        viewport: ot_client::BrowserViewport,
    ) -> Fallible<BrowserTabStreamItems> {
        let mut items = OtApiClient::browser_tabs_stream(self, tab_id, viewport)
            .await
            .map_err(failure)?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(item)) = items.next().await {
                if tx.send(item).is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }

    async fn secrets_status(&self) -> Fallible<ot_client::OnePasswordStatus> {
        OtApiClient::secrets_status(self).await.map_err(failure)
    }

    async fn set_secrets(
        &self,
        update: ot_client::OnePasswordUpdate,
    ) -> Fallible<ot_client::OnePasswordStatus> {
        OtApiClient::secrets_set(self, update)
            .await
            .map_err(failure)
    }

    async fn refresh_secrets(&self) -> Fallible<ot_client::OnePasswordStatus> {
        OtApiClient::secrets_refresh(self).await.map_err(failure)
    }

    async fn check_secret_reference(&self, reference: String) -> Fallible<ot_client::SecretCheck> {
        OtApiClient::secrets_check(self, reference)
            .await
            .map_err(failure)
    }

    async fn devices_status(&self) -> Fallible<ot_client::HostDevicesStatus> {
        OtApiClient::devices_status(self).await.map_err(failure)
    }

    async fn device_sources(&self) -> Fallible<Vec<ot_client::HostDeviceSource>> {
        OtApiClient::devices_sources_list(self)
            .await
            .map_err(failure)
    }

    async fn test_device_source(
        &self,
        target: String,
    ) -> Fallible<Vec<ot_client::HostDeviceSourceCheck>> {
        OtApiClient::devices_sources_test(self, target)
            .await
            .map_err(failure)
    }

    async fn add_device_source(&self, target: String) -> Fallible<ot_client::HostDeviceSource> {
        OtApiClient::devices_sources_add(self, target)
            .await
            .map_err(failure)
    }

    async fn remove_device_source(&self, target: String) -> Fallible<()> {
        OtApiClient::devices_sources_remove(self, target)
            .await
            .map_err(failure)
    }

    async fn device_versions(&self) -> Fallible<Vec<ot_client::HostDeviceVersions>> {
        OtApiClient::devices_versions_check(self)
            .await
            .map_err(failure)
    }

    async fn update_device_helper(
        &self,
        place: crate::devices_settings::DeviceHelperPlace,
    ) -> Fallible<bool> {
        OtApiClient::devices_versions_update(self, place.host, place.helper, place.device_id)
            .await
            .map_err(failure)
    }

    async fn devices(&self) -> Fallible<Vec<ot_client::HostDevice>> {
        OtApiClient::devices_list(self).await.map_err(failure)
    }

    async fn stream_device(
        &self,
        device_id: String,
        size: ot_client::HostDeviceSize,
    ) -> Fallible<DeviceStreamItems> {
        let mut items = OtApiClient::devices_stream(self, device_id, size)
            .await
            .map_err(failure)?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            loop {
                // Letting go of the stream at once stops the device's frames; an unchanged screen
                // sends no item that would show nobody reads them.
                let item = tokio::select! {
                    () = tx.closed() => break,
                    item = items.next() => item,
                };
                let Some(Ok(item)) = item else { break };
                if tx.send(item).is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }

    async fn subscribe_device_tabs(&self, chat_id: ChatId) -> Fallible<DeviceTabsStream> {
        let mut items = OtApiClient::devices_tabs_subscribe(self, chat_id)
            .await
            .map_err(failure)?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(item)) = items.next().await {
                if tx.send(item).is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }

    async fn device_call(&self, call: DeviceCall) -> Fallible<DeviceAnswer> {
        let done = |result: Result<(), _>| result.map(|()| DeviceAnswer::Done);
        match call {
            DeviceCall::Start { device_id } => OtApiClient::devices_start(self, device_id)
                .await
                .map(DeviceAnswer::Device),
            DeviceCall::Attach { device_id } => OtApiClient::devices_attach(self, device_id)
                .await
                .map(DeviceAnswer::Device),
            DeviceCall::Stop { device_id } => {
                done(OtApiClient::devices_stop(self, device_id).await)
            }
            DeviceCall::Input { device_id, input } => {
                done(OtApiClient::devices_input(self, device_id, input).await)
            }
            DeviceCall::Button { device_id, button } => {
                done(OtApiClient::devices_button(self, device_id, button).await)
            }
            DeviceCall::Rotate {
                device_id,
                rotation,
            } => done(OtApiClient::devices_rotate(self, device_id, rotation).await),
            DeviceCall::Fold { device_id, folded } => {
                done(OtApiClient::devices_fold(self, device_id, folded).await)
            }
            DeviceCall::Controls { device_id } => OtApiClient::devices_controls(self, device_id)
                .await
                .map(DeviceAnswer::Controls),
            DeviceCall::Change { device_id, change } => {
                done(OtApiClient::devices_change(self, device_id, change).await)
            }
            DeviceCall::Inspect { device_id } => OtApiClient::devices_inspect(self, device_id)
                .await
                .map(DeviceAnswer::Inspection),
            DeviceCall::Screenshot { device_id } => {
                OtApiClient::devices_screenshot(self, device_id)
                    .await
                    .map(DeviceAnswer::Screenshot)
            }
            DeviceCall::Resize { viewer, size } => {
                done(OtApiClient::devices_resize(self, viewer, size).await)
            }
            DeviceCall::OpenTab {
                chat_id,
                device_id,
                name,
                kind,
            } => OtApiClient::devices_tabs_open(self, chat_id, device_id, name, kind)
                .await
                .map(DeviceAnswer::Tabs),
            DeviceCall::CloseTab { chat_id, device_id } => {
                OtApiClient::devices_tabs_close(self, chat_id, device_id)
                    .await
                    .map(DeviceAnswer::Tabs)
            }
            DeviceCall::TakeControl { chat_id, device_id } => {
                OtApiClient::devices_agent_take_control(self, chat_id, device_id)
                    .await
                    .map(DeviceAnswer::Tabs)
            }
            DeviceCall::HandBack { chat_id, device_id } => {
                OtApiClient::devices_agent_hand_back(self, chat_id, device_id)
                    .await
                    .map(DeviceAnswer::Tabs)
            }
            DeviceCall::SelectTab { chat_id, device_id } => {
                OtApiClient::devices_tabs_select(self, chat_id, device_id)
                    .await
                    .map(DeviceAnswer::Tabs)
            }
        }
        .map_err(failure)
    }

    async fn subscribe_agent_tabs(
        &self,
        owner: ot_client::BrowserAgentOwner,
    ) -> Fallible<AgentTabsStream> {
        let mut items = OtApiClient::browser_agent_tabs_subscribe(self, owner)
            .await
            .map_err(failure)?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(item)) = items.next().await {
                if tx.send(item).is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }

    async fn stream_agent_tab(
        &self,
        owner: ot_client::BrowserAgentOwner,
        target_id: String,
        viewport: ot_client::BrowserViewport,
    ) -> Fallible<BrowserTabStreamItems> {
        let mut items = OtApiClient::browser_agent_tabs_stream(self, owner, target_id, viewport)
            .await
            .map_err(failure)?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(item)) = items.next().await {
                if tx.send(item).is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }

    async fn resize_agent_tab(
        &self,
        viewer: u64,
        viewport: ot_client::BrowserViewport,
    ) -> Fallible<()> {
        OtApiClient::browser_agent_tabs_resize(self, viewer, viewport)
            .await
            .map_err(failure)
    }

    async fn agent_tab_call(&self, call: AgentTabCall) -> Fallible<()> {
        match call {
            AgentTabCall::TakeControl { owner, target_id } => {
                OtApiClient::browser_agent_tabs_take_control(self, owner, target_id).await
            }
            AgentTabCall::HandBack { owner, target_id } => {
                OtApiClient::browser_agent_tabs_hand_back(self, owner, target_id).await
            }
            AgentTabCall::Input {
                owner,
                target_id,
                viewport,
                input,
            } => {
                OtApiClient::browser_agent_tabs_input(self, owner, target_id, viewport, input).await
            }
        }
        .map_err(failure)
    }

    async fn browser_tab_call(&self, call: BrowserTabCall) -> Fallible<BrowserTabAnswer> {
        let done = |result: Result<(), _>| result.map(|()| BrowserTabAnswer::Done);
        match call {
            BrowserTabCall::List { chat_id } => OtApiClient::browser_tabs_list(self, chat_id)
                .await
                .map(BrowserTabAnswer::Tabs),
            BrowserTabCall::Open { chat_id, url } => {
                OtApiClient::browser_tabs_open(self, chat_id, url)
                    .await
                    .map(BrowserTabAnswer::Opened)
            }
            BrowserTabCall::Reveal {
                chat_id,
                url,
                reload,
            } => {
                let listed = OtApiClient::browser_tabs_list(self, chat_id)
                    .await
                    .map_err(failure)?;
                match crate::browser_pane::tab_showing(&listed.tabs, &url) {
                    Some(tab_id) => OtApiClient::browser_tabs_select(self, tab_id)
                        .await
                        .map(|tabs| BrowserTabAnswer::Revealed { tabs, reload }),
                    None => OtApiClient::browser_tabs_open(self, chat_id, url)
                        .await
                        .map(BrowserTabAnswer::Opened),
                }
            }
            BrowserTabCall::Close { tab_id } => OtApiClient::browser_tabs_close(self, tab_id)
                .await
                .map(BrowserTabAnswer::Tabs),
            BrowserTabCall::Select { tab_id } => OtApiClient::browser_tabs_select(self, tab_id)
                .await
                .map(BrowserTabAnswer::Tabs),
            BrowserTabCall::Navigate { tab_id, url } => {
                done(OtApiClient::browser_tabs_navigate(self, tab_id, url).await)
            }
            BrowserTabCall::Back { tab_id } => {
                done(OtApiClient::browser_tabs_back(self, tab_id).await)
            }
            BrowserTabCall::Forward { tab_id } => {
                done(OtApiClient::browser_tabs_forward(self, tab_id).await)
            }
            BrowserTabCall::Reload { tab_id } => {
                done(OtApiClient::browser_tabs_reload(self, tab_id).await)
            }
            BrowserTabCall::Stop { tab_id } => {
                done(OtApiClient::browser_tabs_stop(self, tab_id).await)
            }
            BrowserTabCall::Input {
                tab_id,
                viewport,
                input,
            } => done(OtApiClient::browser_tabs_input(self, tab_id, viewport, input).await),
            BrowserTabCall::Resize {
                tab_id,
                viewer,
                viewport,
            } => done(OtApiClient::browser_tabs_resize(self, tab_id, viewer, viewport).await),
            BrowserTabCall::Find {
                tab_id,
                query,
                index,
            } => OtApiClient::browser_tabs_find(self, tab_id, query.clone(), index)
                .await
                .map(|found| BrowserTabAnswer::Found {
                    tab_id,
                    query,
                    found,
                }),
            BrowserTabCall::Capture {
                tab_id,
                viewport,
                x,
                y,
                width,
                height,
            } => OtApiClient::browser_tabs_capture(self, tab_id, viewport, x, y, width, height)
                .await
                .map(|captured| BrowserTabAnswer::Captured { tab_id, captured }),
            BrowserTabCall::RecordStart { tab_id } => {
                OtApiClient::browser_tabs_record_start(self, tab_id)
                    .await
                    .map(|started| BrowserTabAnswer::RecordStarted { tab_id, started })
            }
            BrowserTabCall::RecordStop { tab_id } => {
                OtApiClient::browser_tabs_record_stop(self, tab_id)
                    .await
                    .map(|recording| BrowserTabAnswer::Recorded { tab_id, recording })
            }
            BrowserTabCall::Pick {
                tab_id,
                viewport,
                action,
                x,
                y,
            } => OtApiClient::browser_tabs_pick(self, tab_id, viewport, action, x, y)
                .await
                .map(|picked| BrowserTabAnswer::Picked {
                    tab_id,
                    action,
                    picked,
                }),
        }
        .map_err(failure)
    }

    async fn agent_clients(&self) -> Fallible<Vec<AgentClient>> {
        OtApiClient::agent_client_list(self).await.map_err(failure)
    }

    async fn agent_client_issuer(&self) -> Fallible<Option<String>> {
        OtApiClient::agent_client_issuer(self)
            .await
            .map_err(failure)
    }

    async fn issue_agent_client(
        &self,
        client: ot_client::NewAgentClient,
    ) -> Fallible<ot_client::IssuedAgentClient> {
        OtApiClient::agent_client_issue(self, client)
            .await
            .map_err(failure)
    }

    async fn set_agent_client_tier(
        &self,
        id: AgentClientId,
        tier: AgentTier,
    ) -> Fallible<AgentClient> {
        OtApiClient::agent_client_set_tier(self, id, tier)
            .await
            .map_err(failure)
    }

    async fn renew_agent_client(
        &self,
        id: AgentClientId,
    ) -> Fallible<ot_client::IssuedAgentClient> {
        OtApiClient::agent_client_renew(self, id)
            .await
            .map_err(failure)
    }

    async fn revoke_agent_client(&self, id: AgentClientId) -> Fallible<()> {
        OtApiClient::agent_client_revoke(self, id)
            .await
            .map_err(failure)
    }

    async fn wake_setting(&self) -> Fallible<WakeSetting> {
        OtApiClient::wake_get(self).await.map_err(failure)
    }

    async fn set_wake_setting(&self, update: WakeSettingUpdate) -> Fallible<WakeSetting> {
        OtApiClient::wake_set(self, update).await.map_err(failure)
    }

    async fn keep_awake_setting(&self) -> Fallible<KeepAwakeSetting> {
        OtApiClient::keep_awake_get(self).await.map_err(failure)
    }

    async fn power_status(&self) -> Fallible<PowerStatus> {
        OtApiClient::power_get(self).await.map_err(failure)
    }

    async fn set_keep_awake_setting(
        &self,
        update: KeepAwakeSettingUpdate,
    ) -> Fallible<KeepAwakeSetting> {
        OtApiClient::keep_awake_set(self, update)
            .await
            .map_err(failure)
    }

    async fn permissions(&self) -> Fallible<Vec<PermissionStatus>> {
        OtApiClient::permissions_get(self).await.map_err(failure)
    }

    async fn request_permission(&self, permission: Permission) -> Fallible<PermissionStatus> {
        OtApiClient::permissions_request(self, permission)
            .await
            .map_err(failure)
    }

    async fn worktree_settings(&self, scope: SettingsScope) -> Fallible<WorktreeSettingsState> {
        OtApiClient::settings_worktrees_get(self, scope)
            .await
            .map_err(failure)
    }

    async fn set_worktree_settings(
        &self,
        scope: SettingsScope,
        patch: WorktreeSettingsPatch,
    ) -> Fallible<WorktreeSettingsState> {
        OtApiClient::settings_worktrees_set(self, scope, patch)
            .await
            .map_err(failure)
    }

    async fn reset_worktree_settings(
        &self,
        scope: SettingsScope,
    ) -> Fallible<WorktreeSettingsState> {
        OtApiClient::settings_worktrees_reset(self, scope)
            .await
            .map_err(failure)
    }

    async fn source_control_status(
        &self,
        scope: SettingsScope,
        refresh: bool,
    ) -> Fallible<SourceControlStatus> {
        let (repository_id, project_id) = scope_ids(scope);
        OtApiClient::source_control_status(self, repository_id, project_id, Some(refresh))
            .await
            .map_err(failure)
    }

    async fn settings_overrides(&self) -> Fallible<SettingsOverrides> {
        OtApiClient::settings_overrides(self).await.map_err(failure)
    }

    async fn inspect_setting(
        &self,
        setting: ScopedSetting,
        scope: SettingsScope,
    ) -> Fallible<SettingInspection> {
        OtApiClient::settings_inspect(self, setting, scope)
            .await
            .map_err(failure)
    }

    async fn clear_setting_overrides(&self, setting: ScopedSetting) -> Fallible<u32> {
        OtApiClient::settings_clear_overrides(self, setting)
            .await
            .map_err(failure)
    }

    async fn resolve_repository_setting(
        &self,
        repository_id: RepositoryId,
        key: SettingKey,
    ) -> Fallible<ResolvedSetting> {
        OtApiClient::settings_resolve(self, key, Some(repository_id), None)
            .await
            .map_err(failure)
    }

    async fn get_setting(&self, scope: SettingsScope, key: SettingKey) -> Fallible<SettingEntry> {
        OtApiClient::settings_get(self, scope, key)
            .await
            .map_err(failure)
    }

    async fn login_shell(&self) -> Fallible<Option<String>> {
        OtApiClient::system_info(self)
            .await
            .map(|info| info.login_shell)
            .map_err(failure)
    }

    async fn set_setting(
        &self,
        scope: SettingsScope,
        key: SettingKey,
        value: serde_json::Value,
    ) -> Fallible<SettingEntry> {
        OtApiClient::settings_set(self, scope, key, value)
            .await
            .map_err(failure)
    }

    async fn clear_setting(&self, scope: SettingsScope, key: SettingKey) -> Fallible<SettingEntry> {
        OtApiClient::settings_clear(self, scope, key)
            .await
            .map_err(failure)
    }

    async fn set_forge_credential(
        &self,
        update: ForgeCredentialUpdate,
    ) -> Fallible<ForgeCredentialStatus> {
        OtApiClient::forge_set_credential(self, update)
            .await
            .map_err(failure)
    }

    async fn clear_forge_credential(
        &self,
        kind: ForgeKind,
        host: String,
        repository_id: Option<RepositoryId>,
    ) -> Fallible<ForgeCredentialStatus> {
        OtApiClient::forge_clear_credential(self, kind, host, repository_id)
            .await
            .map_err(failure)
    }

    async fn pull_requests(
        &self,
        repository_id: RepositoryId,
        query: String,
    ) -> Fallible<Vec<RepositoryPullRequest>> {
        OtApiClient::pull_requests_list(self, repository_id, Some(query))
            .await
            .map_err(failure)
    }

    async fn pull_request_search(
        &self,
        filter: PullRequestFilter,
        sort: PullRequestSort,
        order: PullRequestSortOrder,
        cursor: Option<String>,
        refresh: bool,
    ) -> Fallible<PullRequestSearch> {
        OtApiClient::pull_requests_search(
            self,
            Some(filter),
            Some(sort),
            Some(order),
            None,
            cursor,
            refresh.then_some(true),
        )
        .await
        .map_err(failure)
    }

    async fn pull_request_detail(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> Fallible<PullRequestDetail> {
        OtApiClient::pull_requests_get(self, repository_id, number, Some(false))
            .await
            .map_err(failure)
    }

    async fn pull_request_files(
        &self,
        repository_id: RepositoryId,
        number: u64,
        cursor: Option<String>,
    ) -> Fallible<PullRequestFilesPage> {
        match OtApiClient::pull_requests_files(self, repository_id, number, cursor)
            .await
            .map_err(failure)
        {
            // An older otd gives the files with the rest, all at once.
            Err(old) if old.kind == FailureKind::MethodNotFound => {
                let whole = OtApiClient::pull_requests_get(self, repository_id, number, None)
                    .await
                    .map_err(failure)?;
                crate::pull_request_route::files_of(whole)
            }
            read => read,
        }
    }

    async fn pull_request_capabilities(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<PullRequestCapabilities> {
        OtApiClient::pull_requests_capabilities(self, repository_id)
            .await
            .map_err(failure)
    }

    async fn pull_request_ci(
        &self,
        repository_id: RepositoryId,
        number: u64,
        action: ot_client::domain::CiAction,
    ) -> Fallible<ot_client::domain::CiOutcome> {
        OtApiClient::pull_requests_ci(self, repository_id, number, action)
            .await
            .map_err(failure)
    }

    async fn pull_request_revert(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> Fallible<ot_client::domain::RevertedPullRequest> {
        OtApiClient::pull_requests_revert(self, repository_id, number)
            .await
            .map_err(failure)
    }

    async fn pull_request_access(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<ot_client::domain::ForgeAccess> {
        OtApiClient::pull_requests_access(self, repository_id)
            .await
            .map_err(failure)
    }

    async fn linked_pull_request(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> Fallible<Option<crate::pull_request_route::LinkedPullRequest>> {
        let remote = remote_of(self, repository_id).await?;
        let linked = crate::pull_request_route::connect(self, None).await;
        crate::pull_request_route::read_through(&remote, number, &linked).await
    }

    async fn linked_pull_request_files(
        &self,
        machine: String,
        repository_id: RepositoryId,
        number: u64,
        cursor: Option<String>,
    ) -> Fallible<PullRequestFilesPage> {
        let remote = remote_of(self, repository_id).await?;
        let linked = linked_machine(self, &machine).await?;
        crate::pull_request_route::files_through(&remote, number, cursor, &linked).await
    }

    async fn linked_pull_request_write(
        &self,
        machine: String,
        repository_id: RepositoryId,
        number: u64,
        write: PullRequestWrite,
    ) -> Fallible<()> {
        let remote = remote_of(self, repository_id).await?;
        let linked = linked_machine(self, &machine).await?;
        crate::pull_request_route::write_through(&remote, number, write, &linked).await
    }

    async fn pull_request_write(
        &self,
        repository_id: RepositoryId,
        number: u64,
        write: PullRequestWrite,
    ) -> Fallible<()> {
        OtApiClient::pull_requests_write(self, repository_id, number, write)
            .await
            .map_err(failure)
    }

    async fn pull_request_guide(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> Fallible<Option<ot_client::domain::ReviewGuide>> {
        OtApiClient::pull_requests_guide(self, repository_id, number)
            .await
            .map_err(failure)
    }

    async fn generate_pull_request_guide(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> Fallible<ot_client::domain::ReviewGuide> {
        OtApiClient::pull_requests_generate_guide(self, repository_id, number)
            .await
            .map_err(failure)
    }

    async fn pull_request_stack(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> Fallible<Option<ot_client::domain::PullRequestStack>> {
        OtApiClient::pull_requests_stack(self, repository_id, number)
            .await
            .map_err(failure)
    }

    async fn pull_request_stack_action(
        &self,
        repository_id: RepositoryId,
        number: u64,
        action: StackActionKind,
    ) -> Fallible<ot_client::domain::StackActionResult> {
        match action {
            StackActionKind::Merge {
                method,
                strip_credits,
            } => OtApiClient::pull_requests_merge_stack(
                self,
                repository_id,
                number,
                method,
                Some(strip_credits),
            )
            .await
            .map_err(failure),
            StackActionKind::Rebase => {
                OtApiClient::pull_requests_rebase_stack(self, repository_id, number)
                    .await
                    .map_err(failure)
            }
        }
    }

    async fn pull_request_submit_review(
        &self,
        repository_id: RepositoryId,
        number: u64,
        verdict: ReviewVerdict,
        body: Option<String>,
    ) -> Fallible<()> {
        OtApiClient::pull_requests_submit_review(self, repository_id, number, verdict, body)
            .await
            .map_err(failure)
    }

    async fn pull_request_views(&self) -> Fallible<Vec<SavedPullRequestView>> {
        OtApiClient::pull_requests_views(self)
            .await
            .map_err(failure)
    }

    async fn save_pull_request_view(
        &self,
        id: Option<PullRequestViewId>,
        name: String,
        filter: PullRequestFilter,
        sort: PullRequestSort,
        order: PullRequestSortOrder,
    ) -> Fallible<SavedPullRequestView> {
        OtApiClient::pull_requests_save_view(self, id, name, filter, Some(sort), Some(order))
            .await
            .map_err(failure)
    }

    async fn delete_pull_request_view(&self, id: PullRequestViewId) -> Fallible<()> {
        OtApiClient::pull_requests_delete_view(self, id)
            .await
            .map_err(failure)
    }

    async fn reorder_pull_request_views(
        &self,
        ids: Vec<PullRequestViewId>,
    ) -> Fallible<Vec<SavedPullRequestView>> {
        OtApiClient::pull_requests_reorder_views(self, ids)
            .await
            .map_err(failure)
    }

    async fn pull_request_drafts(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> Fallible<Vec<DraftReviewComment>> {
        OtApiClient::pull_requests_drafts(self, repository_id, number)
            .await
            .map_err(failure)
    }

    async fn add_pull_request_draft(
        &self,
        draft: NewDraftReviewComment,
    ) -> Fallible<DraftReviewComment> {
        OtApiClient::pull_requests_add_draft(self, draft)
            .await
            .map_err(failure)
    }

    async fn edit_pull_request_draft(
        &self,
        id: DraftReviewCommentId,
        body: String,
    ) -> Fallible<()> {
        OtApiClient::pull_requests_edit_draft(self, id, body)
            .await
            .map_err(failure)
    }

    async fn delete_pull_request_draft(&self, id: DraftReviewCommentId) -> Fallible<()> {
        OtApiClient::pull_requests_delete_draft(self, id)
            .await
            .map_err(failure)
    }

    async fn pull_request_viewed(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> Fallible<Vec<ViewedFile>> {
        OtApiClient::pull_requests_viewed(self, repository_id, number)
            .await
            .map_err(failure)
    }

    async fn mark_pull_request_viewed(
        &self,
        repository_id: RepositoryId,
        number: u64,
        path: String,
        hash: String,
    ) -> Fallible<ViewedFile> {
        OtApiClient::pull_requests_mark_viewed(self, repository_id, number, path, hash)
            .await
            .map_err(failure)
    }

    async fn unmark_pull_request_viewed(
        &self,
        repository_id: RepositoryId,
        number: u64,
        path: String,
    ) -> Fallible<bool> {
        OtApiClient::pull_requests_unmark_viewed(self, repository_id, number, path)
            .await
            .map_err(failure)
    }

    async fn issues_list(
        &self,
        repository_id: RepositoryId,
        filter: IssueFilter,
    ) -> Fallible<IssueList> {
        OtApiClient::issues_list(self, repository_id, Some(filter))
            .await
            .map_err(failure)
    }

    async fn issues_get(&self, repository_id: RepositoryId, key: String) -> Fallible<Issue> {
        OtApiClient::issues_get(self, repository_id, key)
            .await
            .map_err(failure)
    }

    async fn issues_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        body: String,
    ) -> Fallible<IssueComment> {
        OtApiClient::issues_comment(self, repository_id, key, body)
            .await
            .map_err(failure)
    }

    async fn issues_update(
        &self,
        repository_id: RepositoryId,
        key: String,
        title: Option<String>,
        body: Option<String>,
    ) -> Fallible<Issue> {
        OtApiClient::issues_update(self, repository_id, key, title, body)
            .await
            .map_err(failure)
    }

    async fn issues_update_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        comment_id: String,
        body: String,
    ) -> Fallible<IssueComment> {
        OtApiClient::issues_update_comment(self, repository_id, key, comment_id, body)
            .await
            .map_err(failure)
    }

    async fn issues_delete_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        comment_id: String,
    ) -> Fallible<()> {
        OtApiClient::issues_delete_comment(self, repository_id, key, comment_id)
            .await
            .map_err(failure)
    }

    async fn issues_hide_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        comment_id: String,
        reason: HideReason,
    ) -> Fallible<IssueComment> {
        OtApiClient::issues_hide_comment(self, repository_id, key, comment_id, reason)
            .await
            .map_err(failure)
    }

    async fn issues_unhide_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        comment_id: String,
    ) -> Fallible<IssueComment> {
        OtApiClient::issues_unhide_comment(self, repository_id, key, comment_id)
            .await
            .map_err(failure)
    }

    async fn issues_pin(&self, repository_id: RepositoryId, key: String) -> Fallible<Issue> {
        OtApiClient::issues_pin(self, repository_id, key)
            .await
            .map_err(failure)
    }

    async fn issues_unpin(&self, repository_id: RepositoryId, key: String) -> Fallible<Issue> {
        OtApiClient::issues_unpin(self, repository_id, key)
            .await
            .map_err(failure)
    }

    async fn issues_delete(&self, repository_id: RepositoryId, key: String) -> Fallible<()> {
        OtApiClient::issues_delete(self, repository_id, key)
            .await
            .map_err(failure)
    }

    async fn issues_transitions(
        &self,
        repository_id: RepositoryId,
        key: String,
    ) -> Fallible<Vec<IssueTransition>> {
        OtApiClient::issues_transitions(self, repository_id, key)
            .await
            .map_err(failure)
    }

    async fn issues_transition(
        &self,
        repository_id: RepositoryId,
        key: String,
        transition: String,
        reason: Option<IssueStateReason>,
        duplicate_of: Option<String>,
    ) -> Fallible<IssueSummary> {
        OtApiClient::issues_transition(self, repository_id, key, transition, reason, duplicate_of)
            .await
            .map_err(failure)
    }

    async fn issues_labels(
        &self,
        repository_id: RepositoryId,
        refresh: bool,
    ) -> Fallible<Vec<IssueLabel>> {
        OtApiClient::issues_labels(self, repository_id, Some(refresh))
            .await
            .map_err(failure)
    }

    async fn issues_assignable_users(
        &self,
        repository_id: RepositoryId,
        refresh: bool,
    ) -> Fallible<Vec<IssueUser>> {
        OtApiClient::issues_assignable_users(self, repository_id, Some(refresh))
            .await
            .map_err(failure)
    }

    async fn issues_milestones(
        &self,
        repository_id: RepositoryId,
        refresh: bool,
    ) -> Fallible<Vec<IssueMilestone>> {
        OtApiClient::issues_milestones(self, repository_id, Some(refresh))
            .await
            .map_err(failure)
    }

    async fn issues_types(
        &self,
        repository_id: RepositoryId,
        refresh: bool,
    ) -> Fallible<Vec<IssueType>> {
        OtApiClient::issues_types(self, repository_id, Some(refresh))
            .await
            .map_err(failure)
    }

    async fn issues_priorities(
        &self,
        repository_id: RepositoryId,
        refresh: bool,
    ) -> Fallible<Vec<IssuePriority>> {
        OtApiClient::issues_priorities(self, repository_id, Some(refresh))
            .await
            .map_err(failure)
    }

    async fn issues_set_priority(
        &self,
        repository_id: RepositoryId,
        key: String,
        priority_id: Option<String>,
    ) -> Fallible<Issue> {
        OtApiClient::issues_set_priority(self, repository_id, key, priority_id)
            .await
            .map_err(failure)
    }

    async fn issues_counts(&self, repository_id: RepositoryId) -> Fallible<IssueCounts> {
        OtApiClient::issues_counts(self, repository_id)
            .await
            .map_err(failure)
    }

    async fn issues_linked_work(
        &self,
        repository_id: RepositoryId,
        keys: Vec<String>,
    ) -> Fallible<Vec<LinkedWork>> {
        OtApiClient::issues_linked_work(self, repository_id, keys)
            .await
            .map_err(failure)
    }

    async fn issues_set_assignees(
        &self,
        repository_id: RepositoryId,
        key: String,
        assignees: Vec<String>,
    ) -> Fallible<Issue> {
        OtApiClient::issues_set_assignees(self, repository_id, key, assignees)
            .await
            .map_err(failure)
    }

    async fn issues_set_labels(
        &self,
        repository_id: RepositoryId,
        key: String,
        labels: Vec<String>,
    ) -> Fallible<Issue> {
        OtApiClient::issues_set_labels(self, repository_id, key, labels)
            .await
            .map_err(failure)
    }

    async fn issues_set_type(
        &self,
        repository_id: RepositoryId,
        key: String,
        type_id: Option<String>,
    ) -> Fallible<Issue> {
        OtApiClient::issues_set_type(self, repository_id, key, type_id)
            .await
            .map_err(failure)
    }

    async fn issues_set_milestone(
        &self,
        repository_id: RepositoryId,
        key: String,
        milestone_id: Option<String>,
    ) -> Fallible<Issue> {
        OtApiClient::issues_set_milestone(self, repository_id, key, milestone_id)
            .await
            .map_err(failure)
    }

    async fn agent_feedback(&self) -> Fallible<Vec<ot_client::domain::AgentFeedback>> {
        OtApiClient::agent_feedback_list(self)
            .await
            .map_err(failure)
    }

    async fn agent_feedback_approve(
        &self,
        id: ot_client::domain::AgentFeedbackId,
    ) -> Fallible<ot_client::domain::AgentFeedback> {
        OtApiClient::agent_feedback_approve(self, id)
            .await
            .map_err(failure)
    }

    async fn agent_feedback_decline(
        &self,
        id: ot_client::domain::AgentFeedbackId,
    ) -> Fallible<ot_client::domain::AgentFeedback> {
        OtApiClient::agent_feedback_decline(self, id)
            .await
            .map_err(failure)
    }

    async fn feedback_file(
        &self,
        feedback: ot_client::domain::NewFeedback,
    ) -> Fallible<ot_client::domain::FiledFeedback> {
        OtApiClient::feedback_file(self, feedback)
            .await
            .map_err(failure)
    }

    async fn triage_prepare(
        &self,
        title: String,
        body: String,
        driver: Option<String>,
    ) -> Fallible<ot_client::TriagePrepared> {
        OtApiClient::triage_prepare(self, Some(title), Some(body), driver)
            .await
            .map_err(failure)
    }

    async fn issues_create(
        &self,
        repository_id: RepositoryId,
        issue: NewIssue,
    ) -> Fallible<IssueSummary> {
        OtApiClient::issues_create(self, repository_id, issue, None)
            .await
            .map_err(failure)
    }

    async fn issues_status(&self, scope: SettingsScope) -> Fallible<IssuesStatus> {
        let (repository_id, project_id) = scope_ids(scope);
        OtApiClient::issues_status(self, repository_id, project_id)
            .await
            .map_err(failure)
    }

    async fn issues_set_credential(
        &self,
        update: IssueCredentialUpdate,
    ) -> Fallible<IssueCredentialStatus> {
        OtApiClient::issues_set_credential(self, update)
            .await
            .map_err(failure)
    }

    async fn issues_clear_credential(
        &self,
        kind: IssueTrackerKind,
        site: Option<String>,
        repository_id: Option<RepositoryId>,
    ) -> Fallible<IssueCredentialStatus> {
        OtApiClient::issues_clear_credential(self, kind, site, repository_id)
            .await
            .map_err(failure)
    }

    async fn issues_linear_teams(
        &self,
        repository_id: Option<RepositoryId>,
    ) -> Fallible<Vec<LinearTeam>> {
        OtApiClient::issues_linear_teams(self, repository_id)
            .await
            .map_err(failure)
    }

    async fn issues_jira_projects(&self, scope: SettingsScope) -> Fallible<Vec<JiraProject>> {
        let (repository_id, project_id) = scope_ids(scope);
        OtApiClient::issues_jira_projects(self, repository_id, project_id)
            .await
            .map_err(failure)
    }

    async fn worktree_cleanup_preview(
        &self,
        scope: SettingsScope,
    ) -> Fallible<Vec<WorktreeCleanupEntry>> {
        OtApiClient::worktrees_cleanup_preview(self, scope)
            .await
            .map_err(failure)
    }

    async fn worktree_cleanup_now(
        &self,
        scope: SettingsScope,
    ) -> Fallible<Vec<WorktreeCleanupEntry>> {
        OtApiClient::worktrees_cleanup_now(self, scope)
            .await
            .map_err(failure)
    }

    async fn worktree_cleanup_log(
        &self,
        scope: SettingsScope,
        after: Option<Cursor>,
        limit: Option<u32>,
    ) -> Fallible<Page<WorktreeCleanupEvent>> {
        OtApiClient::worktrees_cleanup_log(self, scope, after, limit)
            .await
            .map_err(failure)
    }

    async fn storage_summary(&self) -> Fallible<ot_client::StorageSummary> {
        OtApiClient::storage_summary(self).await.map_err(failure)
    }

    async fn storage_usage(&self) -> Fallible<ot_client::StorageUsage> {
        OtApiClient::storage_usage(self).await.map_err(failure)
    }

    async fn log_dir(&self) -> Fallible<Option<String>> {
        OtApiClient::system_info(self)
            .await
            .map(|info| info.log_dir)
            .map_err(failure)
    }

    async fn diagnostics_logs(&self, query: ot_client::LogQuery) -> Fallible<ot_client::LogPage> {
        OtApiClient::diagnostics_logs(self, query)
            .await
            .map_err(failure)
    }

    async fn subscribe_diagnostics_logs(
        &self,
        follow: ot_client::LogFollow,
    ) -> Fallible<LogStream> {
        let mut items = OtApiClient::diagnostics_subscribe_logs(self, follow)
            .await
            .map_err(failure)?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    item = items.next() => {
                        let Some(Ok(lines)) = item else { break };
                        if tx.send(lines).is_err() {
                            break;
                        }
                    }
                    // Dropping the receiver unsubscribes at once, not at the next line.
                    () = tx.closed() => break,
                }
            }
        });
        Ok(rx)
    }

    async fn diagnostics_failures(
        &self,
        range: ot_client::TimeRange,
    ) -> Fallible<ot_client::Failures> {
        OtApiClient::diagnostics_failures(self, range)
            .await
            .map_err(failure)
    }

    async fn diagnostics_traces(
        &self,
        range: ot_client::TimeRange,
    ) -> Fallible<ot_client::TraceReport> {
        OtApiClient::diagnostics_traces(self, range)
            .await
            .map_err(failure)
    }

    async fn diagnostics_history(
        &self,
        range: ot_client::TimeRange,
    ) -> Fallible<ot_client::ResourceHistory> {
        OtApiClient::diagnostics_history(self, range)
            .await
            .map_err(failure)
    }

    async fn diagnostics_processes(&self) -> Fallible<ot_client::ProcessList> {
        OtApiClient::diagnostics_processes(self)
            .await
            .map_err(failure)
    }

    async fn diagnostics_stop_process(&self, pid: u32, started_at_ms: u64) -> Fallible<()> {
        OtApiClient::diagnostics_stop_process(self, pid, started_at_ms)
            .await
            .map_err(failure)
    }

    async fn diagnostics_export_state(&self) -> Fallible<ot_client::TraceExportState> {
        OtApiClient::diagnostics_export_state(self)
            .await
            .map_err(failure)
    }

    async fn diagnostics_export_test(&self) -> Fallible<ot_client::TraceExportTest> {
        OtApiClient::diagnostics_export_test(self)
            .await
            .map_err(failure)
    }

    async fn storage_retention_preview(
        &self,
        key: SettingKey,
        value: serde_json::Value,
    ) -> Fallible<ot_client::RetentionPreview> {
        OtApiClient::storage_retention_preview(self, key, value)
            .await
            .map_err(failure)
    }

    async fn storage_reclaim(&self) -> Fallible<ot_client::StorageReclaimed> {
        OtApiClient::storage_reclaim(self).await.map_err(failure)
    }

    async fn update_machine(
        &self,
        machine: String,
        track: String,
        report: Box<dyn Fn(crate::update_everything::MachineProgress) + Send + Sync>,
    ) {
        linked::update(self, &machine, &track, &*report).await;
    }

    async fn connect_machine(&self, machine: String) -> Fallible<Arc<Self>> {
        linked::connect(self, &machine).await.map(Arc::new)
    }

    async fn push_update_track(&self, machine: String, track: String) -> Fallible<()> {
        linked::push_track(self, &machine, &track).await
    }

    async fn updates_status(&self) -> Fallible<ot_client::UpdateStatus> {
        OtApiClient::updates_status(self).await.map_err(failure)
    }

    async fn updates_check(&self, track: Option<String>) -> Fallible<ot_client::UpdateStatus> {
        OtApiClient::updates_check(self, track)
            .await
            .map_err(failure)
    }

    async fn updates_apply(&self, now: bool) -> Fallible<ot_client::UpdateStatus> {
        OtApiClient::updates_apply(self, Some(now))
            .await
            .map_err(failure)
    }

    async fn subscribe_host(&self) -> Fallible<HostStream> {
        let mut items = OtApiClient::host_subscribe(self).await.map_err(failure)?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    item = items.next() => {
                        let Some(Ok(stats)) = item else { break };
                        if tx.send(stats).is_err() {
                            break;
                        }
                    }
                    // Dropping the receiver unsubscribes at once, not at the next reading.
                    () = tx.closed() => break,
                }
            }
        });
        Ok(rx)
    }

    async fn subscribe_host_notices(&self) -> Fallible<HostNoticesStream> {
        let mut items = OtApiClient::host_subscribe_notices(self)
            .await
            .map_err(failure)?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(notices)) = items.next().await {
                if tx.send(notices).is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }

    async fn stop_host_run(&self, pid: u32) -> Fallible<()> {
        OtApiClient::host_stop_run(self, pid).await.map_err(failure)
    }

    async fn subscribe_updates(&self) -> Fallible<UpdatesStream> {
        let mut items = OtApiClient::updates_subscribe(self)
            .await
            .map_err(failure)?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(status)) = items.next().await {
                if tx.send(status).is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }

    async fn subscribe_themes(&self) -> Fallible<ThemesStream> {
        let mut items = OtApiClient::themes_subscribe(self).await.map_err(failure)?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(themes)) = items.next().await {
                if tx.send(themes).is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }

    async fn theme_read(&self, id: String) -> Fallible<ot_client::PublishedThemeFile> {
        OtApiClient::themes_read(self, id).await.map_err(failure)
    }

    async fn theme_image(&self, id: String, offset: u64) -> Fallible<ot_client::ThemeImageChunk> {
        OtApiClient::themes_image(self, id, offset)
            .await
            .map_err(failure)
    }

    async fn automation_worktrees(&self) -> Fallible<Vec<AutomationWorktree>> {
        OtApiClient::automation_worktrees(self, None)
            .await
            .map_err(failure)
    }

    async fn automation_worktree_sizes(
        &self,
        ids: Vec<CheckoutId>,
    ) -> Fallible<Vec<AutomationWorktreeSize>> {
        OtApiClient::automation_worktree_sizes(self, ids)
            .await
            .map_err(failure)
    }

    async fn remove_automation_worktrees(
        &self,
        ids: Vec<CheckoutId>,
        force: bool,
    ) -> Fallible<WorktreeRemoval> {
        OtApiClient::automation_remove_worktrees(self, ids, force)
            .await
            .map_err(failure)
    }

    async fn remove_clean_automation_worktrees(
        &self,
        automation: Option<AutomationId>,
    ) -> Fallible<WorktreeRemoval> {
        OtApiClient::automation_remove_clean_worktrees(self, automation)
            .await
            .map_err(failure)
    }

    async fn prune_automation_branches(&self) -> Fallible<Vec<PrunedBranch>> {
        OtApiClient::automation_prune_branches(self)
            .await
            .map_err(failure)
    }

    async fn mcp_list_servers(&self) -> Fallible<Vec<McpInstanceState>> {
        OtApiClient::mcp_list(self).await.map_err(failure)
    }

    async fn mcp_list_catalog(&self) -> Fallible<Vec<McpCatalogEntry>> {
        OtApiClient::mcp_catalog(self).await.map_err(failure)
    }

    async fn mcp_add_server(&self, instance: NewMcpInstance) -> Fallible<McpInstanceState> {
        OtApiClient::mcp_add(self, instance).await.map_err(failure)
    }

    async fn mcp_update_server(
        &self,
        instance: McpInstanceRef,
        patch: McpInstancePatch,
    ) -> Fallible<McpInstanceState> {
        OtApiClient::mcp_update(self, instance, patch)
            .await
            .map_err(failure)
    }

    async fn mcp_save_secret(
        &self,
        instance: McpInstanceRef,
        field: McpField,
        value: String,
    ) -> Fallible<McpSecretSaved> {
        OtApiClient::mcp_set_secret(self, instance, field, value)
            .await
            .map_err(failure)
    }

    async fn mcp_remove_server(&self, instance: McpInstanceRef) -> Fallible<()> {
        OtApiClient::mcp_remove(self, instance)
            .await
            .map_err(failure)
    }

    async fn mcp_set_server_enabled(
        &self,
        instance: McpInstanceRef,
        scope: McpScope,
        enabled: Option<bool>,
    ) -> Fallible<McpInstanceState> {
        OtApiClient::mcp_set_enabled(self, instance, scope, enabled)
            .await
            .map_err(failure)
    }

    async fn mcp_start_sign_in(&self, instance: McpInstanceRef) -> Fallible<McpOAuthStarted> {
        OtApiClient::mcp_oauth_start(self, instance)
            .await
            .map_err(failure)
    }

    async fn mcp_sign_out(&self, instance: McpInstanceRef) -> Fallible<McpInstanceState> {
        OtApiClient::mcp_oauth_sign_out(self, instance)
            .await
            .map_err(failure)
    }

    async fn mcp_set_oauth_client(
        &self,
        instance: McpInstanceRef,
        client_id: Option<String>,
        client_secret: Option<String>,
    ) -> Fallible<McpInstanceState> {
        OtApiClient::mcp_oauth_client(self, instance, client_id, client_secret)
            .await
            .map_err(failure)
    }

    async fn mcp_import_scan(&self, repository: RepositoryId) -> Fallible<McpImportScan> {
        OtApiClient::mcp_import_scan(self, repository)
            .await
            .map_err(failure)
    }

    async fn mcp_find_duplicates(&self) -> Fallible<McpDuplicates> {
        OtApiClient::mcp_find_duplicates(self)
            .await
            .map_err(failure)
    }

    async fn mcp_merge_duplicates(&self) -> Fallible<McpDuplicates> {
        OtApiClient::mcp_merge_duplicates(self)
            .await
            .map_err(failure)
    }

    async fn mcp_import_servers(
        &self,
        repository: RepositoryId,
        picks: Vec<McpImportPick>,
    ) -> Fallible<Vec<McpImported>> {
        OtApiClient::mcp_import(self, repository, picks)
            .await
            .map_err(failure)
    }

    async fn mcp_set_repository_transport(
        &self,
        instance: McpInstanceRef,
        repository: RepositoryId,
        transport: Option<McpTransport>,
    ) -> Fallible<McpInstanceState> {
        OtApiClient::mcp_set_repository_transport(self, instance, repository, transport)
            .await
            .map_err(failure)
    }

    async fn skills_list(&self) -> Fallible<Vec<SkillVisibility>> {
        OtApiClient::skills_list(self).await.map_err(failure)
    }

    async fn skills_catalog(&self) -> Fallible<ot_client::SkillCatalog> {
        OtApiClient::skills_catalog(self).await.map_err(failure)
    }

    async fn skills_compare_copies(
        &self,
        name: String,
        from: String,
        to: String,
        file: String,
    ) -> Fallible<ot_client::SkillFileComparison> {
        OtApiClient::skills_compare_copies(self, name, from, to, Some(file))
            .await
            .map_err(failure)
    }

    async fn skills_set_hidden(
        &self,
        name: SkillName,
        scope: SkillScope,
        hidden: Option<bool>,
    ) -> Fallible<Vec<SkillVisibility>> {
        OtApiClient::skills_set_hidden(self, name, scope, hidden)
            .await
            .map_err(failure)
    }

    async fn subscribe_status(&self, since: Option<i64>) -> Fallible<StatusStream> {
        let mut changes = OtApiClient::task_subscribe_status(self, None::<PlanId>, since)
            .await
            .map_err(failure)?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(change)) = changes.next().await {
                if tx.send(change).is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }

    async fn usage_summary(
        &self,
        range: UsageRange,
        provider: Option<String>,
    ) -> Fallible<UsageSummary> {
        OtApiClient::usage_summary(self, range, provider)
            .await
            .map_err(failure)
    }

    async fn usage_skills(
        &self,
        days: u32,
        agent: Option<String>,
        repository: Option<RepositoryId>,
        path: Option<SkillCallPath>,
    ) -> Fallible<SkillUsageSummary> {
        OtApiClient::usage_skills(self, None, None, agent, Some(days), repository, path)
            .await
            .map_err(failure)
    }

    async fn usage_skill(&self, skill: String, days: u32) -> Fallible<ot_client::SkillUsageDetail> {
        OtApiClient::usage_skill(self, skill, None, None, None, Some(days))
            .await
            .map_err(failure)
    }

    async fn usage_skill_calls(
        &self,
        skill: String,
        days: u32,
        after: Option<Cursor>,
    ) -> Fallible<ot_client::Page<ot_client::domain::SkillCallEntry>> {
        OtApiClient::usage_skill_calls(self, skill, None, None, None, after, None, Some(days))
            .await
            .map_err(failure)
    }

    async fn usage_consents(&self) -> Fallible<Vec<ot_client::domain::UsageConsent>> {
        OtApiClient::usage_consent_get(self).await.map_err(failure)
    }

    async fn set_usage_consent(
        &self,
        agent: String,
        kind: ot_client::domain::UsageConsentKind,
        allowed: bool,
    ) -> Fallible<Vec<ot_client::domain::UsageConsent>> {
        OtApiClient::usage_consent_set(self, agent, kind, allowed)
            .await
            .map_err(failure)
    }

    async fn usage_prices(&self) -> Fallible<Vec<ot_client::domain::UsageModelPricing>> {
        OtApiClient::usage_prices_list(self).await.map_err(failure)
    }

    async fn set_usage_price(
        &self,
        provider: String,
        model: String,
        price: Option<ot_client::domain::UsagePrice>,
    ) -> Fallible<Vec<ot_client::domain::UsageModelPricing>> {
        match price {
            Some(price) => OtApiClient::usage_prices_set(self, provider, model, price).await,
            None => OtApiClient::usage_prices_remove(self, provider, model).await,
        }
        .map_err(failure)
    }

    async fn set_usage_mapping(
        &self,
        provider: String,
        model: String,
        target: Option<String>,
    ) -> Fallible<Vec<ot_client::domain::UsageModelPricing>> {
        match target {
            Some(target) => OtApiClient::usage_mappings_set(self, provider, model, target).await,
            None => OtApiClient::usage_mappings_remove(self, provider, model).await,
        }
        .map_err(failure)
    }

    async fn usage_limits(&self) -> Fallible<ot_client::UsageLimits> {
        OtApiClient::usage_limits_get(self).await.map_err(failure)
    }

    async fn refresh_usage_limits(
        &self,
        agent: Option<String>,
    ) -> Fallible<ot_client::UsageLimits> {
        OtApiClient::usage_limits_refresh(self, agent)
            .await
            .map_err(failure)
    }

    async fn usage_sources(&self) -> Fallible<Vec<ot_client::domain::UsageSource>> {
        OtApiClient::usage_sources_list(self).await.map_err(failure)
    }

    async fn set_usage_source(
        &self,
        id: Option<ot_client::domain::UsageSourceId>,
        draft: ot_client::UsageSourceDraft,
    ) -> Fallible<Vec<ot_client::domain::UsageSource>> {
        OtApiClient::usage_sources_set(self, id, draft)
            .await
            .map_err(failure)
    }

    async fn remove_usage_source(
        &self,
        id: ot_client::domain::UsageSourceId,
    ) -> Fallible<Vec<ot_client::domain::UsageSource>> {
        OtApiClient::usage_sources_remove(self, id)
            .await
            .map_err(failure)
    }

    async fn test_usage_source(
        &self,
        id: Option<ot_client::domain::UsageSourceId>,
        draft: ot_client::UsageSourceDraft,
    ) -> Fallible<ot_client::UsageSourceTest> {
        OtApiClient::usage_sources_test(self, id, draft)
            .await
            .map_err(failure)
    }

    async fn usage_refresh(&self) -> Fallible<bool> {
        OtApiClient::usage_refresh(self).await.map_err(failure)
    }

    async fn chat_capabilities(&self) -> Fallible<Vec<DriverCapabilities>> {
        OtApiClient::chat_capabilities(self).await.map_err(failure)
    }

    async fn chat_access_defaults(&self) -> Fallible<AccessDefaults> {
        OtApiClient::chat_access_defaults(self)
            .await
            .map_err(failure)
    }

    async fn chat_agent_defaults(&self) -> Fallible<AgentDefaults> {
        OtApiClient::chat_agent_defaults(self)
            .await
            .map_err(failure)
    }

    async fn chat_agents_off(&self) -> Fallible<AgentsOff> {
        OtApiClient::chat_agents_off(self).await.map_err(failure)
    }

    async fn chat_worktree_prepare(
        &self,
        draft: String,
        worktree: Option<NewWorktree>,
    ) -> Fallible<Option<PreparedWorktreeId>> {
        OtApiClient::chat_worktree_prepare(self, draft, worktree)
            .await
            .map(|prepared| prepared.token)
            .map_err(failure)
    }

    async fn chat_thread_mode_defaults(&self) -> Fallible<ThreadModeDefaults> {
        OtApiClient::chat_thread_mode_defaults(self)
            .await
            .map_err(failure)
    }

    async fn agents_list(&self) -> Fallible<Vec<AgentStatus>> {
        OtApiClient::agents_list(self).await.map_err(failure)
    }

    async fn agents_refresh(&self) -> Fallible<Vec<AgentStatus>> {
        OtApiClient::agents_refresh(self).await.map_err(failure)
    }

    async fn agents_update(
        &self,
        driver: String,
    ) -> Fallible<ot_client::domain::AgentUpdateResult> {
        OtApiClient::agents_update(self, driver)
            .await
            .map_err(failure)
    }

    async fn chain_list(&self) -> Fallible<Vec<ChainDetail>> {
        OtApiClient::chain_list(self).await.map_err(failure)
    }

    async fn chain_create(&self, name: String, plan_ids: Vec<PlanId>) -> Fallible<ChainDetail> {
        OtApiClient::chain_create(self, name, Some(plan_ids), None, None, None)
            .await
            .map_err(failure)
    }

    async fn chain_add(&self, id: ChainId, plan_ids: Vec<PlanId>) -> Fallible<ChainDetail> {
        OtApiClient::chain_add(self, id, plan_ids)
            .await
            .map_err(failure)
    }

    async fn chain_add_under(
        &self,
        id: ChainId,
        plan_ids: Vec<PlanId>,
        parent: Option<PlanId>,
    ) -> Fallible<ChainDetail> {
        OtApiClient::chain_add_under(self, id, plan_ids, parent)
            .await
            .map_err(failure)
    }

    async fn chain_set_parent(
        &self,
        id: ChainId,
        plan_id: PlanId,
        parent: Option<PlanId>,
    ) -> Fallible<ChainDetail> {
        OtApiClient::chain_set_parent(self, id, plan_id, parent)
            .await
            .map_err(failure)
    }

    async fn chain_remove(&self, id: ChainId, plan_id: PlanId) -> Fallible<ChainDetail> {
        OtApiClient::chain_remove(self, id, plan_id)
            .await
            .map_err(failure)
    }

    async fn chain_reorder(&self, id: ChainId, plan_ids: Vec<PlanId>) -> Fallible<ChainDetail> {
        OtApiClient::chain_reorder(self, id, plan_ids)
            .await
            .map_err(failure)
    }

    async fn chain_retry(&self, id: ChainId, plan_id: PlanId) -> Fallible<ChainDetail> {
        OtApiClient::chain_retry(self, id, plan_id)
            .await
            .map_err(failure)
    }

    async fn chain_clear_finished(&self, id: ChainId) -> Fallible<ChainDetail> {
        OtApiClient::chain_clear_finished(self, id)
            .await
            .map_err(failure)
    }

    async fn chain_update_settings(
        &self,
        id: ChainId,
        patch: ChainSettingsPatch,
    ) -> Fallible<ChainDetail> {
        OtApiClient::chain_update_settings(self, id, patch)
            .await
            .map_err(failure)
    }

    async fn chain_start(&self, id: ChainId) -> Fallible<ChainDetail> {
        OtApiClient::chain_start(self, id).await.map_err(failure)
    }

    async fn chain_pause(&self, id: ChainId) -> Fallible<ChainDetail> {
        OtApiClient::chain_pause(self, id).await.map_err(failure)
    }

    async fn chain_stop(&self, id: ChainId) -> Fallible<ChainDetail> {
        OtApiClient::chain_stop(self, id).await.map_err(failure)
    }

    async fn chain_delete(&self, id: ChainId) -> Fallible<()> {
        OtApiClient::chain_delete(self, id).await.map_err(failure)
    }

    async fn chain_delegate(
        &self,
        parent: LoopId,
        name: String,
        plan_ids: Vec<PlanId>,
    ) -> Fallible<ChainDetail> {
        OtApiClient::chain_delegate(self, parent, name, Some(plan_ids), None, None)
            .await
            .map_err(failure)
    }

    async fn loop_overview(&self) -> Fallible<LoopsOverview> {
        OtApiClient::loop_overview(self, None)
            .await
            .map_err(failure)
    }

    async fn loop_start(&self, plan_id: PlanId) -> Fallible<LoopStarted> {
        OtApiClient::loop_start(self, plan_id, None, None, None, None, None)
            .await
            .map_err(failure)
    }

    async fn loop_start_many(
        &self,
        plan_ids: Vec<PlanId>,
    ) -> Fallible<Vec<ot_client::LoopStartOutcome>> {
        OtApiClient::loop_start_many(self, plan_ids)
            .await
            .map_err(failure)
    }

    async fn loop_resume(&self, id: LoopId) -> Fallible<LoopStarted> {
        OtApiClient::loop_resume(self, id).await.map_err(failure)
    }

    async fn loop_stop(&self, id: LoopId, stop_children: bool) -> Fallible<Loop> {
        OtApiClient::loop_stop(self, id, Some(stop_children))
            .await
            .map_err(failure)
    }

    async fn loop_delete(&self, id: LoopId) -> Fallible<()> {
        OtApiClient::loop_delete(self, id).await.map_err(failure)
    }

    async fn loop_update_settings(&self, id: LoopId, patch: LoopSettingsPatch) -> Fallible<Loop> {
        OtApiClient::loop_update_settings(self, id, patch)
            .await
            .map_err(failure)
    }

    async fn loop_delegate(&self, parent: LoopId, plan_id: PlanId) -> Fallible<LoopDelegated> {
        OtApiClient::loop_delegate(self, plan_id, parent, None, None, None, None, None)
            .await
            .map_err(failure)
    }

    async fn path_get(&self) -> Fallible<PathInfo> {
        OtApiClient::path_get(self).await.map_err(failure)
    }

    async fn path_set(&self, update: PathUpdate) -> Fallible<PathInfo> {
        OtApiClient::path_set(self, update).await.map_err(failure)
    }

    async fn chat_list(
        &self,
        after: Option<Cursor>,
        limit: Option<u32>,
        view: ChatListKind,
        filter: ChatListFilter,
    ) -> Fallible<Page<ChatListItem>> {
        OtApiClient::chat_list(
            self,
            after,
            limit,
            Some(view),
            filter.state,
            filter.title,
            filter.project_id,
            Some(filter.sort),
            filter.repository_id,
        )
        .await
        .map_err(failure)
    }

    async fn chat_counts(
        &self,
        title: Option<String>,
        project_id: Option<ProjectId>,
        repository_id: Option<RepositoryId>,
    ) -> Fallible<ChatCounts> {
        OtApiClient::chat_counts(self, title, project_id, repository_id)
            .await
            .map_err(failure)
    }

    async fn chat_count(&self) -> Fallible<u32> {
        OtApiClient::chat_count(self).await.map_err(failure)
    }

    async fn chat_get(&self, id: ChatId) -> Fallible<Option<ChatListItem>> {
        OtApiClient::chat_get(self, id).await.map_err(failure)
    }

    async fn chat_for_plan(&self, plan_id: PlanId) -> Fallible<Option<ChatListItem>> {
        OtApiClient::chat_for_plan(self, plan_id)
            .await
            .map_err(failure)
    }

    async fn chat_children(&self, chat_id: ChatId) -> Fallible<Vec<ChatChild>> {
        OtApiClient::chat_children(self, chat_id)
            .await
            .map_err(failure)
    }

    async fn chat_create(&self, title: Option<String>, targets: Vec<CheckoutId>) -> Fallible<Chat> {
        OtApiClient::chat_create(self, title, None, None, None, None, Some(targets), None)
            .await
            .map_err(failure)
    }

    async fn chat_link_issue(
        &self,
        chat_id: ChatId,
        reference: String,
    ) -> Fallible<Vec<ChatIssueLink>> {
        OtApiClient::chat_link_issue(self, chat_id, reference)
            .await
            .map_err(failure)
    }

    async fn chat_unlink_issue(
        &self,
        chat_id: ChatId,
        repository_id: RepositoryId,
        key: String,
    ) -> Fallible<Vec<ChatIssueLink>> {
        OtApiClient::chat_unlink_issue(self, chat_id, repository_id, key)
            .await
            .map_err(failure)
    }

    async fn chat_removed_captures(&self, chat_id: ChatId) -> Fallible<Vec<String>> {
        OtApiClient::chat_removed_captures(self, chat_id)
            .await
            .map_err(failure)
    }

    async fn chat_issue_links(&self, chat_id: ChatId) -> Fallible<Vec<ChatIssueLink>> {
        OtApiClient::chat_issue_links(self, chat_id)
            .await
            .map_err(failure)
    }

    async fn chat_rename(&self, id: ChatId, title: String) -> Fallible<Chat> {
        OtApiClient::chat_rename(self, id, title)
            .await
            .map_err(failure)
    }

    async fn chat_regenerate_title(&self, id: ChatId) -> Fallible<Chat> {
        OtApiClient::chat_regenerate_title(self, id)
            .await
            .map_err(failure)
    }

    async fn chat_pin(&self, id: ChatId, pinned: bool) -> Fallible<Chat> {
        OtApiClient::chat_pin(self, id, pinned)
            .await
            .map_err(failure)
    }

    async fn chat_unlink_pull_request(&self, id: ChatId, url: String) -> Fallible<Chat> {
        OtApiClient::chat_unlink_pull_request(self, id, url)
            .await
            .map_err(failure)
    }

    async fn chat_wake_on_pr(&self, id: ChatId) -> Fallible<bool> {
        OtApiClient::chat_wake_on_pr(self, id)
            .await
            .map_err(failure)
    }

    async fn chat_set_wake_on_pr(&self, id: ChatId, on: bool) -> Fallible<bool> {
        OtApiClient::chat_set_wake_on_pr(self, id, on)
            .await
            .map_err(failure)
    }

    async fn chat_pin_reorder(&self, ids: Vec<ChatId>) -> Fallible<Vec<ChatId>> {
        OtApiClient::chat_pin_reorder(self, ids)
            .await
            .map_err(failure)
    }

    async fn chat_groups(&self) -> Fallible<Vec<ChatGroup>> {
        OtApiClient::chat_groups(self).await.map_err(failure)
    }

    async fn chat_group_create(&self, name: String) -> Fallible<ChatGroup> {
        OtApiClient::chat_group_create(self, name)
            .await
            .map_err(failure)
    }

    async fn chat_group_rename(&self, id: ChatGroupId, name: String) -> Fallible<ChatGroup> {
        OtApiClient::chat_group_rename(self, id, name)
            .await
            .map_err(failure)
    }

    async fn chat_group_delete(&self, id: ChatGroupId) -> Fallible<()> {
        OtApiClient::chat_group_delete(self, id)
            .await
            .map_err(failure)
    }

    async fn chat_group_reorder(&self, ids: Vec<ChatGroupId>) -> Fallible<Vec<ChatGroup>> {
        OtApiClient::chat_group_reorder(self, ids)
            .await
            .map_err(failure)
    }

    async fn chat_group_pin(&self, id: ChatGroupId, pinned: bool) -> Fallible<ChatGroup> {
        OtApiClient::chat_group_pin(self, id, pinned)
            .await
            .map_err(failure)
    }

    async fn chat_set_group(&self, id: ChatId, group_id: Option<ChatGroupId>) -> Fallible<Chat> {
        OtApiClient::chat_set_group(self, id, group_id)
            .await
            .map_err(failure)
    }

    async fn chat_delete(&self, id: ChatId) -> Fallible<Chat> {
        OtApiClient::chat_delete(self, id).await.map_err(failure)
    }

    async fn chat_restore(&self, id: ChatId) -> Fallible<Chat> {
        OtApiClient::chat_restore(self, id).await.map_err(failure)
    }

    async fn chat_archive(&self, id: ChatId) -> Fallible<Chat> {
        OtApiClient::chat_archive(self, id, None)
            .await
            .map_err(failure)
    }

    async fn chat_unarchive(&self, id: ChatId) -> Fallible<Chat> {
        OtApiClient::chat_unarchive(self, id).await.map_err(failure)
    }

    async fn chat_settle(&self, id: ChatId, since: Option<UnixMillis>) -> Fallible<Chat> {
        OtApiClient::chat_settle(self, id, since)
            .await
            .map_err(failure)
    }

    async fn chat_unsettle(&self, id: ChatId, since: Option<UnixMillis>) -> Fallible<Chat> {
        OtApiClient::chat_unsettle(self, id, since)
            .await
            .map_err(failure)
    }

    async fn chat_snooze(
        &self,
        id: ChatId,
        until: Option<UnixMillis>,
        since: Option<UnixMillis>,
    ) -> Fallible<Chat> {
        OtApiClient::chat_snooze(self, id, until, since)
            .await
            .map_err(failure)
    }

    async fn chat_wake(&self, id: ChatId, since: Option<UnixMillis>) -> Fallible<Chat> {
        OtApiClient::chat_wake(self, id, since)
            .await
            .map_err(failure)
    }

    async fn chat_resume_at_reset(&self, id: ChatId) -> Fallible<Chat> {
        OtApiClient::chat_resume_at_reset(self, id)
            .await
            .map_err(failure)
    }

    async fn chat_cancel_resume(&self, id: ChatId) -> Fallible<Chat> {
        OtApiClient::chat_cancel_resume(self, id)
            .await
            .map_err(failure)
    }

    async fn chat_set_browser(&self, id: ChatId, browser: bool) -> Fallible<Chat> {
        OtApiClient::chat_set_browser(self, id, browser)
            .await
            .map_err(failure)
    }

    async fn chat_set_devices(&self, id: ChatId, devices: bool) -> Fallible<Chat> {
        OtApiClient::chat_set_devices(self, id, devices)
            .await
            .map_err(failure)
    }

    async fn chat_set_browser_profile(
        &self,
        id: ChatId,
        profile: Option<BrowserProfileId>,
    ) -> Fallible<Chat> {
        OtApiClient::chat_set_browser_profile(self, id, profile)
            .await
            .map_err(failure)
    }

    async fn chat_set_auto_settle(&self, id: ChatId, auto_settle: bool) -> Fallible<Chat> {
        OtApiClient::chat_set_auto_settle(self, id, auto_settle)
            .await
            .map_err(failure)
    }

    async fn chat_mark_read(&self, id: ChatId) -> Fallible<Chat> {
        OtApiClient::chat_mark_read(self, id).await.map_err(failure)
    }

    async fn chat_bulk(
        &self,
        ids: Vec<ChatId>,
        action: ChatBulkAction,
        group_id: Option<ChatGroupId>,
        until: Option<UnixMillis>,
        from_group_id: Option<ChatGroupId>,
    ) -> Fallible<ChatBulkResult> {
        OtApiClient::chat_bulk(self, ids, action, group_id, until, from_group_id)
            .await
            .map_err(failure)
    }

    async fn chat_mark_unread(&self, id: ChatId) -> Fallible<Chat> {
        OtApiClient::chat_mark_unread(self, id)
            .await
            .map_err(failure)
    }

    async fn chat_fork(&self, chat_id: ChatId) -> Fallible<Chat> {
        OtApiClient::chat_fork(self, chat_id).await.map_err(failure)
    }

    async fn chat_continuation(
        &self,
        chat_id: ChatId,
    ) -> Fallible<Option<ot_client::ChatContinuation>> {
        OtApiClient::chat_continuation(self, chat_id)
            .await
            .map_err(failure)
    }

    async fn chat_continue_targets(
        &self,
        chat_id: ChatId,
    ) -> Fallible<Vec<ot_client::ContinueTarget>> {
        OtApiClient::chat_continue_targets(self, chat_id)
            .await
            .map_err(failure)
    }

    async fn chat_continue_on(
        &self,
        chat_id: ChatId,
        machine: String,
    ) -> Fallible<ot_client::ContinueResult> {
        OtApiClient::chat_continue_on(self, chat_id, machine)
            .await
            .map_err(failure)
    }

    async fn chat_clear(&self, chat_id: ChatId) -> Fallible<AgentSessionChange> {
        OtApiClient::chat_clear(self, chat_id)
            .await
            .map_err(failure)
    }

    async fn chat_compact(&self, chat_id: ChatId) -> Fallible<ChatTurn> {
        OtApiClient::chat_compact(self, chat_id)
            .await
            .map_err(failure)
    }

    async fn chat_restart(&self, chat_id: ChatId) -> Fallible<AgentSessionChange> {
        OtApiClient::chat_restart(self, chat_id)
            .await
            .map_err(failure)
    }

    async fn chat_turns(
        &self,
        chat_id: ChatId,
        before: Option<i64>,
        limit: Option<u32>,
    ) -> Fallible<ChatTurnsPage> {
        OtApiClient::chat_turns(self, chat_id, before, limit)
            .await
            .map_err(failure)
    }

    async fn chat_find(&self, chat_id: ChatId, query: String) -> Fallible<ot_api::ChatFindResult> {
        OtApiClient::chat_find(self, chat_id, query)
            .await
            .map_err(failure)
    }

    async fn chat_send(
        &self,
        chat_id: Option<ChatId>,
        prompt: String,
        driver: Option<String>,
        settings: Option<TurnSettings>,
        attachments: Vec<AttachmentId>,
    ) -> Fallible<ChatSent> {
        let attachments = (!attachments.is_empty()).then_some(attachments);
        OtApiClient::chat_send(self, chat_id, prompt, driver, settings, attachments)
            .await
            .map_err(failure)
    }

    async fn attachment_upload(&self, file_name: String, data: Vec<u8>) -> Fallible<Attachment> {
        OtApiClient::attachment_upload(self, file_name, Base64Bytes(data))
            .await
            .map_err(failure)
    }

    async fn attachment_upload_begin(
        &self,
        file_name: String,
        byte_size: u64,
    ) -> Fallible<AttachmentId> {
        OtApiClient::attachment_upload_begin(self, file_name, byte_size)
            .await
            .map_err(failure)
    }

    async fn attachment_upload_chunk(
        &self,
        id: AttachmentId,
        offset: u64,
        data: Vec<u8>,
    ) -> Fallible<()> {
        OtApiClient::attachment_upload_chunk(self, id, offset, Base64Bytes(data))
            .await
            .map_err(failure)
    }

    async fn attachment_upload_finish(&self, id: AttachmentId) -> Fallible<Attachment> {
        OtApiClient::attachment_upload_finish(self, id)
            .await
            .map_err(failure)
    }

    async fn attachment_upload_cancel(&self, id: AttachmentId) -> Fallible<()> {
        OtApiClient::attachment_upload_cancel(self, id)
            .await
            .map_err(failure)
    }

    async fn attachment_read(&self, id: AttachmentId, offset: u64) -> Fallible<AttachmentData> {
        OtApiClient::attachment_read(self, id, offset)
            .await
            .map_err(failure)
    }

    async fn attachment_get(&self, id: AttachmentId) -> Fallible<AttachmentData> {
        OtApiClient::attachment_get(self, id).await.map_err(failure)
    }

    async fn composer_prompts_recent(&self) -> Fallible<Vec<String>> {
        OtApiClient::composer_prompts_recent(self)
            .await
            .map_err(failure)
    }

    async fn composer_suggest(&self, turn_id: ChatTurnId) -> Fallible<Option<String>> {
        OtApiClient::composer_suggest(self, turn_id)
            .await
            .map_err(failure)
    }

    async fn composer_stash_list(&self) -> Fallible<Vec<ComposerStash>> {
        OtApiClient::composer_stash_list(self)
            .await
            .map_err(failure)
    }

    async fn composer_stash_add(&self, content: ComposerStashContent) -> Fallible<()> {
        OtApiClient::composer_stash_add(self, content)
            .await
            .map_err(failure)
    }

    async fn composer_stash_take(
        &self,
        id: ot_client::domain::ComposerStashId,
        replacement: Option<ComposerStashContent>,
    ) -> Fallible<ComposerStash> {
        OtApiClient::composer_stash_take(self, id, replacement)
            .await
            .map_err(failure)
    }

    async fn composer_stash_delete(&self, id: ot_client::domain::ComposerStashId) -> Fallible<()> {
        OtApiClient::composer_stash_delete(self, id)
            .await
            .map_err(failure)
    }

    async fn composer_draft_get(
        &self,
        target: ComposerDraftTarget,
    ) -> Fallible<Option<ComposerDraft>> {
        OtApiClient::composer_draft_get(self, target)
            .await
            .map_err(failure)
    }

    async fn composer_draft_save(
        &self,
        target: ComposerDraftTarget,
        text: String,
        items: Vec<ComposerDraftItem>,
        worktree: Option<Vec<RepositoryId>>,
    ) -> Fallible<()> {
        OtApiClient::composer_draft_save(self, target, text, items, worktree)
            .await
            .map_err(failure)
    }

    async fn visual_get(&self, id: String) -> Fallible<String> {
        OtApiClient::visual_get(self, id).await.map_err(failure)
    }

    async fn visual_for_tool_call(
        &self,
        chat_id: ChatId,
        call_id: String,
    ) -> Fallible<Option<String>> {
        OtApiClient::visual_for_tool_call(self, chat_id.to_string(), call_id)
            .await
            .map(|found| found.map(|visual| visual.id))
            .map_err(failure)
    }

    async fn chat_cancel(&self, chat_id: ChatId) -> Fallible<Option<ChatTurn>> {
        OtApiClient::chat_cancel(self, chat_id)
            .await
            .map_err(failure)
    }

    async fn chat_permission_respond(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
        decision: PermissionChoice,
        message: Option<String>,
        rule: Option<RuleSpec>,
    ) -> Fallible<()> {
        OtApiClient::chat_permission_respond(
            self, chat_id, turn_id, request_id, decision, message, rule,
        )
        .await
        .map_err(failure)
    }

    async fn chat_permission_automation_offer(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
    ) -> Fallible<Option<ot_client::AutomationGrantOffer>> {
        OtApiClient::chat_permission_automation_offer(self, chat_id, turn_id, request_id)
            .await
            .map_err(failure)
    }

    async fn chat_permission_push_hooks(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
    ) -> Fallible<Vec<ot_client::PushConfirmation>> {
        OtApiClient::chat_permission_push_hooks(self, chat_id, turn_id, request_id)
            .await
            .map_err(failure)
    }

    async fn chat_permission_repository_offer(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
    ) -> Fallible<Option<ot_client::RepositoryGrantOffer>> {
        OtApiClient::chat_permission_repository_offer(self, chat_id, turn_id, request_id)
            .await
            .map_err(failure)
    }

    async fn repository_rules_list(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<Vec<RepositoryRule>> {
        OtApiClient::repository_rules_list(self, repository_id)
            .await
            .map_err(failure)
    }

    async fn repository_rules_revoke(
        &self,
        repository_id: RepositoryId,
        rule_id: RepositoryRuleId,
    ) -> Fallible<()> {
        OtApiClient::repository_rules_revoke(self, repository_id, rule_id)
            .await
            .map_err(failure)
    }

    async fn chat_rules_revoke(&self, chat_id: ChatId, rule_id: ChatRuleId) -> Fallible<()> {
        OtApiClient::chat_rules_revoke(self, chat_id, rule_id)
            .await
            .map_err(failure)
    }

    async fn chat_secrets_answer(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
        answer: ot_client::SecretAnswer,
    ) -> Fallible<()> {
        OtApiClient::chat_secrets_answer(self, chat_id, turn_id, request_id, answer)
            .await
            .map_err(failure)
    }
    async fn chat_secrets_add(
        &self,
        chat_id: ChatId,
        secrets: Vec<ot_client::NewChatSecret>,
    ) -> Fallible<Vec<ot_client::domain::ChatSecretFile>> {
        OtApiClient::chat_secrets_add(self, chat_id, secrets)
            .await
            .map_err(failure)
    }

    async fn chat_start_with_secrets(
        &self,
        prompt: String,
        driver: Option<String>,
        settings: TurnSettings,
        attachments: Vec<AttachmentId>,
        secrets: Vec<ot_client::NewChatSecret>,
    ) -> Fallible<ChatSent> {
        let attachments = (!attachments.is_empty()).then_some(attachments);
        OtApiClient::chat_start_with_secrets(
            self,
            prompt,
            driver,
            Some(settings),
            attachments,
            secrets,
        )
        .await
        .map_err(failure)
    }

    async fn takes_secrets(&self) -> Fallible<bool> {
        OtApiClient::system_info(self)
            .await
            .map(|info| info.takes_secrets)
            .map_err(failure)
    }

    async fn chat_secrets_remove(&self, id: ot_client::domain::ChatSecretId) -> Fallible<()> {
        OtApiClient::chat_secrets_remove(self, id)
            .await
            .map(drop)
            .map_err(failure)
    }
    async fn chat_question_answer(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
        answers: Option<QuestionAnswers>,
        attachments: QuestionAttachments,
    ) -> Fallible<()> {
        let attachments = (!attachments.is_empty()).then_some(attachments);
        OtApiClient::chat_question_answer(self, chat_id, turn_id, request_id, answers, attachments)
            .await
            .map_err(failure)
    }
    async fn chat_app_resolve_many(
        &self,
        chat_id: ChatId,
        calls: Vec<ChatAppCall>,
    ) -> Fallible<Vec<ChatAppResolution>> {
        OtApiClient::chat_app_resolve_many(self, chat_id, calls)
            .await
            .map_err(failure)
    }

    async fn chat_app_call_tool(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        call_id: String,
        tool: String,
        arguments: serde_json::Map<String, serde_json::Value>,
    ) -> Fallible<serde_json::Value> {
        OtApiClient::chat_app_call_tool(self, chat_id, turn_id, call_id, tool, Some(arguments))
            .await
            .map_err(failure)
    }

    async fn chat_queue_edit(&self, turn_id: ChatTurnId, edit: TurnEdit) -> Fallible<ChatTurn> {
        OtApiClient::chat_queue_edit(self, turn_id, edit)
            .await
            .map_err(failure)
    }

    async fn chat_queue_remove(&self, turn_id: ChatTurnId) -> Fallible<()> {
        OtApiClient::chat_queue_remove(self, turn_id)
            .await
            .map_err(failure)
    }

    async fn chat_steer(&self, turn_id: ChatTurnId) -> Fallible<ChatTurn> {
        OtApiClient::chat_steer(self, turn_id)
            .await
            .map_err(failure)
    }

    async fn chat_queue_send_now(&self, turn_id: ChatTurnId) -> Fallible<ChatTurn> {
        OtApiClient::chat_queue_send_now(self, turn_id)
            .await
            .map_err(failure)
    }

    async fn chat_session(&self, chat_id: ChatId) -> Fallible<ChatSession> {
        OtApiClient::chat_session(self, chat_id)
            .await
            .map_err(failure)
    }

    async fn subscribe_chat(&self, chat_id: ChatId, since: Option<i64>) -> Fallible<ChatStream> {
        let mut events = OtApiClient::chat_subscribe(self, chat_id, since)
            .await
            .map_err(failure)?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(event)) = events.next().await {
                if tx.send(event).is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }

    async fn subscribe_chat_list(&self, view: ChatListKind) -> Fallible<ChatListStream> {
        let mut items = OtApiClient::chat_subscribe_list(self, Some(view))
            .await
            .map_err(failure)?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(item)) = items.next().await {
                if tx.send(item).is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }

    async fn subscribe_entities(&self, since: Option<i64>) -> Fallible<EntityStream> {
        let mut changes = OtApiClient::entity_subscribe_changes(self, since)
            .await
            .map_err(failure)?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(change)) = changes.next().await {
                if tx.send(change).is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }

    async fn automation_list(&self) -> Fallible<Vec<AutomationListItem>> {
        OtApiClient::automation_list(self).await.map_err(failure)
    }

    async fn automation_get(&self, id: AutomationId) -> Fallible<Option<AutomationListItem>> {
        OtApiClient::automation_get(self, id).await.map_err(failure)
    }

    async fn automation_create(&self, automation: NewAutomation) -> Fallible<AutomationListItem> {
        OtApiClient::automation_create(self, automation)
            .await
            .map_err(failure)
    }

    async fn automation_update(
        &self,
        id: AutomationId,
        automation: AutomationDraft,
    ) -> Fallible<AutomationListItem> {
        OtApiClient::automation_update(self, id, automation)
            .await
            .map_err(failure)
    }

    async fn automation_duplicate(&self, id: AutomationId) -> Fallible<AutomationListItem> {
        OtApiClient::automation_duplicate(self, id)
            .await
            .map_err(failure)
    }

    async fn automation_set_enabled(
        &self,
        id: AutomationId,
        enabled: bool,
    ) -> Fallible<AutomationListItem> {
        OtApiClient::automation_set_enabled(self, id, enabled)
            .await
            .map_err(failure)
    }

    async fn automation_approve(&self, id: AutomationId) -> Fallible<AutomationListItem> {
        OtApiClient::automation_approve(self, id)
            .await
            .map_err(failure)
    }

    async fn automation_delete(&self, id: AutomationId) -> Fallible<AutomationListItem> {
        OtApiClient::automation_delete(self, id)
            .await
            .map_err(failure)
    }

    async fn automation_runs_where(
        &self,
        subject: Option<RunSubjectName>,
        tag: Option<String>,
        after: Option<Cursor>,
        limit: u32,
    ) -> Fallible<Page<AutomationRun>> {
        OtApiClient::automation_runs(self, None, after, Some(limit), subject, tag)
            .await
            .map_err(failure)
    }

    async fn automation_run_tags(&self) -> Fallible<Vec<String>> {
        OtApiClient::automation_run_tags(self)
            .await
            .map_err(failure)
    }

    async fn automation_run_now(
        &self,
        id: AutomationId,
        item: Option<String>,
    ) -> Fallible<AutomationRunStarted> {
        OtApiClient::automation_run_now(self, id, item)
            .await
            .map_err(failure)
    }

    async fn automation_runs(
        &self,
        automation_id: AutomationId,
        after: Option<Cursor>,
        limit: Option<u32>,
    ) -> Fallible<Page<AutomationRun>> {
        OtApiClient::automation_runs(self, Some(automation_id), after, limit, None, None)
            .await
            .map_err(failure)
    }

    async fn automation_preview(
        &self,
        spec: AutomationSpec,
        timezone: String,
    ) -> Fallible<AutomationPreview> {
        OtApiClient::automation_preview(self, spec, timezone)
            .await
            .map_err(failure)
    }

    async fn automation_allowed_command_forms(
        &self,
        driver: String,
        commands: Vec<String>,
    ) -> Fallible<Vec<AllowedCommandGrant>> {
        OtApiClient::automation_allowed_command_forms(self, driver, commands)
            .await
            .map_err(failure)
    }

    async fn subscribe_automation_list(&self) -> Fallible<AutomationListStream> {
        let mut changes = OtApiClient::automation_subscribe_list(self, None)
            .await
            .map_err(failure)?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(change)) = changes.next().await {
                if tx.send(change).is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }

    async fn automation_create_webhook(
        &self,
        automation: NewAutomation,
        webhook: ot_client::domain::WebhookConfig,
    ) -> Fallible<ot_client::WebhookCreated> {
        OtApiClient::automation_create_webhook(self, automation, webhook)
            .await
            .map_err(failure)
    }

    async fn automation_update_webhook(
        &self,
        id: AutomationId,
        automation: AutomationDraft,
        webhook: ot_client::domain::WebhookConfig,
    ) -> Fallible<AutomationListItem> {
        OtApiClient::automation_update_webhook(self, id, automation, webhook)
            .await
            .map_err(failure)
    }

    async fn automation_webhook(
        &self,
        id: AutomationId,
    ) -> Fallible<Option<ot_client::WebhookInfo>> {
        OtApiClient::automation_webhook(self, id)
            .await
            .map_err(failure)
    }

    async fn automation_rotate_webhook_token(
        &self,
        id: AutomationId,
    ) -> Fallible<ot_client::WebhookRotated> {
        OtApiClient::automation_rotate_webhook_token(self, id)
            .await
            .map_err(failure)
    }

    async fn automation_rotate_webhook_secret(
        &self,
        id: AutomationId,
    ) -> Fallible<ot_client::WebhookRotated> {
        OtApiClient::automation_rotate_webhook_secret(self, id)
            .await
            .map_err(failure)
    }

    async fn automation_deliveries(
        &self,
        automation_id: AutomationId,
    ) -> Fallible<Vec<ot_client::domain::WebhookDelivery>> {
        let mut all = Vec::new();
        let mut after = None;
        // The daemon keeps at most 200, a few pages.
        for _ in 0..8 {
            let page = OtApiClient::automation_deliveries(
                self,
                automation_id,
                after.take(),
                Some(ot_client::domain::WEBHOOK_VIEW_LIMIT),
            )
            .await
            .map_err(failure)?;
            all.extend(page.items);
            match page.next {
                Some(next) => after = Some(next),
                None => break,
            }
        }
        Ok(all)
    }

    async fn automation_test_delivery(
        &self,
        automation_id: AutomationId,
        headers: Vec<(String, String)>,
        payload: String,
    ) -> Fallible<ot_client::WebhookTestResult> {
        OtApiClient::automation_test_delivery(self, automation_id, headers, payload)
            .await
            .map_err(failure)
    }

    async fn automation_item_source(
        &self,
        repository_id: RepositoryId,
        trigger: ot_client::domain::AutomationRunTrigger,
    ) -> Fallible<ot_client::ItemSourceInfo> {
        OtApiClient::automation_item_source(self, repository_id, trigger)
            .await
            .map_err(failure)
    }

    async fn automation_saved_state(
        &self,
        automation_id: AutomationId,
    ) -> Fallible<Vec<AutomationStateEntry>> {
        let of = AutomationStateOf::Automation { id: automation_id };
        self.automation_state_list(of).await.map_err(failure)
    }

    async fn automation_saved_value(
        &self,
        automation_id: AutomationId,
        key: String,
    ) -> Fallible<Option<SavedValue>> {
        let of = AutomationStateOf::Automation { id: automation_id };
        self.automation_state_get(of, key).await.map_err(failure)
    }

    async fn delete_automation_saved_value(
        &self,
        automation_id: AutomationId,
        key: String,
    ) -> Fallible<()> {
        let of = AutomationStateOf::Automation { id: automation_id };
        self.automation_state_delete(of, key).await.map_err(failure)
    }

    async fn clear_automation_saved_state(&self, automation_id: AutomationId) -> Fallible<()> {
        self.automation_state_clear(automation_id)
            .await
            .map_err(failure)
    }

    async fn command_run(&self, run_id: AutomationRunId) -> Fallible<ot_client::CommandRunDetail> {
        self.command_runs_get(run_id).await.map_err(failure)
    }

    async fn command_run_event(
        &self,
        run_id: AutomationRunId,
    ) -> Fallible<ot_client::CommandRunEvent> {
        self.command_runs_event(run_id).await.map_err(failure)
    }

    async fn command_step_output(
        &self,
        run_id: AutomationRunId,
        name: String,
    ) -> Fallible<ot_client::CommandStepOutput> {
        self.command_runs_step_output(run_id, name)
            .await
            .map_err(failure)
    }

    async fn command_run_log(
        &self,
        run_id: AutomationRunId,
        before: u64,
    ) -> Fallible<ot_client::CommandLogPage> {
        self.command_runs_log(run_id, Some(before), None)
            .await
            .map_err(failure)
    }

    async fn follow_command_run_log(
        &self,
        run_id: AutomationRunId,
        from: Option<u64>,
    ) -> Fallible<RunLogStream> {
        let mut events = self
            .command_runs_subscribe_log(run_id, from)
            .await
            .map_err(failure)?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(event)) = events.next().await {
                if tx.send(event).is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }

    async fn cancel_automation_run(&self, run_id: AutomationRunId) -> Fallible<AutomationRun> {
        self.automation_cancel_run(run_id).await.map_err(failure)
    }

    async fn resume_command_run(&self, run_id: AutomationRunId) -> Fallible<AutomationRun> {
        self.automation_resume_run(run_id).await.map_err(failure)
    }

    async fn start_command_run_over(&self, run_id: AutomationRunId) -> Fallible<AutomationRun> {
        self.automation_start_run_over(run_id)
            .await
            .map_err(failure)
    }

    async fn answer_command_question(
        &self,
        run_id: AutomationRunId,
        name: String,
        choice: String,
        note: Option<String>,
    ) -> Fallible<()> {
        self.command_runs_answer(run_id, name, choice, note, None)
            .await
            .map(|_| ())
            .map_err(failure)
    }

    async fn subscribe_deliveries(
        &self,
        automation_id: AutomationId,
    ) -> Fallible<mpsc::UnboundedReceiver<()>> {
        let mut changes = OtApiClient::automation_subscribe_deliveries(self, automation_id, None)
            .await
            .map_err(failure)?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(_)) = changes.next().await {
                if tx.send(()).is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }

    async fn webhook_relay(&self) -> Fallible<ot_client::WebhookRelayStatus> {
        OtApiClient::webhook_relay_get(self).await.map_err(failure)
    }

    async fn set_webhook_relay(
        &self,
        update: ot_client::WebhookRelayUpdate,
    ) -> Fallible<ot_client::WebhookRelayStatus> {
        OtApiClient::webhook_relay_set(self, update)
            .await
            .map_err(failure)
    }

    async fn dismiss_webhook_relay(
        &self,
        automation_id: Option<AutomationId>,
    ) -> Fallible<ot_client::WebhookRelayStatus> {
        OtApiClient::webhook_relay_dismiss(self, automation_id)
            .await
            .map_err(failure)
    }

    async fn actions_list(&self, repository_id: RepositoryId) -> Fallible<Vec<ProjectAction>> {
        OtApiClient::actions_list(self, repository_id)
            .await
            .map_err(failure)
    }

    async fn actions_suggest(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<Vec<ActionSuggestion>> {
        OtApiClient::actions_suggest(self, repository_id)
            .await
            .map_err(failure)
    }

    async fn actions_create(&self, action: NewProjectAction) -> Fallible<ProjectAction> {
        OtApiClient::actions_create(self, action)
            .await
            .map_err(failure)
    }

    async fn actions_update(
        &self,
        id: ProjectActionId,
        patch: ProjectActionPatch,
    ) -> Fallible<ProjectAction> {
        OtApiClient::actions_update(self, id, patch)
            .await
            .map_err(failure)
    }

    async fn actions_delete(&self, id: ProjectActionId) -> Fallible<()> {
        OtApiClient::actions_delete(self, id).await.map_err(failure)
    }

    async fn actions_reorder(
        &self,
        repository_id: RepositoryId,
        ids: Vec<ProjectActionId>,
    ) -> Fallible<Vec<ProjectAction>> {
        OtApiClient::actions_reorder(self, repository_id, ids)
            .await
            .map_err(failure)
    }

    async fn actions_run(
        &self,
        action_id: ProjectActionId,
        checkout_id: CheckoutId,
        chat_id: Option<ChatId>,
    ) -> Fallible<TerminalSummary> {
        OtApiClient::actions_run(self, action_id, checkout_id, chat_id)
            .await
            .map_err(failure)
    }

    async fn project_config(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<ot_client::domain::ProjectConfig> {
        OtApiClient::project_config_get(self, repository_id)
            .await
            .map_err(failure)
    }

    async fn actions_approve_shared(
        &self,
        repository_id: RepositoryId,
        name: String,
        hash: String,
    ) -> Fallible<Vec<ProjectAction>> {
        OtApiClient::actions_approve_shared(self, repository_id, name, hash)
            .await
            .map_err(failure)
    }

    async fn actions_revoke_shared(
        &self,
        repository_id: RepositoryId,
        name: String,
    ) -> Fallible<Vec<ProjectAction>> {
        OtApiClient::actions_revoke_shared(self, repository_id, name)
            .await
            .map_err(failure)
    }

    async fn actions_set_shared_hidden(
        &self,
        repository_id: RepositoryId,
        name: String,
        hidden: bool,
    ) -> Fallible<Vec<ProjectAction>> {
        OtApiClient::actions_set_shared_hidden(self, repository_id, name, hidden)
            .await
            .map_err(failure)
    }

    async fn actions_set_shared_shortcut(
        &self,
        repository_id: RepositoryId,
        name: String,
        shortcut: Option<ot_client::domain::ActionShortcut>,
    ) -> Fallible<Vec<ProjectAction>> {
        OtApiClient::actions_set_shared_shortcut(self, repository_id, name, shortcut)
            .await
            .map_err(failure)
    }

    async fn terminals_open(
        &self,
        checkout_id: Option<CheckoutId>,
        chat_id: Option<ChatId>,
    ) -> Fallible<TerminalSummary> {
        OtApiClient::terminals_open(self, checkout_id, chat_id)
            .await
            .map_err(failure)
    }

    async fn terminals_list(&self) -> Fallible<Vec<TerminalSummary>> {
        OtApiClient::terminals_list(self).await.map_err(failure)
    }

    async fn terminals_restart(&self, id: TerminalId) -> Fallible<TerminalSummary> {
        OtApiClient::terminals_restart(self, id)
            .await
            .map_err(failure)
    }

    async fn terminals_input(&self, id: TerminalId, data: Vec<u8>) -> Fallible<()> {
        OtApiClient::terminals_input(self, id, Base64Bytes(data))
            .await
            .map_err(failure)
    }

    async fn terminals_search(
        &self,
        id: TerminalId,
        query: String,
        case_sensitive: bool,
        max_matches: Option<u32>,
    ) -> Fallible<TerminalSearchResult> {
        OtApiClient::terminals_search(self, id, query, case_sensitive, max_matches)
            .await
            .map_err(failure)
    }

    async fn terminals_resize(&self, id: TerminalId, rows: u16, cols: u16) -> Fallible<()> {
        OtApiClient::terminals_resize(self, id, rows, cols)
            .await
            .map_err(failure)
    }

    async fn terminals_clear(&self, id: TerminalId) -> Fallible<()> {
        OtApiClient::terminals_clear(self, id)
            .await
            .map_err(failure)
    }

    async fn terminals_stop(&self, id: TerminalId) -> Fallible<TerminalSummary> {
        OtApiClient::terminals_stop(self, id).await.map_err(failure)
    }

    async fn terminals_dismiss(&self, id: TerminalId) -> Fallible<()> {
        OtApiClient::terminals_dismiss(self, id)
            .await
            .map_err(failure)
    }

    async fn terminals_foreground(&self, id: TerminalId) -> Fallible<TerminalForeground> {
        OtApiClient::terminals_foreground(self, id)
            .await
            .map_err(failure)
    }

    async fn subscribe_terminals(&self) -> Fallible<TerminalEventStream> {
        let mut events = OtApiClient::terminals_subscribe(self)
            .await
            .map_err(failure)?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(event)) = events.next().await {
                if tx.send(event).is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }

    async fn subscribe_terminal_output(
        &self,
        id: TerminalId,
        from: Option<u64>,
    ) -> Fallible<TerminalOutputStream> {
        let mut items = OtApiClient::terminals_subscribe_output(self, id, from)
            .await
            .map_err(failure)?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(item)) = items.next().await {
                tracing::debug!(target: "ot_timing", hop = "client.output.decoded");
                if tx.send(item).is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }

    async fn project_context_list(
        &self,
        project_id: ProjectId,
    ) -> Fallible<Vec<ContextItemSummary>> {
        OtApiClient::project_context_list(self, project_id)
            .await
            .map_err(failure)
    }

    async fn plan_context(&self, plan_id: PlanId) -> Fallible<PlanContext> {
        OtApiClient::plan_context_effective(self, plan_id)
            .await
            .map_err(failure)
    }

    async fn plan_context_override(
        &self,
        plan_id: PlanId,
        item_id: ContextItemId,
        mode: Option<ContextOverrideMode>,
    ) -> Fallible<PlanContext> {
        match mode {
            Some(mode) => {
                OtApiClient::plan_context_set_override(self, plan_id, item_id, mode).await
            }
            None => OtApiClient::plan_context_clear_override(self, plan_id, item_id).await,
        }
        .map_err(failure)
    }

    async fn plan_context_promote(
        &self,
        plan_id: PlanId,
        item_id: ContextItemId,
    ) -> Fallible<PlanContext> {
        OtApiClient::plan_context_promote(self, plan_id, item_id)
            .await
            .map_err(failure)
    }

    async fn project_context_image(&self, id: ContextItemId) -> Fallible<Option<ContextImage>> {
        OtApiClient::project_context_image(self, id)
            .await
            .map_err(failure)
    }

    async fn project_context_get(&self, id: ContextItemId) -> Fallible<Option<ContextItem>> {
        OtApiClient::project_context_get(self, id)
            .await
            .map_err(failure)
    }

    async fn project_context_create(&self, item: NewContextItem) -> Fallible<ContextItem> {
        OtApiClient::project_context_create(self, item, None)
            .await
            .map_err(failure)
    }

    async fn project_context_update(
        &self,
        id: ContextItemId,
        patch: ContextItemPatch,
    ) -> Fallible<ContextItem> {
        OtApiClient::project_context_update(self, id, patch)
            .await
            .map_err(failure)
    }

    async fn project_context_delete(&self, id: ContextItemId) -> Fallible<()> {
        OtApiClient::project_context_delete(self, id)
            .await
            .map_err(failure)
    }

    async fn project_context_reorder(
        &self,
        project_id: ProjectId,
        ids: Vec<ContextItemId>,
    ) -> Fallible<Vec<ContextItemSummary>> {
        OtApiClient::project_context_reorder(self, project_id, ids)
            .await
            .map_err(failure)
    }

    async fn project_context_set_image(
        &self,
        id: ContextItemId,
        data: Vec<u8>,
    ) -> Fallible<ContextItem> {
        OtApiClient::project_context_set_image(self, id, Base64Bytes(data))
            .await
            .map_err(failure)
    }

    async fn project_context_clear_image(&self, id: ContextItemId) -> Fallible<ContextItem> {
        OtApiClient::project_context_clear_image(self, id)
            .await
            .map_err(failure)
    }

    async fn project_context_refresh(&self, id: ContextItemId) -> Fallible<ContextItem> {
        OtApiClient::project_context_refresh(self, id)
            .await
            .map_err(failure)
    }

    async fn project_context_cancel_refresh(&self, id: ContextItemId) -> Fallible<ContextItem> {
        OtApiClient::project_context_cancel_refresh(self, id)
            .await
            .map_err(failure)
    }

    async fn project_list_folders(&self, project_id: ProjectId) -> Fallible<Vec<ProjectFolder>> {
        OtApiClient::project_list_folders(self, project_id)
            .await
            .map_err(failure)
    }

    async fn project_add_folder(
        &self,
        project_id: ProjectId,
        path: String,
    ) -> Fallible<ProjectFolder> {
        OtApiClient::project_add_folder(self, project_id, path)
            .await
            .map_err(failure)
    }

    async fn project_import_workspace(
        &self,
        project_id: ProjectId,
        path: String,
    ) -> Fallible<WorkspaceImport> {
        OtApiClient::project_import_workspace(self, project_id, path)
            .await
            .map_err(failure)
    }

    async fn project_remove_folder(
        &self,
        project_id: ProjectId,
        folder_id: ProjectFolderId,
    ) -> Fallible<ProjectSummary> {
        OtApiClient::project_remove_folder(self, project_id, folder_id)
            .await
            .map_err(failure)
    }

    async fn project_rescan_folders(
        &self,
        project_id: ProjectId,
    ) -> Fallible<Vec<DiscoveryReport>> {
        OtApiClient::project_rescan_folders(self, project_id)
            .await
            .map_err(failure)
    }

    async fn chat_changes(
        &self,
        chat_id: ChatId,
        base: Option<ChangesBase>,
        ignore_whitespace: bool,
    ) -> Fallible<ChatChanges> {
        OtApiClient::chat_changes(self, chat_id, base, Some(ignore_whitespace))
            .await
            .map_err(failure)
    }

    async fn chat_commits(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
    ) -> Fallible<ChatCommits> {
        OtApiClient::chat_commits(self, chat_id, checkout_id, None)
            .await
            .map_err(failure)
    }

    async fn chat_files_list(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        dir: Option<String>,
        show_ignored: bool,
    ) -> Fallible<ot_client::ChatFileList> {
        OtApiClient::chat_files_list(self, chat_id, checkout_id, dir, show_ignored)
            .await
            .map_err(failure)
    }

    async fn chat_files_read(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
    ) -> Fallible<ot_client::ChatFileContent> {
        OtApiClient::chat_files_read(self, chat_id, checkout_id, path)
            .await
            .map_err(failure)
    }

    async fn chat_files_write(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
        text: String,
        fingerprint: String,
        overwrite: bool,
    ) -> Fallible<ot_client::ChatFileWritten> {
        OtApiClient::chat_files_write(
            self,
            chat_id,
            checkout_id,
            path,
            text,
            fingerprint,
            Some(overwrite),
        )
        .await
        .map_err(failure)
    }

    async fn chat_files_bytes(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
        offset: u64,
    ) -> Fallible<ot_client::ChatFileChunk> {
        OtApiClient::chat_files_bytes(self, chat_id, checkout_id, path, offset)
            .await
            .map_err(failure)
    }

    async fn chat_commit_changes(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        sha: String,
        ignore_whitespace: bool,
    ) -> Fallible<ot_client::RepoDiff> {
        OtApiClient::chat_commit_changes(self, chat_id, checkout_id, sha, Some(ignore_whitespace))
            .await
            .map_err(failure)
    }

    async fn chat_mark_file(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
        fingerprint: String,
    ) -> Fallible<()> {
        OtApiClient::chat_changes_mark(self, chat_id, checkout_id, path, fingerprint)
            .await
            .map_err(failure)
    }

    async fn chat_unmark_file(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
    ) -> Fallible<()> {
        OtApiClient::chat_changes_unmark(self, chat_id, checkout_id, path)
            .await
            .map_err(failure)
    }

    async fn chat_commit(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        message: Option<String>,
    ) -> Fallible<RepoActionResult> {
        OtApiClient::chat_commit(self, chat_id, checkout_id, message, None)
            .await
            .map_err(failure)
    }

    async fn chat_push(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        confirm_hooks: bool,
    ) -> Fallible<RepoActionResult> {
        OtApiClient::chat_push(self, chat_id, checkout_id, Some(confirm_hooks))
            .await
            .map_err(failure)
    }

    async fn chat_open_pull_request(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        draft: Option<bool>,
        confirm_hooks: bool,
    ) -> Fallible<RepoActionResult> {
        OtApiClient::chat_open_pull_request(
            self,
            chat_id,
            checkout_id,
            None,
            None,
            draft,
            Some(confirm_hooks),
        )
        .await
        .map_err(failure)
    }

    async fn chat_ship_all(
        &self,
        chat_id: ChatId,
        messages: Option<ShipMessages>,
        draft: Option<bool>,
        confirm_hooks: bool,
    ) -> Fallible<Vec<RepoActionResult>> {
        OtApiClient::chat_ship_all(self, chat_id, messages, draft, Some(confirm_hooks))
            .await
            .map_err(failure)
    }

    async fn chat_add_repositories(
        &self,
        chat_id: ChatId,
        repository_ids: Vec<RepositoryId>,
        base: Option<String>,
    ) -> Fallible<Chat> {
        OtApiClient::chat_add_repositories(self, chat_id, repository_ids, base)
            .await
            .map_err(failure)
    }

    async fn chat_remove_pending_repository(
        &self,
        chat_id: ChatId,
        repository_id: RepositoryId,
    ) -> Fallible<Chat> {
        OtApiClient::chat_remove_pending_repository(self, chat_id, repository_id)
            .await
            .map_err(failure)
    }

    async fn chat_rewind_preview(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
    ) -> Fallible<RewindPreview> {
        OtApiClient::chat_rewind_preview(self, chat_id, turn_id)
            .await
            .map_err(failure)
    }

    async fn chat_rewind(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        confirm: RewindConfirm,
    ) -> Fallible<RewindResult> {
        OtApiClient::chat_rewind(self, chat_id, turn_id, confirm)
            .await
            .map_err(failure)
    }

    async fn chat_edit_from(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        stash: Option<ComposerStashContent>,
        restore: Option<RewindConfirm>,
    ) -> Fallible<EditFromResult> {
        OtApiClient::chat_edit_from(self, chat_id, turn_id, stash, restore)
            .await
            .map_err(failure)
    }

    async fn chat_undo_edit(&self, chat_id: ChatId) -> Fallible<()> {
        OtApiClient::chat_undo_edit(self, chat_id)
            .await
            .map_err(failure)
    }

    async fn chat_goal_control(
        &self,
        chat_id: ChatId,
        action: GoalAction,
    ) -> Fallible<Option<ChatGoal>> {
        OtApiClient::chat_goal_control(self, chat_id, action)
            .await
            .map_err(failure)
    }

    async fn composer_sent_save(
        &self,
        turn_id: ChatTurnId,
        content: ComposerStashContent,
    ) -> Fallible<()> {
        OtApiClient::composer_sent_save(self, turn_id, content)
            .await
            .map_err(failure)
    }

    async fn worktree_commands(&self, repository_id: RepositoryId) -> Fallible<WorktreeCommands> {
        OtApiClient::worktree_commands(self, repository_id)
            .await
            .map_err(failure)
    }

    async fn worktree_approve_command(
        &self,
        repository_id: RepositoryId,
        kind: WorktreeCommandKind,
        hash: String,
    ) -> Fallible<WorktreeCommands> {
        OtApiClient::worktree_approve_command(self, repository_id, kind, hash)
            .await
            .map_err(failure)
    }

    async fn worktree_revoke_command(
        &self,
        repository_id: RepositoryId,
        kind: WorktreeCommandKind,
    ) -> Fallible<WorktreeCommands> {
        OtApiClient::worktree_revoke_command(self, repository_id, kind)
            .await
            .map_err(failure)
    }

    async fn browser_sites(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<ot_client::domain::BrowserSites> {
        OtApiClient::browser_sites(self, repository_id)
            .await
            .map_err(failure)
    }

    async fn browser_approve_sites(
        &self,
        repository_id: RepositoryId,
        hash: String,
    ) -> Fallible<ot_client::domain::BrowserSites> {
        OtApiClient::browser_approve_sites(self, repository_id, hash)
            .await
            .map_err(failure)
    }

    async fn browser_revoke_sites(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<ot_client::domain::BrowserSites> {
        OtApiClient::browser_revoke_sites(self, repository_id)
            .await
            .map_err(failure)
    }

    async fn run_mcp_servers(
        &self,
        run_id: RunId,
    ) -> Fallible<Vec<ot_client::domain::RunMcpServer>> {
        OtApiClient::run_mcp_servers(self, run_id)
            .await
            .map_err(failure)
    }

    async fn loop_commands(&self, repository_id: RepositoryId) -> Fallible<LoopCommands> {
        OtApiClient::loop_commands_get(self, repository_id)
            .await
            .map_err(failure)
    }

    async fn loop_commands_set(
        &self,
        repository_id: RepositoryId,
        setting: LoopCommandsSetting,
    ) -> Fallible<LoopCommands> {
        OtApiClient::loop_commands_set(self, repository_id, setting)
            .await
            .map_err(failure)
    }

    async fn loop_commands_approve(
        &self,
        repository_id: RepositoryId,
        list: LoopListKind,
        hash: String,
    ) -> Fallible<LoopCommands> {
        OtApiClient::loop_commands_approve(self, repository_id, list, hash)
            .await
            .map_err(failure)
    }

    async fn loop_commands_withdraw(
        &self,
        repository_id: RepositoryId,
        list: LoopListKind,
    ) -> Fallible<LoopCommands> {
        OtApiClient::loop_commands_withdraw(self, repository_id, list)
            .await
            .map_err(failure)
    }

    async fn loop_commands_approve_verify(
        &self,
        repository_id: RepositoryId,
        hash: String,
    ) -> Fallible<LoopCommands> {
        OtApiClient::loop_commands_approve_verify(self, repository_id, hash)
            .await
            .map_err(failure)
    }

    async fn loop_commands_withdraw_verify(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<LoopCommands> {
        OtApiClient::loop_commands_withdraw_verify(self, repository_id)
            .await
            .map_err(failure)
    }
}

/// Connects to `otd` over its Unix socket.
#[derive(Clone, Debug)]
pub struct UnixConnector {
    pub socket: std::path::PathBuf,
    attempts: Arc<std::sync::Mutex<Vec<ot_client::Attempt>>>,
}

impl UnixConnector {
    #[must_use]
    pub fn new(socket: std::path::PathBuf) -> Self {
        Self {
            socket,
            attempts: Arc::default(),
        }
    }

    async fn try_once(&self) -> (Result<ot_client::Client, ClientFailure>, ot_client::Attempt) {
        let (result, mut attempt) = ot_client::connect_unix_traced(&self.socket).await;
        match result {
            Ok(client) => match ot_client::check_api(&client, &mut attempt).await {
                Ok(()) => (Ok(client), attempt),
                Err(message) => (Err(ClientFailure::unreachable(message)), attempt),
            },
            Err(err) => (Err(ClientFailure::unreachable(err.to_string())), attempt),
        }
    }
}

impl Connector for UnixConnector {
    type Client = ot_client::Client;

    async fn connect(&self) -> Fallible<Arc<ot_client::Client>> {
        let (result, attempt) = self.try_once().await;
        *self
            .attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = vec![attempt];
        result.map(Arc::new)
    }

    fn attempts(&self) -> Vec<ot_client::Attempt> {
        self.attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    async fn test_connection(&self) -> Vec<ot_client::Attempt> {
        vec![self.try_once().await.1]
    }
}

/// Connects to `otd` over TCP+TLS as a paired phone (ADR-10, ADR-15): pinned to the daemon's
/// certificate, authenticated with the device token. It races its routes, a stagger apart, best kind first, and keeps the first to finish the
/// handshake; on a poorer one it probes the better ones and fails back (R7). So a phone
/// paired on the home network can also reach the daemon over Tailscale. On every connect it asks
/// the daemon for its addresses and keeps them, in memory and in the credentials file, so a phone
/// that left home finds the daemon without pairing again (plan 01a2a1cb, R7).
#[derive(Clone)]
pub struct RemoteConnector {
    addresses: Arc<std::sync::Mutex<Vec<String>>>,
    fingerprint: String,
    token: String,
    credentials_path: Option<std::path::PathBuf>,
    attempts: Arc<std::sync::Mutex<Vec<ot_client::Attempt>>>,
    /// The route the live connection runs over, and how long its handshake took.
    current: Arc<std::sync::Mutex<Option<(ot_client::route::Route, std::time::Duration)>>>,
}

impl RemoteConnector {
    #[must_use]
    pub fn new(
        addresses: Vec<String>,
        fingerprint: String,
        token: String,
        credentials_path: Option<std::path::PathBuf>,
    ) -> Self {
        Self {
            addresses: Arc::new(std::sync::Mutex::new(addresses)),
            fingerprint,
            token,
            credentials_path,
            attempts: Arc::default(),
            current: Arc::default(),
        }
    }

    /// Race `routes`: the network stages, then the API check, on each.
    async fn race(
        &self,
        routes: &[ot_client::route::Route],
    ) -> ot_client::route::Raced<ot_client::Client, ot_client::route::RouteError> {
        ot_client::route::connect_routes(
            routes,
            &self.fingerprint,
            &self.token,
            ot_client::route::STAGGER,
        )
        .await
    }

    fn set_current(&self, route: ot_client::route::Route, took: std::time::Duration) {
        *self
            .current
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((route, took));
    }

    /// The addresses to try now.
    #[must_use]
    pub fn addresses(&self) -> Vec<String> {
        self.addresses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Keep what the daemon says its addresses are: here, and in the credentials file.
    async fn refresh(&self, client: &ot_client::Client, reached: &str) {
        let Some(mut fresh) = ot_client::fresh_addresses(client).await else {
            return;
        };
        // The address that just worked stays, last, even if the daemon does not know it by that
        // name (a forwarded port, say).
        if !fresh.iter().any(|address| address == reached) {
            fresh.push(reached.to_owned());
        }
        {
            let mut known = self
                .addresses
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *known == fresh {
                return;
            }
            known.clone_from(&fresh);
        }
        if let Some(path) = &self.credentials_path
            && let Err(err) = ot_client::store_addresses(path, &fresh)
        {
            tracing::warn!(%err, path = %path.display(), "could not keep the daemon's new addresses");
        }
    }
}

impl std::fmt::Debug for RemoteConnector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteConnector")
            .field("addresses", &self.addresses())
            .field("fingerprint", &self.fingerprint)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// Said when the daemon refuses the token: the phone was unpaired (or the daemon was reset).
pub const UNPAIRED_REASON: &str =
    "This phone is no longer paired with the daemon. Pair it again from the desktop app.";

impl Connector for RemoteConnector {
    type Client = ot_client::Client;

    async fn connect(&self) -> Fallible<Arc<ot_client::Client>> {
        let routes = ot_client::route::routes(&self.addresses());
        let raced = self.race(&routes).await;
        *self
            .attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = raced.attempts;
        let Some(won) = raced.won else {
            // A refused token will be refused on every route: say so, whichever answered last.
            if raced.errors.iter().any(|(_, err)| err.is_unauthorized()) {
                return Err(ClientFailure::unreachable(UNPAIRED_REASON));
            }
            return Err(ClientFailure::unreachable(raced.errors.last().map_or_else(
                || "no daemon address is known".to_owned(),
                |(_, e)| e.to_string(),
            )));
        };
        self.set_current(won.route.clone(), won.took);
        self.refresh(&won.value, &won.route.address).await;
        Ok(Arc::new(won.value))
    }

    fn route(&self) -> Option<ot_client::route::RouteKind> {
        self.current
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|(route, _)| route.kind)
    }

    async fn failback(&self) -> Option<Arc<ot_client::Client>> {
        let (current, took) = self
            .current
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()?;
        let better = ot_client::route::better_than(
            &ot_client::route::routes(&self.addresses()),
            current.kind,
        );
        if better.is_empty() {
            return None;
        }
        let won = self.race(&better).await.won?;
        if !ot_client::route::worth_failing_back(won.took, took) {
            return None;
        }
        self.set_current(won.route, won.took);
        Some(Arc::new(won.value))
    }

    fn attempts(&self) -> Vec<ot_client::Attempt> {
        self.attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    async fn test_connection(&self) -> Vec<ot_client::Attempt> {
        // Every route, each alone, so the list says which ones work, not only the fastest.
        let mut tried = Vec::new();
        for route in ot_client::route::routes(&self.addresses()) {
            tried.extend(self.race(&[route]).await.attempts);
        }
        tried
    }

    fn tunnel_endpoint(&self) -> Option<ot_client::TunnelEndpoint> {
        Some(ot_client::TunnelEndpoint {
            addresses: self.addresses(),
            fingerprint: self.fingerprint.clone(),
            token: self.token.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_input_that_waits_is_merged_without_losing_a_press_or_a_letter() {
        use ot_client::{HostDeviceInput as Input, HostDeviceTouch as Touch};
        let to = |device: &str, input| DeviceCall::Input {
            device_id: device.to_owned(),
            input,
        };
        let touch = |phase, x| Input::Touch { phase, x, y: 0.5 };
        let text = |text: &str| Input::Text {
            text: text.to_owned(),
        };
        let mut waiting = to("a", touch(Touch::Move, 0.1));
        assert_eq!(waiting.absorb(to("a", touch(Touch::Move, 0.2))), None);
        assert_eq!(waiting, to("a", touch(Touch::Move, 0.2)));
        let up = to("a", touch(Touch::Up, 0.2));
        assert_eq!(waiting.absorb(up.clone()), Some(up));
        let elsewhere = to("b", touch(Touch::Move, 0.3));
        assert_eq!(waiting.absorb(elsewhere.clone()), Some(elsewhere));

        let mut typed = to("a", text("he"));
        assert_eq!(typed.absorb(to("a", text("y"))), None);
        assert_eq!(typed, to("a", text("hey")));

        let scroll = |x, dy| Input::Scroll {
            x,
            y: 0.5,
            dx: 0.0,
            dy,
        };
        let mut turned = to("a", scroll(0.1, 0.25));
        assert_eq!(turned.absorb(to("a", scroll(0.2, 0.5))), None);
        assert_eq!(turned, to("a", scroll(0.2, 0.75)));
    }

    fn invalid(message: &str) -> ot_client::ClientError {
        ot_client::ClientError::Call(ot_api::ApiError::Invalid(message.to_owned()).into())
    }

    #[test]
    fn only_an_event_cursor_error_is_a_stale_cursor() {
        assert_eq!(cursor_too_old_failure().kind, FailureKind::CursorTooOld);
        // A stuck call is not a broken connection, and its screen says so.
        let stuck = failure_of(&ot_client::ClientError::RequestTimeout);
        assert_eq!(stuck.kind, FailureKind::TimedOut);
        assert!(!stuck.is_unreachable() && stuck.is_unanswered());
        assert_eq!(stuck.display().as_deref(), Some(TIMED_OUT));
        // The kind comes from the code, never the message text.
        assert_eq!(
            failure_of(&invalid("that event cursor is older than the daemon keeps")).kind,
            FailureKind::Invalid
        );
        // The Cursor agent driver names itself in its own refusals.
        assert_eq!(
            failure_of(&invalid("invalid input: Cursor needs at least one target")).kind,
            FailureKind::Invalid
        );
    }
}
