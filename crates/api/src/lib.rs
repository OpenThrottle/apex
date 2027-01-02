//! The typed JSON-RPC 2.0 contract (jsonrpsee method traits) shared by the daemon and every client.
//!
//! [`OtApiServer`] is implemented by `ot-service`; [`OtApiClient`] is implemented for every
//! jsonrpsee client, so `ot-client` gets the typed methods for free (ADR-14).

// `plan.page` takes one param per filter (the wire shape its callers rely on), and the `rpc`
// macro's generated methods do not carry a method-level allow.
#![allow(clippy::too_many_arguments)]

mod actions;
mod agent_client;
mod attachment;
mod automation_state;
mod automation_worktrees;
mod automations;
mod browser;
mod chain;
mod chat;
mod chat_changes;
mod chat_continue;
mod chat_edit;
mod chat_files;
mod chat_rewind;
mod cleanup;
mod command_questions;
mod command_runs;
mod command_steps;
mod composer_draft;
mod devices;
mod diagnostics;
mod endpoints;
mod environment;
mod error;
mod event;
mod files;
mod fs;
mod host;
mod id;
mod identity;
mod issues;
mod keep_awake;
mod local_models;
mod machines;
mod mcp;
mod model;
mod one_password;
mod page;
mod pairing;
mod path;
mod permissions;
mod phone;
mod power;
mod preview_tunnel;
mod project;
mod project_context;
mod pull_request_agent;
mod relay;
mod repository_pull;
mod run;
mod secret_requests;
mod session_import;
mod settings;
mod skills;
mod source_control;
mod storage;
mod system;
mod task_review;
mod textgen;
mod themes;
mod triage;
mod updates;
mod usage;
pub mod version;
mod visual;
mod wake;
mod webhook_relay;

pub use agent_client::{AGENT_TOKEN_ENV, IssuedAgentClient, NewAgentClient};
pub use attachment::{AttachmentData, MAX_RPC_MESSAGE_BYTES, ScreenshotData};
pub use browser::{
    BROWSER_GRANT_ENV, BrowserAgentOwner, BrowserAgentPresence, BrowserAgentTab,
    BrowserAgentTabReport, BrowserAgentTabs, BrowserCaptured, BrowserColorScheme, BrowserEndpoint,
    BrowserFound, BrowserImportSite, BrowserImportSites, BrowserImportSource, BrowserImported,
    BrowserInput, BrowserInstall, BrowserKeyKind, BrowserLocation, BrowserMouseButton,
    BrowserMouseKind, BrowserOpened, BrowserPickAction, BrowserPickHover, BrowserPicked,
    BrowserPickedElement, BrowserProfile, BrowserProfileRecord, BrowserRecording,
    BrowserRecordingStarted, BrowserStatus, BrowserTab, BrowserTabLive, BrowserTabStream,
    BrowserTabs, BrowserViewport, NewBrowserProfile, browser_modifiers,
};
use jsonrpsee::core::SubscriptionResult;
use jsonrpsee::proc_macros::rpc;
use jsonrpsee::types::ErrorObjectOwned;
pub use ot_domain as domain;
use ot_domain::{
    AccessDefaults, ActionShortcut, ActionSuggestion, Activity, AddedFolder, AgentClient,
    AgentClientId, AgentDefaults, AgentFeedback, AgentFeedbackId, AgentModels, AgentStatus,
    AgentTier, AgentUpdateResult, AgentsOff, ArtifactId, ArtifactKind, Attachment, AttachmentId,
    AutomationDraft, AutomationId, AutomationRun, AutomationRunId, AutomationSpec,
    BrowserProfileId, BrowserSites, BrowserTabId, ChainId, ChainSettings, Chat, ChatAccess,
    ChatBulkAction, ChatBulkResult, ChatChild, ChatCounts, ChatGoal, ChatGroup, ChatGroupId,
    ChatId, ChatIssueLink, ChatListItem, ChatListView, ChatRule, ChatRuleId, ChatSecretFile,
    ChatSecretId, ChatSort, ChatState, ChatTurn, ChatTurnId, Checkout, CheckoutId, CloneEvent,
    CloneStart, CloneStatus, ContextItem, ContextItemId, ContextItemPatch, ContextOverrideMode,
    CreatedRepository, Device, DeviceId, DeviceScopes, DiscoveryReport, DraftReviewComment,
    DraftReviewCommentId, DriverCapabilities, FiledFeedback, ForgeAccess, ForgeKind, GoalAction,
    HideReason, Issue, IssueComment, IssueCounts, IssueFilter, IssueLabel, IssueMilestone,
    IssuePriority, IssueStateReason, IssueSummary, IssueTrackerKind, IssueTransition, IssueType,
    IssueUser, JiraProject, JobId, LastActivity, LinearTeam, LinkedWork, Loop, LoopCommands,
    LoopCommandsSetting, LoopId, LoopListKind, McpField, McpScope, McpTransport, MergeMethod,
    MessageKind, MessageStatus, NewAgentFeedback, NewAutomation, NewCheckout, NewContextItem,
    NewDraftReviewComment, NewFeedback, NewIssue, NewNote, NewPlan, NewProject, NewProjectAction,
    NewProjectRemote, NewRepository, NewTask, NewTaskReviewComment, Note, NoteId, NotePatch,
    OutputChunk, PermissionChoice, Plan, PlanDraft, PlanId, PlanIssueLink, PlanMessage, PlanPatch,
    PlanRun, PlanSort, PlanTag, ProjectAction, ProjectActionId, ProjectActionPatch, ProjectConfig,
    ProjectFolder, ProjectFolderId, ProjectId, ProjectPatch, PublishedRepository,
    PullRequestCapabilities, PullRequestDetail, PullRequestFilesPage, PullRequestFilter,
    PullRequestSearch, PullRequestSort, PullRequestSortOrder, PullRequestStack, PullRequestViewId,
    PullRequestWrite, QuestionAnswers, QuestionAttachments, RemoteOwner, RemoteRepository,
    Repository, RepositoryId, RepositoryPatch, RepositoryPullRequest, RepositoryRule,
    RepositoryRuleId, ResolvedCheckout, ResolvedLoopCommands, ResolvedSetting, RevertedPullRequest,
    ReviewGuide, ReviewVerdict, RuleSpec, RunId, RunMcpServer, RunSkill, RunStatus,
    SavedPullRequestView, ScopedSetting, SearchResults, SearchSource, SessionId, SettingInspection,
    SettingKey, SettingsScope, SkillCallEntry, SkillCallPath, SkillName, SkillScope,
    SkillVisibility, StackActionResult, Task, TaskDraft, TaskId, TaskOutcomeSummary, TaskPatch,
    TaskReviewComment, TaskReviewCommentId, TaskReviewRound, ThreadModeDefaults, TurnEdit,
    UnixMillis, UsageConsent, UsageConsentKind, UsageModelPricing, UsagePrice, UsageRange,
    UsageSource, UsageSourceId, ViewedFile, WebhookConfig, WebhookDelivery, WorkArtifact,
    WorkSession, WorkStatus, WorkspaceImport, WorktreeCommandKind, WorktreeCommands,
    WorktreeSettingsPatch,
};
use ot_domain::{AnsweredBy, CommandQuestion};
pub use visual::RecordedVisual;

pub use actions::{
    MAX_RUNNING_SHELLS, MAX_TERMINAL_URLS, PREVIEW_WAIT, TERMINAL_FOREGROUND_IGNORED,
    TERMINAL_ID_ENV, TERMINAL_READ_MAX_SCROLLBACK, TERMINAL_SEARCH_MAX_MATCHES, TerminalEvent,
    TerminalExit, TerminalForeground, TerminalId, TerminalKind, TerminalOutput, TerminalScreenText,
    TerminalSearchMatch, TerminalSearchResult, TerminalStatus, TerminalSummary, TerminalUrlTarget,
};
pub use automation_state::{AutomationStateEntry, AutomationStateOf, SavedValue};
pub use automation_worktrees::{
    AutomationWorktree, AutomationWorktreeSize, AutomationWorktreeState, AutomationWorktreeSummary,
    KeptWorktree, PrunedBranch, RemovedAutomationWorktree, WorktreeRemoval,
    summarize_automation_worktrees,
};
pub use automations::{
    AUTOMATION_OVERTAKEN_RUNS, AUTOMATION_RECENT_RUNS, AUTOMATION_RUNS_DEFAULT,
    AUTOMATION_RUNS_MAX, AllowedCommandGrant, AutomationListChanged, AutomationListItem,
    AutomationPreview, AutomationRunStarted, ItemLimit, ItemSourceInfo, ItemTestResult,
    ItemWatchStatus, RunSubjectName, WEBHOOK_DELIVERIES_DEFAULT, WebhookCreated,
    WebhookDeliveriesChanged, WebhookInfo, WebhookRotated, WebhookTestResult,
    automation_runs_limit,
};
pub use chain::{
    ChainDetail, ChainItem, ChainPlan, ChainSettingsPatch, ChainTreeRow, DelegatedItem,
    DelegatedWork, LoopChildren, LoopDelegated, LoopItem, LoopSettingsPatch, LoopStartOutcome,
    LoopStartResult, LoopStarted, LoopsOverview, RECENT_LOOPS_DEFAULT, RECENT_LOOPS_MAX,
};
pub use chat::{
    AgentSessionChange, AutomationGrantOffer, AutomationGrantScope, CHAT_PAGE_DEFAULT,
    CHAT_PAGE_MAX, CHAT_TURNS_DEFAULT, CHAT_TURNS_MAX, CHILD_STARTED_EVENT, ChatAppCall,
    ChatAppResolution, ChatAppResource, ChatFindResult, ChatFindTurn, ChatSent, ChatSession,
    ChatStreamEvent, ChatTurnEvents, ChatTurnsPage, ChildStarted, DelegateTarget, NewWorktree,
    RECENT_PROMPTS, RepositoryGrantOffer, SessionActivity, SessionContext, SessionCost,
    SessionSettings, SessionTarget, SessionToolCall, TurnSettings, WorktreePrepared,
    chat_page_limit, chat_turns_limit,
};
pub use chat_changes::{
    ChangesBase, ChatChanges, ChatCommit, ChatCommits, CommitsScope, CommittedChange, DiffHunk,
    DiffLine, DiffLineKind, FileChangeKind, FileDiff, GitActionError, GitActionStep,
    PushConfirmation, RepoActionResult, RepoChanges, RepoDiff, ShipMessages,
};
pub use chat_continue::{
    ChatContinuation, ChatHistory, ContinuationDirection, ContinueManifest, ContinueResult,
    ContinueTarget, MAX_PACK_BYTES, PACK_CHUNK_BYTES, PackEvent, PackKind, PackRepository,
    PackTurn, ReceivedChat,
};
pub use chat_edit::EditFromResult;
pub use chat_files::{
    CHAT_FILE_TEXT_MAX, ChatFileChunk, ChatFileContent, ChatFileEntry, ChatFileList,
    ChatFileWritten,
};
pub use chat_rewind::{RewindConfirm, RewindPreview, RewindRepo, RewindResult, RewoundRepo};
pub use cleanup::{
    CleanupAction, CleanupPolicy, FreedFolder, WorktreeCleanupEntry, WorktreeCleanupEvent,
};
pub use command_questions::{CommandAsk, CommandAskState, OpenCommandQuestion};
pub use command_runs::{
    COMMAND_EVENT_MAX, COMMAND_LOG_PAGE_DEFAULT, COMMAND_LOG_PAGE_MAX, CommandLogEvent,
    CommandLogPage, CommandRunDetail, CommandRunEvent, CommandStepItem, CommandStepOutput,
    CommandStepState, command_log_page_limit,
};
pub use command_steps::{CommandStepCall, CommandStepEnd, CommandStepStart};
pub use composer_draft::{
    ComposerDraft, ComposerDraftEntry, ComposerDraftItem, ComposerDraftTarget, ComposerStash,
    ComposerStashContent, DraftContext, DraftMarkup, DraftMarkupEntry, MAX_COMPOSER_STASHES,
    MAX_DRAFT_ITEMS, Mark, MarkColor, MarkShape,
};
pub use devices::{
    DEVICES_GRANT_ENV, HostDevice, HostDeviceAccess, HostDeviceAction, HostDeviceAgentList,
    HostDeviceAgentUse, HostDeviceButton, HostDeviceChange, HostDeviceChoice, HostDeviceControl,
    HostDeviceControls, HostDeviceElement, HostDeviceHelper, HostDeviceHelperState,
    HostDeviceHelperStatus, HostDeviceInput, HostDeviceInspection, HostDeviceKind,
    HostDeviceKindStatus, HostDeviceModifiers, HostDeviceOutcome, HostDevicePermission,
    HostDeviceReply, HostDeviceRequirement, HostDeviceRotation, HostDeviceScreenshot,
    HostDeviceSetting, HostDeviceSize, HostDeviceSource, HostDeviceSourceCheck,
    HostDeviceSourceState, HostDeviceState, HostDeviceStream, HostDeviceTab, HostDeviceTabs,
    HostDeviceTool, HostDeviceToolState, HostDeviceToolVersion, HostDeviceTouch,
    HostDeviceVersions, HostDevicesStatus, host_of_device,
};
pub use diagnostics::{
    ChildProcess, Failure, FailureSource, Failures, LogCursor, LogFollow, LogLevel, LogLine,
    LogPage, LogQuery, ProcessList, ProcessOwner, ResourceHistory, ResourceSample, SlowSpan,
    SpanOutcome, TimeRange, TraceExportError, TraceExportSource, TraceExportState, TraceExportTest,
    TraceReport, TraceSummaryRow,
};
pub use endpoints::{
    Endpoint, EndpointKind, Endpoints, TailscaleState, TailscaleStatus,
    ordered as ordered_endpoints,
};
pub use environment::{Environment, MAX_NAME_CHARS, clean_name};
pub use error::{ApiError, AutomationField, CheckoutProblem, Conflict, FieldError, codes};
pub use event::{
    Change, EntityChanged, FEED_PAGE_DEFAULT, FEED_PAGE_MAX, FeedEvent, FeedItem, FeedKind,
    FeedPage, InputKind, TaskStatusChanged, feed_page_limit,
};
pub use files::{
    CHECKOUT_FILES_MAX, CheckoutFiles, FileKind, FileMatch, FileSearchParams, FileSearchResult,
};
pub use fs::{DirectoryEntry, DirectoryListing, LIST_DIRECTORIES_MAX};
pub use host::{
    HostCpu, HostDisk, HostMemory, HostNotice, HostNoticeKind, HostNoticeRun, HostRun, HostStats,
    MemoryPressure,
};
pub use id::{
    ID_RESOLVE_DEFAULT, ID_RESOLVE_MAX, ITEM_RESOLVE_MAX, IdMatch, ResolvedItem, ResolvedKind,
    id_resolve_limit, item_resolve_ids,
};
pub use identity::{IDENTITY_PATH, IdentityProof, MAX_NONCE_BYTES, from_hex, identity_message};
pub use issues::{IssueCredentialStatus, IssueCredentialUpdate, IssueList, IssuesStatus};
pub use keep_awake::{KeepAwakeSetting, KeepAwakeSettingUpdate};
pub use local_models::{
    LocalEndpointConfig, LocalEndpointKey, LocalEndpointKind, LocalEndpointPreset,
    LocalEndpointState, LocalEndpointUpdate, LocalModelsTest, normalize_base_url,
};
pub use machines::{
    LinkState, LinkedMachine, LocalToken, MAX_MACHINE_NAME, MachineCredentials, MachineGrant,
    MachineOffer, OfferResult, PendingLink, RemoteChild, SshStep, SshTest, clean_machine_name,
    machine_name_from,
};
pub use mcp::{
    McpCatalogEntry, McpCopy, McpDifferingSet, McpDuplicateSet, McpDuplicates,
    McpImportCandidateState, McpImportFileState, McpImportPick, McpImportScan, McpImported,
    McpInstancePatch, McpInstanceRef, McpInstanceState, McpOAuthStarted, McpRepositoryOverride,
    McpRepositoryTransport, McpResolved, McpSecretSaved, NewMcpInstance,
};
pub use model::{
    ModelFetchEvent, ModelFetchOutcome, ModelFetchProgress, ModelFetchStart, ModelFetchState,
    ModelStatus,
};
pub use one_password::{
    OnePasswordConfig, OnePasswordFailure, OnePasswordMode, OnePasswordStatus, OnePasswordToken,
    OnePasswordTokenSource, OnePasswordUpdate, SecretCheck, SecretCheckProblem, SecretField,
    SecretReferenceUse,
};
pub use page::{
    CLEANUP_LOG_DEFAULT, CLEANUP_LOG_MAX, Cursor, PLAN_PAGE_DEFAULT, PLAN_PAGE_MAX, Page, PlanPage,
    cleanup_log_limit, plan_page_limit,
};
pub use pairing::{
    AGENT_PATH, AccessOutcome, AccessRequest, AccessTicket, PAIR_PATH, PairedDevice, PairingInvite,
    PairingPayload, PayloadError, fingerprint_of, normalize_fingerprint, to_hex,
};
pub use path::{
    PathInfo, PathSource, PathUpdate, STATIC_PATH, ShadowKind, ShellFailure, ShellShadow,
    WELL_KNOWN_DIRS, check_extra_path, well_known_dirs,
};
pub use permissions::{Permission, PermissionState, PermissionStatus};
pub use phone::{DEFAULT_PHONE_BIND, PhoneAccess, PhoneAccessUpdate, check_advertise, parse_bind};
pub use power::PowerStatus;
pub use preview_tunnel::{
    TUNNEL_FORWARD_HEADER, TUNNEL_PATH, TUNNEL_PORT_HEADER, TUNNEL_PROTOCOL, TUNNEL_TAB_HEADER,
    http_host_port,
};
pub use project::{
    Base64Bytes, PlanActivity, ProjectAvatar, ProjectSummary, RepositoryActivity, RunTarget,
    RunTargetSource,
};
pub use project_context::{
    AgentWork, ContextImage, ContextItemSummary, ContextSourceSummary, PlanContext,
};
pub use pull_request_agent::AgentPullRequestWrite;
pub use relay::{RelayAccess, RelayUpdate};
pub use repository_pull::{PullOutcome, PullResult, RepositoryPullStatus};
pub use run::{NextTask, RunSettled};
pub use secret_requests::{
    NewChatSecret, SecretAnswer, SecretRequest, SecretRequestState, SecretTarget, SecretText,
    TURN_GRANT_ENV,
};
pub use session_import::{
    SessionImportProgress, SessionImportRequest, SessionImportRow, SessionImportRowKind,
    SessionImportScan, SessionImportSkip, SessionImportSourceCount, SessionImportState,
};
pub use settings::{
    ForgeCredentialStatus, ForgeCredentialUpdate, ProjectOverrides, RepositoriesLocationState,
    RepositoryOverrides, SettingEntry, SettingsOverrides, WorktreeSettingsState,
};
pub use skills::{
    CatalogSkill, DiscoveredSkill, RepositorySkills, SKILL_DEPTH_MAX, SKILL_FILE_MAX_BYTES,
    SKILL_FILES_MAX, SkillCatalog, SkillCopy, SkillCopyDifference, SkillDifferences, SkillEntry,
    SkillFileBody, SkillFileComparison, SkillFileContent, SkillFileDifference, SkillFileEntry,
    SkillFolder, SkillFrontmatterField, SkillLineDifference, SkillSource,
};
pub use source_control::{ForgeAuth, ForgeRow, Resolved, SourceControlStatus, VcsRow, VcsState};
pub use storage::{
    RetentionPreview, StorageReclaimState, StorageReclaimed, StorageRetention, StorageSummary,
    StorageUsage,
};
pub use system::{DaemonInfo, ModelCacheInfo, PairedDevices};
pub use task_review::{TaskChanges, TaskCommit, TaskReview};
pub use textgen::{
    TextGenConfig, TextGenKey, TextGenMode, TextGenProvider, TextGenState, TextGenTest,
    TextGenUpdate, TextGeneration,
};
pub use themes::{
    PublishedTheme, PublishedThemeFile, PublishedThemeImage, PublishedThemes, ThemeDefault,
    ThemeImageChunk, ThemeProblem,
};
pub use triage::TriagePrepared;
pub use updates::{UPDATE_TRACKS, UpdateState, UpdateStatus};
pub use usage::{
    SKILL_CALLS_DEFAULT, SKILL_CALLS_MAX, SKILL_USAGE_DEFAULT_DAYS, SKILL_USAGE_MAX_DAYS,
    SkillUsageDetail, SkillUsageSummary, UsageCostByType, UsageDay, UsageDays, UsageLimits,
    UsageSourceDraft, UsageSourceTest, UsageSourceToken, UsageSummary, skill_calls_limit,
};
pub use uuid::Uuid;
pub use wake::{WakeSetting, WakeSettingUpdate};
pub use webhook_relay::{
    WebhookRelayGap, WebhookRelayStatus, WebhookRelayUpdate, WebhookSenderUpdate,
};

/// How many tasks `task.listByCategory` returns when the caller names no limit, and the most it
/// ever returns.
pub const TASK_BY_CATEGORY_DEFAULT: u32 = 50;
pub const TASK_BY_CATEGORY_MAX: u32 = 200;

/// `task.listByCategory`'s `limit`: [`TASK_BY_CATEGORY_DEFAULT`] when absent, else clamped to
/// `1..=`[`TASK_BY_CATEGORY_MAX`].
#[must_use]
pub fn task_by_category_limit(limit: Option<u32>) -> u32 {
    limit.map_or(TASK_BY_CATEGORY_DEFAULT, |limit| {
        limit.clamp(1, TASK_BY_CATEGORY_MAX)
    })
}

/// The result every method returns over the wire.
pub type RpcResult<T> = Result<T, ErrorObjectOwned>;

/// The daemon's API. Method names are `<area>.<verb>`.
#[rpc(server, client)]
pub trait OtApi {
    /// A cheap round trip, for health checks and latency baselines.
    #[method(name = "system.ping")]
    async fn ping(&self) -> RpcResult<String>;

    /// What `ot doctor` reports from inside the daemon: version, pid, uptime, schema version,
    /// model cache and log location (ADR-21).
    #[method(name = "system.info")]
    async fn system_info(&self) -> RpcResult<DaemonInfo>;

    /// Start pairing a phone (ADR-10): returns the payload to show as a QR code, which carries a
    /// one-time secret that works once and for a few minutes. Local clients only: a paired phone
    /// cannot pair more phones. The device that pairs gets `scopes` (Full when none, plan
    /// 01a2a1cb R5).
    #[method(name = "pairing.begin", param_kind = map)]
    async fn pairing_begin(&self, scopes: Option<DeviceScopes>) -> RpcResult<PairingInvite>;

    /// Exchange a pairing secret for a per-device token. The only call a connection that has not
    /// authenticated may make, and only on the daemon's pairing path. The token is returned once.
    #[method(name = "pairing.complete", param_kind = map)]
    async fn pairing_complete(&self, secret: String, name: String) -> RpcResult<PairedDevice>;

    /// Ask to be let in without a QR code (plan 01a2a1cb, R4). On the pairing path, not
    /// authenticated: the new device sends its name and gets a ticket whose code it shows. At most
    /// 8 requests wait at once, for ten minutes each.
    #[method(name = "pairing.request", param_kind = map)]
    async fn pairing_request(&self, name: String) -> RpcResult<AccessTicket>;

    /// How a request stands. On the pairing path; the ticket's secret proves who is asking. An
    /// approved answer carries the token, once.
    #[method(name = "pairing.poll", param_kind = map)]
    async fn pairing_poll(&self, id: String, secret: String) -> RpcResult<AccessOutcome>;

    /// The requests waiting for approval. Local clients and devices with `admin`.
    #[method(name = "pairing.requests")]
    async fn pairing_requests(&self) -> RpcResult<Vec<AccessRequest>>;

    /// Follow the waiting requests: the whole list on subscribing, and again whenever it changes.
    #[subscription(
        name = "pairing.subscribeRequests" => "pairing.requestsChanged",
        unsubscribe = "pairing.unsubscribeRequests",
        item = Vec<AccessRequest>
    )]
    async fn pairing_subscribe_requests(&self) -> SubscriptionResult;

    /// Approve the request showing `code` and give its device `scopes` (Standard when none; `read`
    /// is always kept). A wrong code counts against the pairing lockout. Local clients and devices
    /// with `admin`.
    #[method(name = "pairing.approve", param_kind = map)]
    async fn pairing_approve(
        &self,
        code: String,
        scopes: Option<DeviceScopes>,
    ) -> RpcResult<Device>;

    /// Turn a request down. The device is told. Local clients and devices with `admin`.
    #[method(name = "pairing.deny", param_kind = map)]
    async fn pairing_deny(&self, id: String) -> RpcResult<()>;

    /// The machines this daemon is linked to (plan 01a2a1cb, R11): name, routes, scopes and last
    /// use, no secret. Needs `read`. Any `machines/*.json` files left by hand are imported first.
    #[method(name = "machines.list")]
    async fn machines_list(&self) -> RpcResult<Vec<LinkedMachine>>;

    /// Link a machine by its pairing code (`ot-pair://…`): this daemon becomes a device of it,
    /// with the scopes that code carries. `name` is what to call it here (the machine's own name
    /// by default). Local clients and devices with `admin`.
    #[method(name = "machines.link", param_kind = map)]
    async fn machines_link(&self, target: String, name: Option<String>)
    -> RpcResult<LinkedMachine>;

    /// The host aliases in the user's `~/.ssh/config`, to offer when adding an SSH host. Local
    /// clients and devices with `admin`.
    #[method(name = "machines.sshAliases")]
    async fn machines_ssh_aliases(&self) -> RpcResult<Vec<String>>;

    /// Check an SSH host without changing it (plan 01a2a1cb, R9): can this machine sign in to
    /// `target` (an alias from `~/.ssh/config`, or `user@host[:port]`) without a prompt, what is it
    /// running on, and is the right `otd` installed. Each stage says how it went; a host that needs
    /// a password or code first reports `needsLogin`. Local clients and devices with `admin`.
    #[method(name = "machines.testSsh", param_kind = map)]
    async fn machines_test_ssh(&self, target: String) -> RpcResult<SshTest>;

    /// Open the first connection to an SSH host in a terminal the app shows (local clients only),
    /// so a password, a passphrase or a one-time code can be typed there. It leaves a connection
    /// open for ten minutes, which `machines.addSsh` and `machines.testSsh` reuse; no secret is
    /// stored. A sign-in already running for that host is returned instead of a second.
    #[method(name = "machines.sshLogin", param_kind = map)]
    async fn machines_ssh_login(&self, target: String) -> RpcResult<TerminalSummary>;

    /// Add an SSH host as a linked machine (plan 01a2a1cb, R9). Over the connection `machines.sshLogin`
    /// opened (or a key that needs no prompt), this daemon installs or reuses a matching `otd` in
    /// `~/.openthrottle/bin/` on the host, starts it with no network listener, makes a device token
    /// there and keeps a forward to it; the machine's route is `ssh`. `name` is what to call it
    /// (the host's own name by default). Local clients and devices with `admin`.
    #[method(name = "machines.addSsh", param_kind = map)]
    async fn machines_add_ssh(
        &self,
        target: String,
        name: Option<String>,
    ) -> RpcResult<LinkedMachine>;

    /// Link a machine by a short code: ask the daemon at `address` (`host:port`) to let this one
    /// in, and return the code to read out there. The wait goes on in the background; see
    /// `machines.pending`. Local clients and devices with `admin`.
    #[method(name = "machines.requestLink", param_kind = map)]
    async fn machines_request_link(
        &self,
        address: String,
        name: Option<String>,
    ) -> RpcResult<PendingLink>;

    /// The links being made by code, and how each stands. Local clients and devices with `admin`.
    #[method(name = "machines.pending")]
    async fn machines_pending(&self) -> RpcResult<Vec<PendingLink>>;

    /// Stop waiting for a link made by code. Local clients and devices with `admin`.
    #[method(name = "machines.cancelLink", param_kind = map)]
    async fn machines_cancel_link(&self, id: String) -> RpcResult<()>;

    /// Call a linked machine something else. Local clients and devices with `admin`.
    #[method(name = "machines.rename", param_kind = map)]
    async fn machines_rename(&self, name: String, new_name: String) -> RpcResult<LinkedMachine>;

    /// Unlink a machine: this daemon revokes its own device token on that machine, then forgets
    /// it. Answers whether the other side was reached and revoked it; when it was not (offline),
    /// the machine is forgotten anyway and the token should be revoked there by hand. Local
    /// clients and devices with `admin`.
    #[method(name = "machines.unlink", param_kind = map)]
    async fn machines_unlink(&self, name: String) -> RpcResult<bool>;

    /// What a client needs to connect to a linked machine, token included. Local clients and an
    /// agent's tool server that may launch work: never a paired device.
    #[method(name = "machines.credentials", param_kind = map)]
    async fn machines_credentials(&self, name: String) -> RpcResult<MachineCredentials>;

    /// Record that a client reached `name`, and keep the addresses the
    /// machine now advertises. Local clients and an agent's tool server that may launch work.
    #[method(name = "machines.seen", param_kind = map)]
    async fn machines_seen(&self, name: String, addresses: Vec<String>) -> RpcResult<()>;

    /// The linked machines this device has not yet been offered a token for (plan 01a2a1cb, R3):
    /// one entry for each machine linked before the device was paired, or since. Empty for a
    /// local client. Needs `read`.
    #[method(name = "machines.offers")]
    async fn machines_offers(&self) -> RpcResult<Vec<MachineOffer>>;

    /// Accept offers by machine name: this daemon asks each machine, over its own link, to mint a
    /// device token with the scopes of the caller's token here, and hands the tokens back. A
    /// machine that fails stays on offer. Needs `read`.
    #[method(name = "machines.acceptOffers", param_kind = map)]
    async fn machines_accept_offers(&self, names: Vec<String>) -> RpcResult<Vec<OfferResult>>;

    /// Turn offers down: they are not offered to this device again. Needs `read`.
    #[method(name = "machines.declineOffers", param_kind = map)]
    async fn machines_decline_offers(&self, names: Vec<String>) -> RpcResult<()>;

    /// Make a device token directly, with no pairing code, for a daemon this one has linked
    /// (plan 01a2a1cb, R3). The caller must hold every scope it asks for. Local clients and
    /// devices with `admin`.
    #[method(name = "device.mint", param_kind = map)]
    async fn device_mint(&self, name: String, scopes: DeviceScopes) -> RpcResult<PairedDevice>;

    /// Every address a client can reach this daemon at right now, best route first, each with its
    /// kind (LAN, Tailscale, VPN or typed public). A paired client asks on every connect and keeps
    /// the answer, so it follows the daemon from one network to another (plan 01a2a1cb, R7).
    #[method(name = "endpoints.get")]
    async fn endpoints_get(&self) -> RpcResult<Endpoints>;

    /// Whether the daemon serves phones, and where: the saved setting plus what is listening now.
    #[method(name = "phoneAccess.get")]
    async fn phone_access_get(&self) -> RpcResult<PhoneAccess>;

    /// Turn phone access on or off, or change its addresses, without restarting the daemon: only
    /// the TCP listener starts or stops (turning it off closes every open phone connection). The
    /// setting is saved in the data folder, so it survives a restart. Local clients only, and not
    /// while `--tcp` / `OTD_TCP` decided this run (see [`PhoneAccess::fixed_by`]).
    #[method(name = "phoneAccess.set", param_kind = map)]
    async fn phone_access_set(&self, update: PhoneAccessUpdate) -> RpcResult<PhoneAccess>;

    /// The relay setting ("Reach this Mac from anywhere") and whether `otd` is connected to the
    /// relay now (plan 01a2a1cb, R2).
    #[method(name = "relay.get")]
    async fn relay_get(&self) -> RpcResult<RelayAccess>;

    /// Turn the relay route on or off, or change the relay's URL. `otd` then opens or closes its
    /// one outbound connection at once; the setting is saved. Local clients only.
    #[method(name = "relay.set", param_kind = map)]
    async fn relay_set(&self, update: RelayUpdate) -> RpcResult<RelayAccess>;

    /// The webhook relay (plan 01a2a1b8): the URL in use, whether `otd` is pulling from it, the
    /// last pull, the gap notice and the automations whose senders need a new URL. Local clients only.
    #[method(name = "webhookRelay.get")]
    async fn webhook_relay_get(&self) -> RpcResult<WebhookRelayStatus>;

    /// Change the webhook relay's URL (empty is the default). `otd` reconnects at once. Local
    /// clients only.
    #[method(name = "webhookRelay.set", param_kind = map)]
    async fn webhook_relay_set(&self, update: WebhookRelayUpdate) -> RpcResult<WebhookRelayStatus>;

    /// Dismiss the gap notice, or (with an automation) that automation's "update the sender" notice.
    /// Local clients only.
    #[method(name = "webhookRelay.dismiss", param_kind = map)]
    async fn webhook_relay_dismiss(
        &self,
        // Its former name on the wire: a client that sent it and was not understood would dismiss
        // the gap notice instead.
        #[argument(rename = "scheduleId")] automation_id: Option<AutomationId>,
    ) -> RpcResult<WebhookRelayStatus>;

    /// The PATH the daemon runs with, where it came from, and the saved `extra_path` (`ot path`).
    #[method(name = "path.get")]
    async fn path_get(&self) -> RpcResult<PathInfo>;

    /// Add directories to, or remove them from, `extra_path`. It is saved in the data folder and
    /// applies at once: agents are looked up again on the new PATH. Local clients only.
    #[method(name = "path.set", param_kind = map)]
    async fn path_set(&self, update: PathUpdate) -> RpcResult<PathInfo>;

    /// Read the agents' session folders (Claude Code, Codex, Pi) and group what is there into the
    /// import picker's rows, one per repository. Read-only, and only when a client asks: `otd`
    /// never scans on its own. Local clients only.
    #[method(name = "sessionImport.scan")]
    async fn session_import_scan(&self) -> RpcResult<SessionImportScan>;

    /// Start importing the chosen rows (or what the picker pre-selects) as a job; it returns at
    /// once with the job's progress. `INVALID` when an import already runs. Local clients only.
    #[method(name = "sessionImport.start", param_kind = map)]
    async fn session_import_start(
        &self,
        request: SessionImportRequest,
    ) -> RpcResult<SessionImportProgress>;

    /// The import job's progress: sessions read of the total, chats written, sessions skipped
    /// with reasons, and the chats still waiting for the search index.
    #[method(name = "sessionImport.progress")]
    async fn session_import_progress(&self) -> RpcResult<SessionImportProgress>;

    /// Stop the import before its next session; what it wrote stays. Does nothing when none
    /// runs. Local clients only.
    #[method(name = "sessionImport.cancel")]
    async fn session_import_cancel(&self) -> RpcResult<SessionImportProgress>;

    /// Remember that the one-time "Found N sessions" card was dismissed, across restarts of
    /// `otd`. Local clients only.
    #[method(name = "sessionImport.dismissCard")]
    async fn session_import_dismiss_card(&self) -> RpcResult<()>;

    /// The latest reading of the daemon's machine: memory and its pressure, CPU, load, disks
    /// (marking the one holding the data folder) and the active agent runs, largest memory first.
    #[method(name = "host.stats")]
    async fn host_stats(&self) -> RpcResult<HostStats>;

    /// Follow the machine's readings: one now, then one every 10 s while subscribed.
    #[subscription(
        name = "host.subscribe" => "host.event",
        unsubscribe = "host.unsubscribe",
        item = HostStats
    )]
    async fn host_subscribe(&self) -> SubscriptionResult;

    /// Follow the notices that hold: the list now, then on every change. A host health notice is
    /// raised once, not again within its cooldown, and leaves when its condition ends. One of a
    /// failed settle script leaves with its terminal, and one of a repository that could not be
    /// checked for new issues or pull requests once a check works.
    #[subscription(
        name = "host.subscribeNotices" => "host.noticeEvent",
        unsubscribe = "host.unsubscribeNotices",
        item = Vec<HostNotice>
    )]
    async fn host_subscribe_notices(&self) -> SubscriptionResult;

    /// Stop the agent run whose CLI is `pid`, as a memory notice names it: its thread's turn or
    /// its plan run is cancelled, which sends SIGTERM and then SIGKILL to the process group.
    #[method(name = "host.stopRun", param_kind = map)]
    async fn host_stop_run(&self, pid: u32) -> RpcResult<()>;

    /// A page of `otd`'s log, newest last, read back from the end of its daily files. Lines are
    /// masked. A local client, or a device with `admin`, as for every `diagnostics.*` method.
    #[method(name = "diagnostics.logs", param_kind = map)]
    async fn diagnostics_logs(&self, query: LogQuery) -> RpcResult<LogPage>;

    /// Follow new log lines, across the change of day. Each item holds at least one line.
    #[subscription(
        name = "diagnostics.subscribeLogs" => "diagnostics.logEvent",
        unsubscribe = "diagnostics.unsubscribeLogs",
        item = Vec<LogLine>,
        param_kind = map
    )]
    async fn diagnostics_subscribe_logs(&self, query: LogFollow) -> SubscriptionResult;

    /// The errors and warnings of the log and the failed spans, grouped. The last 24 hours unless
    /// `range` says otherwise.
    #[method(name = "diagnostics.failures", param_kind = map)]
    async fn diagnostics_failures(&self, range: TimeRange) -> RpcResult<Failures>;

    /// Latency and failure rates per span name, and the slowest spans. The last hour unless
    /// `range` says otherwise.
    #[method(name = "diagnostics.traces", param_kind = map)]
    async fn diagnostics_traces(&self, range: TimeRange) -> RpcResult<TraceReport>;

    /// CPU, load, memory and its pressure over `range`, at most the last 24 hours.
    #[method(name = "diagnostics.history", param_kind = map)]
    async fn diagnostics_history(&self, range: TimeRange) -> RpcResult<ResourceHistory>;

    /// The processes `otd` started, with what each is for and what it uses, by program name and
    /// never with arguments. A local client, or a device with `admin`.
    #[method(name = "diagnostics.processes")]
    async fn diagnostics_processes(&self) -> RpcResult<ProcessList>;

    /// Stop a process under `otd`, named by its pid and start time as `diagnostics.processes`
    /// gave them. An agent run is cancelled as by `host.stopRun`, a terminal or action is stopped
    /// as its tab does it, and anything else gets SIGTERM, then SIGKILL. A local client only.
    #[method(name = "diagnostics.stopProcess", param_kind = map)]
    async fn diagnostics_stop_process(&self, pid: u32, started_at_ms: u64) -> RpcResult<()>;

    /// Where `otd` sends its traces: the address in force, where it came from, and how the last
    /// send went. Never a header. A local client, or a device with `admin`.
    #[method(name = "diagnostics.exportState")]
    async fn diagnostics_export_state(&self) -> RpcResult<TraceExportState>;

    /// Send one span to the address in force now and report the receiver's answer. A local
    /// client, or a device with `admin`.
    #[method(name = "diagnostics.exportTest")]
    async fn diagnostics_export_test(&self) -> RpcResult<TraceExportTest>;

    /// Where the updater stands: up to date, an update available, downloading, ready, installing
    /// or failed, for this daemon's track.
    #[method(name = "updates.status")]
    async fn updates_status(&self) -> RpcResult<UpdateStatus>;

    /// Read the release feed now (`track` overrides the setting for this check, which is how a
    /// switch from Nightly to Stable offers the older Stable release). An update found downloads in
    /// the background.
    #[method(name = "updates.check", param_kind = map)]
    async fn updates_check(&self, track: Option<String>) -> RpcResult<UpdateStatus>;

    /// Install the downloaded update: `otd` stops taking new turns, a helper swaps the app and
    /// `otd` starts again as the new version. Local clients and devices with `admin`, which is
    /// how a linked machine is updated.
    ///
    /// While an automation's command runs (plan 735b50a9) it answers at once and installs when the last
    /// one has ended; `waitingFor` names them, and no other command starts meanwhile. One that waits
    /// on a question does not hold it up. `now` stops the commands instead, also when called again
    /// on an update that is waiting.
    #[method(name = "updates.apply", param_kind = map)]
    async fn updates_apply(&self, now: Option<bool>) -> RpcResult<UpdateStatus>;

    /// Follow the updater: the first item is the status, then one per change.
    #[subscription(
        name = "updates.subscribe" => "updates.event",
        unsubscribe = "updates.unsubscribe",
        item = UpdateStatus
    )]
    async fn updates_subscribe(&self) -> SubscriptionResult;

    /// The themes in `<data dir>/themes/`, the files there that cannot be used, and the machine's
    /// default (plan 01a2c5ba).
    #[method(name = "themes.list")]
    async fn themes_list(&self) -> RpcResult<PublishedThemes>;

    /// Follow the published themes: the first item is the list, then one per change of a theme, an
    /// image, a problem, the default or the machine's name.
    #[subscription(
        name = "themes.subscribe" => "themes.event",
        unsubscribe = "themes.unsubscribe",
        item = PublishedThemes
    )]
    async fn themes_subscribe(&self) -> SubscriptionResult;

    /// One published theme with its file's JSON. `NOT_FOUND` when there is none.
    #[method(name = "themes.read", param_kind = map)]
    async fn themes_read(&self, id: String) -> RpcResult<PublishedThemeFile>;

    /// One piece of a published theme's background image from `offset`. `NOT_FOUND` when it has
    /// none.
    #[method(name = "themes.image", param_kind = map)]
    async fn themes_image(&self, id: String, offset: u64) -> RpcResult<ThemeImageChunk>;

    /// Publish a theme: `json` is a theme file in either form, and `name`, when given, replaces its
    /// name. One already published under the same name is replaced; without `image` it keeps its
    /// own. An image is a JPEG, PNG or WebP of at most 10 MiB. `INVALID` names the key or the line
    /// that is wrong. A local client, an agent with full access or a device with `admin`.
    #[method(name = "themes.publish", param_kind = map)]
    async fn themes_publish(
        &self,
        name: Option<String>,
        json: String,
        image: Option<Base64Bytes>,
    ) -> RpcResult<PublishedTheme>;

    /// Delete a published theme and its image, and the default when it is this theme. Same callers
    /// as `themes.publish`.
    #[method(name = "themes.remove", param_kind = map)]
    async fn themes_remove(&self, id: String) -> RpcResult<()>;

    /// Make a published or built-in theme the machine's default, under a new revision: every
    /// desktop client switches to it once. Same callers as `themes.publish`.
    #[method(name = "themes.setDefault", param_kind = map)]
    async fn themes_set_default(&self, id: String) -> RpcResult<ThemeDefault>;

    /// Have no default. Clients keep the theme they are in. Same callers as `themes.publish`.
    #[method(name = "themes.clearDefault")]
    async fn themes_clear_default(&self) -> RpcResult<()>;

    /// The sizes that are known at once (the database, its WAL, the turn snapshots, the
    /// attachments), and where a Reclaim is. Ask `storage.usage` for the folders' sizes.
    #[method(name = "storage.summary")]
    async fn storage_summary(&self) -> RpcResult<StorageSummary>;

    /// `storage.summary`'s sizes with those of the folders: the automation-run worktrees, the clone
    /// cache, the logs and the captures. Measuring them has one time limit, past which a size is a
    /// lower bound and says so, and calls made meanwhile share one measurement.
    #[method(name = "storage.usage")]
    async fn storage_usage(&self) -> RpcResult<StorageUsage>;

    /// Prune what is past its keeping, then checkpoint the WAL and `VACUUM` the database so the
    /// file shrinks. Refused (`INVALID`, with the reason) while a chat turn or plan run is active.
    /// Local clients only. It goes on when the caller stops waiting (`storage.summary` says how it
    /// ended), and a call made meanwhile gets the same result.
    #[method(name = "storage.reclaim")]
    async fn storage_reclaim(&self) -> RpcResult<StorageReclaimed>;

    /// What setting `logs.retentionDays` or `captures.retentionDays` to `value` would delete now;
    /// nothing is changed. `INVALID` for any other key or a value the key refuses. Local clients only.
    #[method(name = "storage.retentionPreview", param_kind = map)]
    async fn storage_retention_preview(
        &self,
        key: SettingKey,
        value: serde_json::Value,
    ) -> RpcResult<RetentionPreview>;

    /// The "wake this Mac for automation runs" setting and the wake registered for it.
    #[method(name = "wake.get")]
    async fn wake_get(&self) -> RpcResult<WakeSetting>;

    /// Turn the wake on or off. On, `otd` registers one wake a minute before the earliest enabled,
    /// approved automation fires (macOS: needs administrator rights, reported in
    /// [`WakeSetting::error`]); off cancels it. Local clients only.
    #[method(name = "wake.set", param_kind = map)]
    async fn wake_set(&self, update: WakeSettingUpdate) -> RpcResult<WakeSetting>;

    /// The "keep this Mac awake" setting and whether the Mac is being kept awake for it.
    #[method(name = "keepAwake.get")]
    async fn keep_awake_get(&self) -> RpcResult<KeepAwakeSetting>;

    /// Turn it on or off, at once. On, `otd` keeps the Mac awake and its display on for as long as
    /// it runs (macOS only: `INVALID` elsewhere); a failure to start is in
    /// [`KeepAwakeSetting::error`]. Local clients only, except that a device with `admin` may
    /// change [`KeepAwakeSettingUpdate::during_turns`] alone.
    #[method(name = "keepAwake.set", param_kind = map)]
    async fn keep_awake_set(&self, update: KeepAwakeSettingUpdate) -> RpcResult<KeepAwakeSetting>;

    /// The power profile, what the host says about its power now, and whether optional background
    /// work is paused for it.
    #[method(name = "power.get")]
    async fn power_get(&self) -> RpcResult<PowerStatus>;

    /// How each macOS privacy permission `otd` needs stands, read in `otd`'s own process (plan
    /// 01a272da). Never prompts.
    #[method(name = "permissions.get")]
    async fn permissions_get(&self) -> RpcResult<Vec<PermissionStatus>>;

    /// Ask for a permission: `otd` resets its entry (a stale one makes the request fail silently),
    /// asks macOS, which shows its prompt, and reads the status again. Returns the new status,
    /// usually still not granted until the prompt is answered. Local clients only.
    #[method(name = "permissions.request", param_kind = map)]
    async fn permissions_request(&self, permission: Permission) -> RpcResult<PermissionStatus>;

    /// Background text generation (plan 01a23a7f): the chosen generator, what it resolves to,
    /// the HTTP providers (whether a key is saved, never the key) and the recent generations.
    #[method(name = "textgen.get")]
    async fn textgen_get(&self) -> RpcResult<TextGenState>;

    /// Change the generator and/or save or delete a provider's API key (in the Keychain). Applies
    /// at once. Local clients only.
    #[method(name = "textgen.set", param_kind = map)]
    async fn textgen_set(&self, update: TextGenUpdate) -> RpcResult<TextGenState>;

    /// Generate one chat title with `config` (the saved choice when absent) from a sample prompt,
    /// and say how it went. Recorded in the recent generations. Local clients only.
    #[method(name = "textgen.test", param_kind = map)]
    async fn textgen_test(&self, config: Option<TextGenConfig>) -> RpcResult<TextGenTest>;

    /// How `otd` signs in to 1Password to read `op://` references (plan 01a2c5bb): the setting,
    /// where its token comes from, whether `op` is installed, what is wrong and the last failure.
    /// Reads no secret and holds no token. Local clients only.
    #[method(name = "secrets.status")]
    async fn secrets_status(&self) -> RpcResult<OnePasswordStatus>;

    /// Change how `otd` signs in to 1Password and/or save or delete a token (in the Keychain).
    /// Applies at once, and every value read before is read again. Local clients only.
    #[method(name = "secrets.set", param_kind = map)]
    async fn secrets_set(&self, update: OnePasswordUpdate) -> RpcResult<OnePasswordStatus>;

    /// Forget every value read from 1Password, so the next use of each reference reads it again.
    /// Local clients only.
    #[method(name = "secrets.refresh")]
    async fn secrets_refresh(&self) -> RpcResult<OnePasswordStatus>;

    /// Read one `op://` reference now and say whether that worked, never its value. 1Password may
    /// ask the user first, so this can take up to 45 seconds. Local clients only.
    #[method(name = "secrets.check", param_kind = map)]
    async fn secrets_check(&self, reference: String) -> RpcResult<SecretCheck>;

    /// Draft a GitHub issue about a problem with OpenThrottle (`ot triage`) with the saved
    /// generator: `summary` is the user's account of it, `report` the redacted `ot doctor` output
    /// and log tail. The draft's title is its first line. Never files anything. Local clients only.
    #[method(name = "textgen.draftIssue", param_kind = map)]
    async fn textgen_draft_issue(&self, summary: String, report: String) -> RpcResult<TextGenTest>;

    /// Local models (plan 22da6d99): the OpenAI-compatible endpoint the `local` agent driver uses
    /// (Ollama, LM Studio or a custom base URL), what it resolves to and whether a key is saved
    /// (never the key).
    #[method(name = "localModels.get")]
    async fn local_models_get(&self) -> RpcResult<LocalEndpointState>;

    /// Change the endpoint and/or save or delete its API key (in the Keychain). Local clients
    /// only.
    #[method(name = "localModels.set", param_kind = map)]
    async fn local_models_set(&self, update: LocalEndpointUpdate) -> RpcResult<LocalEndpointState>;

    /// Ask `config`'s endpoint (the saved one when absent) which models it serves, now, with the
    /// saved key, and say how it went. Local clients only.
    #[method(name = "localModels.test", param_kind = map)]
    async fn local_models_test(
        &self,
        config: Option<LocalEndpointConfig>,
    ) -> RpcResult<LocalModelsTest>;

    /// Settings › Models (plan 01a29437): each agent's models, with the ones the user added and
    /// renamed.
    #[method(name = "agentModels.list")]
    async fn agent_models_list(&self) -> RpcResult<Vec<AgentModels>>;

    /// Add the model `id` to `driver`'s list, or rename the listed one. A built-in model saved
    /// with no name and no context window is reset. `INVALID` for an id that starts with `-` or
    /// holds whitespace or control characters. Local clients only.
    #[method(name = "agentModels.save", param_kind = map)]
    async fn agent_models_save(
        &self,
        driver: String,
        id: String,
        name: Option<String>,
        context_window: Option<u64>,
    ) -> RpcResult<Vec<AgentModels>>;

    /// Drop an added model, or reset a renamed one. Chats, plans and automations that name a
    /// removed model keep it. Local clients only.
    #[method(name = "agentModels.remove", param_kind = map)]
    async fn agent_models_remove(&self, driver: String, id: String) -> RpcResult<Vec<AgentModels>>;

    /// The dedicated browser profile (plan 01a25310): where it lives (`browser.location`, default
    /// `~/.openthrottle/browser`), which Chromium-family browser is installed (none is a normal
    /// answer, not an error) and whether the browser `otd` started is running. `otd` never reads the
    /// profile's cookies or tokens. `profileId` names a browser profile (plan 01a27bad-f70c);
    /// absent, the default one. `NOT_FOUND` for one that does not exist.
    #[method(name = "browser.status", param_kind = map)]
    async fn browser_status(
        &self,
        profile_id: Option<BrowserProfileId>,
    ) -> RpcResult<BrowserStatus>;

    /// Open the profile in a visible browser window, so the user can sign in to a site. Chrome allows
    /// one process per profile, so `otd` starts it once and, while it runs, asks it for a new window.
    /// Fails with a reason when no browser is installed. Each profile has its own browser; absent
    /// `profileId` opens the default profile's. Local clients only.
    #[method(name = "browser.open", param_kind = map)]
    async fn browser_open(&self, profile_id: Option<BrowserProfileId>) -> RpcResult<BrowserOpened>;

    /// Delete everything in the profile folder, signing the user out of every site in it. Refused
    /// while the browser runs. The caller confirms first. `profileId` absent clears the default
    /// profile. Local clients only.
    #[method(name = "browser.clearProfile", param_kind = map)]
    async fn browser_clear_profile(
        &self,
        profile_id: Option<BrowserProfileId>,
    ) -> RpcResult<BrowserStatus>;

    // Browser profiles (plan 01a27bad-f70c): several dedicated profiles, each its own folder of
    // cookies and storage, one of them the default. Only names, folders and the default are kept;
    // `otd` never reads inside a profile. Local clients only, agents never.

    /// Every profile, oldest first: the original one (`browser.location`'s folder) and those
    /// added since. There is always at least one, and exactly one is the default.
    #[method(name = "browserProfiles.list")]
    async fn browser_profiles_list(&self) -> RpcResult<Vec<BrowserProfile>>;

    /// Add a profile, in `~/.openthrottle/browser-profiles/<id>` unless `folder` says otherwise.
    /// Its folder is made the first time a browser opens on it. `INVALID` for an empty name, one
    /// another profile has (ignoring case), or a folder that is not absolute or under `~`.
    #[method(name = "browserProfiles.create", param_kind = map)]
    async fn browser_profiles_create(
        &self,
        profile: NewBrowserProfile,
    ) -> RpcResult<BrowserProfile>;

    /// Rename a profile. `INVALID` for an empty name or one another profile has.
    #[method(name = "browserProfiles.rename", param_kind = map)]
    async fn browser_profiles_rename(
        &self,
        id: BrowserProfileId,
        name: String,
    ) -> RpcResult<BrowserProfile>;

    /// Make a profile the default: what threads that pick none, and loop runs, use.
    #[method(name = "browserProfiles.setDefault", param_kind = map)]
    async fn browser_profiles_set_default(&self, id: BrowserProfileId)
    -> RpcResult<BrowserProfile>;

    /// Delete a profile: ask a browser running on it to quit, remove its folder (signing the user
    /// out of every site in it), then forget it. Threads that picked it use the default again.
    /// `INVALID` for the default profile, or when a browser on it does not quit. The caller
    /// confirms first. Returns the profiles left.
    #[method(name = "browserProfiles.delete", param_kind = map)]
    async fn browser_profiles_delete(&self, id: BrowserProfileId)
    -> RpcResult<Vec<BrowserProfile>>;

    // Importing sign-ins (plan 01a27bad-f70c): a one-time copy of some sites' cookies from a
    // browser the user already uses into a dedicated profile. `otd` reads a source's cookies only
    // during `browser.importCookies`, only for the ticked sites, writes them straight into the
    // profile's browser and keeps nothing. It never reads OpenThrottle's own profiles. Local
    // clients only, agents never.

    /// The browser profiles on this machine that sign-ins can be imported from, by browser then
    /// profile. Only the browsers' profile lists are read.
    #[method(name = "browser.importSources")]
    async fn browser_import_sources(&self) -> RpcResult<Vec<BrowserImportSource>>;

    /// A source's sites with how many cookies each has. Decrypts nothing. Safari without Full
    /// Disk Access answers `needsFullDiskAccess`. `NOT_FOUND` for a source that is not listed.
    #[method(name = "browser.importSites", param_kind = map)]
    async fn browser_import_sites(
        &self,
        browser: String,
        profile: String,
    ) -> RpcResult<BrowserImportSites>;

    /// Copy the cookies of `hosts` and their subdomains from a source into a browser profile
    /// (`profileId` absent: the default one): its browser is started for agents if it is not
    /// running, and the cookies set with `Network.setCookies`. `INVALID` for no hosts, or when a
    /// browser runs on the profile for signing in.
    #[method(name = "browser.importCookies", param_kind = map)]
    async fn browser_import_cookies(
        &self,
        profile_id: Option<BrowserProfileId>,
        browser: String,
        profile: String,
        hosts: Vec<String>,
    ) -> RpcResult<BrowserImported>;

    /// Start the browser on the profile if it is not running (headed) and return its DevTools port,
    /// waiting briefly for a fresh launch to write it. An agent may call this and
    /// `browser.checkGrant`, no other browser method: `ot-mcp --browser` uses it to reach the
    /// browser. With a run's `grant` it also returns that run's sites. `INVALID` with the install
    /// hint when no Chromium-family browser is installed, or when `grant` is not live.
    ///
    /// Each profile has its own browser and port (plan 01a27bad-f70c). A grant decides which: a
    /// thread's grant its thread's profile, a run's the default. Without one, `profileId`, else the
    /// default; `profileId` beside a grant, or from an agent, is `INVALID`.
    #[method(name = "browser.ensure", param_kind = map)]
    async fn browser_ensure(
        &self,
        grant: Option<String>,
        profile_id: Option<BrowserProfileId>,
    ) -> RpcResult<BrowserEndpoint>;

    /// Whether a run's browser grant is still live. `ot-mcp` asks before each tool call and while
    /// it has tabs open, and closes them once it is not. Never starts a browser.
    #[method(name = "browser.checkGrant")]
    async fn browser_check_grant(&self, grant: String) -> RpcResult<bool>;

    // A thread's browser tabs (plan 01a27bad): pages the user opens beside a chat, which `otd`
    // opens in the dedicated profile's browser and streams over its own DevTools connection. A
    // paired phone may call these, as the user's own device; agents may not. A tab is kept (its
    // address, title, place and whether it is selected) until it is closed or its thread is
    // archived or deleted, and opens in the browser lazily, when it is streamed. Any http or https
    // address opens: `browser.allowedSites` limits agents, not the user.

    // A standalone Browser page (plan 01a27bad): a window tab's page outside any thread, with
    // browser tabs of its own. Its id is minted as a thread's is, so every `browser.tabs.*` method
    // that takes a `chatId` takes a page's id too; its tabs use the default browser profile.

    /// A new Browser page, with no tabs: its id, for `browser.tabs.*`.
    #[method(name = "browser.pages.create")]
    async fn browser_pages_create(&self) -> RpcResult<ChatId>;

    /// Remove a Browser page and its tabs, closing them in the browser too. Returns whether it was
    /// kept; removing one that is gone is not an error.
    #[method(name = "browser.pages.remove", param_kind = map)]
    async fn browser_pages_remove(&self, page_id: ChatId) -> RpcResult<bool>;

    /// A thread's tabs, in order. `NOT_FOUND` for an unknown chat.
    #[method(name = "browser.tabs.list", param_kind = map)]
    async fn browser_tabs_list(&self, chat_id: ChatId) -> RpcResult<BrowserTabs>;

    /// Add a tab at the end of the thread's tabs, selected, showing `url` (http or https). It
    /// opens in the browser when it is streamed. `INVALID` for another scheme; `NOT_FOUND` for an
    /// unknown, archived or deleted chat.
    #[method(name = "browser.tabs.open", param_kind = map)]
    async fn browser_tabs_open(&self, chat_id: ChatId, url: String) -> RpcResult<BrowserTab>;

    /// Close a tab, in the browser too. The next tab, else the one before, becomes selected when
    /// it was. Returns the thread's tabs.
    #[method(name = "browser.tabs.close", param_kind = map)]
    async fn browser_tabs_close(&self, tab_id: BrowserTabId) -> RpcResult<BrowserTabs>;

    /// Make a tab the thread's selected one. Returns the thread's tabs.
    #[method(name = "browser.tabs.select", param_kind = map)]
    async fn browser_tabs_select(&self, tab_id: BrowserTabId) -> RpcResult<BrowserTabs>;

    /// Move a tab to `index` among its thread's tabs (clamped to the end). Returns the tabs.
    #[method(name = "browser.tabs.move", param_kind = map)]
    async fn browser_tabs_move(&self, tab_id: BrowserTabId, index: u32) -> RpcResult<BrowserTabs>;

    /// Load `url` (http or https) in a tab: in the browser when it is open there, and where it
    /// opens next either way.
    #[method(name = "browser.tabs.navigate", param_kind = map)]
    async fn browser_tabs_navigate(&self, tab_id: BrowserTabId, url: String) -> RpcResult<()>;

    /// Go back one page; nothing when there is none. Opens the tab in the browser if it is not.
    #[method(name = "browser.tabs.back", param_kind = map)]
    async fn browser_tabs_back(&self, tab_id: BrowserTabId) -> RpcResult<()>;

    /// Go forward one page; nothing when there is none. Opens the tab in the browser if it is not.
    #[method(name = "browser.tabs.forward", param_kind = map)]
    async fn browser_tabs_forward(&self, tab_id: BrowserTabId) -> RpcResult<()>;

    /// Load the tab's page again. Opens the tab in the browser if it is not.
    #[method(name = "browser.tabs.reload", param_kind = map)]
    async fn browser_tabs_reload(&self, tab_id: BrowserTabId) -> RpcResult<()>;

    /// Stop the tab's page loading; nothing when the tab is not open in the browser.
    #[method(name = "browser.tabs.stop", param_kind = map)]
    async fn browser_tabs_stop(&self, tab_id: BrowserTabId) -> RpcResult<()>;

    /// Mouse, wheel, key or text input for a tab shown in `viewport`, whose points are mapped to
    /// the page's. `INVALID` when the tab is not open in the browser: stream it first.
    #[method(name = "browser.tabs.input", param_kind = map)]
    async fn browser_tabs_input(
        &self,
        tab_id: BrowserTabId,
        viewport: BrowserViewport,
        input: BrowserInput,
    ) -> RpcResult<()>;

    /// A stream's area changed (the pane was resized, or moved to another screen): the page is
    /// laid out to it and frames come at its size. `viewer` is from the stream's `attached`.
    #[method(name = "browser.tabs.resize", param_kind = map)]
    async fn browser_tabs_resize(
        &self,
        tab_id: BrowserTabId,
        viewer: u64,
        viewport: BrowserViewport,
    ) -> RpcResult<()>;

    /// Find on page (⌘F): highlight every case-insensitive match of `query` on the tab's page and
    /// in its same-origin frames, mark match `index` (counted from 0 through the frames, the page
    /// first; past the last, the first) and scroll it into view. An empty `query` clears the
    /// highlights, as a navigation does. `INVALID` when the tab is not open in the browser (an
    /// empty query is then a no-op).
    #[method(name = "browser.tabs.find", param_kind = map)]
    async fn browser_tabs_find(
        &self,
        tab_id: BrowserTabId,
        query: String,
        index: u32,
    ) -> RpcResult<BrowserFound>;

    /// The element picker (plan 01a27bad) at (`x`, `y`) on a stream of `viewport`, in its points:
    /// `hover` draws an overlay over the element there, with its tag and size, in an isolated
    /// world the page's scripts never see; `pick` removes it and answers the element (URL, a
    /// stable CSS selector, text, outer HTML, rectangle and a cropped screenshot); `clear` removes
    /// it. The overlay also goes when the page navigates. `INVALID` when the tab is not open in
    /// the browser (a clear is then a no-op).
    #[method(name = "browser.tabs.pick", param_kind = map)]
    async fn browser_tabs_pick(
        &self,
        tab_id: BrowserTabId,
        viewport: BrowserViewport,
        action: BrowserPickAction,
        x: f64,
        y: f64,
    ) -> RpcResult<BrowserPicked>;

    /// Region annotations (plan 01a27bad): the rectangle at (`x`, `y`), `width` × `height` on a
    /// stream of `viewport`, in its points, as the page's: its place in the document, the page's
    /// address and a PNG crop (`Page.captureScreenshot` with a clip). `INVALID` when the tab is
    /// not open in the browser.
    #[method(name = "browser.tabs.capture", param_kind = map)]
    async fn browser_tabs_capture(
        &self,
        tab_id: BrowserTabId,
        viewport: BrowserViewport,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    ) -> RpcResult<BrowserCaptured>;

    /// Screen recordings (plan 01a27bad): start recording the tab's screencast frames, at the
    /// frame rate `browser.recordingFrameRate` says, drawing the user's key presses and clicks
    /// (`browser.tabs.input`) into them when `browser.recordingShowInput` is on. Frames come while
    /// the tab is streamed; after `maxSeconds` no more are taken. `INVALID` when the tab is not
    /// open in the browser or is already being recorded.
    #[method(name = "browser.tabs.recordStart", param_kind = map)]
    async fn browser_tabs_record_start(
        &self,
        tab_id: BrowserTabId,
    ) -> RpcResult<BrowserRecordingStarted>;

    /// Stop the tab's recording and save it under its thread
    /// (`<data dir>/chats/<chat id>/recordings/`) as an animated GIF. `NOT_FOUND` when it is not
    /// being recorded, `INVALID` when no frame came.
    #[method(name = "browser.tabs.recordStop", param_kind = map)]
    async fn browser_tabs_record_stop(&self, tab_id: BrowserTabId) -> RpcResult<BrowserRecording>;

    /// Follow a thread's tabs: the list now, then again on every change (see [`BrowserTabs`]).
    #[subscription(
        name = "browser.tabs.subscribe" => "browser.tabs.changed",
        unsubscribe = "browser.tabs.unsubscribe",
        item = BrowserTabs,
        param_kind = map
    )]
    async fn browser_tabs_subscribe(&self, chat_id: ChatId) -> SubscriptionResult;

    /// Show a tab: opens it in the browser if it is not (lazily, after a restart), then sends
    /// [`BrowserTabStream`] items. The page is screencast only while some stream of it is open,
    /// at the largest of their sizes. Refused, with the reason, when the browser cannot be
    /// reached (none installed, or one runs on the profile for signing in).
    #[subscription(
        name = "browser.tabs.stream" => "browser.tabs.frame",
        unsubscribe = "browser.tabs.unstream",
        item = BrowserTabStream,
        param_kind = map
    )]
    async fn browser_tabs_stream(
        &self,
        tab_id: BrowserTabId,
        viewport: BrowserViewport,
    ) -> SubscriptionResult;

    // The iOS Simulators, Android emulators and phones of this machine (plan 01a2a1bd,
    // docs/devices.md). A paired device may watch and use them; only a local client may start or
    // stop one.

    /// Whether each kind of device can be used here, and what to install or fix when not.
    #[method(name = "devices.status", param_kind = map)]
    async fn devices_status(&self) -> RpcResult<HostDevicesStatus>;

    /// Every device, running or not. One whose tools are missing is not listed; `devices.status`
    /// says so.
    #[method(name = "devices.list", param_kind = map)]
    async fn devices_list(&self) -> RpcResult<Vec<HostDevice>>;

    /// Start a device that is shut down, with no window. Answers once the start is under way, with
    /// the device `booting`: attach to it or stream it to wait. One that already runs is answered as
    /// it is. Local clients only.
    #[method(name = "devices.start", param_kind = map)]
    async fn devices_start(&self, device_id: String) -> RpcResult<HostDevice>;

    /// Wait until a running device is ready to use, for at most 45 seconds: one still `booting` in the
    /// answer needs another call. `INVALID` when it is shut down.
    #[method(name = "devices.attach", param_kind = map)]
    async fn devices_attach(&self, device_id: String) -> RpcResult<HostDevice>;

    /// Shut a simulator or an emulator down, and answer once it has stopped. `INVALID` for a phone.
    /// Local clients only.
    #[method(name = "devices.stop", param_kind = map)]
    async fn devices_stop(&self, device_id: String) -> RpcResult<()>;

    /// The machines whose devices are used over SSH, in the order they were added. Asks each whether it
    /// answers, for a few seconds at most.
    #[method(name = "devices.sources.list", param_kind = map)]
    async fn devices_sources_list(&self) -> RpcResult<Vec<HostDeviceSource>>;

    /// Use the devices of another Mac or Linux machine too: `target` is an alias from `~/.ssh/config`
    /// or `user@host[:port]`. `otd` runs the system's `ssh` with the user's own config and keys and
    /// never asks for a password. It is added whether or not it answers; one that is there already is
    /// answered as it is. Local clients only.
    #[method(name = "devices.sources.add", param_kind = map)]
    async fn devices_sources_add(&self, target: String) -> RpcResult<HostDeviceSource>;

    /// Forget a machine. Its devices go on as they are. `NOT_FOUND` when there is none. Local clients
    /// only.
    #[method(name = "devices.sources.remove", param_kind = map)]
    async fn devices_sources_remove(&self, target: String) -> RpcResult<()>;

    /// Connect to a machine, added or not, and say line by line what is there and how to fix the rest.
    /// Changes nothing there. Local clients only.
    #[method(name = "devices.sources.test", param_kind = map)]
    async fn devices_sources_test(&self, target: String) -> RpcResult<Vec<HostDeviceSourceCheck>>;

    /// The versions of the platform tools and of otd's own helpers on every machine, `otd`'s first, with
    /// the version of each helper that this `otd` wants. Installs nothing.
    #[method(name = "devices.versions.check", param_kind = map)]
    async fn devices_versions_check(&self) -> RpcResult<Vec<HostDeviceVersions>>;

    /// Install the wanted version of a helper now, on the machine `host` (none: `otd`'s own) or on an
    /// Android device of it. The old version goes once the new one is there. `true` when it is done;
    /// `false` when it still goes on after 45 seconds, and another call waits on. Without this call a
    /// helper is updated before its next use. Local clients only.
    #[method(name = "devices.versions.update", param_kind = map)]
    async fn devices_versions_update(
        &self,
        host: Option<String>,
        helper: HostDeviceHelper,
        device_id: Option<String>,
    ) -> RpcResult<bool>;

    /// Touch, scroll, text or key input. Answers once the device has it; send the steps of a drag one
    /// after another, each after the answer to the one before. It needs no open stream, but the first
    /// input without one takes a second or more.
    #[method(name = "devices.input", param_kind = map)]
    async fn devices_input(&self, device_id: String, input: HostDeviceInput) -> RpcResult<()>;

    /// Press a hardware or navigation button. `INVALID`, naming the kind of device, for one it does
    /// not have.
    #[method(name = "devices.button", param_kind = map)]
    async fn devices_button(&self, device_id: String, button: HostDeviceButton) -> RpcResult<()>;

    /// Turn the device a quarter. The picture turns once the app on the screen does, and input stays
    /// in fractions of the picture; an app that does not turn, as most home screens, leaves it as it
    /// is. On Android this switches auto-rotate off.
    #[method(name = "devices.rotate", param_kind = map)]
    async fn devices_rotate(
        &self,
        device_id: String,
        rotation: HostDeviceRotation,
    ) -> RpcResult<()>;

    /// Fold a running foldable Android emulator, or unfold it. `INVALID` for any other device.
    #[method(name = "devices.fold", param_kind = map)]
    async fn devices_fold(&self, device_id: String, folded: bool) -> RpcResult<()>;

    /// What can be changed about a running device now, how each setting stands, and the app in front
    /// with its permissions. A setting this device lacks says why.
    #[method(name = "devices.controls", param_kind = map)]
    async fn devices_controls(&self, device_id: String) -> RpcResult<HostDeviceControls>;

    /// Change a setting, the location or a permission of a running device, or send its app a push.
    /// `INVALID` for one it does not have, `INTERNAL` with the device's own words when it failed.
    #[method(name = "devices.change", param_kind = map)]
    async fn devices_change(&self, device_id: String, change: HostDeviceChange) -> RpcResult<()>;

    /// The app in front and its accessibility tree. It takes up to a few seconds.
    #[method(name = "devices.inspect", param_kind = map)]
    async fn devices_inspect(&self, device_id: String) -> RpcResult<HostDeviceInspection>;

    /// The device's whole screen as a PNG, at its full size.
    #[method(name = "devices.screenshot", param_kind = map)]
    async fn devices_screenshot(&self, device_id: String) -> RpcResult<HostDeviceScreenshot>;

    /// A stream is shown at another size. `viewer` is from its `attached`.
    #[method(name = "devices.resize", param_kind = map)]
    async fn devices_resize(&self, viewer: u64, size: HostDeviceSize) -> RpcResult<()>;

    /// Show a running device's screen: sends [`HostDeviceStream`] items. One that is still starting is
    /// waited for. The device sends frames only while some stream of it is open, at the largest of
    /// their sizes; closing the last one leaves the device running. Refused with `INVALID` when it is
    /// shut down.
    #[subscription(
        name = "devices.stream" => "devices.frame",
        unsubscribe = "devices.unstream",
        item = HostDeviceStream,
        param_kind = map
    )]
    async fn devices_stream(&self, device_id: String, size: HostDeviceSize) -> SubscriptionResult;

    // The devices a thread shows beside its chat. A tab never changes its device: opening one does
    // not start it, and closing one leaves it running.

    /// Open a device's tab at the end of a thread's, or take the one it has, and select it. `name` and
    /// `kind` are the device's, from `devices.list`. Answers the thread's tabs.
    #[method(name = "devices.tabs.open", param_kind = map)]
    async fn devices_tabs_open(
        &self,
        chat_id: ChatId,
        device_id: String,
        name: String,
        kind: HostDeviceKind,
    ) -> RpcResult<HostDeviceTabs>;

    /// Close a device's tab; the tab after it, else the one before, is selected in its place. Answers
    /// the thread's tabs. One that is gone already is not an error.
    #[method(name = "devices.tabs.close", param_kind = map)]
    async fn devices_tabs_close(
        &self,
        chat_id: ChatId,
        device_id: String,
    ) -> RpcResult<HostDeviceTabs>;

    /// Show a device's tab. Answers the thread's tabs.
    #[method(name = "devices.tabs.select", param_kind = map)]
    async fn devices_tabs_select(
        &self,
        chat_id: ChatId,
        device_id: String,
    ) -> RpcResult<HostDeviceTabs>;

    /// Follow a thread's device tabs: the list now, then again on every change.
    #[subscription(
        name = "devices.tabs.subscribe" => "devices.tabs.changed",
        unsubscribe = "devices.tabs.unsubscribe",
        item = HostDeviceTabs,
        param_kind = map
    )]
    async fn devices_tabs_subscribe(&self, chat_id: ChatId) -> SubscriptionResult;

    // What agents do with devices, for `ot-mcp --devices` and `ot device`. `grant` is the turn's
    // (`OT_DEVICES_GRANT`), and says whose agent asks; without one only the user's own shell is
    // answered. Refused with `FORBIDDEN` while the setting `devices.agentsAllowed` or the thread's
    // Devices switch is off.

    /// The devices, which of them this turn has open, and which the user has control of.
    #[method(name = "devices.agent.list", param_kind = map)]
    async fn devices_agent_list(&self, grant: Option<String>) -> RpcResult<HostDeviceAgentList>;

    /// Do something with a device. An agent has to `open` it first in each turn, which also shows it in
    /// the thread's Devices pane. While the user has control of it only looking is allowed: anything
    /// else is refused with `INVALID` and a message for the agent.
    #[method(name = "devices.agent.act", param_kind = map)]
    async fn devices_agent_act(
        &self,
        grant: Option<String>,
        device_id: String,
        action: HostDeviceAction,
    ) -> RpcResult<HostDeviceReply>;

    /// The user takes control of a device the thread's agent has open; their input to it does so too.
    /// Answers the thread's tabs. `NOT_FOUND` when its agent has it no longer.
    #[method(name = "devices.agent.takeControl", param_kind = map)]
    async fn devices_agent_take_control(
        &self,
        chat_id: ChatId,
        device_id: String,
    ) -> RpcResult<HostDeviceTabs>;

    /// Give a device back to the agent, which is told to look again. Answers the thread's tabs. One the
    /// user does not have control of is not an error.
    #[method(name = "devices.agent.handBack", param_kind = map)]
    async fn devices_agent_hand_back(
        &self,
        chat_id: ChatId,
        device_id: String,
    ) -> RpcResult<HostDeviceTabs>;

    // An agent's own tabs (plan 01a27bad): each `ot-mcp --browser` reports the tabs it opens and
    // closes, under the chat or loop run its grant names, and `otd` keeps them in memory while
    // the process is attached. The app lists and watches them; the agent keeps control.

    /// Be present as `grant`'s `ot-mcp --browser` process: sends `attached` with the process's
    /// key, then nothing. The tabs it reports are kept until this subscription ends (the process
    /// exited or lost its connection) or the grant does. `INVALID` for a grant that is not live.
    /// Only a holder of the grant can call it.
    #[subscription(
        name = "browser.agentTabs.attach" => "browser.agentTabs.attached",
        unsubscribe = "browser.agentTabs.detach",
        item = BrowserAgentPresence,
        param_kind = map
    )]
    async fn browser_agent_tabs_attach(&self, grant: String) -> SubscriptionResult;

    /// Report a tab of the attached `process`, under the chat or run `grant` names. A run's
    /// process may report only pages on the run's sites. `INVALID` when the grant is not live or
    /// the process is not the grant's; a `url` that is not http or https is refused too.
    #[method(name = "browser.agentTabs.report", param_kind = map)]
    async fn browser_agent_tabs_report(
        &self,
        grant: String,
        process: u64,
        report: BrowserAgentTabReport,
    ) -> RpcResult<()>;

    /// A thread's or run's agent tabs: only those its own agents' processes reported.
    #[method(name = "browser.agentTabs.list", param_kind = map)]
    async fn browser_agent_tabs_list(
        &self,
        owner: BrowserAgentOwner,
    ) -> RpcResult<BrowserAgentTabs>;

    /// Follow a thread's or run's agent tabs: the list now, then again on every change.
    #[subscription(
        name = "browser.agentTabs.subscribe" => "browser.agentTabs.changed",
        unsubscribe = "browser.agentTabs.unsubscribe",
        item = BrowserAgentTabs,
        param_kind = map
    )]
    async fn browser_agent_tabs_subscribe(&self, owner: BrowserAgentOwner) -> SubscriptionResult;

    /// Watch one of `owner`'s agent tabs, as `browser.tabs.stream` does a user's tab, but only as a
    /// viewer: the page keeps the agent's layout and colour scheme, and no input goes to it. Frames
    /// come at most at the viewer's size. `NOT_FOUND` for a tab that is not `owner`'s.
    #[subscription(
        name = "browser.agentTabs.stream" => "browser.agentTabs.frame",
        unsubscribe = "browser.agentTabs.unstream",
        item = BrowserTabStream,
        param_kind = map
    )]
    async fn browser_agent_tabs_stream(
        &self,
        owner: BrowserAgentOwner,
        target_id: String,
        viewport: BrowserViewport,
    ) -> SubscriptionResult;

    /// An agent tab stream's area changed; `viewer` is from its `attached`.
    #[method(name = "browser.agentTabs.resize", param_kind = map)]
    async fn browser_agent_tabs_resize(
        &self,
        viewer: u64,
        viewport: BrowserViewport,
    ) -> RpcResult<()>;

    /// Take control of one of `owner`'s agent tabs: the agent's `click`, `type` and `open` in it
    /// are refused until [`Self::browser_agent_tabs_hand_back`], and the user's input reaches it
    /// through `browser.agentTabs.input`. Taking one already held is a no-op. `NOT_FOUND` for a
    /// tab that is not `owner`'s.
    #[method(name = "browser.agentTabs.takeControl", param_kind = map)]
    async fn browser_agent_tabs_take_control(
        &self,
        owner: BrowserAgentOwner,
        target_id: String,
    ) -> RpcResult<()>;

    /// Hand a held agent tab back: the agent may use it again, and its next browser tool result
    /// says so, with the page's address. Handing back one not held is a no-op.
    #[method(name = "browser.agentTabs.handBack", param_kind = map)]
    async fn browser_agent_tabs_hand_back(
        &self,
        owner: BrowserAgentOwner,
        target_id: String,
    ) -> RpcResult<()>;

    /// The user's input to a held agent tab, from a stream of it shown at `viewport` (the input's
    /// points are the viewport's). `INVALID` while the tab is not held; `NOT_FOUND` for a tab that
    /// is not `owner`'s.
    #[method(name = "browser.agentTabs.input", param_kind = map)]
    async fn browser_agent_tabs_input(
        &self,
        owner: BrowserAgentOwner,
        target_id: String,
        viewport: BrowserViewport,
        input: BrowserInput,
    ) -> RpcResult<()>;

    /// The embedding model: whether its files are on disk, its size, the pinned revision and
    /// source, and the fetch's progress when one is running.
    #[method(name = "model.status")]
    async fn model_status(&self) -> RpcResult<ModelStatus>;

    /// Download the embedding model (never done on its own). The daemon runs it as a job, so it
    /// goes on when the caller goes away; a call while one runs joins it. Both files are
    /// checked against their compiled-in SHA-256 and moved into place together, and search picks
    /// the model up without a restart. Local clients only.
    #[method(name = "model.fetch")]
    async fn model_fetch(&self) -> RpcResult<ModelFetchStart>;

    /// Stop a running fetch. Nothing is installed; what was downloaded is kept for the next
    /// fetch to resume. Answers the model's status. Local clients only.
    #[method(name = "model.fetchCancel")]
    async fn model_fetch_cancel(&self) -> RpcResult<ModelStatus>;

    /// Follow the fetch. The first item is always a `snapshot`; then `progress` and one last
    /// `finished`, `failed` or `cancelled`, after which the stream ends. With no fetch running
    /// the snapshot is all there is.
    #[subscription(
        name = "model.subscribeFetch" => "model.fetchEvent",
        unsubscribe = "model.unsubscribeFetch",
        item = ModelFetchEvent
    )]
    async fn model_subscribe_fetch(&self) -> SubscriptionResult;

    /// This daemon's name as every device shows it, and the host's own (plan 01a2a1cb, R10).
    #[method(name = "environment.get")]
    async fn environment_get(&self) -> RpcResult<Environment>;

    /// Rename this daemon; every connected client is told (`Change::EnvironmentChanged`). A device
    /// needs `admin`; a local client may always. `null` goes back to the host's name.
    #[method(name = "environment.rename", param_kind = map)]
    async fn environment_rename(&self, name: Option<String>) -> RpcResult<Environment>;

    /// Rename a device. A device may rename itself; renaming another needs `admin` or a local
    /// client. `NOT_FOUND` for a device that is not paired.
    #[method(name = "device.rename", param_kind = map)]
    async fn device_rename(&self, id: DeviceId, name: String) -> RpcResult<Device>;

    /// Paired devices, oldest first. A phone sees only itself.
    #[method(name = "device.list")]
    async fn device_list(&self) -> RpcResult<Vec<Device>>;

    /// Revoke a device: its token stops working at once, and its open connections are closed. A
    /// phone may revoke only itself; a local client may revoke any.
    #[method(name = "device.revoke", param_kind = map)]
    async fn device_revoke(&self, id: DeviceId) -> RpcResult<()>;

    /// Change what a device may do (OT plan 01a2a1cb, R5; `read` is always kept). The device's open
    /// connections are closed, so the next one is registered with the new scopes, and its token
    /// stays valid. A device needs `admin` for it; a local client may always. `NOT_FOUND` for a
    /// device that is not paired.
    #[method(name = "device.setScopes", param_kind = map)]
    async fn device_set_scopes(&self, id: DeviceId, scopes: DeviceScopes) -> RpcResult<Device>;

    /// Outside agents connected to otd (Claude Code, Codex, OAuth clients), oldest first, with
    /// their tier, last use and expiry. Local clients only.
    #[method(name = "agentClient.list")]
    async fn agent_client_list(&self) -> RpcResult<Vec<AgentClient>>;

    /// Connect an outside agent: records it with `tier` and returns its token, shown this once.
    /// Local clients only.
    #[method(name = "agentClient.issue", param_kind = map)]
    async fn agent_client_issue(&self, client: NewAgentClient) -> RpcResult<IssuedAgentClient>;

    /// Change a client's tier. Its open connections are closed, so it reconnects with the new
    /// one. Local clients only.
    #[method(name = "agentClient.setTier", param_kind = map)]
    async fn agent_client_set_tier(
        &self,
        id: AgentClientId,
        tier: AgentTier,
    ) -> RpcResult<AgentClient>;

    /// Issue a client a new token, restarting its 30-day clock. The old token stops working and
    /// its open connections are closed. Local clients only.
    #[method(name = "agentClient.renew", param_kind = map)]
    async fn agent_client_renew(&self, id: AgentClientId) -> RpcResult<IssuedAgentClient>;

    /// Revoke a client: its token stops working at once and its open connections are closed.
    /// Local clients only.
    #[method(name = "agentClient.revoke", param_kind = map)]
    async fn agent_client_revoke(&self, id: AgentClientId) -> RpcResult<()>;

    /// The outside-agent client this connection authenticated as, if it presented a token:
    /// what `ot-mcp` reports as its tier. `None` for every other caller.
    #[method(name = "agentClient.current")]
    async fn agent_client_current(&self) -> RpcResult<Option<AgentClient>>;

    /// The issuer URL of otd's loopback OAuth sign-in server (`http://127.0.0.1:<port>`), which
    /// `ot-mcp --http` names in its protected-resource metadata; `None` when it is off.
    #[method(name = "agentClient.issuer")]
    async fn agent_client_issuer(&self) -> RpcResult<Option<String>>;

    /// Ask the daemon to shut down gracefully: it answers, then stops listening, lets the job
    /// worker finish the job in hand and exits 0. `ot daemon stop` uses it.
    #[method(name = "system.shutdown")]
    async fn system_shutdown(&self) -> RpcResult<()>;

    /// Create a plan. Its `tags` (kebab-case slugs) are attached in the same transaction; an
    /// invalid one fails the create.
    #[method(name = "plan.create", param_kind = map)]
    async fn plan_create(&self, plan: NewPlan) -> RpcResult<Plan>;

    /// Create plans in one transaction: if any item fails, none is created. Returns them in
    /// order. Each item carries the starting `status` and `summary` a plain create cannot, and
    /// its plan's `tags` are attached with it.
    #[method(name = "plan.createMany", param_kind = map)]
    async fn plan_create_many(&self, plans: Vec<PlanDraft>) -> RpcResult<Vec<Plan>>;

    #[method(name = "plan.get", param_kind = map)]
    async fn plan_get(&self, id: PlanId) -> RpcResult<Option<Plan>>;

    /// A plan's tags (`tag`, `dimension`, `source`); empty for an untagged or unknown plan.
    #[method(name = "plan.tags", param_kind = map)]
    async fn plan_tags(&self, id: PlanId) -> RpcResult<Vec<PlanTag>>;

    /// One page of plans, each with its tasks' `(id, status)` in run order, its newest run and its
    /// task titles, plus how many plans match in each status. Sorted by `sort` (default newest
    /// created first; `updated` is newest update first, `title` A to Z). Pass a
    /// page's `next` as `after` for the page after it, with the same filters and sort: a plan
    /// created meanwhile sorts before the first page of a created sort, so that walk neither
    /// repeats nor skips a row. `limit` defaults to [`PLAN_PAGE_DEFAULT`] and is clamped to
    /// `1..=`[`PLAN_PAGE_MAX`]; `statuses`, when given, keeps only plans in one of them,
    /// `project_id` only the plans of that project, `repository_id` only those that run in that
    /// repository (`plans.repository_id`, as `repository.activity` counts them) and `title` only
    /// those whose title contains it, ignoring case (blank means no filter). `no_project: true` keeps only the plans with no
    /// project (alongside a `project_id` nothing matches); absent or false it filters nothing. The
    /// counts follow `project_id`, `repository_id`, `no_project` and `title` but not `statuses`. A cursor no page of this sort produced is invalid.
    #[method(name = "plan.page", param_kind = map)]
    async fn plan_page(
        &self,
        after: Option<Cursor>,
        limit: Option<u32>,
        statuses: Option<Vec<WorkStatus>>,
        project_id: Option<ProjectId>,
        title: Option<String>,
        sort: Option<PlanSort>,
        no_project: Option<bool>,
        repository_id: Option<RepositoryId>,
    ) -> RpcResult<PlanPage>;

    /// The repository a run of the plan would use (ADR-25): the plan's own repository, else its
    /// project's only active one. Otherwise a conflict (`RUN_TARGET_AMBIGUOUS`, listing the
    /// candidates, or `RUN_TARGET_NONE`).
    #[method(name = "plan.runTarget", param_kind = map)]
    async fn plan_run_target(&self, plan_id: PlanId) -> RpcResult<RunTarget>;

    /// What a plan's prompts get (plan 3ec070a7): the plan's own context items, then its project's
    /// items that feed plans, minus those the plan excludes, plus those it includes.
    #[method(name = "plan.context.effective", param_kind = map)]
    async fn plan_context_effective(&self, plan_id: PlanId) -> RpcResult<PlanContext>;

    /// Make a plan exclude or include one of its project's context items, whatever the item's
    /// `feedsPlans`; returns the plan's context. An item of another project, or one the plan owns,
    /// is `INVALID`.
    #[method(name = "plan.context.setOverride", param_kind = map)]
    async fn plan_context_set_override(
        &self,
        plan_id: PlanId,
        item_id: ContextItemId,
        mode: ContextOverrideMode,
    ) -> RpcResult<PlanContext>;

    /// Return a plan to its project's default for an item (no override changes nothing); returns
    /// the plan's context.
    #[method(name = "plan.context.clearOverride", param_kind = map)]
    async fn plan_context_clear_override(
        &self,
        plan_id: PlanId,
        item_id: ContextItemId,
    ) -> RpcResult<PlanContext>;

    /// Move one of the plan's own context items to the plan's project, so other plans can include
    /// it: the plan keeps it (an `include` override, `feedsPlans` off); returns the plan's
    /// context. An item the plan does not own, or a plan with no project, is `INVALID`.
    #[method(name = "plan.context.promote", param_kind = map)]
    async fn plan_context_promote(
        &self,
        plan_id: PlanId,
        item_id: ContextItemId,
    ) -> RpcResult<PlanContext>;

    /// Link an issue to a plan; returns the plan's links, oldest first. `reference` is an issue key
    /// (`42`, `#42`, `ENG-42`) or an issue's URL on its tracker. The issue is read from the tracker
    /// of the plan's repository (`plan.runTarget`): a plan with no repository is `INVALID`, one
    /// whose project has several is `RUN_TARGET_AMBIGUOUS`, an issue the tracker does not have is
    /// `NOT_FOUND`. Linking it again refreshes its title and URL. The plan then shows in the
    /// issue's `issues.linkedWork`; nothing is written back to the tracker.
    #[method(name = "plan.linkIssue", param_kind = map)]
    async fn plan_link_issue(
        &self,
        plan_id: PlanId,
        reference: String,
    ) -> RpcResult<Vec<PlanIssueLink>>;

    /// Unlink an issue from a plan (a no-op when it is not linked); returns the plan's links.
    #[method(name = "plan.unlinkIssue", param_kind = map)]
    async fn plan_unlink_issue(
        &self,
        plan_id: PlanId,
        repository_id: RepositoryId,
        key: String,
    ) -> RpcResult<Vec<PlanIssueLink>>;

    /// A plan's linked issues, oldest first.
    #[method(name = "plan.issueLinks", param_kind = map)]
    async fn plan_issue_links(&self, plan_id: PlanId) -> RpcResult<Vec<PlanIssueLink>>;

    /// Update a plan. `projectId` and `repositoryId` may be set or cleared; a repository must be
    /// one of the project's (`REPOSITORY_NOT_IN_PROJECT`).
    #[method(name = "plan.update", param_kind = map)]
    async fn plan_update(&self, id: PlanId, patch: PlanPatch) -> RpcResult<Plan>;

    #[method(name = "task.create", param_kind = map)]
    async fn task_create(&self, task: NewTask) -> RpcResult<Task>;

    /// Create tasks in one transaction: if any item fails, none is created. Returns them in
    /// order. A task without a `sortOrder` appends after its plan's last one, in array order.
    #[method(name = "task.createMany", param_kind = map)]
    async fn task_create_many(&self, tasks: Vec<TaskDraft>) -> RpcResult<Vec<Task>>;

    #[method(name = "task.get", param_kind = map)]
    async fn task_get(&self, id: TaskId) -> RpcResult<Option<Task>>;

    /// A plan's tasks in run order: `sort_order`, then creation.
    #[method(name = "task.listByPlan", param_kind = map)]
    async fn task_list_by_plan(&self, plan_id: PlanId) -> RpcResult<Vec<Task>>;

    /// Every plan's tasks whose category is `category`, ignoring case and the surrounding
    /// whitespace of `category`; `plan_id` keeps only that plan's, `status` only those in it.
    /// Newest plan first (as `plan.page`), each plan's tasks in run order. `limit` defaults to
    /// [`TASK_BY_CATEGORY_DEFAULT`] and is clamped to `1..=`[`TASK_BY_CATEGORY_MAX`].
    #[method(name = "task.listByCategory", param_kind = map)]
    async fn task_list_by_category(
        &self,
        category: String,
        plan_id: Option<PlanId>,
        status: Option<WorkStatus>,
        limit: Option<u32>,
    ) -> RpcResult<Vec<Task>>;

    /// The task a plan loop works on next: the lowest-`sortOrder` `IN_PROGRESS` task, else the
    /// lowest-`sortOrder` `PENDING` or `QUEUED` one (ties by creation, then id), with the count of
    /// open tasks (`PENDING`, `QUEUED`, `IN_PROGRESS`). `BLOCKED`, `BACKLOG` and resolved tasks
    /// are never returned.
    #[method(name = "task.next", param_kind = map)]
    async fn task_next(&self, plan_id: PlanId) -> RpcResult<NextTask>;

    /// Apply a patch. Ending a task ends its review: one waiting at the gate is approved, which an
    /// agent may not do (`INVALID`).
    #[method(name = "task.update", param_kind = map)]
    async fn task_update(&self, id: TaskId, patch: TaskPatch) -> RpcResult<Task>;

    /// A task's own commits, newest first, and the diff of `sha` (the newest by default) against
    /// its parent. They are the commits the OT Loop recorded as it made them; for work from
    /// before it recorded any, the commits on the plan's latest run's branch whose footers name
    /// this task and no other.
    #[method(name = "task.changes", param_kind = map)]
    async fn task_changes(
        &self,
        id: TaskId,
        sha: Option<String>,
        ignore_whitespace: Option<bool>,
    ) -> RpcResult<TaskChanges>;

    /// A task's review: its comments, drafts and those already sent to the agent, and its rounds.
    #[method(name = "taskReview.get", param_kind = map)]
    async fn task_review_get(&self, task_id: TaskId) -> RpcResult<TaskReview>;

    /// Write a draft comment on a line of one of the task's commits. Text over
    /// [`domain::MAX_TASK_REVIEW_COMMENT_BYTES`] is `INVALID`; a longer quoted line is cut to it.
    #[method(name = "taskReview.addComment", param_kind = map)]
    async fn task_review_add_comment(
        &self,
        task_id: TaskId,
        comment: NewTaskReviewComment,
    ) -> RpcResult<TaskReviewComment>;

    /// Change a draft comment's text. One already sent, or text over the bound, is `INVALID`.
    #[method(name = "taskReview.updateComment", param_kind = map)]
    async fn task_review_update_comment(
        &self,
        id: TaskReviewCommentId,
        body: String,
    ) -> RpcResult<TaskReviewComment>;

    /// Delete a draft comment. One already sent is `INVALID`.
    #[method(name = "taskReview.deleteComment", param_kind = map)]
    async fn task_review_delete_comment(&self, id: TaskReviewCommentId) -> RpcResult<()>;

    /// Send every draft comment of the task to its agent, as one `STEER` message for that task,
    /// and return the round. The agent addresses them in a new commit on the same task: at the
    /// gate in the run that waits there, otherwise in the plan's next turn, the task being
    /// `PENDING` again. `INVALID`, with the reason, when there are no drafts, the last comments
    /// are not answered yet, or the plan's latest run is finishing or has a pull request.
    #[method(name = "taskReview.send", param_kind = map)]
    async fn task_review_send(&self, task_id: TaskId) -> RpcResult<TaskReviewRound>;

    /// Let a task through its plan's review gate: it is `COMPLETED` and a waiting run goes on.
    /// `INVALID` when the task is not waiting for a review.
    #[method(name = "taskReview.approve", param_kind = map)]
    async fn task_review_approve(&self, task_id: TaskId) -> RpcResult<Task>;

    /// Delete a plan and, with it, its tasks, runs, sessions, output and messages.
    #[method(name = "plan.delete", param_kind = map)]
    async fn plan_delete(&self, id: PlanId) -> RpcResult<()>;

    /// Delete a task. Its children keep existing, with no parent.
    #[method(name = "task.delete", param_kind = map)]
    async fn task_delete(&self, id: TaskId) -> RpcResult<()>;

    /// Put a plan's tasks in the order given, which must name every task of the plan exactly once.
    /// Rewrites `sort_order` 1000 apart in one transaction and returns the tasks in the new order.
    #[method(name = "task.reorder", param_kind = map)]
    async fn task_reorder(&self, plan_id: PlanId, task_ids: Vec<TaskId>) -> RpcResult<Vec<Task>>;

    /// Start the plan's loop and return its attempt: `loop.start` with `driver` and `model` as the
    /// loop's settings and `branch` for the attempt, kept for callers that want the run. The
    /// attempt is a `plan_runs` row plus the job that executes it, in one transaction; a loop slot
    /// picks it up. `model` defaults to the one the plan's `runConfig` pins (`run.model`); with
    /// none, each task's model is routed and the run's `sessionModels` say what ran. `driver`
    /// defaults to the one the plan's `runConfig` names (`run.driver`), then `claude`; `stub` only
    /// moves task statuses. An agent driver (`claude`, `codex`, …) runs the OT Loop: a worktree of
    /// the plan's repository on `branch` (default `ot/<plan slug>-<id prefix>`), one agent turn,
    /// validation and commit per task, then one squashed commit and a draft pull request. Refused
    /// like `loop.start` while the plan is held. An agent driver's start is refused before anything
    /// is queued when the plan has nowhere to run: `runTargetNone` (-32016) with no repository on
    /// the plan and none in its project, `runTargetAmbiguous` when its project has several.
    ///
    /// The reply is the run as created, always `QUEUED` and carrying its `loopId`: never re-read,
    /// so a loop slot claiming it at once cannot make the reply `IN_PROGRESS`. Read the run again
    /// (`run.get`) for its current state.
    #[method(name = "run.start", param_kind = map)]
    async fn run_start(
        &self,
        plan_id: PlanId,
        model: Option<String>,
        branch: Option<String>,
        driver: Option<String>,
    ) -> RpcResult<PlanRun>;

    /// Register an interactive run, one an agent session drives itself. It starts `IN_PROGRESS`
    /// and has no job; the session keeps it alive with `run.heartbeat` and ends it with
    /// `run.settle`. `driver` defaults to `claude`. A `model` or `branch` the session cannot name is
    /// left out and stays unset: null is an honest answer, a guess is not.
    #[method(name = "run.register", param_kind = map)]
    async fn run_register(
        &self,
        plan_id: PlanId,
        model: Option<String>,
        branch: Option<String>,
        driver: Option<String>,
    ) -> RpcResult<PlanRun>;

    /// Record the folder the run works in. When the path is inside a registered checkout (see
    /// `checkout.resolve`) the run is also linked to it (`checkoutId`), which makes that checkout
    /// busy until the run settles; the path is kept as given.
    #[method(name = "run.setCheckout", param_kind = map)]
    async fn run_set_checkout(&self, id: RunId, checkout: String) -> RpcResult<PlanRun>;

    /// Stamp the run as alive. A settled run is returned unchanged. The reply carries
    /// `cancelRequestedAt`, which is how an interactive run learns it should stop.
    #[method(name = "run.heartbeat", param_kind = map)]
    async fn run_heartbeat(&self, id: RunId) -> RpcResult<PlanRun>;

    /// Ask the run to stop. Durable: the executor sees it at its next boundary. A settled run is
    /// returned unchanged.
    #[method(name = "run.requestCancel", param_kind = map)]
    async fn run_request_cancel(&self, id: RunId) -> RpcResult<PlanRun>;

    /// End the run as `COMPLETED`, `FAILED`, `CANCELLED` or `STALE`, optionally recording the
    /// commit and pull request it produced and why. Settling a run that is already settled changes
    /// nothing, and `changed` says so, with one exception: a `FAILED` run settled `COMPLETED` with
    /// both `headSha` and `prNumber` is recovered ("Mark recovered": its work shipped by hand). It
    /// records the work-ledger artifacts, keeps its failure as `settledReason`, stamps
    /// `recoveredAt`, and marks its chain entry and loop `DONE`.
    #[method(name = "run.settle", param_kind = map)]
    async fn run_settle(
        &self,
        id: RunId,
        status: RunStatus,
        head_sha: Option<String>,
        pr_number: Option<i64>,
        reason: Option<String>,
    ) -> RpcResult<RunSettled>;

    /// Report an agent hook event (`session-start`, `stop`, ...) from inside a run: `ot hook
    /// <event>` calls this with the run id the runner put in the agent's environment and the
    /// hook's JSON payload. The event becomes a plan output line, tagged with the task the run is
    /// working on (the plan's open work session), and that chunk is returned.
    #[method(name = "run.hookEvent", param_kind = map)]
    async fn run_hook_event(
        &self,
        run_id: RunId,
        event: String,
        payload: Option<serde_json::Value>,
    ) -> RpcResult<OutputChunk>;

    /// Record the skills a run injects and where they came from (`source`, free text). A skill
    /// recorded twice keeps one row with the latest source. Returns all of the run's skills.
    #[method(name = "run.recordSkills", param_kind = map)]
    async fn run_record_skills(
        &self,
        run_id: RunId,
        slugs: Vec<String>,
        source: String,
    ) -> RpcResult<Vec<RunSkill>>;

    /// The skills a run injects, by slug.
    #[method(name = "run.skills", param_kind = map)]
    async fn run_skills(&self, run_id: RunId) -> RpcResult<Vec<RunSkill>>;

    /// A plan's runs, newest first.
    #[method(name = "run.list", param_kind = map)]
    async fn run_list(&self, plan_id: PlanId) -> RpcResult<Vec<PlanRun>>;

    #[method(name = "run.get", param_kind = map)]
    async fn run_get(&self, id: RunId) -> RpcResult<Option<PlanRun>>;

    /// Start the plan's loop with its first attempt, as the user (OT plan 01a25266). When the
    /// plan's latest loop failed, was stopped or is paused, that loop goes again (a retry is a new
    /// attempt of the same loop) with any settings given applied; otherwise a new loop is created.
    /// The attempt is a `plan_runs` row queued for a loop slot: it runs once one is free, a user's
    /// loops before an agent's, then the oldest. Refused (`LOOP_REFUSED`, `planBusy`, naming the
    /// loop or chain) while the plan has an active loop or a chain entry that holds it.
    /// `driver`, `model`, `effort` and `autoStartChildren` are the loop's settings (absent keeps a
    /// resumed loop's, or the defaults); `branch` names the attempt's branch.
    #[method(name = "loop.start", param_kind = map)]
    async fn loop_start(
        &self,
        plan_id: PlanId,
        driver: Option<String>,
        model: Option<String>,
        effort: Option<String>,
        auto_start_children: Option<bool>,
        branch: Option<String>,
    ) -> RpcResult<LoopStarted>;

    /// Start a loop for each of `plan_ids`, in that order, each with its plan's own saved run
    /// settings, so the order the loops are created in (the order they take slots in) is the
    /// order given. One reply for all: per plan, started (with its place in the slot line when it
    /// waits), `alreadyQueued` for a plan that already has an active loop (named, never started
    /// twice, and a plan named twice starts once), or refused. A refusal does not stop the rest.
    #[method(name = "loop.startMany", param_kind = map)]
    async fn loop_start_many(&self, plan_ids: Vec<PlanId>) -> RpcResult<Vec<LoopStartOutcome>>;

    #[method(name = "loop.get", param_kind = map)]
    async fn loop_get(&self, id: LoopId) -> RpcResult<Option<Loop>>;

    /// The active loops (running or waiting for a slot) in slot order: running first, then the
    /// waiting ones, a user's before an agent's, oldest first.
    #[method(name = "loop.active")]
    async fn loop_active(&self) -> RpcResult<Vec<Loop>>;

    /// Every loop and chain the Loops view draws, in one call: how many slots there are, the
    /// active loops in slot order, the paused ones, the `recentLimit` latest finished ones (20
    /// when absent, at most 100) and every chain.
    #[method(name = "loop.overview", param_kind = map)]
    async fn loop_overview(&self, recent_limit: Option<u32>) -> RpcResult<LoopsOverview>;

    /// Every loop of a plan, newest first. Each loop's attempts are `run.list`'s runs carrying its
    /// `loopId`.
    #[method(name = "loop.listByPlan", param_kind = map)]
    async fn loop_list_by_plan(&self, plan_id: PlanId) -> RpcResult<Vec<Loop>>;

    /// Start a loop again by id: a paused one (a proposed child) or a failed or stopped one gets a
    /// new attempt. Refused while something else holds its plan (`planBusy`) or from a state that
    /// cannot start (`illegalTransition`, from running, waiting or done).
    #[method(name = "loop.resume", param_kind = map)]
    async fn loop_resume(&self, id: LoopId) -> RpcResult<LoopStarted>;

    /// Stop a loop: it becomes `STOPPED`, and the runner cancels its attempt in hand. Stopping a
    /// stopped loop changes nothing; a done one is refused (`illegalTransition`). Its children
    /// keep going unless `stopChildren` is true: then every loop and chain it delegated, and theirs
    /// in turn, is stopped too (a finished one is left as it is). `loop.children` counts them for
    /// the "also stop N children" offer.
    #[method(name = "loop.stop", param_kind = map)]
    async fn loop_stop(&self, id: LoopId, stop_children: Option<bool>) -> RpcResult<Loop>;

    /// What a loop delegated: its child loops and chains, oldest first.
    #[method(name = "loop.children", param_kind = map)]
    async fn loop_children(&self, id: LoopId) -> RpcResult<LoopChildren>;

    /// Delegate a loop of `planId` from loop `parentLoopId` (an agent names the loop its attempt
    /// runs in, `OT_LOOP_ID`; an agent's parent must be running). The child sits one deeper than
    /// its parent (`LOOP_REFUSED`, `tooDeep`, past depth 2) and counts against its parent's five
    /// children (`tooManyChildren`). It inherits the parent's driver, model, effort and auto-start
    /// children unless given here, and its agents' access is capped at the parent's. It waits
    /// for a slot at once, after the user's loops, unless the parent's auto-start children is
    /// off: then it lands `PAUSED` with no attempt, for `loop.resume` to start. The parent never
    /// waits for it. `branch` names the attempt's branch when it starts at once. Refused while
    /// the plan is held (`planBusy`).
    #[method(name = "loop.delegate", param_kind = map)]
    #[allow(clippy::too_many_arguments)]
    async fn loop_delegate(
        &self,
        plan_id: PlanId,
        parent_loop_id: LoopId,
        driver: Option<String>,
        model: Option<String>,
        effort: Option<String>,
        auto_start_children: Option<bool>,
        branch: Option<String>,
    ) -> RpcResult<LoopDelegated>;

    /// Change a loop's driver, model, effort or auto-start children. A change applies from its
    /// next attempt (and to children it delegates from then on).
    #[method(name = "loop.updateSettings", param_kind = map)]
    async fn loop_update_settings(&self, id: LoopId, patch: LoopSettingsPatch) -> RpcResult<Loop>;

    /// Delete a loop that is not active. Its attempts stay, unlinked; its children are unlinked,
    /// not deleted.
    #[method(name = "loop.delete", param_kind = map)]
    async fn loop_delete(&self, id: LoopId) -> RpcResult<()>;

    /// Every chain, oldest first, each whole as `chain.get` reads it.
    #[method(name = "chain.list")]
    async fn chain_list(&self) -> RpcResult<Vec<ChainDetail>>;

    /// A chain in one call: its state, settings and entries in order, each with its plan's title,
    /// category, status and task counts, its loop and attempt, branch and pull request, the
    /// repository it runs in and the plan it stacks on (within this chain only).
    #[method(name = "chain.get", param_kind = map)]
    async fn chain_get(&self, id: ChainId) -> RpcResult<ChainDetail>;

    /// Create a chain of plans as the user. `planIds` is a flat list: with stacking on, a line,
    /// each plan stacked on the one before; with it off, every plan starts from `main`. `tree`
    /// gives the shape instead: each plan with the plan it stacks on, which must come before it
    /// in the list (`null` starts it from `main`). Give one or the other, not both. `settings`
    /// defaults to stacking and the plans' own driver, model and effort; its `onFailure`, left
    /// out, is stop for a stacked chain and skip for an unstacked one, and follows `stack` until
    /// it is set (`chain.updateSettings`). With
    /// `start`, it runs at once (it needs a plan). Every plan is checked against the plan guard
    /// (`LOOP_REFUSED`, `planBusy`); a plan named twice is refused (`CHAIN_REFUSED`,
    /// `alreadyInChain`).
    #[method(name = "chain.create", param_kind = map)]
    async fn chain_create(
        &self,
        name: String,
        plan_ids: Option<Vec<PlanId>>,
        settings: Option<ChainSettings>,
        start: Option<bool>,
        tree: Option<Vec<ChainPlan>>,
    ) -> RpcResult<ChainDetail>;

    /// Delegate a chain of plans from loop `parentLoopId`, as `loop.delegate` delegates a loop:
    /// the chain is one child of the parent, whatever its shape, and checked against the same
    /// limits; its loops sit one deeper than the parent. Its plans are `planIds` (a line, as
    /// `chain.create` reads it) or `tree`. `settings` defaults to stacking, `onFailure` as for
    /// `chain.create`, and the parent's driver, model and effort (each one given here wins). It runs at once unless
    /// the parent's auto-start children is off: then it lands `PAUSED`.
    #[method(name = "chain.delegate", param_kind = map)]
    async fn chain_delegate(
        &self,
        parent_loop_id: LoopId,
        name: String,
        plan_ids: Option<Vec<PlanId>>,
        settings: Option<ChainSettings>,
        tree: Option<Vec<ChainPlan>>,
    ) -> RpcResult<ChainDetail>;

    /// Delete a chain that has no entry running. Its loops stay.
    #[method(name = "chain.delete", param_kind = map)]
    async fn chain_delete(&self, id: ChainId) -> RpcResult<()>;

    /// Append plans to the chain, in the order given. A plan already in it, in any state, is
    /// refused (`alreadyInChain`), as is one another loop or chain holds (`LOOP_REFUSED`,
    /// `planBusy`); then none is added. Allowed while the chain runs.
    #[method(name = "chain.add", param_kind = map)]
    async fn chain_add(&self, id: ChainId, plan_ids: Vec<PlanId>) -> RpcResult<ChainDetail>;

    /// Add plans stacked on entry `parentPlanId`, or with none given starting from `main`, each
    /// after that parent's existing children, in the order given (the "+" on a card, or the slot
    /// at the bottom of the tree). Refused as `chain.add` refuses, and when the parent is not an
    /// entry of the chain (`parentNotInChain`). Allowed while the chain runs; under a failed
    /// parent the plans wait for it to be retried.
    #[method(name = "chain.addUnder", param_kind = map)]
    async fn chain_add_under(
        &self,
        id: ChainId,
        plan_ids: Vec<PlanId>,
        parent_plan_id: Option<PlanId>,
    ) -> RpcResult<ChainDetail>;

    /// Re-parent a queued entry: stack it on entry `parentPlanId`, or with none given start it
    /// from `main`. It goes after its new siblings, and the entries stacked on it come with it.
    /// Refused for an entry that has started (`notQueued`), a parent from outside the chain
    /// (`parentNotInChain`) and one that would make a cycle (`parentCycle`).
    #[method(name = "chain.setParent", param_kind = map)]
    async fn chain_set_parent(
        &self,
        id: ChainId,
        plan_id: PlanId,
        parent_plan_id: Option<PlanId>,
    ) -> RpcResult<ChainDetail>;

    /// Put the queued entries stacked on `parentPlanId` (none given: those that start from
    /// `main`) in the order given, which must name each of them exactly once. Their running and
    /// finished siblings keep their places. Allowed while the chain runs.
    #[method(name = "chain.reorderChildren", param_kind = map)]
    async fn chain_reorder_children(
        &self,
        id: ChainId,
        parent_plan_id: Option<PlanId>,
        plan_ids: Vec<PlanId>,
    ) -> RpcResult<ChainDetail>;

    /// Take a queued plan out of the chain. Only a queued entry can be removed (`notQueued`);
    /// allowed while the chain runs. The entries stacked on it move up to its own parent.
    #[method(name = "chain.remove", param_kind = map)]
    async fn chain_remove(&self, id: ChainId, plan_id: PlanId) -> RpcResult<ChainDetail>;

    /// Put the chain's queued entries in the order given, which must name every queued entry
    /// exactly once. Running and finished entries keep their places. Allowed while it runs.
    #[method(name = "chain.reorder", param_kind = map)]
    async fn chain_reorder(&self, id: ChainId, plan_ids: Vec<PlanId>) -> RpcResult<ChainDetail>;

    /// Queue a failed or skipped entry again, at the end, clearing what its last attempt
    /// recorded. Its next attempt is a new attempt of the same loop.
    #[method(name = "chain.retry", param_kind = map)]
    async fn chain_retry(&self, id: ChainId, plan_id: PlanId) -> RpcResult<ChainDetail>;

    /// Remove every done, failed and skipped entry of the chain, so their plans can be put to
    /// work again.
    #[method(name = "chain.clearFinished", param_kind = map)]
    async fn chain_clear_finished(&self, id: ChainId) -> RpcResult<ChainDetail>;

    /// Change a chain's name or settings: stacking, what a failure does, and the driver, model
    /// and effort its loops use. A change applies from the next entry the chain starts.
    /// Switching `stack` moves an `onFailure` that was never set to the default for it (stop
    /// when stacked, skip when not); once `onFailure` is set, it is kept.
    #[method(name = "chain.updateSettings", param_kind = map)]
    async fn chain_update_settings(
        &self,
        id: ChainId,
        patch: ChainSettingsPatch,
    ) -> RpcResult<ChainDetail>;

    /// Run the chain, or resume it when paused or stopped, or cancel a pending pause. Refused with
    /// nothing queued (`nothingQueued`) or while a stop is still being carried out
    /// (`stopPending`). Starting a running chain changes nothing.
    #[method(name = "chain.start", param_kind = map)]
    async fn chain_start(&self, id: ChainId) -> RpcResult<ChainDetail>;

    /// Pause after the running plans: the chain becomes `PAUSING`, starts nothing more, and
    /// becomes `PAUSED` once every running entry has settled. Refused unless running
    /// (`illegalTransition`).
    #[method(name = "chain.pause", param_kind = map)]
    async fn chain_pause(&self, id: ChainId) -> RpcResult<ChainDetail>;

    /// Stop the chain now: it becomes `STOPPED`, and while entries run `stopRequestedAt` records
    /// the stop for the runner, which cancels every one of them. Refused while idle.
    #[method(name = "chain.stop", param_kind = map)]
    async fn chain_stop(&self, id: ChainId) -> RpcResult<ChainDetail>;

    /// Begin work on a task: ends the plan's open session, if any, and opens a new one.
    #[method(name = "session.beginTask", param_kind = map)]
    async fn session_begin_task(
        &self,
        plan_id: PlanId,
        task_id: TaskId,
        model: Option<String>,
    ) -> RpcResult<WorkSession>;

    /// End a session. Ending one that already ended changes nothing.
    #[method(name = "session.end", param_kind = map)]
    async fn session_end(&self, id: SessionId) -> RpcResult<WorkSession>;

    /// A plan's sessions, oldest first.
    #[method(name = "session.list", param_kind = map)]
    async fn session_list(&self, plan_id: PlanId) -> RpcResult<Vec<WorkSession>>;

    /// Append a chunk of output to the plan, optionally for one task and iteration.
    #[method(name = "output.append", param_kind = map)]
    async fn output_append(
        &self,
        plan_id: PlanId,
        content: String,
        task_id: Option<TaskId>,
        iteration: Option<i64>,
    ) -> RpcResult<OutputChunk>;

    /// Chunks with an id above `after` (default: from the start), oldest first, optionally for one
    /// task. At most `limit` (default 1000, at most 5000); pass the last id seen as `after` for
    /// the next page.
    #[method(name = "output.list", param_kind = map)]
    async fn output_list(
        &self,
        plan_id: PlanId,
        after: Option<i64>,
        task_id: Option<TaskId>,
        limit: Option<i64>,
    ) -> RpcResult<Vec<OutputChunk>>;

    /// Delete one chunk (`chunk_id`), a task's chunks (`task_id`), or, with neither, all of the
    /// plan's. Both together delete the chunk only if it is that task's. Returns how many went.
    #[method(name = "output.delete", param_kind = map)]
    async fn output_delete(
        &self,
        plan_id: PlanId,
        chunk_id: Option<i64>,
        task_id: Option<TaskId>,
    ) -> RpcResult<u64>;

    /// Leave a message for the plan; the next `message.claim` delivers it.
    #[method(name = "message.post", param_kind = map)]
    async fn message_post(
        &self,
        plan_id: PlanId,
        kind: MessageKind,
        body: String,
    ) -> RpcResult<PlanMessage>;

    /// The plan's messages, oldest first: all, or only those with `status`. Delivers nothing.
    #[method(name = "message.list", param_kind = map)]
    async fn message_list(
        &self,
        plan_id: PlanId,
        status: Option<MessageStatus>,
    ) -> RpcResult<Vec<PlanMessage>>;

    /// Deliver every pending message of the plan to `run_id` / `task_id`: marks them delivered and
    /// returns them, steers before queues, oldest first. Each message is delivered exactly once,
    /// however many claims race.
    #[method(name = "message.claim", param_kind = map)]
    async fn message_claim(
        &self,
        plan_id: PlanId,
        run_id: Option<RunId>,
        task_id: Option<TaskId>,
    ) -> RpcResult<Vec<PlanMessage>>;

    #[method(name = "note.create", param_kind = map)]
    async fn note_create(&self, note: NewNote) -> RpcResult<Note>;

    #[method(name = "note.get", param_kind = map)]
    async fn note_get(&self, id: NoteId) -> RpcResult<Option<Note>>;

    /// Notes, newest first; with `tag`, only those carrying it.
    #[method(name = "note.list", param_kind = map)]
    async fn note_list(&self, tag: Option<String>) -> RpcResult<Vec<Note>>;

    /// Update a note. `tags`, when given, replaces the whole set.
    #[method(name = "note.update", param_kind = map)]
    async fn note_update(&self, id: NoteId, patch: NotePatch) -> RpcResult<Note>;

    #[method(name = "note.delete", param_kind = map)]
    async fn note_delete(&self, id: NoteId) -> RpcResult<()>;

    /// Register a repository. The remote URL is normalized (ssh, scp and http forms all become
    /// the https form), and one remote is one repository: registering it again returns the
    /// existing repository.
    #[method(name = "repository.register", param_kind = map)]
    async fn repository_register(&self, repository: NewRepository) -> RpcResult<Repository>;

    /// Register a folder as a repository with its primary checkout, in one step. The path may be
    /// any folder inside a git repository (it resolves to the toplevel) or a linked worktree (it
    /// resolves to the main checkout); the repository is upserted on the normalized `origin`
    /// URL, or is local-only without one. A registered folder returns its existing rows; one
    /// registered to another repository is refused. A folder that is not a git repository is
    /// `NOT_A_REPOSITORY` (`Conflict::NotARepository`, with its file count); asking again with
    /// `initialise: true` runs `git init` (on `init.defaultBranch`, else `main`) and makes an
    /// initial commit that respects `.gitignore`, or fails clearly when no git identity is
    /// configured. The folder is never moved.
    #[method(name = "repository.addFolder", param_kind = map)]
    async fn repository_add_folder(
        &self,
        path: String,
        initialise: Option<bool>,
    ) -> RpcResult<AddedFolder>;

    /// Clone a repository into a folder and register it, as a daemon job. Name the source by
    /// `url` (a Git URL, cloned exactly as given, or a forge's web page for a repository: GitHub
    /// `/tree/..` and `/blob/..`, GitLab `/-/..`, Azure DevOps `_git`, Bitbucket `/src/..`, which
    /// becomes its clone URL) or by a picker choice, `kind` + `owner` + `name` (and `host` for a
    /// self-hosted forge), which is cloned over SSH, looked up through that forge's CLI. The
    /// destination defaults to `<repositories root>/<owner lowercased>/<name>` (the
    /// `repositories.location` setting) and may be any absolute folder (`~` allowed); one that
    /// exists and is not empty is `INVALID`.
    ///
    /// A remote that is registered already, with a primary checkout still on disk, clones nothing
    /// when `destination` is absent, blank or that checkout's own folder: the answer is `already`
    /// with that repository and the folder. Any other `destination` makes a second clone of it,
    /// registered with the same repository as a `clone` checkout (the primary stays primary).
    /// When the primary's folder is gone the clone goes ahead and that checkout is pointed at the
    /// new folder.
    /// Otherwise the answer is `started` with the job id: follow it with `repository.subscribeClone`
    /// or poll `repository.cloneStatus`. An SSH clone that fails for want of access (no key, host
    /// key) is retried once over HTTPS with the forge CLI's credentials, and the job output says
    /// so. A failed or cancelled clone leaves no folder behind.
    #[method(name = "repository.clone", param_kind = map)]
    async fn repository_clone(
        &self,
        url: Option<String>,
        kind: Option<ForgeKind>,
        host: Option<String>,
        owner: Option<String>,
        name: Option<String>,
        destination: Option<String>,
    ) -> RpcResult<CloneStart>;

    /// Publish a local-only repository: create its remote on a forge, add `origin` to its primary
    /// checkout, push the default branch with its upstream, and record the remote. Refused
    /// (`INVALID`) for a repository that has a remote already, or no primary checkout on disk.
    /// `kind` picks the forge (and `host` a self-hosted one). Defaults: `private` true, `owner`
    /// the account's personal namespace (the first of `sourceControl.listOwners`), `name` the
    /// repository's name. An SSH push refused for want of access is retried once over HTTPS with
    /// the forge CLI's credentials, and `origin` then points at the HTTPS URL.
    ///
    /// It is partly irreversible, so a failure after a step finished answers `PUBLISH_INCOMPLETE`
    /// (`Conflict::PublishIncomplete`: the finished steps, the failed one, its message, the
    /// remote's page) and leaves that work in place. Asking again resumes: with `origin` set the
    /// remote is not created again, and the push and the registration are redone. When another
    /// repository already has the remote, that one is kept: the published repository's
    /// checkouts move to it and it is archived (`merged_from` on the answer).
    #[method(name = "repository.publish", param_kind = map)]
    async fn repository_publish(
        &self,
        repository_id: RepositoryId,
        kind: ForgeKind,
        host: Option<String>,
        owner: Option<String>,
        name: Option<String>,
        private: Option<bool>,
    ) -> RpcResult<PublishedRepository>;

    /// Start a new project: make a folder, `git init` it (on `init.defaultBranch`, else `main`),
    /// write a `README.md` holding `# <name>` and make the first commit ("Initial commit"), then
    /// register it. The folder is `destination` (absolute, `~` allowed) or
    /// `<repositories root>/<name>` (the `repositories.location` setting); one that exists and is
    /// not empty is `INVALID`, an empty existing one is used. Without a git identity it fails
    /// `INVALID` before touching the disk. A failure while making the folder, initialising or
    /// committing removes what this call created.
    ///
    /// With `remote` the new repository is then published as `repository.publish` does (private
    /// unless `remote.private` is false). When publishing fails the local project stays, created
    /// and registered, and the error is `PUBLISH_INCOMPLETE` (`Conflict::PublishIncomplete`, its
    /// `repositoryId` the new repository) whose message says the local project was created at the
    /// path and why publishing failed; `repository.publish` on that repository retries it.
    /// An agent (`ot-mcp`) may not pass `remote`: that is `INVALID`, publishing is human-only.
    #[method(name = "repository.create", param_kind = map)]
    async fn repository_create(
        &self,
        name: String,
        destination: Option<String>,
        remote: Option<NewProjectRemote>,
    ) -> RpcResult<CreatedRepository>;

    /// A clone job as it stands: state, latest phase and percent, output lines, and the
    /// registered repository once it completed. Unknown (or forgotten, after a daemon restart)
    /// jobs are `NOT_FOUND`.
    #[method(name = "repository.cloneStatus", param_kind = map)]
    async fn repository_clone_status(&self, job_id: JobId) -> RpcResult<CloneStatus>;

    /// Stop a running or queued clone and remove its partial folder. Answers the job's status
    /// (already `cancelled` when it was queued); a finished job is unchanged.
    #[method(name = "repository.cloneCancel", param_kind = map)]
    async fn repository_clone_cancel(&self, job_id: JobId) -> RpcResult<CloneStatus>;

    /// Follow a clone job. The first item is always a `snapshot` of the job; then `progress`
    /// (phase and percent), `output` lines and one last `finished`, `failed` or `cancelled`, after
    /// which the stream ends. Joining a finished job gets the snapshot only.
    #[subscription(
        name = "repository.subscribeClone" => "repository.cloneEvent",
        unsubscribe = "repository.unsubscribeClone",
        item = CloneEvent,
        param_kind = map
    )]
    async fn repository_subscribe_clone(&self, job_id: JobId) -> SubscriptionResult;

    #[method(name = "repository.get", param_kind = map)]
    async fn repository_get(&self, id: RepositoryId) -> RpcResult<Option<Repository>>;

    /// Every repository by name. Archived ones are hidden unless `include_archived`.
    #[method(name = "repository.list", param_kind = map)]
    async fn repository_list(&self, include_archived: Option<bool>) -> RpcResult<Vec<Repository>>;

    /// Per repository, archived ones included: its checkout counts and where the plans that run
    /// in it stand. One row per repository, from one query; for the repositories list.
    #[method(name = "repository.activity")]
    async fn repository_activity(&self) -> RpcResult<Vec<RepositoryActivity>>;

    /// What the last pull of the repository's primary checkout did, and whether otd pulls it by
    /// itself (`sourceControl.autoPull`, plan 01a2bf4f).
    #[method(name = "repository.pullStatus", param_kind = map)]
    async fn repository_pull_status(
        &self,
        repository_id: RepositoryId,
    ) -> RpcResult<RepositoryPullStatus>;

    /// Fetch the repository's default branch and fast-forward its primary checkout, whatever
    /// `sourceControl.autoPull` says, under the same rules: a checkout with work in it is left
    /// alone. Returns at once, `running`; a `repository.changed` event says when it ended.
    #[method(name = "repository.pullNow", param_kind = map)]
    async fn repository_pull_now(
        &self,
        repository_id: RepositoryId,
    ) -> RpcResult<RepositoryPullStatus>;

    /// The skills a run in the repository can load, found on disk: `.claude/skills` and
    /// `.agents/skills` in its primary checkout, the same two under the user's home, and the
    /// enabled Claude Code plugins that apply (`plugin:skill`). One folder level, dot folders
    /// skipped, symlinks to one folder listed once (the first source wins). Unreadable folders are
    /// skipped. A repository without a primary checkout has no repository skills. `NOT_FOUND` for
    /// an unknown repository. Read-only.
    #[method(name = "repository.skills", param_kind = map)]
    async fn repository_skills(&self, repository_id: RepositoryId) -> RpcResult<RepositorySkills>;

    /// One discovered skill's files and one file's text. `skill_path` must be the `path` of a skill
    /// `repository.skills` returns for the repository (`NOT_FOUND` otherwise); `file` is relative to
    /// it and defaults to `SKILL.md`, and one that leaves the folder, by `..` or a symlink, is
    /// `INVALID`. A file over 512 KiB is `tooLarge` and one that is not UTF-8 text is
    /// `notPreviewable`, each with its size only. Read-only.
    #[method(name = "repository.readSkill", param_kind = map)]
    async fn repository_read_skill(
        &self,
        repository_id: RepositoryId,
        skill_path: String,
        file: Option<String>,
    ) -> RpcResult<SkillFolder>;

    /// Rename a repository and/or set or clear its default branch.
    #[method(name = "repository.update", param_kind = map)]
    async fn repository_update(
        &self,
        id: RepositoryId,
        patch: RepositoryPatch,
    ) -> RpcResult<Repository>;

    /// Hide a repository from lists and pickers, keeping its checkouts, ledger and links.
    #[method(name = "repository.archive", param_kind = map)]
    async fn repository_archive(&self, id: RepositoryId) -> RpcResult<Repository>;

    #[method(name = "repository.unarchive", param_kind = map)]
    async fn repository_unarchive(&self, id: RepositoryId) -> RpcResult<Repository>;

    /// Delete a repository. Refused with `REPOSITORY_HAS_HISTORY` while it has checkouts or
    /// ledger rows: archive it instead.
    #[method(name = "repository.delete", param_kind = map)]
    async fn repository_delete(&self, id: RepositoryId) -> RpcResult<()>;

    #[method(name = "project.create", param_kind = map)]
    async fn project_create(&self, project: NewProject) -> RpcResult<ProjectSummary>;

    #[method(name = "project.get", param_kind = map)]
    async fn project_get(&self, id: ProjectId) -> RpcResult<Option<ProjectSummary>>;

    /// Every project, with its repository ids and plan count: pinned ones first, then by name.
    /// Archived ones are hidden unless `include_archived`. Never carries avatar bytes.
    #[method(name = "project.list", param_kind = map)]
    async fn project_list(&self, include_archived: Option<bool>) -> RpcResult<Vec<ProjectSummary>>;

    /// Put a project first in every list and picker. Pinning twice keeps the first time.
    #[method(name = "project.pin", param_kind = map)]
    async fn project_pin(&self, id: ProjectId) -> RpcResult<ProjectSummary>;

    #[method(name = "project.unpin", param_kind = map)]
    async fn project_unpin(&self, id: ProjectId) -> RpcResult<ProjectSummary>;

    /// Hide a project from lists and pickers. Its threads, plans, settings, context and
    /// repositories stay, its settings still apply, and its automations keep running.
    #[method(name = "project.archive", param_kind = map)]
    async fn project_archive(&self, id: ProjectId) -> RpcResult<ProjectSummary>;

    #[method(name = "project.unarchive", param_kind = map)]
    async fn project_unarchive(&self, id: ProjectId) -> RpcResult<ProjectSummary>;

    #[method(name = "project.update", param_kind = map)]
    async fn project_update(&self, id: ProjectId, patch: ProjectPatch)
    -> RpcResult<ProjectSummary>;

    /// Delete a project; its plans stay, unlinked from it.
    #[method(name = "project.delete", param_kind = map)]
    async fn project_delete(&self, id: ProjectId) -> RpcResult<()>;

    /// Add a repository to a project. Linking twice changes nothing.
    #[method(name = "project.linkRepository", param_kind = map)]
    async fn project_link_repository(
        &self,
        project_id: ProjectId,
        repository_id: RepositoryId,
    ) -> RpcResult<ProjectSummary>;

    /// Remove a repository from a project; `REPOSITORY_IN_USE` while one of the project's plans
    /// runs in it.
    #[method(name = "project.unlinkRepository", param_kind = map)]
    async fn project_unlink_repository(
        &self,
        project_id: ProjectId,
        repository_id: RepositoryId,
    ) -> RpcResult<ProjectSummary>;

    /// Add a folder to a project: a folder that is itself a git repository is stored `external`
    /// (its repository is registered and linked to the project), any other folder is a `root`
    /// (to be scanned for repositories). Adding the same path again returns the existing folder.
    /// A repository up to three levels inside one of the project's root folders (that its
    /// discovery reaches) is `FOLDER_COVERED_BY_ROOT`, since the root's discovery already links it.
    /// `PROJECT_CAP_REACHED` at 128 folders or 128 repositories. `path` is absolute.
    #[method(name = "project.addFolder", param_kind = map)]
    async fn project_add_folder(
        &self,
        project_id: ProjectId,
        path: String,
    ) -> RpcResult<ProjectFolder>;

    /// Import a `.code-workspace` file (`path`, absolute) into a project: each of its `folders`,
    /// in file order, is added as `project.addFolder` adds it, a repository as an external folder
    /// and any other folder as a root (relative paths resolve against the file's folder; a
    /// `file://` uri is accepted). Entries that are missing, not a folder, covered by a root
    /// folder, over the folder or repository cap, or not local come back in `refused` with a
    /// reason; a folder already in the project counts as added. A file that is missing, too large, not JSON(C) or without a
    /// `folders` array is `INVALID`.
    #[method(name = "project.importWorkspace", param_kind = map)]
    async fn project_import_workspace(
        &self,
        project_id: ProjectId,
        path: String,
    ) -> RpcResult<WorkspaceImport>;

    /// A project's folders, oldest first.
    #[method(name = "project.listFolders", param_kind = map)]
    async fn project_list_folders(&self, project_id: ProjectId) -> RpcResult<Vec<ProjectFolder>>;

    /// Remove a folder from a project, and unlink the repositories only it held (not those also
    /// linked by hand or through another folder). `REPOSITORY_IN_USE` while one of the project's
    /// plans runs in a repository that would be unlinked. The folder on disk is untouched.
    #[method(name = "project.removeFolder", param_kind = map)]
    async fn project_remove_folder(
        &self,
        project_id: ProjectId,
        folder_id: ProjectFolderId,
    ) -> RpcResult<ProjectSummary>;

    /// Scan every `root` folder of the project again for git repositories up to three levels down (and
    /// the submodules of those it finds), register and link what is new, mark checkouts whose
    /// folder is gone missing and clear those whose folder is back. One report per folder
    /// (external folders only get the missing check). Nothing is ever deregistered. Bounded and
    /// non-fatal: a failure is a warning in the report.
    #[method(name = "project.rescanFolders", param_kind = map)]
    async fn project_rescan_folders(
        &self,
        project_id: ProjectId,
    ) -> RpcResult<Vec<DiscoveryReport>>;

    /// Set the project's avatar: `data` is the image as standard base64, `mime` one of
    /// `image/png`, `image/jpeg`, `image/webp` (`AVATAR_TYPE` otherwise), at most 512 KB
    /// decoded (`AVATAR_TOO_LARGE`). Returns the project with its new `avatarVersion`.
    #[method(name = "project.setAvatar", param_kind = map)]
    async fn project_set_avatar(
        &self,
        id: ProjectId,
        mime: String,
        data: Base64Bytes,
    ) -> RpcResult<ProjectSummary>;

    #[method(name = "project.clearAvatar", param_kind = map)]
    async fn project_clear_avatar(&self, id: ProjectId) -> RpcResult<()>;

    /// The project's avatar and its version; null when it has none. Without an uploaded one, a
    /// project with exactly one repository has the image that repository's
    /// `.openthrottle/project.json` names as its `icon`.
    #[method(name = "project.avatar", param_kind = map)]
    async fn project_avatar(&self, id: ProjectId) -> RpcResult<Option<ProjectAvatar>>;

    /// A project's context items (plan 3ec070a7) in order, without their text.
    #[method(name = "project.context.list", param_kind = map)]
    async fn project_context_list(
        &self,
        project_id: ProjectId,
    ) -> RpcResult<Vec<ContextItemSummary>>;

    /// A context item with its text; null when there is none with this id.
    #[method(name = "project.context.get", param_kind = map)]
    async fn project_context_get(&self, id: ContextItemId) -> RpcResult<Option<ContextItem>>;

    /// Add a spec, design or thread after its owner's last item; `owner` is a project or one plan
    /// (`{"type": "plan", "planId": …}`), whose item always reaches that plan, has `feedsPlans`
    /// off, and needs no project. A visual (`source` `visual`) is a design of a kept visual,
    /// `NOT_FOUND` if no such visual is kept. A file's repository must be
    /// linked to the project (`REPOSITORY_NOT_IN_PROJECT`) and a thread's chat must exist
    /// (`NOT_FOUND`); a value over a limit is `INVALID`, with the field's name first in the
    /// message. A URL is fetched and its text kept as the snapshot before this returns; one that
    /// cannot be read is added without (`project.context.refresh` tries again and says why). A
    /// thread that has messages is added with a job summarizing it (`summarizing`).
    ///
    /// The item's `createdBy` is the caller: an agent's tool server makes it the agent's, anyone
    /// else the user's. `agentWork` is what the tool server knows of the agent's plan or chat; it
    /// is kept only on an agent's item, and only an id that names a plan or chat that exists.
    /// An agent's item always starts with `feedsPlans` off, whatever it sent: only the user
    /// turns that on.
    #[method(name = "project.context.create", param_kind = map)]
    async fn project_context_create(
        &self,
        item: NewContextItem,
        agent_work: Option<AgentWork>,
    ) -> RpcResult<ContextItem>;

    /// Add a design that is an image, in one step (as `project.context.create` of an authored,
    /// empty design, then `project.context.setImage`): `image` is a PNG, JPEG or WebP of at most
    /// 2 MB, else `INVALID`, and then nothing is added. `item` must be a `design` with an authored
    /// source; its body is kept as sent. The caller and `agentWork` count as in
    /// `project.context.create`.
    #[method(name = "project.context.createWithImage", param_kind = map)]
    async fn project_context_create_with_image(
        &self,
        item: NewContextItem,
        image: Base64Bytes,
        agent_work: Option<AgentWork>,
    ) -> RpcResult<ContextItem>;

    /// Edit a context item. Its kind and source type stay, so a field of another source's is
    /// `INVALID`. A new URL drops the old one's snapshot and is fetched as on create. A summary
    /// written by hand cancels the job that is writing one.
    #[method(name = "project.context.update", param_kind = map)]
    async fn project_context_update(
        &self,
        id: ContextItemId,
        patch: ContextItemPatch,
    ) -> RpcResult<ContextItem>;

    /// Delete a context item, with its image and the plans' overrides of it.
    #[method(name = "project.context.delete", param_kind = map)]
    async fn project_context_delete(&self, id: ContextItemId) -> RpcResult<()>;

    /// Put a project's context items in the order given, which must name every one of them
    /// exactly once, and return them in the new order.
    #[method(name = "project.context.reorder", param_kind = map)]
    async fn project_context_reorder(
        &self,
        project_id: ProjectId,
        item_ids: Vec<ContextItemId>,
    ) -> RpcResult<Vec<ContextItemSummary>>;

    /// Set an authored design's image: `data` is the image as standard base64, a PNG, JPEG or
    /// WebP (told from the bytes) of at most 2 MB decoded, or it is `INVALID`.
    #[method(name = "project.context.setImage", param_kind = map)]
    async fn project_context_set_image(
        &self,
        id: ContextItemId,
        data: Base64Bytes,
    ) -> RpcResult<ContextItem>;

    /// Remove a design's image (none set changes nothing).
    #[method(name = "project.context.clearImage", param_kind = map)]
    async fn project_context_clear_image(&self, id: ContextItemId) -> RpcResult<ContextItem>;

    /// A design's image; null when it has none.
    #[method(name = "project.context.image", param_kind = map)]
    async fn project_context_image(&self, id: ContextItemId) -> RpcResult<Option<ContextImage>>;

    /// Bring an item's stored copy of its source up to date: fetch a URL again, or start a job
    /// that summarizes a thread again (`summarizing` until it ends; asking again meanwhile changes
    /// nothing). When that fails the copy stays as it was and the error is
    /// `CONTEXT_REFRESH_FAILED`, also for a thread that was deleted or has no messages; a job that
    /// fails later says why in `summaryError`. `CONTEXT_REFRESH_UNSUPPORTED` for a source that
    /// keeps no copy.
    #[method(name = "project.context.refresh", param_kind = map)]
    async fn project_context_refresh(&self, id: ContextItemId) -> RpcResult<ContextItem>;

    /// Stop the job summarizing a thread item, keeping the summary it has (no job changes
    /// nothing).
    #[method(name = "project.context.cancelRefresh", param_kind = map)]
    async fn project_context_cancel_refresh(&self, id: ContextItemId) -> RpcResult<ContextItem>;

    /// Store a file for a chat message (plan b8f7f54e) and return its record. `data` is the file
    /// as standard base64: the bytes themselves, since a client may be on another machine. Any
    /// file (plan 01a29437); the type is told from the bytes, whatever `file_name` says: PNG,
    /// JPEG, GIF, WebP, UTF-8 text, or `application/octet-stream` for anything else. One message
    /// carries at most 10 MiB decoded (`ATTACHMENT_TOO_LARGE`): upload a larger file, up to
    /// 50 MiB, with `attachment.uploadBegin`. Empty data is `INVALID`. `file_name` is for
    /// display and for naming the copy the agent reads: only its last path component is kept.
    /// The file stays unreferenced until a turn sends it, and one still unreferenced after 30
    /// days is deleted.
    #[method(name = "attachment.upload", param_kind = map)]
    async fn attachment_upload(
        &self,
        file_name: String,
        data: Base64Bytes,
    ) -> RpcResult<Attachment>;

    /// Start a chunked upload of a file of `byte_size` bytes and return its id, which the
    /// finished attachment keeps. Over 50 MiB is `ATTACHMENT_TOO_LARGE`, zero is `INVALID`. An
    /// upload that gets no chunk for an hour is dropped.
    #[method(name = "attachment.uploadBegin", param_kind = map)]
    async fn attachment_upload_begin(
        &self,
        file_name: String,
        byte_size: u64,
    ) -> RpcResult<AttachmentId>;

    /// Append the next piece of an upload, at most 1 MiB. `offset` is the count of bytes sent
    /// before it: `INVALID` when it is not, or when the piece would pass the declared size.
    /// `NOT_FOUND` for an upload that was never begun, was cancelled or was dropped.
    #[method(name = "attachment.uploadChunk", param_kind = map)]
    async fn attachment_upload_chunk(
        &self,
        id: AttachmentId,
        offset: u64,
        data: Base64Bytes,
    ) -> RpcResult<()>;

    /// Store a fully sent upload as an attachment, as `attachment.upload` would. `INVALID` when
    /// bytes are still missing.
    #[method(name = "attachment.uploadFinish", param_kind = map)]
    async fn attachment_upload_finish(&self, id: AttachmentId) -> RpcResult<Attachment>;

    /// Drop an upload and what was sent of it. An unknown id changes nothing.
    #[method(name = "attachment.uploadCancel", param_kind = map)]
    async fn attachment_upload_cancel(&self, id: AttachmentId) -> RpcResult<()>;

    /// One piece (at most `ATTACHMENT_CHUNK_BYTES`) of a file from `offset`, as uploaded, for a
    /// preview of a large one. The answer's `attachment.byteSize` is the whole file's size.
    #[method(name = "attachment.read", param_kind = map)]
    async fn attachment_read(&self, id: AttachmentId, offset: u64) -> RpcResult<AttachmentData>;

    /// An attachment's record and bytes, for rendering a sent turn's images. An image too large
    /// for one message comes scaled down (the record unchanged); another file that large is
    /// `ATTACHMENT_TOO_LARGE`. `NOT_FOUND` when it never existed, was cleaned up, or its file
    /// is gone.
    #[method(name = "attachment.get", param_kind = map)]
    async fn attachment_get(&self, id: AttachmentId) -> RpcResult<AttachmentData>;

    /// The user's unsent draft in `target`'s composer (plan 01a29437), if one is saved. A chip's
    /// attachment that was sent or is gone is left out. Never an agent's to read.
    #[method(name = "composer.draft.get", param_kind = map)]
    async fn composer_draft_get(
        &self,
        target: ComposerDraftTarget,
    ) -> RpcResult<Option<ComposerDraft>>;

    /// Keep the user's unsent draft, replacing the last one; no text, no items and no `worktree`
    /// choice ([`ComposerDraft::worktree`]) deletes it.
    /// The attachments it names are not deleted as unsent. `NOT_FOUND` for a chat or plan that
    /// does not exist, `INVALID` over [`MAX_DRAFT_ITEMS`] items or repositories. Never an agent's
    /// to write.
    #[method(name = "composer.draft.save", param_kind = map)]
    async fn composer_draft_save(
        &self,
        target: ComposerDraftTarget,
        text: String,
        items: Vec<ComposerDraftItem>,
        worktree: Option<Vec<RepositoryId>>,
    ) -> RpcResult<()>;

    /// The prompts the user sent most recently across threads, newest first, at most
    /// [`RECENT_PROMPTS`]: what Up recalls in a thread with no turns (plan 01a29437). Prompts
    /// the app or an agent sent ([`domain::ChatTurn::app_sent`]) are left out. Never an agent's
    /// to read.
    #[method(name = "composer.prompts.recent", param_kind = map)]
    async fn composer_prompts_recent(&self) -> RpcResult<Vec<String>>;

    /// The message the user is likely to send after turn `turnId`, written by the text
    /// generator (plan 01a29437). `None` unless the turn is the thread's latest and completed,
    /// with nothing queued, no goal running and a thread the user started, or when the generator
    /// is off or sees no clear next step. Each call for a new turn costs a model call, so only a
    /// client whose user asked for suggestions calls it. Never an agent's to call.
    #[method(name = "composer.suggest", param_kind = map)]
    async fn composer_suggest(&self, turn_id: ChatTurnId) -> RpcResult<Option<String>>;

    /// Keep what the composer held when turn `turnId` was sent (chips that the prompt carries as
    /// text), for `chat.editFrom` to put back.
    #[method(name = "composer.sent.save", param_kind = map)]
    async fn composer_sent_save(
        &self,
        turn_id: ChatTurnId,
        content: ComposerStashContent,
    ) -> RpcResult<()>;

    /// The user's stashed drafts (plan 01a29437), newest first. A chip's attachment that was
    /// sent or is gone is left out. Never an agent's to read.
    #[method(name = "composer.stash.list", param_kind = map)]
    async fn composer_stash_list(&self) -> RpcResult<Vec<ComposerStash>>;

    /// Put a draft away. `INVALID` when [`MAX_COMPOSER_STASHES`] are kept already (nothing is
    /// dropped), when it is empty or over [`MAX_DRAFT_ITEMS`] items. Its attachments are not
    /// deleted as unsent. Never an agent's to write.
    #[method(name = "composer.stash.add", param_kind = map)]
    async fn composer_stash_add(&self, content: ComposerStashContent) -> RpcResult<()>;

    /// Remove a stash and return it, stashing `replacement` (the draft it takes the place of) in
    /// the same transaction, so the count does not grow and neither is lost. `NOT_FOUND`, with
    /// nothing changed, when the stash is gone. Never an agent's to call.
    #[method(name = "composer.stash.take", param_kind = map)]
    async fn composer_stash_take(
        &self,
        id: domain::ComposerStashId,
        replacement: Option<ComposerStashContent>,
    ) -> RpcResult<ComposerStash>;

    /// Delete a stash; one already gone is fine. Never an agent's to call.
    #[method(name = "composer.stash.delete", param_kind = map)]
    async fn composer_stash_delete(&self, id: domain::ComposerStashId) -> RpcResult<()>;

    /// Keep a visual reply's HTML after ot-mcp inlined its local images (plan 01a2344c), so the
    /// chat draws it after the files are gone, and return the id it is kept under: the SHA-256 of
    /// `html` in lowercase hex. The same HTML again is the same id. `INVALID` when `html` is blank
    /// or over [`domain::VISUAL_HTML_MAX_BYTES`].
    #[method(name = "visual.record", param_kind = map)]
    async fn visual_record(&self, html: String) -> RpcResult<RecordedVisual>;

    /// The HTML kept as visual `id` (`visual.record`), to draw a `show_visual` call whose result
    /// names it. `NOT_FOUND` when no visual is kept under `id`.
    #[method(name = "visual.get", param_kind = map)]
    async fn visual_get(&self, id: String) -> RpcResult<String>;

    /// The kept visual that tool call `call_id` of chat `chat_id` showed (`show_visual`), to
    /// attach it by reference; null when that call is not a successful visual, or is unknown.
    #[method(name = "visual.forToolCall", param_kind = map)]
    async fn visual_for_tool_call(
        &self,
        chat_id: String,
        call_id: String,
    ) -> RpcResult<Option<RecordedVisual>>;

    /// Register a folder as a checkout (`primary` or `worktree`) of a repository. Registering a
    /// path again updates it; a path that belongs to another repository is refused. `busy` on the
    /// result is derived: an unsettled plan run works in the checkout.
    #[method(name = "checkout.register", param_kind = map)]
    async fn checkout_register(&self, checkout: NewCheckout) -> RpcResult<Checkout>;

    /// Checkouts by path, optionally only one repository's.
    #[method(name = "checkout.list", param_kind = map)]
    async fn checkout_list(&self, repository_id: Option<RepositoryId>) -> RpcResult<Vec<Checkout>>;

    /// The registered checkout whose path is `path` or contains it (the longest match wins, so a
    /// worktree nested in its primary resolves to the worktree), with its repository; null when
    /// none does.
    #[method(name = "checkout.resolve", param_kind = map)]
    async fn checkout_resolve(&self, path: String) -> RpcResult<Option<ResolvedCheckout>>;

    /// Remove a checkout from the registry (the folder is untouched) and return it. Refused for a
    /// primary checkout, and, with `SKIPPED_ACTIVE_RUN` in the message, while a run that has not
    /// settled works in it.
    #[method(name = "checkout.deregister", param_kind = map)]
    async fn checkout_deregister(&self, path: String) -> RpcResult<Checkout>;

    /// Make the clone `id` its repository's primary checkout, in one transaction: the old primary
    /// becomes a `clone` and `id` becomes `primary`, and the new primary is returned. Only a
    /// clone can be promoted (`INVALID` for a worktree or the primary itself); refused, with
    /// `SKIPPED_ACTIVE_RUN` in the message, while a run that has not settled works in either
    /// checkout. `NOT_FOUND` for an unknown id.
    #[method(name = "checkout.makePrimary", param_kind = map)]
    async fn checkout_make_primary(&self, id: CheckoutId) -> RpcResult<Checkout>;

    /// Every file in a registered checkout, for `@` file mentions: tracked files plus untracked
    /// files git does not ignore (`git ls-files -co --exclude-standard`), as paths relative to the
    /// checkout root with `/` separators, sorted. At most 20 000 (`CHECKOUT_FILES_MAX`), then
    /// `truncated`. An unknown checkout, or one whose folder is gone, is `NOT_FOUND`; a folder git
    /// cannot list (not a repository) is `INVALID`. Read-only.
    #[method(name = "checkout.listFiles", param_kind = map)]
    async fn checkout_list_files(&self, checkout_id: CheckoutId) -> RpcResult<CheckoutFiles>;

    /// Record what shipped on the work ledger: a `git_commit` (`sha`, the full 40 or 64 hex
    /// digits) or a `pull_request` (`pr_number`) in a repository, attached to a plan and
    /// optionally one of its tasks. Idempotent on (kind, repository, sha or number): recording
    /// the same artifact again adds nothing. The manual fallback for what a run's settle and the
    /// footer harvest record on their own.
    ///
    /// A `screenshot` (plan 01a26736) takes `path`, an absolute path to a PNG, JPEG, GIF or WebP
    /// image of at most 10 MiB, and needs `task_id` and a running (unsettled) run of the plan.
    /// otd copies the file to `<data dir>/runs/<run-id>/<task-id>-<file name>`, since the run's
    /// worktree is deleted when its pull request opens, and records that copy's path.
    #[method(name = "ledger.recordArtifact", param_kind = map)]
    async fn ledger_record_artifact(
        &self,
        plan_id: PlanId,
        task_id: Option<TaskId>,
        kind: ArtifactKind,
        repository_id: RepositoryId,
        sha: Option<String>,
        pr_number: Option<i64>,
        path: Option<String>,
    ) -> RpcResult<WorkArtifact>;

    /// A `screenshot` artifact's image, for showing it on its task. `NOT_FOUND` when there is no
    /// such screenshot or its file is gone.
    #[method(name = "ledger.screenshot", param_kind = map)]
    async fn ledger_screenshot(&self, artifact_id: ArtifactId) -> RpcResult<ScreenshotData>;

    /// A plan's artifacts, oldest first; an artifact with several subjects appears once for each.
    #[method(name = "ledger.list", param_kind = map)]
    async fn ledger_list(&self, plan_id: PlanId) -> RpcResult<Vec<WorkArtifact>>;

    /// A task's artifacts, oldest first.
    #[method(name = "ledger.listForTask", param_kind = map)]
    async fn ledger_list_for_task(&self, task_id: TaskId) -> RpcResult<Vec<WorkArtifact>>;

    /// Queue the footer harvest for a repository: it reads the commits that landed on the default
    /// branch of the primary checkout since the last harvest and records a `git_commit` artifact
    /// for each `Plan-Id:` / `Task-Id:` footer naming a plan or task that exists. Returns the job
    /// that does it. The daemon queues one for every repository at start.
    #[method(name = "ledger.harvest", param_kind = map)]
    async fn ledger_harvest(&self, repository_id: RepositoryId) -> RpcResult<JobId>;

    /// Search plans, tasks, notes, chats and project context items: vector and full-text rankings fused per entity (reciprocal
    /// rank fusion, k = 60), the full-text half ANDing the query's words after dropping stopwords.
    /// `sources` limits the kinds searched (default all); `limit` defaults to 10 (at most 100).
    /// When the embedding model is not available the search is full-text only: `mode` is
    /// `lexical` and `reason` says why; that is never an error. When the model is there but not in
    /// memory (it is dropped after a while without use), the answer is full-text only too, at
    /// once and with `modelLoading` set, while the model loads for the next query;
    /// `wait_for_model` waits for it instead (default false). Changes are searchable a moment
    /// after they are written, once the indexing job has run. Archived chats are indexed but left
    /// out unless `include_archived` (default false); a hit on one has `archived` set. A deleted
    /// chat is never found.
    #[method(name = "search.query", param_kind = map)]
    async fn search_query(
        &self,
        query: String,
        limit: Option<u32>,
        sources: Option<Vec<SearchSource>>,
        wait_for_model: Option<bool>,
        include_archived: Option<bool>,
    ) -> RpcResult<SearchResults>;

    /// Plans and tasks whose id matches `query`, a full or partial id (plan e563d222). The query is read
    /// by `IdQuery::parse`: a full id matches exactly, 4 to 31 hex characters match anywhere in
    /// the dashless id. Plans come before tasks, newest first; `limit` defaults to 8 (at most 50).
    /// Each match carries the characters it matched in the hyphenated id. A query that is not an
    /// id returns an empty list, never an error.
    #[method(name = "id.resolve", param_kind = map)]
    async fn id_resolve(&self, query: String, limit: Option<u32>) -> RpcResult<Vec<IdMatch>>;

    /// What each of `ids` is: a plan (`title`, `status`) or a task (`planId`, `title`, `status`),
    /// so a screen can link the UUIDs in its text. An id that is neither (a run, a repository,
    /// unknown) is omitted; duplicates collapse. Results follow the order of `ids`. At most
    /// [`ITEM_RESOLVE_MAX`] distinct ids per call, else [`ApiError::Invalid`]; an empty list
    /// reads nothing.
    #[method(name = "item.resolve", param_kind = map)]
    async fn item_resolve(&self, ids: Vec<Uuid>) -> RpcResult<Vec<ResolvedItem>>;

    /// What happened across plans in a window of time: commits the work ledger recorded, plan
    /// output, tasks and plans created or changed (completing counts), work sessions and plan
    /// runs, newest first. Give exactly one of `date` (`YYYY-MM-DD`, that UTC day) or `days_back`
    /// (1 to 365, clamped: the last N days up to now). `limit` (default and most 500) and
    /// `offset` page the rows of all kinds together.
    #[method(name = "activity.byDate", param_kind = map)]
    async fn activity_by_date(
        &self,
        date: Option<String>,
        days_back: Option<i64>,
        limit: Option<i64>,
        offset: Option<i64>,
    ) -> RpcResult<Activity>;

    /// The same as `activity.byDate` over the half-open window `[start, end)`.
    #[method(name = "activity.byRange", param_kind = map)]
    async fn activity_by_range(
        &self,
        start: UnixMillis,
        end: UnixMillis,
        limit: Option<i64>,
        offset: Option<i64>,
    ) -> RpcResult<Activity>;

    /// The single most recent commit, plan output chunk or task update of a plan, or, with
    /// `task_id`, of that task of the plan; null when there is none.
    #[method(name = "activity.last", param_kind = map)]
    async fn activity_last(
        &self,
        plan_id: PlanId,
        task_id: Option<TaskId>,
    ) -> RpcResult<Option<LastActivity>>;

    /// Task status changes, optionally only for one plan.
    ///
    /// With `since` (the `event_id` of the last event the client saw) every later change is
    /// replayed first, in order, then the stream goes live with nothing repeated or skipped.
    /// Without it the stream starts from now.
    #[subscription(
        name = "task.subscribeStatus" => "task.statusChanged",
        unsubscribe = "task.unsubscribeStatus",
        item = TaskStatusChanged,
        param_kind = map
    )]
    async fn task_subscribe_status(
        &self,
        plan_id: Option<PlanId>,
        since: Option<i64>,
    ) -> SubscriptionResult;

    /// What outside agents wait on (plan 01a23a7f), from the durable log: chat turns settled,
    /// turns waiting on an approval or a question, pull requests opened, and plan runs settled,
    /// oldest first. Pass the previous page's `next` as `since` to resume with nothing repeated or
    /// skipped (for as long as the log keeps events: 30 days). Without `since` nothing is returned
    /// and `next` is the cursor of "from now on". `kinds` (absent or empty is every kind),
    /// `chatId` and `planId` narrow it; a chat's events carry its plan when it has one. `limit`
    /// defaults to [`FEED_PAGE_DEFAULT`] and is clamped to `1..=`[`FEED_PAGE_MAX`].
    #[method(name = "events.list", param_kind = map)]
    async fn events_list(
        &self,
        since: Option<i64>,
        kinds: Option<Vec<FeedKind>>,
        chat_id: Option<ChatId>,
        plan_id: Option<PlanId>,
        limit: Option<u32>,
    ) -> RpcResult<FeedPage>;

    /// The agent drivers the daemon can run chats with and what each declares: models (with a
    /// default), efforts, access modes, how many targets a turn may name and whether one is
    /// required. A composer offers only what this lists.
    #[method(name = "chat.capabilities")]
    async fn chat_capabilities(&self) -> RpcResult<Vec<DriverCapabilities>>;

    /// The default permission modes of new threads (plan 01a29438): the global
    /// `chat.defaultAccess` and the repositories that override it. A read, so a phone may call
    /// it; not offered to agents.
    #[method(name = "chat.accessDefaults")]
    async fn chat_access_defaults(&self) -> RpcResult<AccessDefaults>;

    /// The repositories whose new threads start on an agent of their own or their project's
    /// (`chat.defaultAgent`, plan 01a2bf4f). The client starting the thread applies it. A read,
    /// so a phone may call it; not offered to agents.
    #[method(name = "chat.agentDefaults")]
    async fn chat_agent_defaults(&self) -> RpcResult<AgentDefaults>;

    /// The agents that are switched off (`agents.enabled`, plan 01a2bf4f): for all repositories,
    /// and in each one that differs. `otd` refuses their turns; a client leaves them out of its
    /// pickers. A read, so a phone may call it; not offered to agents.
    #[method(name = "chat.agentsOff")]
    async fn chat_agents_off(&self) -> RpcResult<AgentsOff>;

    /// Where new threads start, in the checkout or in a new worktree (plan 01a2bf50): the global
    /// `chat.defaultThreadMode`, the repositories that override it, and the mode each
    /// repository's `project.json` gives, read now. `ThreadModeDefaults::resolve` is the rule. A
    /// read, so a phone may call it; not offered to agents.
    #[method(name = "chat.threadModeDefaults")]
    async fn chat_thread_mode_defaults(&self) -> RpcResult<ThreadModeDefaults>;

    /// Every registered agent CLI: whether it is installed (path and version), whether it is logged
    /// in, and the account a run would bill (provider, credential kind, email, org, plan and a stable
    /// external account id), or why that is unknown. Probed with the environment a run gets and
    /// cached for about a minute; a probe that fails shows as `unknown`, never as an error.
    #[method(name = "agents.list")]
    async fn agents_list(&self) -> RpcResult<Vec<AgentStatus>>;

    /// Update one agent CLI with the command `agents.list` reports for it (`updateCommand`), then
    /// read its status again. `INVALID` when the agent has no update command (an unknown install
    /// method) and while it has an active turn or run. The output is the command's last lines.
    /// Local clients and devices with `admin`.
    #[method(name = "agents.update", param_kind = map)]
    async fn agents_update(&self, driver: String) -> RpcResult<AgentUpdateResult>;

    /// `agents.list` looked up afresh: the daemon asks the login shell for its PATH again (when it
    /// resolves PATH itself; a failed ask keeps the PATH it has), forgets every CLI it found and
    /// every cached status, and probes again. Settings' Refresh, so a CLI installed after the
    /// daemon started shows without restarting it.
    #[method(name = "agents.refresh")]
    async fn agents_refresh(&self) -> RpcResult<Vec<AgentStatus>>;

    /// The chats this chat's agent delegated (`delegate_chat` or `delegate_task`, plans 01a2344c and 01a25266), oldest first, each
    /// with its state: the parent's Agents list. Soft-deleted children are left out. Unknown chats
    /// are `NOT_FOUND`.
    #[method(name = "chat.children", param_kind = map)]
    async fn chat_children(&self, chat_id: ChatId) -> RpcResult<Vec<ChatChild>>;

    /// The chats this chat delegated to a linked machine (plan 01a2a1cb, R11), oldest first. They
    /// live on that machine's daemon: open one there, or message it with `send_chat_message`.
    #[method(name = "chat.remoteChildren", param_kind = map)]
    async fn chat_remote_children(&self, chat_id: ChatId) -> RpcResult<Vec<RemoteChild>>;

    /// Record that `chat_id` on the linked machine `machine` is a child of `parent`, so the
    /// parent still lists it after a restart. Recording one twice changes nothing.
    #[method(name = "chat.recordRemoteChild", param_kind = map)]
    async fn chat_record_remote_child(
        &self,
        parent: ChatId,
        machine: String,
        chat_id: ChatId,
        title: String,
    ) -> RpcResult<()>;

    /// A plan's chat (one per plan, shared by the plan screen and its task screens): the newest
    /// of the plan's chats that is not soft-deleted, with its running flag; null when the plan
    /// has none. Create one with `chat.create`'s `planId`.
    #[method(name = "chat.forPlan", param_kind = map)]
    async fn chat_for_plan(&self, plan_id: PlanId) -> RpcResult<Option<ChatListItem>>;

    /// One page of the sidebar: pinned chats first, then the most recently active, soft-deleted
    /// settled and archived chats left out, each with whether a turn is running. `view` (absent
    /// or null is `active`) picks the list: `snoozed` lists
    /// only the snoozed chats, soonest wake first and those with no wake time last, `settled` lists only the settled chats by `settledAt`
    /// newest first and `archived` only the archived ones by `updatedAt` newest first, all three ignoring pin. Keyset paging as `plan.page`: pass a page's `next` as `after`. `limit`
    /// defaults to [`CHAT_PAGE_DEFAULT`] and is clamped to `1..=`[`CHAT_PAGE_MAX`].
    ///
    /// Filters and sort run here, not over loaded rows, because the list pages (as `plan.page`):
    /// `state` keeps the chats in one derived state, `title` those it is part of: the title, a
    /// branch of its targets, one of its pull requests (URL, `owner/repo#n` or `#n`) or one of its
    /// projects' names (case-insensitive for ASCII; `%`, `_` and `\` are literal), `projectId` those working in a
    /// repository of that project, `repositoryId` those with a target that is a checkout of that
    /// repository, and `sort` orders the page (`updated`, the default, `created` or
    /// `title`; pinned chats still lead the active list). A `after` cursor of one sort is refused
    /// under another. Each item carries its derived row detail (`ChatListItem::detail`).
    #[method(name = "chat.list", param_kind = map)]
    async fn chat_list(
        &self,
        after: Option<Cursor>,
        limit: Option<u32>,
        view: Option<ChatListView>,
        state: Option<ChatState>,
        title: Option<String>,
        project_id: Option<ProjectId>,
        sort: Option<ChatSort>,
        repository_id: Option<RepositoryId>,
    ) -> RpcResult<Page<ChatListItem>>;

    /// How many chats each tab of the thread list holds: everything not archived (snoozed and
    /// settled included), the derived states and the snoozed among those, and the archived ones. Follows the same
    /// `title`, `projectId` and `repositoryId` filters as `chat.list`, whatever its `state`.
    #[method(name = "chat.counts", param_kind = map)]
    async fn chat_counts(
        &self,
        title: Option<String>,
        project_id: Option<ProjectId>,
        repository_id: Option<RepositoryId>,
    ) -> RpcResult<ChatCounts>;

    /// How many chats the Active tab holds with no filter (not archived, not deleted, settled
    /// ones included, as `chat.counts` counts `active`): the sidebar's count, without paging.
    #[method(name = "chat.count")]
    async fn chat_count(&self) -> RpcResult<u32>;

    /// A chat, soft-deleted or not, with its running flag; null when there is none.
    #[method(name = "chat.get", param_kind = map)]
    async fn chat_get(&self, id: ChatId) -> RpcResult<Option<ChatListItem>>;

    /// Create an empty chat. `driver` defaults to `claude`; `model`, `effort` and `access`
    /// default to the driver's defaults (`supervised`). Each is checked against the driver's
    /// capabilities, and every target must be a registered checkout. Without a `title` the chat
    /// is called "New thread" until its first prompt names it. `commandRunId` is the command run
    /// whose script creates it, as [`TurnSettings::command_run_id`].
    #[method(name = "chat.create", param_kind = map)]
    async fn chat_create(
        &self,
        title: Option<String>,
        driver: Option<String>,
        model: Option<String>,
        effort: Option<String>,
        access: Option<ChatAccess>,
        targets: Option<Vec<CheckoutId>>,
        command_run_id: Option<AutomationRunId>,
    ) -> RpcResult<Chat>;

    /// Rename a chat; the title is the user's from now on. Does not reorder the sidebar.
    #[method(name = "chat.rename", param_kind = map)]
    async fn chat_rename(&self, id: ChatId, title: String) -> RpcResult<Chat>;

    /// Write the chat's title again from its first exchange and its latest one, with the saved
    /// generator and the title style in force (the project's, else the global one). It replaces a
    /// title the user typed, which then counts as generated again; a rename made while it
    /// generates wins. Fails, leaving the title, when text generation is off, no agent is signed
    /// in, the chat has no finished turn, or nothing usable came back. Does not change `updatedAt`.
    #[method(name = "chat.regenerateTitle", param_kind = map)]
    async fn chat_regenerate_title(&self, id: ChatId) -> RpcResult<Chat>;

    /// Pin or unpin a chat. Pinning takes it out of its group and brings a settled chat back to the active list. Does not change its `updatedAt`.
    #[method(name = "chat.pin", param_kind = map)]
    async fn chat_pin(&self, id: ChatId, pinned: bool) -> RpcResult<Chat>;

    /// Unlink the pull request at `url` from a chat, and keep it unlinked: the pull request watch
    /// does not link it to the chat again (plan 01a2a1b0). Answers the chat.
    #[method(name = "chat.unlinkPullRequest", param_kind = map)]
    async fn chat_unlink_pull_request(&self, id: ChatId, url: String) -> RpcResult<Chat>;

    /// Put the pinned chats in the order of `ids` (first is topmost). Ids that are unknown,
    /// repeated or no longer pinned are skipped and pinned chats left out follow in their
    /// existing order. Returns the pinned chats' ids in their new order; each chat whose place
    /// changed is sent again on `chat.subscribeList` with its new `pinOrder`.
    #[method(name = "chat.pinReorder", param_kind = map)]
    async fn chat_pin_reorder(&self, ids: Vec<ChatId>) -> RpcResult<Vec<ChatId>>;

    /// The sidebar's groups, in display order (`sortOrder` ascending).
    #[method(name = "chat.groups")]
    async fn chat_groups(&self) -> RpcResult<Vec<ChatGroup>>;

    /// Create a group after the last one. The name is trimmed and must be 1 to 80 characters.
    #[method(name = "chat.groupCreate", param_kind = map)]
    async fn chat_group_create(&self, name: String) -> RpcResult<ChatGroup>;

    /// Rename a group. The name is trimmed and must be 1 to 80 characters.
    #[method(name = "chat.groupRename", param_kind = map)]
    async fn chat_group_rename(&self, id: ChatGroupId, name: String) -> RpcResult<ChatGroup>;

    /// Delete a group. Its chats stay in the sidebar, ungrouped, with their `updatedAt` kept; each
    /// is sent again on `chat.subscribeList` with `groupId` null.
    #[method(name = "chat.groupDelete", param_kind = map)]
    async fn chat_group_delete(&self, id: ChatGroupId) -> RpcResult<()>;

    /// Put the groups in the order of `ids`. Unknown ids are skipped and groups left out follow
    /// in their existing order. Returns every group in its new order.
    #[method(name = "chat.groupReorder", param_kind = map)]
    async fn chat_group_reorder(&self, ids: Vec<ChatGroupId>) -> RpcResult<Vec<ChatGroup>>;

    /// Pin or unpin a group. Pinned groups come before the others in `chat.groups`, each part in
    /// `sortOrder`; `chat.groupReorder` never moves a group across that boundary. Returns the group.
    #[method(name = "chat.groupPin", param_kind = map)]
    async fn chat_group_pin(&self, id: ChatGroupId, pinned: bool) -> RpcResult<ChatGroup>;

    /// Move a chat into a group, or out of its group with `groupId` null. Moving in unpins the
    /// chat (pinned and grouped are exclusive; `chat.pin` with `true` likewise ungroups it). Does
    /// not change its `updatedAt`.
    #[method(name = "chat.setGroup", param_kind = map)]
    async fn chat_set_group(&self, id: ChatId, group_id: Option<ChatGroupId>) -> RpcResult<Chat>;

    /// Soft-delete a chat (the sidebar drops it; `chat.restore` undoes it). Refused while a turn
    /// of the chat is running, and `CHILDREN_RUNNING` while a chat it delegated is. What a driver
    /// keeps for the chat's sessions in a folder of its own (Hermes, Cline) is removed for good,
    /// so a restored chat on such a driver starts its agent afresh.
    #[method(name = "chat.delete", param_kind = map)]
    async fn chat_delete(&self, id: ChatId) -> RpcResult<Chat>;

    /// Undo a soft delete; the chat returns to its place (an archived chat, to the archive).
    #[method(name = "chat.restore", param_kind = map)]
    async fn chat_restore(&self, id: ChatId) -> RpcResult<Chat>;

    /// Archive a chat: it leaves the lists and search for the archived list (`chat.list` with
    /// `view: "archived"`). Allowed while a turn runs. Does not change its `updatedAt`. A
    /// `chat.send` to an archived chat is refused `CHAT_ARCHIVED` until `chat.unarchive`. While a chat it delegated (or one below that) is running it is
    /// refused `CHILDREN_RUNNING`, unless `cancelChildren` is true: then those turns are
    /// cancelled first (plan 01a2344c).
    #[method(name = "chat.archive", param_kind = map)]
    async fn chat_archive(&self, id: ChatId, cancel_children: Option<bool>) -> RpcResult<Chat>;

    /// Bring an archived chat back to the default list. Does not change its `updatedAt`.
    #[method(name = "chat.unarchive", param_kind = map)]
    async fn chat_unarchive(&self, id: ChatId) -> RpcResult<Chat>;

    /// Settle a chat: it leaves the active list for the settled one (`chat.list` with
    /// `view: "settled"`), is unpinned and keeps its group, and stays in search. Allowed while a
    /// turn or a delegated chat runs, and cancels nothing. Does not change its `updatedAt`. Any
    /// `chat.send`, a turn that ends needing the user (a question, a permission prompt or an
    /// error) or `chat.unsettle` brings it back; a turn that just finishes does not.
    ///
    /// `if_not_active_since` is for an action the user took earlier (while the app was offline): when
    /// the chat had a turn (one was sent, started or ended) or changed its resting state (settled,
    /// reactivated, snoozed or woken) after that time, it is left as it is and the call is refused
    /// with `CHAT_ACTIVE_SINCE`. A chat that is already as the call asks is returned unchanged, so
    /// sending the same call again is safe. An archived chat is `INVALID` and a deleted one
    /// `NOT_FOUND`. `chat.unsettle`, `chat.snooze` and `chat.wake` take it too.
    #[method(name = "chat.settle", param_kind = map)]
    async fn chat_settle(
        &self,
        id: ChatId,
        if_not_active_since: Option<UnixMillis>,
    ) -> RpcResult<Chat>;

    /// Do one thing to many chats at once (the threads list's bulk bar): each id is handled as
    /// the one-chat method `action` names would handle it (`chat.archive` without cancelling
    /// delegated chats, `chat.settle`, `chat.unsettle`, `chat.snooze` with `until`, `chat.wake`, `chat.setGroup`
    /// with `groupId`, `chat.markRead`, `chat.delete`), in order, and one refusal does not stop the rest. The answer lists the
    /// chats changed and, with the reason, those left unchanged. A repeated id is handled once.
    /// With `fromGroupId`, `ids` is ignored and the daemon takes every chat showing in that group
    /// (not settled, snoozed, archived or deleted), loaded by the client or not; `NOT_FOUND` for an unknown group.
    #[method(name = "chat.bulk", param_kind = map)]
    async fn chat_bulk(
        &self,
        ids: Vec<ChatId>,
        action: ChatBulkAction,
        group_id: Option<ChatGroupId>,
        until: Option<UnixMillis>,
        from_group_id: Option<ChatGroupId>,
    ) -> RpcResult<ChatBulkResult>;

    /// Bring a settled chat back to the active list. Does not change its `updatedAt`. For
    /// `if_not_active_since`, see `chat.settle`.
    #[method(name = "chat.unsettle", param_kind = map)]
    async fn chat_unsettle(
        &self,
        id: ChatId,
        if_not_active_since: Option<UnixMillis>,
    ) -> RpcResult<Chat>;

    /// Snooze a chat: it leaves the active list for the snoozed one (`chat.list` with
    /// `view: "snoozed"`) until `until`, or with no `until` until something else wakes it. Ends a
    /// settle, keeps the pin and the group, and stays in search. Allowed while a turn or a
    /// delegated chat runs, and cancels nothing. Snoozing a snoozed chat changes its wake time.
    /// `INVALID` for an archived chat and for an `until` that is not in the future. Does not change
    /// its `updatedAt`.
    ///
    /// At `until` the daemon wakes it: it becomes unread, with `wokeAt` set, and sorts in the active
    /// list by the later of `updatedAt` and `wokeAt`. Any `chat.send`, a permission request, a
    /// question or a failed turn (its own or a delegated chat's) or `chat.wake` brings it back
    /// sooner; a turn that just finishes does not. For `if_not_active_since`, see `chat.settle`.
    #[method(name = "chat.snooze", param_kind = map)]
    async fn chat_snooze(
        &self,
        id: ChatId,
        until: Option<UnixMillis>,
        if_not_active_since: Option<UnixMillis>,
    ) -> RpcResult<Chat>;

    /// Wake a snoozed chat now: back to the active list, in its old place. Nothing happens to a chat
    /// that is not snoozed. Does not change its `updatedAt`. For `if_not_active_since`, see
    /// `chat.settle`.
    #[method(name = "chat.wake", param_kind = map)]
    async fn chat_wake(
        &self,
        id: ChatId,
        if_not_active_since: Option<UnixMillis>,
    ) -> RpcResult<Chat>;

    /// Resume a thread whose latest turn stopped on a usage limit a minute after the limit resets:
    /// sets `chat.resumeAt`, which the daemon keeps across restarts. At that time it sends the
    /// resume text (`RESUME_PROMPT`, which a client sends with `chat.send` to resume now) once, as
    /// `chat.send` does, under the chat's own settings and behind a turn that is running then. Any send to the chat, archiving
    /// or deleting it, or `chat.cancelResume` drops it first. `INVALID` when the latest turn did
    /// not stop on a usage limit, when its reset is unknown, past or more than 24 hours away, and
    /// for an archived or deleted chat.
    #[method(name = "chat.resumeAtReset", param_kind = map)]
    async fn chat_resume_at_reset(&self, id: ChatId) -> RpcResult<Chat>;

    /// Drop the chat's pending resume (`chat.resumeAt`); a chat with none is returned as it is.
    #[method(name = "chat.cancelResume", param_kind = map)]
    async fn chat_cancel_resume(&self, id: ChatId) -> RpcResult<Chat>;

    /// Turn a chat's automatic settling (after idle time or a merged pull request) on or off.
    #[method(name = "chat.setAutoSettle", param_kind = map)]
    async fn chat_set_auto_settle(&self, id: ChatId, auto_settle: bool) -> RpcResult<Chat>;
    /// Turn "Wake on PR activity" on or off for a thread (OT plan 01a2a1b0): while on, a failed
    /// check, a review or comment from someone else, or a new conflict on its pull request sends
    /// the thread a message. Returns the setting now.
    #[method(name = "chat.setWakeOnPr", param_kind = map)]
    async fn chat_set_wake_on_pr(&self, id: ChatId, wake_on_pr: bool) -> RpcResult<bool>;
    /// Whether a thread wakes on its pull requests' activity. On unless switched off.
    #[method(name = "chat.wakeOnPr", param_kind = map)]
    async fn chat_wake_on_pr(&self, id: ChatId) -> RpcResult<bool>;
    /// Give a chat the browser toolset, or take it away. Off by default; only the user sets it.
    #[method(name = "chat.setBrowser", param_kind = map)]
    async fn chat_set_browser(&self, id: ChatId, browser: bool) -> RpcResult<Chat>;

    /// Let a chat's agent use simulators, emulators and phones, or stop it (plan 01a2a1bd). Off by
    /// default; only the user sets it, and it does nothing while `devices.agentsAllowed` is off.
    #[method(name = "chat.setDevices", param_kind = map)]
    async fn chat_set_devices(&self, id: ChatId, devices: bool) -> RpcResult<Chat>;

    /// Pick the browser profile a thread's browser uses (plan 01a27bad-f70c), or `None` for the
    /// default. Applies from the thread's next turn. Only the user sets it. `NOT_FOUND` for a
    /// profile that does not exist.
    #[method(name = "chat.setBrowserProfile", param_kind = map)]
    async fn chat_set_browser_profile(
        &self,
        id: ChatId,
        profile_id: Option<BrowserProfileId>,
    ) -> RpcResult<Chat>;

    /// Clear a chat's unread flag. Does not change its `updatedAt`.
    #[method(name = "chat.markRead", param_kind = map)]
    async fn chat_mark_read(&self, id: ChatId) -> RpcResult<Chat>;

    /// Set a chat's unread flag. Does not change its `updatedAt`.
    #[method(name = "chat.markUnread", param_kind = map)]
    async fn chat_mark_unread(&self, id: ChatId) -> RpcResult<Chat>;

    /// Fork a chat: a new chat with the same driver, model, effort, access and targets, titled
    /// "Fork of <title>", that holds copies of the source's settled turns and events. The source
    /// and its agent session are left as they were. Works for every agent, in one of two ways, and
    /// the fork's first divider (`agentSessionStarted`, end reason `forked` or
    /// `forkedWithHistory`) says which:
    /// - **Natively** (`forked`) when the driver's `fork` capability is true, the source has a
    ///   driver session (its newest, so a thread that switched agents forks from the session it
    ///   runs now) and the installed CLI can fork: the fork's first turn forks that session and
    ///   has the whole context.
    /// - **Through the handoff** (`forkedWithHistory`) otherwise: the first turn starts a new
    ///   session carrying the thread's shortened handoff history (the original request, the
    ///   newest turns and key outcomes, within a token budget).
    /// While a turn is queued or running the fork goes through the handoff: the source's
    /// session already holds that turn, and the fork leaves it out.
    /// Refused when the chat has no settled turn to carry and no session to fork.
    #[method(name = "chat.fork", param_kind = map)]
    async fn chat_fork(&self, chat_id: ChatId) -> RpcResult<Chat>;

    /// Continue an idle thread on a linked machine (plan 01a2a1cb, R13): pack its worktree (its
    /// commits since the merge-base as a git bundle, its staged, unstaged and untracked changes
    /// as a binary patch, its events), or its folder when it belongs to no project, send the
    /// pack to the machine's `chat.receive*` and, once that machine confirms, make this thread
    /// read-only, "Continued on <environment>". `INVALID` when a turn is running or queued, the
    /// thread was already moved, or the pack is over 500 MB (the answer says its size); any
    /// failure on either side leaves this thread untouched and says why.
    #[method(name = "chat.continueOn", param_kind = map)]
    async fn chat_continue_on(&self, chat_id: ChatId, machine: String)
    -> RpcResult<ContinueResult>;

    /// Every linked machine, with whether it answers and whether it could take this thread: it
    /// asks each one (`chat.receiveCheck`) for the thread's driver and repository. Slow machines
    /// are given a few seconds, then listed as not answering.
    #[method(name = "chat.continueTargets", param_kind = map)]
    async fn chat_continue_targets(&self, chat_id: ChatId) -> RpcResult<Vec<ContinueTarget>>;

    /// What stops this machine from continuing a thread that uses `driver` and, for a thread in a
    /// repository, `remote_url`: the reason, or none when it could. Changes nothing.
    #[method(name = "chat.receiveCheck", param_kind = map)]
    async fn chat_receive_check(
        &self,
        driver: String,
        remote_url: Option<String>,
    ) -> RpcResult<Option<String>>;

    /// Where a thread was moved to, or came from; none for any other.
    #[method(name = "chat.continuation", param_kind = map)]
    async fn chat_continuation(&self, chat_id: ChatId) -> RpcResult<Option<ChatContinuation>>;

    /// Begin receiving a pack from a linked machine and return the transfer's id. Checks what
    /// can be checked before any byte is sent: the driver, the repository (found by its remote),
    /// the merge-base, the space on disk and the size. A transfer idle for an hour is dropped.
    #[method(name = "chat.receiveBegin", param_kind = map)]
    async fn chat_receive_begin(&self, manifest: ContinueManifest) -> RpcResult<String>;

    /// Append the next piece of a pack, at most `PACK_CHUNK_BYTES`. `offset` counts the bytes
    /// sent before it.
    #[method(name = "chat.receiveChunk", param_kind = map)]
    async fn chat_receive_chunk(
        &self,
        transfer: String,
        offset: u64,
        data: Base64Bytes,
    ) -> RpcResult<()>;

    /// Unpack a fully sent pack: a worktree on the same branch name (prefixed when taken) with
    /// its commits and uncommitted changes, or the folder, and a new thread with the copied
    /// history. Nothing is left behind when it fails; the answer says why.
    #[method(name = "chat.receiveFinish", param_kind = map)]
    async fn chat_receive_finish(&self, transfer: String) -> RpcResult<ReceivedChat>;

    /// Drop a transfer and what was sent of it. An unknown id changes nothing.
    #[method(name = "chat.receiveCancel", param_kind = map)]
    async fn chat_receive_cancel(&self, transfer: String) -> RpcResult<()>;

    /// `/clear`: end the chat's agent session and begin a fresh one, so the next turn starts with
    /// no context. Earlier turns stay in the transcript, under a "Context cleared" divider, but are
    /// not sent. Works with every driver. Refused while a turn is in flight; a queued follow-up
    /// runs in the new session. Subscribers get it as an `agentSessionStarted` event.
    #[method(name = "chat.clear", param_kind = map)]
    async fn chat_clear(&self, chat_id: ChatId) -> RpcResult<AgentSessionChange>;

    /// Restart the agent session: the next turn resumes the same driver session in a new CLI
    /// process, so skills, plugins and MCP servers added since load. The daemon runs the CLI once
    /// per turn, so between turns there is no process to end; this records the boundary (a
    /// "Session restarted" divider) and the next turn's process is the new one. Refused while a
    /// turn is in flight (cancel it first) and when the chat has no session yet.
    #[method(name = "chat.restart", param_kind = map)]
    async fn chat_restart(&self, chat_id: ChatId) -> RpcResult<AgentSessionChange>;

    /// `/compact`: shrink the chat's agent context to a summary. Sends a compaction turn with the
    /// chat's current settings, which runs now: `/compact` itself for a driver that compacts
    /// natively (`nativeCompact`, Claude Code), which goes on under the same session; otherwise a
    /// request for a summary, from which the next turn starts a new session. When that turn
    /// succeeds the session ends `compacted` and an `agentSessionStarted` event carries the
    /// summary; when it fails the session is left as it was. Refused while a turn is in flight and
    /// when the chat has no session yet.
    #[method(name = "chat.compact", param_kind = map)]
    async fn chat_compact(&self, chat_id: ChatId) -> RpcResult<ChatTurn>;

    /// A window of a chat's turns, each with its events, oldest first, and every agent session of
    /// the chat (for the dividers between them). Without `before` it is the
    /// newest turns; pass the previous window's `earlier` as `before` to load earlier ones.
    /// `limit` defaults to [`CHAT_TURNS_DEFAULT`] and is clamped to `1..=`[`CHAT_TURNS_MAX`].
    #[method(name = "chat.turns", param_kind = map)]
    async fn chat_turns(
        &self,
        chat_id: ChatId,
        before: Option<i64>,
        limit: Option<u32>,
    ) -> RpcResult<ChatTurnsPage>;

    /// Find `query` in one thread: plain, case-insensitive text over each turn's prompt, reply,
    /// thoughts, tool steps and cards (`ot_domain::turn_pieces`). Returns the matching turns
    /// oldest first with their match counts and the total; an empty query returns none.
    #[method(name = "chat.find", param_kind = map)]
    async fn chat_find(&self, chat_id: ChatId, query: String) -> RpcResult<ChatFindResult>;

    /// Send a prompt. With no `chatId` a chat is created first, titled from the prompt (cut to
    /// about 80 characters at a word boundary). The turn runs now when the chat has no turn in
    /// flight, and otherwise waits `QUEUED` behind it (see [`ChatSent::queued`]). `driver` (new
    /// chats only; default `claude`) and each of `settings` (model, effort, access, targets)
    /// default to the chat's last settings, or the driver's defaults for a new chat; every one
    /// must be listed by the driver, and the targets must be registered checkouts, at most the
    /// driver's maximum, at least one when it requires one. The chat remembers the settings used.
    /// Clients send checkout ids, never paths: the daemon resolves them. With no `chatId`,
    /// `settings.planId` makes the new chat that plan's chat; an unknown plan is `NOT_FOUND` and
    /// nothing is created. `attachments` are images uploaded with `attachment.upload` that the
    /// turn sends (at most [`MAX_TURN_ATTACHMENTS`](crate::domain::MAX_TURN_ATTACHMENTS), each
    /// once, none sent before); the driver must list `images`. The turn keeps them, so it replays
    /// with them, and they are no longer deleted as unsent.
    #[method(name = "chat.send", param_kind = map)]
    async fn chat_send(
        &self,
        chat_id: Option<ChatId>,
        prompt: String,
        driver: Option<String>,
        settings: Option<TurnSettings>,
        attachments: Option<Vec<AttachmentId>>,
    ) -> RpcResult<ChatSent>;

    /// Start making the worktree of a new thread whose first message is still being typed (the
    /// `prepareWhileTyping` worktree setting, plan 01a2bf4f), and answer at once with the token to
    /// send as [`NewWorktree::prepared`]. `draft` is any id the client gives the unsent message:
    /// each has one worktree, so asking again for the same one answers the same token, asking for
    /// another deletes the first, and no `worktree` only deletes it. One that is not sent is
    /// deleted after five minutes. Only git runs, without hooks: the repository's `setup` list and
    /// `post-checkout` hook wait for the message. Not offered to agents.
    #[method(name = "chat.worktree.prepare", param_kind = map)]
    async fn chat_worktree_prepare(
        &self,
        draft: String,
        worktree: Option<NewWorktree>,
    ) -> RpcResult<WorktreePrepared>;

    /// Delegate to a child chat (plan 01a2344c, the `delegate_chat` and `delegate_task` tools): a new chat whose
    /// parent is `parentChatId`, on any driver, that runs `prompt` now. `driver` defaults to the
    /// parent's. Of `settings`, `model` and `effort` default to the parent's when the driver is
    /// the same, else the driver's defaults, and `access` to the parent's; `targets` and
    /// `worktree` are refused, since `target` (default `sameCheckout`) says where it works. The
    /// parent's transcript gets a `childStarted` event (under its running turn, if any). A
    /// deleted parent is refused. With `taskId` (plan 01a25266, the `delegate_task` tool; the
    /// free-form call is `delegate_chat`), the child is bound to that OT task: it is named after
    /// the task, its turn's subject is the task, the task goes `IN_PROGRESS` as it starts. When one of the child's turns
    /// finishes cleanly its final reply settles the task: a first line `BLOCKED: <reason>` makes it
    /// `BLOCKED`, anything else `COMPLETED`, the reply (cut to 4000 characters) being its summary
    /// either way (this changes plan 01a25266, decision 7). A failed or stopped turn leaves it
    /// `IN_PROGRESS`; a task already resolved, or waiting for its reviewer, is left alone. A task that does not exist is `NOT_FOUND`, and a `subject`
    /// naming another task or plan is refused.
    /// The child's built-in `ot-mcp` serves its core tools only (plan 01a28f12); `toolsets`, in
    /// the `--toolsets` grammar ([`McpToolsets::apply`](crate::domain::McpToolsets::apply)),
    /// adds sets after `none` (`issues,activity`). An unknown name, or a set the parent does not
    /// have itself, is `INVALID_PARAMS` and nothing is created.
    #[method(name = "chat.delegate", param_kind = map)]
    async fn chat_delegate(
        &self,
        parent_chat_id: ChatId,
        prompt: String,
        driver: Option<String>,
        settings: Option<TurnSettings>,
        target: Option<DelegateTarget>,
        task_id: Option<TaskId>,
        toolsets: Option<String>,
    ) -> RpcResult<ChatSent>;

    /// What the session drawer shows for a chat (OT plan 180bae08): its targets with their
    /// branches, the settings the next turn runs with, context used against the window, cost, and
    /// activity.
    /// `chat.subscribe` carries each change as `sessionChanged`.
    #[method(name = "chat.session", param_kind = map)]
    async fn chat_session(&self, chat_id: ChatId) -> RpcResult<ChatSession>;

    /// Stop the chat's turn in flight: a running turn is flagged (`cancelRequestedAt`) and the
    /// runner kills the agent and settles it `CANCELLED`; a turn about to run is cancelled at
    /// once. Null when nothing is in flight. A cancelled turn pauses the queue until the user
    /// sends again. Stopping a chat also stops every chat it delegated, and theirs, that has a
    /// turn in flight (plan 01a2344c), whether or not the chat itself had one.
    #[method(name = "chat.cancel", param_kind = map)]
    async fn chat_cancel(&self, chat_id: ChatId) -> RpcResult<Option<ChatTurn>>;

    /// Answer a tool-permission prompt of a running turn (the `permissionRequested` event it
    /// paused on): `decision` is `allow`, `alwaysAllow`, `allowOnSchedule` or `deny`, and `message` is what a deny tells the agent.
    /// `alwaysAllow` allows this request and stores the rule formed from it for the chat
    /// (`ot_domain::RuleSpec`: the command family, exact command, path or input as the card
    /// showed it, never wider); it is `INVALID_PARAMS` when no safe rule can be formed, and
    /// nothing is answered then. `rule` is the scope the user picked on the card: it must equal
    /// one of `RuleSpec::scopes_for_request` for the stored request (`INVALID_PARAMS`
    /// otherwise, nothing answered), and is what is stored; without it the default
    /// (`RuleSpec::for_request`) is. It is ignored for `allow` and `deny`. Later requests the
    /// rule covers are answered by the daemon (`permissionResolved` with `by: rule`).
    /// `allowOnSchedule` (plan 01a2804e) does what `alwaysAllow` does, with the same `rule`, and
    /// first adds the entry formed from that scope (`ot_automation::entry_for_rule`) to the
    /// `allowedCommands` of the automation that started the turn, as `automation.addAllowedCommand`
    /// would (an entry already listed adds nothing). It is refused, with nothing answered, so the
    /// card stays open: `INVALID_PARAMS` in a chat no automation made, on a turn the automation did not
    /// start (the user's own follow-up), or for a scope that is no shell command;
    /// `ALLOWED_COMMANDS_FULL` when the list is full; an `allowedCommands` field error when the
    /// entry or the automation's driver is refused (a compound command); not found when the
    /// automation was deleted.
    /// Answered once: a second answer is refused (`PERMISSION_ALREADY_ANSWERED`), as is one for a
    /// turn that is no longer running (`PERMISSION_TURN_SETTLED`); an unknown `requestId`, or a
    /// `turnId` that is not the chat's, is not found. The answer reaches subscribers as a
    /// `permissionResolved` event.
    #[method(name = "chat.permission.respond", param_kind = map)]
    async fn chat_permission_respond(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
        decision: PermissionChoice,
        message: Option<String>,
        rule: Option<RuleSpec>,
    ) -> RpcResult<()>;

    /// The local Git hooks the `git push`es of a permission request would run, one entry per
    /// repository (OT plan 01a29438, P4). Empty when the request is no push or no hook would
    /// run. It informs the card only: nothing is answered or refused by it.
    #[method(name = "chat.permission.pushHooks", param_kind = map)]
    async fn chat_permission_push_hooks(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
    ) -> RpcResult<Vec<PushConfirmation>>;

    /// What "Always allow in this repository" offers on a request of a turn (plan 01a29438):
    /// none for a question, a request no safe rule can be formed for, and one whose repository
    /// cannot be told. Read from the stored request. Local and paired clients only.
    #[method(name = "chat.permission.repositoryOffer", param_kind = map)]
    async fn chat_permission_repository_offer(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
    ) -> RpcResult<Option<RepositoryGrantOffer>>;

    /// What "Allow on every run of <automation>" offers on a pending permission request (plan
    /// 01a2804e): null unless the request is a shell command of a turn an automation started (not
    /// the user's own follow-up) whose automation is not deleted. Otherwise the automation, the
    /// request's scopes its driver can add (`ot_automation::entry_for_rule`, with the driver's
    /// wider form when it widens one), why none can when none can, and whether the list is full.
    /// The card shows it as is; `chat.permission.respond` with `allowOnSchedule` checks it again.
    #[method(name = "chat.permission.automationOffer", param_kind = map)]
    async fn chat_permission_automation_offer(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
    ) -> RpcResult<Option<AutomationGrantOffer>>;

    /// The chat's "always allow in this thread" rules, oldest first. They also arrive as
    /// `ChatSession.allowed`. A rule is made by answering a permission prompt with
    /// `decision: alwaysAllow` (`chat.permission.respond`).
    #[method(name = "chat.rules.list", param_kind = map)]
    async fn chat_rules_list(&self, chat_id: ChatId) -> RpcResult<Vec<ChatRule>>;

    /// Revoke a rule of the chat. It stops covering requests at once: the next one asks again.
    /// A request already allowed by it stays allowed. An unknown chat or rule is `NOT_FOUND`;
    /// another chat's rule id is `NOT_FOUND` too, so a chat never reaches another's rules.
    #[method(name = "chat.rules.revoke", param_kind = map)]
    async fn chat_rules_revoke(&self, chat_id: ChatId, rule_id: ChatRuleId) -> RpcResult<()>;

    /// The repository's "always allow" rules, oldest first (plan 01a29438). Local and paired
    /// clients only.
    #[method(name = "repository.rules.list", param_kind = map)]
    async fn repository_rules_list(
        &self,
        repository_id: RepositoryId,
    ) -> RpcResult<Vec<RepositoryRule>>;

    /// Revoke one of the repository's rules: the next request it covered is asked again. Local
    /// and paired clients only.
    #[method(name = "repository.rules.revoke", param_kind = map)]
    async fn repository_rules_revoke(
        &self,
        repository_id: RepositoryId,
        rule_id: RepositoryRuleId,
    ) -> RpcResult<()>;

    /// Answer a clarifying question of a running turn (the `questionAsked` event it paused on):
    /// `answers` maps each question's text to its answer (a picked label, labels joined with
    /// `", "`, or the user's own words), and every question needs one. Leave `answers` out to
    /// decline: the agent is told the user did not answer. No access mode answers a question for
    /// the user. Answered once, and refused for a settled turn, as `chat.permission.respond` is;
    /// a `requestId` that is a tool prompt is invalid. The answer reaches subscribers as a
    /// `questionAnswered` event. `attachments` maps a question's text to uploaded, unsent files to
    /// send with its answer (at most 100 in all); that question then needs no words. The agent is
    /// given each file's path, or a small text file's content, and the files last until the turn
    /// ends.
    #[method(name = "chat.question.answer", param_kind = map)]
    async fn chat_question_answer(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
        answers: Option<QuestionAnswers>,
        attachments: Option<QuestionAttachments>,
    ) -> RpcResult<()>;
    /// The MCP App a tool call of the chat shows (plan 01a2344c), or null when its tool has none.
    /// The call is named, never the server: the daemon starts the server the call's agent used
    /// (`mcp__<server>__<tool>`), as the chat's MCP set gives it (the instances on for the
    /// checkout's repository, plan c95247a4), and reads the resource the tool declares (`_meta.ui.resourceUri`) or the `ui://` URI its result
    /// names. A server the chat's set does not have is null too, whatever its result names; one
    /// that was left out, or cannot be started, reached or read, is `APP_UNAVAILABLE`; an unknown
    /// turn or call, or a built-in tool, is not found.
    #[method(name = "chat.app.resolve", param_kind = map)]
    async fn chat_app_resolve(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        call_id: String,
    ) -> RpcResult<Option<ChatAppResource>>;

    /// `chat.app.resolve` for many tool calls of the chat at once, so opening a thread asks once
    /// however many MCP calls it shows. One answer per call, in order; a call that cannot be
    /// resolved fails alone, in its answer's `error`.
    #[method(name = "chat.app.resolveMany", param_kind = map)]
    async fn chat_app_resolve_many(
        &self,
        chat_id: ChatId,
        calls: Vec<ChatAppCall>,
    ) -> RpcResult<Vec<ChatAppResolution>>;

    /// Call `tool` on the MCP server of the app a tool call of the chat shows, for that app: the
    /// server's `CallToolResult`, as JSON. The app's host asks the user first where it should
    /// (plan 01a2344c); the daemon checks only that the call is the chat's and names an MCP tool.
    #[method(name = "chat.app.callTool", param_kind = map)]
    async fn chat_app_call_tool(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        call_id: String,
        tool: String,
        arguments: Option<serde_json::Map<String, serde_json::Value>>,
    ) -> RpcResult<serde_json::Value>;

    /// Change a queued follow-up (prompt, model, effort, access, targets), checked as in
    /// `chat.send`. Refused once the turn has started or is about to.
    #[method(name = "chat.queue.edit", param_kind = map)]
    async fn chat_queue_edit(&self, turn_id: ChatTurnId, edit: TurnEdit) -> RpcResult<ChatTurn>;

    /// Remove a queued follow-up. Refused once the turn has started or is about to.
    #[method(name = "chat.queue.remove", param_kind = map)]
    async fn chat_queue_remove(&self, turn_id: ChatTurnId) -> RpcResult<()>;

    /// Run a queued follow-up now: cancels the turn in flight, if any, and gives this one its job,
    /// so it is the chat's next turn.
    #[method(name = "chat.queue.sendNow", param_kind = map)]
    async fn chat_queue_send_now(&self, turn_id: ChatTurnId) -> RpcResult<ChatTurn>;

    /// Hand a queued message to the chat's running turn without stopping it. The turn comes back
    /// marked [`ChatTurn::steering`]; it leaves the queue once the agent has the message (a
    /// `steered` event on the running turn), and waits again if the turn ends first. Refused
    /// with [`Conflict::CannotSteer`] for a run that takes no messages.
    #[method(name = "chat.steer", param_kind = map)]
    async fn chat_steer(&self, turn_id: ChatTurnId) -> RpcResult<ChatTurn>;

    /// Link an issue to a chat; returns the chat's links, oldest first. `reference` is an issue key
    /// (`42`, `#42`, `ENG-42`) or an issue's URL on its tracker. The issue is read from the tracker
    /// of the repository behind the chat's first target; a chat with no target is `INVALID`, an
    /// issue the tracker does not have is `NOT_FOUND`. Linking it again refreshes its title and
    /// URL. The chat's next turn sends each linked issue not yet sent to the agent, read afresh,
    /// ahead of the prompt; the stored prompt stays as typed.
    #[method(name = "chat.linkIssue", param_kind = map)]
    async fn chat_link_issue(
        &self,
        chat_id: ChatId,
        reference: String,
    ) -> RpcResult<Vec<ChatIssueLink>>;

    /// Unlink an issue from a chat (a no-op when it is not linked); returns the chat's links.
    #[method(name = "chat.unlinkIssue", param_kind = map)]
    async fn chat_unlink_issue(
        &self,
        chat_id: ChatId,
        repository_id: RepositoryId,
        key: String,
    ) -> RpcResult<Vec<ChatIssueLink>>;

    /// A chat's linked issues, oldest first, each with whether a turn has sent it to the agent.
    #[method(name = "chat.issueLinks", param_kind = map)]
    async fn chat_issue_links(&self, chat_id: ChatId) -> RpcResult<Vec<ChatIssueLink>>;

    /// The paths of the captures (Browser pane recordings) `captures.retentionDays` deleted that this
    /// chat may link to: its own, and any its messages name.
    #[method(name = "chat.removedCaptures", param_kind = map)]
    async fn chat_removed_captures(&self, chat_id: ChatId) -> RpcResult<Vec<String>>;

    /// Put secrets the user gives a thread unasked in private files its agent can read (plan
    /// 01a2c5bb): all of them or none. The answer is their records, in the order given, never a
    /// value. `INVALID` for a name that cannot be a file's or is given twice, an empty or too long
    /// value, a live secret of that name without `replace`, and an archived or deleted chat. Never
    /// for an agent.
    #[method(name = "chat.secrets.add", param_kind = map)]
    async fn chat_secrets_add(
        &self,
        chat_id: ChatId,
        secrets: Vec<NewChatSecret>,
    ) -> RpcResult<Vec<ChatSecretFile>>;

    /// `chat.send` for a new chat whose first message comes with secrets: their files are made once
    /// the chat exists and before its turn starts, and a line for each, with its name and path, goes at
    /// the end of the prompt. When one cannot be made, nothing is sent and there is no chat. Never for
    /// an agent.
    #[method(name = "chat.startWithSecrets", param_kind = map)]
    async fn chat_start_with_secrets(
        &self,
        prompt: String,
        driver: Option<String>,
        settings: Option<TurnSettings>,
        attachments: Option<Vec<AttachmentId>>,
        secrets: Vec<NewChatSecret>,
    ) -> RpcResult<ChatSent>;

    /// Delete the private file of a secret the user gave a thread (plan 01a2c5bb), before its 24 hours
    /// are up. The answer is its record, never its value; removing it again changes nothing. Not
    /// found for an unknown id. Never for an agent.
    #[method(name = "chat.secrets.remove", param_kind = map)]
    async fn chat_secrets_remove(&self, id: ChatSecretId) -> RpcResult<ChatSecretFile>;

    /// An agent asks its user for a secret (`request_secret`, plan 01a2c5bb), or goes on waiting for
    /// one it asked for. Answers within about 20 seconds, `pending` when nobody has answered yet; the
    /// request stays open until its turn ends. The grant names the thread and turn. Refused with
    /// `FORBIDDEN` and the secret's name where nobody can answer: in a loop run and in an unattended
    /// turn. `INVALID` for a name that cannot be a file's, no reason, and an MCP server or secret
    /// field that does not exist. Never for a paired device.
    #[method(name = "chat.secrets.request", param_kind = map)]
    async fn chat_secrets_request(&self, request: SecretRequest) -> RpcResult<SecretRequestState>;

    /// The user's answer to a `secretRequested` event, once, while its turn runs: a value, an `op://`
    /// reference to one, or a refusal with an optional note. The value is saved where the request
    /// says and is in no answer, event or error. Refused when it is answered already or its turn
    /// ended; any other error leaves it open. Never for an agent.
    #[method(name = "chat.secrets.answer", param_kind = map)]
    async fn chat_secrets_answer(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
        answer: SecretAnswer,
    ) -> RpcResult<()>;

    /// What a chat changed (OT plan a2a61f62): one group per target checkout, in target order, each
    /// followed by a group per checked-out submodule inside it (submodules are repositories of
    /// their own; the parent's diff shows only the pointer move). `base` is `head` (everything
    /// uncommitted) or `mergeBase` (everything on the branch against the repository's default
    /// branch; the default). A checkout git cannot read is a group with `error` and an empty diff;
    /// the call itself never fails for one repository. `ignoreWhitespace` (default false) is
    /// `git diff -w`: a file whose only change is whitespace is left out.
    #[method(name = "chat.changes", param_kind = map)]
    async fn chat_changes(
        &self,
        chat_id: ChatId,
        base: Option<ChangesBase>,
        ignore_whitespace: Option<bool>,
    ) -> RpcResult<ChatChanges>;

    /// The commits of one of a chat's checkouts (`limit` at most 100, default 100), newest first:
    /// the branch's own commits since its merge base with the default branch, or, on the default
    /// branch itself, the newest from `HEAD` (`scope` says which).
    #[method(name = "chat.commits", param_kind = map)]
    async fn chat_commits(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        limit: Option<u32>,
    ) -> RpcResult<ChatCommits>;

    /// What one commit changed, against its first parent. `sha` must be in the history of the
    /// checkout's `HEAD`, else `INVALID`.
    #[method(name = "chat.commitChanges", param_kind = map)]
    async fn chat_commit_changes(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        sha: String,
        ignore_whitespace: Option<bool>,
    ) -> RpcResult<RepoDiff>;

    /// One folder of one of a chat's checkouts (`dir` empty for the root): folders first, then
    /// files by name. Gitignored entries are left out unless `show_ignored`, and then flagged.
    /// A `dir` that leaves the checkout (`..`, an absolute path, a symlink out) is `INVALID`.
    #[method(name = "chat.files.list", param_kind = map)]
    async fn chat_files_list(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        dir: Option<String>,
        show_ignored: bool,
    ) -> RpcResult<ChatFileList>;

    /// A file of one of a chat's checkouts: its text (at most 1 MiB, UTF-8) with a fingerprint, or
    /// what kind of file it is and its size. A path that leaves the checkout is `INVALID`.
    #[method(name = "chat.files.read", param_kind = map)]
    async fn chat_files_read(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
    ) -> RpcResult<ChatFileContent>;

    /// Save text over a file the user read. Refused with `TURN_RUNNING` while a turn of the chat
    /// is queued or running, and with `CHANGED_ON_DISK` when the file no longer has `fingerprint`
    /// (unless `overwrite`). The agent is told about the edit at its next turn.
    #[method(name = "chat.files.write", param_kind = map)]
    async fn chat_files_write(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
        text: String,
        fingerprint: String,
        overwrite: Option<bool>,
    ) -> RpcResult<ChatFileWritten>;

    /// A piece of a file of any type and size (an image to show, a download to save), at most
    /// 1 MiB from `offset`; ask again at `offset + data.len()` until it is empty or `size` is
    /// reached. The same mechanism as `attachment.read`.
    #[method(name = "chat.files.bytes", param_kind = map)]
    async fn chat_files_bytes(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
        offset: u64,
    ) -> RpcResult<ChatFileChunk>;

    /// Mark a changed file of a chat "looked at" (the review's Mark looked at). `fingerprint` is the
    /// `FileDiff.fingerprint` of the version the user looked at: the mark holds only while the
    /// file's diff keeps that fingerprint, so a file that changes again is not looked at any more.
    /// An unknown chat or checkout is `NOT_FOUND`. Marking again replaces the mark. The chat's row
    /// is republished (its unreviewed count, and so its To review state, may change).
    #[method(name = "chat.changes.mark", param_kind = map)]
    async fn chat_changes_mark(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
        fingerprint: String,
    ) -> RpcResult<()>;

    /// Remove a file's "looked at" mark. A file with none stays as it is.
    #[method(name = "chat.changes.unmark", param_kind = map)]
    async fn chat_changes_unmark(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
    ) -> RpcResult<()>;

    /// Commit a checkout's changes (`all`, default true, stages everything first). `message` is
    /// written by the background text model when absent and one is configured, else a plain
    /// `chore: changes from chat "<title>"`. `checkout_id` must be one of the chat's targets or a
    /// registered submodule inside one, else `INVALID`. A failure is in the result's `error`.
    #[method(name = "chat.commit", param_kind = map)]
    async fn chat_commit(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        message: Option<String>,
        all: Option<bool>,
    ) -> RpcResult<RepoActionResult>;

    /// Add repositories to a chat's thread (OT plan a2a61f62, decision 11). Accepted at any time,
    /// mid-turn included: each repository is queued (`Chat.pendingRepositoryIds`) and applied when
    /// the chat's next turn starts, which makes its worktree on the thread's branch (or adds its
    /// primary checkout, for a chat on primary checkouts), appends it to the chat's targets and
    /// tells the agent which folders were added. `base` is the branch or ref the new worktrees
    /// start from (the repository's default branch when absent). A repository the thread already
    /// has, one already queued, and a submodule of a repository in the thread are skipped, not
    /// errors. `INVALID` for no repository ids, or a repository with no primary checkout or whose
    /// primary checkout's folder is missing; `NOT_FOUND` for an unknown chat or repository.
    #[method(name = "chat.addRepositories", param_kind = map)]
    async fn chat_add_repositories(
        &self,
        chat_id: ChatId,
        repository_ids: Vec<RepositoryId>,
        base: Option<String>,
    ) -> RpcResult<Chat>;

    /// Undo a queued addition before it applies. A repository that is not queued is a no-op.
    #[method(name = "chat.removePendingRepository", param_kind = map)]
    async fn chat_remove_pending_repository(
        &self,
        chat_id: ChatId,
        repository_id: RepositoryId,
    ) -> RpcResult<Chat>;

    /// What rewinding the chat to a turn would do (OT plan a2a61f62, decisions 16 to 19): for each
    /// repository the turn snapshotted (and each submodule inside one), the files and commits a
    /// restore would change, whether the branch's remote holds commits it would drop, and for a
    /// primary checkout what changed there outside the chat. `blocked` says why a rewind cannot
    /// run now. Reads only; nothing is fetched. `NOT_FOUND` for an unknown chat or turn.
    #[method(name = "chat.rewindPreview", param_kind = map)]
    async fn chat_rewind_preview(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
    ) -> RpcResult<RewindPreview>;

    /// Rewind every repository of the chat to the state before `turn_id` started, all or none
    /// (OT plan a2a61f62, decisions 16 to 19). Refused with `CHAT_BUSY` while a turn of the chat is
    /// queued or running, and with `INVALID` when the preview is `blocked`, when a repository's
    /// remote branch holds commits the rewind would drop and `confirm.dropPushedCommits` is not
    /// set, or when a primary checkout is involved and `confirm.primaryCheckouts` is not set. A
    /// safety snapshot of every repository's current state is taken first; if any restore fails
    /// the others are put back from it. Never pushes: a later `chat.push` is rejected as a
    /// non-fast-forward when the remote has the dropped commits. The transcript keeps every turn
    /// and gains a marker turn (`kind: rewindMarker`); the agent's next prompt starts with a note
    /// that the working trees were rewound. Rewinding to the marker turn undoes the rewind.
    #[method(name = "chat.rewind", param_kind = map)]
    async fn chat_rewind(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        confirm: RewindConfirm,
    ) -> RpcResult<RewindResult>;

    /// Edit from here (plan 01a29437): take the conversation back to before the user's message
    /// `turnId`. That turn and every later one are hidden (kept, and counted in usage), the chat
    /// starts a new agent session that is handed the turns still shown, and the result carries the
    /// message to put back in the composer. `stash` is the draft the composer held, stashed in the
    /// same step. `restore` also rewinds the files, as `chat.rewind` does with that confirmation:
    /// when they cannot be restored, nothing changes. Refused while a turn is queued or running.
    /// Subscribers get a `historyChanged` event and read the thread again.
    #[method(name = "chat.editFrom", param_kind = map)]
    async fn chat_edit_from(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        stash: Option<ComposerStashContent>,
        restore: Option<RewindConfirm>,
    ) -> RpcResult<EditFromResult>;

    /// Bring back the turns the last `chat.editFrom` hid, with the agent session it ended. Only
    /// until the next send or the next new session (`ChatTurnsPage.undoEdit`).
    #[method(name = "chat.undoEdit", param_kind = map)]
    async fn chat_undo_edit(&self, chat_id: ChatId) -> RpcResult<()>;

    /// `/goal pause`, `resume` and `clear` (plan 01a29437). Pause leaves the running turn to
    /// finish. Resume starts the next goal turn when nothing is queued or running (or the queue's
    /// next message, which goes first); refused when the goal is met or has used its turns. Clear
    /// forgets the goal. Returns the goal as it now is, none after a clear; `NOT_FOUND` when the
    /// thread has none. Subscribers get each change as a `goalChanged` event.
    #[method(name = "chat.goal.control", param_kind = map)]
    async fn chat_goal_control(
        &self,
        chat_id: ChatId,
        action: GoalAction,
    ) -> RpcResult<Option<ChatGoal>>;

    /// Push a checkout's branch to its remote, setting the upstream. Never forced: a rejected push
    /// is the result's `error`. Validation as for `chat.commit`. Below full access, a repository
    /// whose push would run hooks is not pushed without `confirmHooks`: the result's
    /// `needsConfirmation` names them. Nothing is remembered.
    #[method(name = "chat.push", param_kind = map)]
    async fn chat_push(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        confirm_hooks: Option<bool>,
    ) -> RpcResult<RepoActionResult>;

    /// Open the chat's pull request in a checkout's repository (`draft` defaults to true), pushing
    /// first when the branch has no upstream or is ahead. A chat has one per repository: when one
    /// exists it is returned and nothing is opened. Title and body come from the background text
    /// model when absent and one is configured. The pull request is stored on the chat
    /// (`Chat.pullRequests`). Validation as for `chat.commit`. When it has to push first, it asks
    /// about the push's hooks as `chat.push` does.
    #[method(name = "chat.openPullRequest", param_kind = map)]
    async fn chat_open_pull_request(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        title: Option<String>,
        body: Option<String>,
        draft: Option<bool>,
        confirm_hooks: Option<bool>,
    ) -> RpcResult<RepoActionResult>;

    /// Commit (when dirty), push and open a pull request for every group of the chat that has
    /// changes or unpushed commits, one result each, in group order. `messages` gives a commit
    /// message per checkout. It carries on past a repository that fails and reports it. After the
    /// last pull request opens, each pull request's body gets a "Related pull requests" list of
    /// the chat's others (skipped for a single one); a failed edit is a warning on that result.
    /// Below full access, when any push would run hooks and `confirmHooks` is not set, nothing is
    /// committed or pushed anywhere: the answer is one `needsConfirmation` result per such
    /// repository.
    #[method(name = "chat.shipAll", param_kind = map)]
    async fn chat_ship_all(
        &self,
        chat_id: ChatId,
        messages: Option<ShipMessages>,
        draft: Option<bool>,
        confirm_hooks: Option<bool>,
    ) -> RpcResult<Vec<RepoActionResult>>;

    /// Agent usage over `range` (plan ed3dae8b): totals, per provider, per model and per bucket
    /// (hourly for one day, daily otherwise, in the daemon's time zone), aggregated from the
    /// Claude Code and Codex transcripts on the daemon's machine. With `provider`, everything but
    /// `providers` is that provider's alone. Costs are list-price estimates where the CLI reported
    /// none; an unpriced model's calls are counted apart, never as $0. The user's prices and model
    /// mappings (`usage.prices.list`) apply to every stored call; each model says whether its price
    /// is the user's and which ids were merged into it.
    #[method(name = "usage.summary", param_kind = map)]
    async fn usage_summary(
        &self,
        range: UsageRange,
        provider: Option<String>,
    ) -> RpcResult<UsageSummary>;

    /// Agent usage by calendar day and model (plan 01a2d21c), from `since` to `until`, both
    /// `YYYY-MM-DD` in the daemon's time zone and both included. Without `until` it ends today, and
    /// without `since` it is 30 days long. Totals, prices and mappings are as in `usage.summary`. A
    /// date in another form, a `since` after `until` and a range of more than
    /// [`USAGE_DAYS_MAX`](domain::USAGE_DAYS_MAX) days are `INVALID`.
    #[method(name = "usage.days", param_kind = map)]
    async fn usage_days(
        &self,
        since: Option<String>,
        until: Option<String>,
    ) -> RpcResult<UsageDays>;

    /// Skill calls per skill (plan 01a25698), read from the Claude Code and Codex transcripts:
    /// how many, how they ended (`none` for a call that reported no outcome) and how they were
    /// made (the agent's tool, a typed command, a subagent). The window is the last `days`
    /// calendar days in the daemon's time zone, today included, or `[start, end)`, where `end`
    /// defaults to now and `start` to 30 days before `end`; with none of the three, the last 30
    /// days. `agent` (`claude` or `codex`), `repository` (a registered one, by the session's
    /// remote) and `path` each narrow the calls counted, and combine. `days` with `start` or
    /// `end`, or outside `1..=`[`SKILL_USAGE_MAX_DAYS`], and a start at or after the end, are
    /// `INVALID`.
    #[method(name = "usage.skills", param_kind = map)]
    async fn usage_skills(
        &self,
        start: Option<UnixMillis>,
        end: Option<UnixMillis>,
        agent: Option<String>,
        days: Option<u32>,
        repository: Option<RepositoryId>,
        path: Option<SkillCallPath>,
    ) -> RpcResult<SkillUsageSummary>;

    /// One skill's calls over a window: what `usage.skills` says of it, its calls per day and per
    /// repository by outcome, and how many the window before had. `skill` is the name `usage.skills` lists; one never called is no error. The window
    /// and `agent` are as for `usage.skills`, and one longer than [`SKILL_USAGE_MAX_DAYS`] days is
    /// `INVALID`.
    #[method(name = "usage.skill", param_kind = map)]
    async fn usage_skill(
        &self,
        skill: String,
        start: Option<UnixMillis>,
        end: Option<UnixMillis>,
        agent: Option<String>,
        days: Option<u32>,
    ) -> RpcResult<SkillUsageDetail>;

    /// One page of a skill's calls, newest first, each with its outcome, session and repository,
    /// and the chat or plan run the session belongs to when apex started it. Without `start` or
    /// `end` that side is open: every stored call. `agent` and `days` as for `usage.skills`. Keyset paging as
    /// `chat.list`: pass a page's `next` as `after`. `limit` defaults to [`SKILL_CALLS_DEFAULT`]
    /// and is clamped to `1..=`[`SKILL_CALLS_MAX`].
    #[method(name = "usage.skillCalls", param_kind = map)]
    async fn usage_skill_calls(
        &self,
        skill: String,
        start: Option<UnixMillis>,
        end: Option<UnixMillis>,
        agent: Option<String>,
        after: Option<Cursor>,
        limit: Option<u32>,
        days: Option<u32>,
    ) -> RpcResult<Page<SkillCallEntry>>;

    /// Finished loop tasks over a window (plan 01a28f12): overall, per model and per task category,
    /// the task count, total and median cost, median agent turns, median wall time and how the
    /// first pass's gate ended (passed first time, after a fix, failed, or unchecked), with shares.
    /// A task is counted once, by its first pass in a run, when that pass ended in the window; its
    /// totals cover every turn of it in that run. Cost, turns and tokens are what the agent driver
    /// reported: a value it did not report is left out of sums and medians, never counted as 0,
    /// and a task with any unreported turn is left out of that median. The window is as for
    /// `usage.skills`; `repository` keeps the tasks of that repository's plans.
    #[method(name = "usage.taskOutcomes", param_kind = map)]
    async fn usage_task_outcomes(
        &self,
        start: Option<UnixMillis>,
        end: Option<UnixMillis>,
        days: Option<u32>,
        repository: Option<RepositoryId>,
    ) -> RpcResult<TaskOutcomeSummary>;

    /// What the user said about reading each agent's usage (plan 01a2d21c): its transcripts
    /// (`history`) and how much of its subscription is left (`limits`). One entry per agent whose
    /// usage `otd` can read, installed or not.
    #[method(name = "usage.consent.get")]
    async fn usage_consent_get(&self) -> RpcResult<Vec<UsageConsent>>;

    /// Allow or refuse one of them, and return every agent's. Allowing history starts a scan at
    /// once, which catches up from where the last one stopped; refusing stops reading and deletes
    /// nothing. An agent not in `usage.consent.get` is `INVALID`. For a local client or a paired
    /// device with full access, never an agent.
    #[method(name = "usage.consent.set", param_kind = map)]
    async fn usage_consent_set(
        &self,
        agent: String,
        kind: UsageConsentKind,
        allowed: bool,
    ) -> RpcResult<Vec<UsageConsent>>;

    /// How each model is priced and mapped (plan 01a2d21c): every model with stored calls, a price
    /// of the user's or a part in a mapping, and every model with a shipped price, so each can be
    /// priced or mapped to. By provider, then most calls first, then by model.
    #[method(name = "usage.prices.list")]
    async fn usage_prices_list(&self) -> RpcResult<Vec<UsageModelPricing>>;

    /// Price one model's calls, in USD per million tokens, and return the new list. It applies when
    /// usage is read, to calls already stored too, over the shipped price and a cost the CLI
    /// reported; no stored call changes. `model` is the exact id, so a dated id has a price of its
    /// own. A rate that is negative or not finite, and a provider not in `usage.consent.get`, are
    /// `INVALID`. For a local client or a paired device with full access, never an agent: so are the
    /// three methods below.
    #[method(name = "usage.prices.set", param_kind = map)]
    async fn usage_prices_set(
        &self,
        provider: String,
        model: String,
        price: UsagePrice,
    ) -> RpcResult<Vec<UsageModelPricing>>;

    /// Forget the user's price for a model, if there is one, and return the new list.
    #[method(name = "usage.prices.remove", param_kind = map)]
    async fn usage_prices_remove(
        &self,
        provider: String,
        model: String,
    ) -> RpcResult<Vec<UsageModelPricing>>;

    /// Count `model`'s calls as `target`'s, a model of the same provider, and return the new list. A
    /// call keeps its own cost; one with none takes the target's price. `INVALID` when `target` is
    /// `model` or is itself mapped, and when another model is mapped to `model`.
    #[method(name = "usage.mappings.set", param_kind = map)]
    async fn usage_mappings_set(
        &self,
        provider: String,
        model: String,
        target: String,
    ) -> RpcResult<Vec<UsageModelPricing>>;

    /// Count a model's calls as its own again, if it was mapped, and return the new list.
    #[method(name = "usage.mappings.remove", param_kind = map)]
    async fn usage_mappings_remove(
        &self,
        provider: String,
        model: String,
    ) -> RpcResult<Vec<UsageModelPricing>>;

    /// What is left of each subscription, as last read (plan 01a2d21c). Starts no CLI. Every agent that
    /// can report limits has an entry per account read, the one asked about last first, or one with no
    /// account; its `gap` says why there is no reading or no newer one (`notAllowed` until the user
    /// allows `limits` in `usage.consent.set`), and is null with no `readAt` when nothing was read yet.
    /// An installed agent that cannot report them has one entry with the gap `notReported`. After the
    /// agents come the accounts of each HTTP quota source (`usage.sources.list`), marked with their
    /// `source`; one with none yet has an entry with no account. Never for an agent: it holds the emails of the user's accounts.
    #[method(name = "usage.limits.get")]
    async fn usage_limits_get(&self) -> RpcResult<UsageLimits>;

    /// Read them again through each agent's own CLI, which spends no model turn, and return the same as
    /// `usage.limits.get`. Only an allowed agent is asked, at most every 5 minutes whether or not it
    /// answered, and callers at the same time share one read. `agent` asks that one only; one not in
    /// `usage.consent.get` is `INVALID`. An agent still answering after 45 seconds is named in `reading`:
    /// it carries on, and `usage.limits.get` has the answer later. Without `agent` every HTTP quota source is
    /// asked too, under the same 5 minutes. No method spends a banked reset.
    #[method(name = "usage.limits.refresh", param_kind = map)]
    async fn usage_limits_refresh(&self, agent: Option<String>) -> RpcResult<UsageLimits>;

    /// The user's HTTP quota sources (plan 01a2d21c), the one added first first. A token is never
    /// returned, only its masked hint. Never for an agent: so are the other `usage.sources` methods.
    #[method(name = "usage.sources.list")]
    async fn usage_sources_list(&self) -> RpcResult<Vec<UsageSource>>;

    /// Add a source, or change the one `id` names, and return the new list. `otd` asks it with GET for
    /// T3 Code's JSON format when limits are refreshed. `INVALID` for a URL that is not `https`, or
    /// `http` to this computer or a private address, and when the URL moves to another host while the
    /// saved token stays: a token is only ever sent to the host it was entered for. Nothing is asked
    /// yet. For a local client or a paired device with full access.
    #[method(name = "usage.sources.set", param_kind = map)]
    async fn usage_sources_set(
        &self,
        id: Option<UsageSourceId>,
        draft: UsageSourceDraft,
    ) -> RpcResult<Vec<UsageSource>>;

    /// Forget a source, its token and what it answered, and return the new list. For the same callers.
    #[method(name = "usage.sources.remove", param_kind = map)]
    async fn usage_sources_remove(&self, id: UsageSourceId) -> RpcResult<Vec<UsageSource>>;

    /// Ask a source now and say what it answered, keeping nothing. With `id`, a draft with no `token`
    /// uses the saved one, unless the URL is on another host. For the same callers as
    /// `usage.sources.set`.
    #[method(name = "usage.sources.test", param_kind = map)]
    async fn usage_sources_test(
        &self,
        id: Option<UsageSourceId>,
        draft: UsageSourceDraft,
    ) -> RpcResult<UsageSourceTest>;

    /// Scan the transcripts for new usage now. Only those of agents whose history is allowed. Returns `true` once the scan finished, or `false`
    /// if it is still running after a few seconds (it carries on; `usage.summary` shows it later).
    #[method(name = "usage.refresh")]
    async fn usage_refresh(&self) -> RpcResult<bool>;

    /// Follow one chat. With `since` (the `id` of the last event seen, or a page's
    /// `lastEventId`) every later stored event is replayed first, in order, then the running
    /// turn's text so far arrives as a `snapshot`, then the stream goes live (`event`s and
    /// `delta`s) with no event repeated or skipped. Without `since` it starts from now (plus the
    /// snapshot, when joining mid-turn). Unknown chats are `NOT_FOUND`.
    #[subscription(
        name = "chat.subscribe" => "chat.event",
        unsubscribe = "chat.unsubscribe",
        item = ChatStreamEvent,
        param_kind = map
    )]
    async fn chat_subscribe(&self, chat_id: ChatId, since: Option<i64>) -> SubscriptionResult;

    /// Follow the sidebar: a [`ChatListItem`] each time a chat is created, renamed, pinned,
    /// deleted, restored, archived, unarchived, settled, unsettled, snoozed, woken, marked read or unread, or starts or ends a turn
    /// (its `running` flag and `updatedAt` move, so the order does). Starts from now: list first,
    /// then subscribe. If the stream ends on its own the client fell behind: list again and
    /// resubscribe.
    ///
    /// `view` (absent or null is `active`) names the list the client shows. A change moves a chat
    /// between views, so every event is sent whichever view is asked for: the item's
    /// `chat.snoozedAt`, `chat.settledAt`, `chat.archivedAt` and `deletedAt` say whether the chat now
    /// belongs in the active, snoozed, settled or archived list, or none, and the client inserts, updates or
    /// removes it accordingly.
    #[subscription(
        name = "chat.subscribeList" => "chat.listChanged",
        unsubscribe = "chat.unsubscribeList",
        item = ChatListItem,
        param_kind = map
    )]
    async fn chat_subscribe_list(&self, view: Option<ChatListView>) -> SubscriptionResult;
    /// Worktree settings (OT plan 4ae66d2c) of a scope: what it stores (`null` inherits), the effective
    /// values with where each came from (repository, project, global or default), and the built-in
    /// defaults. A project or repository scope that does not exist is `NOT_FOUND`.
    #[method(name = "settings.worktrees.get", param_kind = map)]
    async fn settings_worktrees_get(
        &self,
        scope: SettingsScope,
    ) -> RpcResult<WorktreeSettingsState>;

    /// Change a scope's worktree settings; per field, absent keeps, `null` inherits again and a
    /// value sets. The location must be absolute or start with `~`, the branch prefix must make a
    /// valid branch name (a missing trailing `/` is added; empty means no prefix) and
    /// `inactiveDays` is 1 or more, or `"off"` (`INVALID` otherwise, and nothing is saved).
    /// Returns the same shape as `settings.worktrees.get` and records a change event.
    #[method(name = "settings.worktrees.set", param_kind = map)]
    async fn settings_worktrees_set(
        &self,
        scope: SettingsScope,
        patch: WorktreeSettingsPatch,
    ) -> RpcResult<WorktreeSettingsState>;

    /// Clear a scope's overrides so every field inherits again. For a repository that is back
    /// to its project's or the global values, for a project to the global ones; for the global scope it is back to the built-in defaults (the row
    /// is deleted, which also changes what every repository without its own override has).
    /// Returns the same shape as `settings.worktrees.get` and records a change event.
    #[method(name = "settings.worktrees.reset", param_kind = map)]
    async fn settings_worktrees_reset(
        &self,
        scope: SettingsScope,
    ) -> RpcResult<WorktreeSettingsState>;

    /// The repository's own worktree commands (OT plan a2a61f62, decision 14): the `create` and
    /// `remove` commands and the `setup` and `teardown` lists read now from
    /// `.openthrottle/worktree.json` in its primary checkout, each with its hash and whether the
    /// user has approved exactly that text. Nothing unapproved is ever run; for `create` and
    /// `remove` the built-in `git worktree` is used instead. A repository that does not exist is
    /// `NOT_FOUND`.
    #[method(name = "worktree.commands", param_kind = map)]
    async fn worktree_commands(&self, repository_id: RepositoryId) -> RpcResult<WorktreeCommands>;

    /// Approve the repository's `kind` command or list. The file is read again and the approval
    /// is stored only when what is now in it hashes to `hash` (`INVALID` otherwise: it changed,
    /// review it again); a new approval replaces the earlier one of that kind. Local clients only
    /// (never an agent). Returns what `worktree.commands` would and records a change event.
    #[method(name = "worktree.approveCommand", param_kind = map)]
    async fn worktree_approve_command(
        &self,
        repository_id: RepositoryId,
        kind: WorktreeCommandKind,
        hash: String,
    ) -> RpcResult<WorktreeCommands>;

    /// Withdraw the approval of the repository's `kind` command or list; it no longer runs (for
    /// `create` and `remove` the built-in `git worktree` is used again). Local clients only (never an agent). Returns what `worktree.commands` would and
    /// records a change event.
    #[method(name = "worktree.revokeCommand", param_kind = map)]
    async fn worktree_revoke_command(
        &self,
        repository_id: RepositoryId,
        kind: WorktreeCommandKind,
    ) -> RpcResult<WorktreeCommands>;

    /// The sites the repository's loop runs may open in the signed-in browser (plan 01a2631d):
    /// the list read now from `.openthrottle/browser.json` in its primary checkout, with its hash
    /// and whether the user has approved exactly that list. A file that cannot be used is
    /// described in `fileError`. Local clients only (never an agent). A repository that does not
    /// exist is `NOT_FOUND`.
    #[method(name = "browser.sites", param_kind = map)]
    async fn browser_sites(&self, repository_id: RepositoryId) -> RpcResult<BrowserSites>;

    /// Approve the repository's site list. The file is read again and the approval is stored only
    /// when the list now in it hashes to `hash` (`INVALID` otherwise: it changed, review it
    /// again); a new approval replaces the earlier one. Local clients only (never an agent).
    /// Returns what `browser.sites` would and records a change event.
    #[method(name = "browser.approveSites", param_kind = map)]
    async fn browser_approve_sites(
        &self,
        repository_id: RepositoryId,
        hash: String,
    ) -> RpcResult<BrowserSites>;

    /// Withdraw the approval of the repository's site list. Local clients only (never an agent).
    /// Returns what `browser.sites` would and records a change event.
    #[method(name = "browser.revokeSites", param_kind = map)]
    async fn browser_revoke_sites(&self, repository_id: RepositoryId) -> RpcResult<BrowserSites>;

    /// A repository's loop commands (decisions 3, 4 and 8 of the per-repository loop commands
    /// plan): the setting held in otd (`setup`, `validation`, `final`, each absent or a list of
    /// `commands` with an optional `timeoutMinutes`), and the lists the committed
    /// `.openthrottle/ot-loop.json` of the primary checkout offers now, each with its hash and
    /// whether the user approved exactly that text, and its `verify` block (`commands`, `about`,
    /// `hash`, `approved`) when it has one. A file that cannot be used is described in
    /// `fileError`. Open to agents (read only). `NOT_FOUND` for a repository that does not exist.
    #[method(name = "loopCommands.get", param_kind = map)]
    async fn loop_commands_get(&self, repository_id: RepositoryId) -> RpcResult<LoopCommands>;

    /// The three loop lists (`setup`, `validation`, `final`) a run of `planId` uses in a worktree,
    /// from the same resolution the runner uses: each list's `commands` (`{taskStartSha}` left as
    /// written), `source` (`plan`, `setting`, `file` or `none`), `approved`, `hash` and
    /// `timeoutMinutes`, and a `refusal` naming what needs approving. `worktreePath` defaults to
    /// the `checkout` of the plan's latest unsettled run; with neither it is `INVALID`. `NOT_FOUND`
    /// for an unknown plan. Open to agents (read only).
    #[method(name = "loopCommands.resolve", param_kind = map)]
    async fn loop_commands_resolve(
        &self,
        plan_id: PlanId,
        worktree_path: Option<String>,
    ) -> RpcResult<ResolvedLoopCommands>;

    /// Replace the repository's loop commands setting: blank commands are dropped, a list with
    /// nothing in it is not set, and a `timeoutMinutes` of 0 is `INVALID`. An empty setting clears
    /// it. Commands typed here count as approved. Local clients only (never an agent). Returns what
    /// `loopCommands.get` would and records a change event.
    #[method(name = "loopCommands.set", param_kind = map)]
    async fn loop_commands_set(
        &self,
        repository_id: RepositoryId,
        setting: LoopCommandsSetting,
    ) -> RpcResult<LoopCommands>;

    /// Approve the committed file's `list` (`setup`, `validation` or `final`). The file is read
    /// again and the approval is stored only when the list now in it hashes to `hash` (`INVALID`
    /// otherwise: it changed, review it again); a new approval replaces the earlier one of that
    /// list. Local clients only (never an agent). Returns what `loopCommands.get` would and records
    /// a change event.
    #[method(name = "loopCommands.approve", param_kind = map)]
    async fn loop_commands_approve(
        &self,
        repository_id: RepositoryId,
        list: LoopListKind,
        hash: String,
    ) -> RpcResult<LoopCommands>;

    /// Withdraw the approval of the committed file's `list`. Local clients only (never an agent).
    /// Returns what `loopCommands.get` would and records a change event.
    #[method(name = "loopCommands.withdraw", param_kind = map)]
    async fn loop_commands_withdraw(
        &self,
        repository_id: RepositoryId,
        list: LoopListKind,
    ) -> RpcResult<LoopCommands>;

    /// Approve the committed file's `verify` block: its commands and `about` together. The file is
    /// read again and the approval is stored only when the block now in it hashes to `hash`
    /// (`INVALID` otherwise: it changed, review it again). The block comes from the file only.
    /// Local clients only (never an agent). Returns what `loopCommands.get` would and records a
    /// change event.
    #[method(name = "loopCommands.approveVerify", param_kind = map)]
    async fn loop_commands_approve_verify(
        &self,
        repository_id: RepositoryId,
        hash: String,
    ) -> RpcResult<LoopCommands>;

    /// Withdraw the approval of the committed file's `verify` block. Local clients only (never an
    /// agent). Returns what `loopCommands.get` would and records a change event.
    #[method(name = "loopCommands.withdrawVerify", param_kind = map)]
    async fn loop_commands_withdraw_verify(
        &self,
        repository_id: RepositoryId,
    ) -> RpcResult<LoopCommands>;

    /// A scoped setting (typed keys with built-in defaults; see `SettingKey`): `isSet` says
    /// whether `scope` overrides it, and `value` is that override or the default. An unknown key
    /// or a project or repository that does not exist is `INVALID` / `NOT_FOUND`.
    #[method(name = "settings.get", param_kind = map)]
    async fn settings_get(&self, scope: SettingsScope, key: SettingKey) -> RpcResult<SettingEntry>;

    /// Every project and every repository that stores settings of its own: the scoped keys it
    /// overrides and whether it has worktree overrides, each list by id. The Settings scope bar
    /// counts them ("2 repositories have their own"). A read, so a phone may call it.
    #[method(name = "settings.overrides")]
    async fn settings_overrides(&self) -> RpcResult<SettingsOverrides>;

    /// Override a setting at a scope. The value must match the key's type (`INVALID` otherwise,
    /// and nothing is saved). `forge.kind` and `project.hostWeights` are a repository's only, and
    /// the machine-wide keys are global only: any other scope is `INVALID`, naming the key. Local clients only: a paired
    /// phone gets `FORBIDDEN`.
    #[method(name = "settings.set", param_kind = map)]
    async fn settings_set(
        &self,
        scope: SettingsScope,
        key: SettingKey,
        value: serde_json::Value,
    ) -> RpcResult<SettingEntry>;

    /// Remove a scope's override so the key inherits again. Local clients only.
    #[method(name = "settings.clear", param_kind = map)]
    async fn settings_clear(
        &self,
        scope: SettingsScope,
        key: SettingKey,
    ) -> RpcResult<SettingEntry>;

    /// Save a forge login (an API token or app password with its username) in the daemon's secret
    /// store, under the host's credential, or a repository's own when `repositoryId` is given.
    /// Only Bitbucket takes one today; other kinds are `INVALID`, as are an empty username or
    /// secret and a platform with no secure store. Write-only: the reply carries a masked hint.
    /// Local clients only: a paired phone gets `FORBIDDEN`.
    #[method(name = "forge.setCredential", param_kind = map)]
    async fn forge_set_credential(
        &self,
        update: ForgeCredentialUpdate,
    ) -> RpcResult<ForgeCredentialStatus>;

    /// Delete a forge credential. Deleting one that is not there is not an error. Local clients
    /// only.
    #[method(name = "forge.clearCredential", param_kind = map)]
    async fn forge_clear_credential(
        &self,
        kind: ForgeKind,
        host: String,
        repository_id: Option<RepositoryId>,
    ) -> RpcResult<ForgeCredentialStatus>;

    /// The child directories of a folder on the machine `otd` runs on, for choosing a folder from a
    /// phone or other remote client. Omit `path` for the host's home folder. Answers the resolved
    /// `path`, its `parent`, and the child directories only (never files), sorted by name ignoring
    /// case, each with `hidden`, `isGitRepository` (a `.git` file or folder), `isSymlink`, and
    /// `registeredRepositoryId` when a checkout is registered there. A child the daemon cannot
    /// look into carries `error` instead; it never fails the call. At most 1000 entries, then
    /// `truncated`. Read-only. A `path` that is relative, missing, not a directory or unreadable
    /// is `INVALID`.
    #[method(name = "fs.listDirectories", param_kind = map)]
    async fn fs_list_directories(&self, path: Option<String>) -> RpcResult<DirectoryListing>;

    /// Fuzzy-search the files and folders of the named checkouts, for the `@` file-mention
    /// picker. `checkoutIds` are the checkouts to search, `query` is matched against each path
    /// relative to its checkout (empty lists entries unranked) and `limit` caps the entries
    /// returned. Each [`FileMatch`] carries its `checkoutId`, the relative `path`, its `kind`
    /// (`file` or `dir`) and `matchIndices` (character indices into `path`, for highlighting).
    /// `truncated` says more matched than `limit`; `indexing` says a checkout's index is still
    /// being built, so the entries may be incomplete. An unknown or deregistered checkout is
    /// `NOT_FOUND`. Read-only.
    #[method(name = "files.search", param_kind = map)]
    async fn files_search(&self, params: FileSearchParams) -> RpcResult<FileSearchResult>;

    /// What Settings > Source control shows for a scope: the version control systems (Git with its
    /// version, Jujutsu as `comingSoon`) and each forge's CLI, sign-in and resolved `enabled`
    /// flag, plus the resolved host mappings, forge kind, remote, draft and base branch, each
    /// with where it came from. Give `projectId` for a project's own view and neither id for All
    /// repositories; both is `INVALID`. Probing is cached for a few seconds; `refresh` asks the
    /// CLIs again. A read, so a phone may call it. An unknown repository or project is
    /// `NOT_FOUND`.
    #[method(name = "sourceControl.status", param_kind = map)]
    async fn source_control_status(
        &self,
        repository_id: Option<RepositoryId>,
        project_id: Option<ProjectId>,
        refresh: Option<bool>,
    ) -> RpcResult<SourceControlStatus>;

    /// The repositories the signed-in account of the forge `kind` can see, newest activity first
    /// where the forge sorts them, whose `owner/name` holds every word of `query` (omit it to list
    /// them all), at most 50. `owner` narrows to one owner as `sourceControl.listOwners` spells it
    /// (an Azure DevOps `organization/project`). `host` is the self-hosted forge's host (omit it
    /// for GitHub, GitLab, Bitbucket and Codeberg's own). Asks the forge's CLI or API as the
    /// signed-in user. A forge that is turned off, whose CLI is missing or not signed in, or that
    /// cannot be reached is `INVALID` with the reason, never answered from another forge. A read,
    /// so a phone may call it.
    #[method(name = "sourceControl.listRemoteRepositories", param_kind = map)]
    async fn source_control_list_remote_repositories(
        &self,
        kind: ForgeKind,
        host: Option<String>,
        owner: Option<String>,
        query: Option<String>,
    ) -> RpcResult<Vec<RemoteRepository>>;

    /// Where the signed-in account of the forge `kind` can create repositories: its own namespace
    /// first (`personal`), then organizations, groups or workspaces (`org`). Azure DevOps has no
    /// personal namespace: it answers `organization/project` pairs. Errors as
    /// `sourceControl.listRemoteRepositories`. A read, so a phone may call it.
    #[method(name = "sourceControl.listOwners", param_kind = map)]
    async fn source_control_list_owners(
        &self,
        kind: ForgeKind,
        host: Option<String>,
    ) -> RpcResult<Vec<RemoteOwner>>;

    /// A repository's pull requests (GitLab's merge requests), from its forge, whatever its
    /// issue tracker: for no `query` the open ones; for a number (`12` or `#12`) that one in any
    /// state, and open ones whose number starts with it; else those whose title holds the words,
    /// merged and closed ones included. Best first, newest first among equals, at most 100. Kept
    /// for 30 seconds. A forge that cannot be asked (its CLI missing or signed out, a forge with
    /// nothing to list) is `INVALID` with what to do. A read, so a phone may call it.
    #[method(name = "pullRequests.list", param_kind = map)]
    async fn pull_requests_list(
        &self,
        repository_id: RepositoryId,
        query: Option<String>,
    ) -> RpcResult<Vec<RepositoryPullRequest>>;

    /// One page of the pull requests across every repository (plans 01a2a1b0, 01a2b0b6), narrowed
    /// by `filter` (state, author, review requested, repositories, checks, labels, words) and
    /// ordered by `sort` and `order` (most recently updated first by default) at the forges, each
    /// one marked with its `repositoryId`. At most `limit` (50 by default, 100 at most) rows;
    /// `next` in the answer is the `cursor` for the page after, asked with the same filter and
    /// order. A cursor that does not fit them is `INVALID`. Pages are kept for 30 seconds;
    /// `refresh` asks the forges again. A repository whose forge cannot be asked (CLI missing or
    /// signed out) or did not answer is named under `failures` with its kind and what to do; the
    /// others still answer. A read, so a phone may call it.
    #[method(name = "pullRequests.search", param_kind = map)]
    async fn pull_requests_search(
        &self,
        filter: Option<PullRequestFilter>,
        sort: Option<PullRequestSort>,
        order: Option<PullRequestSortOrder>,
        limit: Option<u32>,
        cursor: Option<String>,
        refresh: Option<bool>,
    ) -> RpcResult<PullRequestSearch>;

    /// One pull request in full: branches, description, mergeability, reviewers, review threads,
    /// conversation, checks, commits and files with their patches. A part the forge did not give
    /// is named in `missing` with why, and is unknown, not empty. Kept for 30 seconds unless a
    /// part is missing, and dropped when a write to it succeeds. `NOT_FOUND` for a number the forge does not have;
    /// a forge that cannot be asked is `INVALID` with what to do. A read.
    ///
    /// The files take a request for every 100 of them, so at most 1000 are read and
    /// `filesLeftOut` says when that is not all. With `files` false none are, and `changedFiles`
    /// alone says how many there are: a page reads them with `pullRequests.files`.
    #[method(name = "pullRequests.get", param_kind = map)]
    async fn pull_requests_get(
        &self,
        repository_id: RepositoryId,
        number: u64,
        files: Option<bool>,
    ) -> RpcResult<PullRequestDetail>;

    /// One page of the files a pull request changes, with their patches, 100 at most. `next` in
    /// the answer is the `cursor` for the page after. All pages are of one head commit
    /// (`headSha`): when a push moved it since the cursor was given, the answer is the first page
    /// of the new one with `restarted`, and the pages before it are to be dropped. `total` is how
    /// many files there are when the forge says, and `incomplete` why no page follows although it
    /// has more. Pages are kept for 30 seconds. A cursor that is none is `INVALID`, and so is a
    /// page the forge did not give, with why: the same cursor asks for it again. A read.
    #[method(name = "pullRequests.files", param_kind = map)]
    async fn pull_requests_files(
        &self,
        repository_id: RepositoryId,
        number: u64,
        cursor: Option<String>,
    ) -> RpcResult<PullRequestFilesPage>;

    /// What the repository's forge can write to a pull request, each with the reason when it
    /// cannot (a UI shows the action disabled with it). A read.
    #[method(name = "pullRequests.capabilities", param_kind = map)]
    async fn pull_requests_capabilities(
        &self,
        repository_id: RepositoryId,
    ) -> RpcResult<PullRequestCapabilities>;

    /// Whether this machine holds a sign-in for the repository's forge. A UI that finds it does
    /// not may route the pull request through a linked machine that does. A read.
    #[method(name = "pullRequests.access", param_kind = map)]
    async fn pull_requests_access(&self, repository_id: RepositoryId) -> RpcResult<ForgeAccess>;

    /// Do one write to a pull request as the signed-in forge account: a comment, a review, a reply
    /// to or resolving of a review thread, a merge (with the commit message the caller chose),
    /// auto-merge on or off, close or reopen. A write the forge cannot do is `INVALID` with
    /// why. The cached detail of that pull request is dropped on success. Only a local client may.
    #[method(name = "pullRequests.write", param_kind = map)]
    async fn pull_requests_write(
        &self,
        repository_id: RepositoryId,
        number: u64,
        write: PullRequestWrite,
    ) -> RpcResult<()>;

    /// Open a pull request that reverts the merged pull request `number` and return it (GitHub
    /// only: elsewhere `INVALID` with why). Its title and body are written by the text model, the
    /// original's title in the forge's own words when none is set up. Only a local client may.
    #[method(name = "pullRequests.revert", param_kind = map)]
    async fn pull_requests_revert(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<RevertedPullRequest>;

    /// A pull request's CI jobs (GitLab, plan 01a2a1b0): its newest pipeline by stage, the tail
    /// of one job's log, or a retry of one failed or cancelled job. A forge without pipelines
    /// answers `Jobs` with none. Only a local client may retry.
    #[method(name = "pullRequests.ci", param_kind = map)]
    async fn pull_requests_ci(
        &self,
        repository_id: RepositoryId,
        number: u64,
        action: ot_domain::CiAction,
    ) -> RpcResult<ot_domain::CiOutcome>;

    /// A pull request write made for an agent's tool server (`ot-mcp`), as the forge sign-in
    /// otd holds: a comment, a review with line comments, a reply to or resolving of a thread, or
    /// a merge. Anything else is `INVALID`. A merge below full access is never made on the
    /// agent's word: it needs `chatId` (the agent's thread) and puts a permission card in that
    /// thread's running turn, and waits for the user's answer; a decline writes nothing and is
    /// the answer's `declined`. A thread at full access merges at once. Without a thread, or
    /// without a running turn to ask in, a merge is refused (`declined`).
    #[method(name = "pullRequests.agentWrite", param_kind = map)]
    async fn pull_requests_agent_write(
        &self,
        chat_id: Option<ChatId>,
        repository_id: RepositoryId,
        number: u64,
        write: PullRequestWrite,
    ) -> RpcResult<AgentPullRequestWrite>;

    /// The stack of pull requests `number` belongs to (each one's base is the head of the one under
    /// it, bottom layer first), or `null` when it stands alone. Read from the forge's listing, so a
    /// stack the loop made and one made by hand look the same. A read.
    #[method(name = "pullRequests.stack", param_kind = map)]
    async fn pull_requests_stack(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<Option<PullRequestStack>>;

    /// Merge the whole stack `number` belongs to, bottom layer first: each next layer is pointed at
    /// the stack's base once the one under it has landed. The first layer that cannot be merged
    /// stops the rest and is named in `stoppedAt`; the answer has one entry per layer. `method`
    /// defaults to squash. `strip_credits` leaves agent credits out of the merge messages. Only a
    /// local client may.
    #[method(name = "pullRequests.mergeStack", param_kind = map)]
    async fn pull_requests_merge_stack(
        &self,
        repository_id: RepositoryId,
        number: u64,
        method: Option<MergeMethod>,
        strip_credits: Option<bool>,
    ) -> RpcResult<StackActionResult>;

    /// Rebase every layer of the stack `number` belongs to onto its base now, bottom first, pushing
    /// each with `--force-with-lease`. A layer that conflicts is named with its files and the
    /// layers above it are not touched. Only a local client may.
    #[method(name = "pullRequests.rebaseStack", param_kind = map)]
    async fn pull_requests_rebase_stack(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<StackActionResult>;

    /// Submit a pull request's draft line comments as one review with `verdict` and `body`, then
    /// delete the drafts. `INVALID` with no drafts and no text, or when the drafts were written at
    /// different head commits. The drafts stay when the forge refuses. Only a local client may.
    #[method(name = "pullRequests.submitReview", param_kind = map)]
    async fn pull_requests_submit_review(
        &self,
        repository_id: RepositoryId,
        number: u64,
        verdict: ReviewVerdict,
        body: Option<String>,
    ) -> RpcResult<()>;

    /// The saved views, oldest first.
    #[method(name = "pullRequests.views", param_kind = map)]
    async fn pull_requests_views(&self) -> RpcResult<Vec<SavedPullRequestView>>;

    /// Save a view under `name` (names are unique without regard to case); with `id`, replace
    /// that view. `INVALID` for a bad or taken name.
    #[method(name = "pullRequests.saveView", param_kind = map)]
    async fn pull_requests_save_view(
        &self,
        id: Option<PullRequestViewId>,
        name: String,
        filter: PullRequestFilter,
        sort: Option<PullRequestSort>,
        order: Option<PullRequestSortOrder>,
    ) -> RpcResult<SavedPullRequestView>;

    #[method(name = "pullRequests.deleteView", param_kind = map)]
    async fn pull_requests_delete_view(&self, id: PullRequestViewId) -> RpcResult<()>;

    /// Put the saved views in the order `ids` gives (a view left out follows them), and answer
    /// the views in that order.
    #[method(name = "pullRequests.reorderViews", param_kind = map)]
    async fn pull_requests_reorder_views(
        &self,
        ids: Vec<PullRequestViewId>,
    ) -> RpcResult<Vec<SavedPullRequestView>>;

    /// A pull request's draft line comments, oldest first: local until `pullRequests.submitReview`.
    #[method(name = "pullRequests.drafts", param_kind = map)]
    async fn pull_requests_drafts(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<Vec<DraftReviewComment>>;

    #[method(name = "pullRequests.addDraft", param_kind = map)]
    async fn pull_requests_add_draft(
        &self,
        draft: NewDraftReviewComment,
    ) -> RpcResult<DraftReviewComment>;

    #[method(name = "pullRequests.editDraft", param_kind = map)]
    async fn pull_requests_edit_draft(
        &self,
        id: DraftReviewCommentId,
        body: String,
    ) -> RpcResult<()>;

    #[method(name = "pullRequests.deleteDraft", param_kind = map)]
    async fn pull_requests_delete_draft(&self, id: DraftReviewCommentId) -> RpcResult<()>;

    /// The files of a pull request marked viewed, each with the hash of its blob or patch when it
    /// was marked: a client treats a file whose hash differs now as not viewed.
    #[method(name = "pullRequests.viewed", param_kind = map)]
    async fn pull_requests_viewed(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<Vec<ViewedFile>>;

    /// Mark `path` viewed at `hash`; marking again replaces the hash.
    #[method(name = "pullRequests.markViewed", param_kind = map)]
    async fn pull_requests_mark_viewed(
        &self,
        repository_id: RepositoryId,
        number: u64,
        path: String,
        hash: String,
    ) -> RpcResult<ViewedFile>;

    /// Take the viewed mark off `path`; whether there was one.
    #[method(name = "pullRequests.unmarkViewed", param_kind = map)]
    async fn pull_requests_unmark_viewed(
        &self,
        repository_id: RepositoryId,
        number: u64,
        path: String,
    ) -> RpcResult<bool>;

    /// The review guide kept for a pull request: the newest, which may be for an older head commit
    /// than the pull request is at now (the caller marks it stale). None before one is written.
    #[method(name = "pullRequests.guide", param_kind = map)]
    async fn pull_requests_guide(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<Option<ReviewGuide>>;

    /// Have the saved background-text agent read the pull request and write its review guide, at
    /// the head commit it is at now, and keep it. `INVALID` with the reason when no agent is set
    /// up, the pull request has no diff to read or the agent's answer is unusable.
    #[method(name = "pullRequests.generateGuide", param_kind = map)]
    async fn pull_requests_generate_guide(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<ReviewGuide>;

    /// A repository's issues, from the tracker it is bound to (`issues.tracker`, else its
    /// forge's), most recently updated first: by state (open by default), assignee (`@me` is the
    /// signed-in account), labels (all of them) and text, at most `filter.limit` (≤ 100). A
    /// tracker that cannot be asked (its CLI missing or signed out, no login saved, no team or
    /// project bound) is `INVALID` with what to do. A read, so a phone may call it.
    #[method(name = "issues.list", param_kind = map)]
    async fn issues_list(
        &self,
        repository_id: RepositoryId,
        filter: Option<IssueFilter>,
    ) -> RpcResult<IssueList>;

    /// One issue with its body and comments (oldest first). `key` is the tracker's own (`42` or
    /// `#42` on a forge, `ENG-42` on Linear or Jira); an unknown one is `NOT_FOUND`. A read.
    #[method(name = "issues.get", param_kind = map)]
    async fn issues_get(&self, repository_id: RepositoryId, key: String) -> RpcResult<Issue>;

    /// Add a comment to an issue, as the signed-in account. An empty body is `INVALID`.
    #[method(name = "issues.comment", param_kind = map)]
    async fn issues_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        body: String,
    ) -> RpcResult<IssueComment>;

    /// The moves an issue can make from its current state, asked of the tracker: close or reopen
    /// on a forge, the workflow's states or transitions on Azure DevOps, Linear and Jira.
    #[method(name = "issues.transitions", param_kind = map)]
    async fn issues_transitions(
        &self,
        repository_id: RepositoryId,
        key: String,
    ) -> RpcResult<Vec<IssueTransition>>;

    /// Make one of `issues.transitions`' moves (by its `id`); returns the issue afterwards. A
    /// move that is not on offer is `INVALID`.
    #[method(name = "issues.transition", param_kind = map)]
    async fn issues_transition(
        &self,
        repository_id: RepositoryId,
        key: String,
        transition: String,
        reason: Option<IssueStateReason>,
        duplicate_of: Option<String>,
    ) -> RpcResult<IssueSummary>;

    /// The labels a repository's tracker offers, for the label picker and filter. `refresh`
    /// skips the service's five-minute cache. A read, so a phone may call it.
    #[method(name = "issues.labels", param_kind = map)]
    async fn issues_labels(
        &self,
        repository_id: RepositoryId,
        refresh: Option<bool>,
    ) -> RpcResult<Vec<IssueLabel>>;

    /// The people an issue in the repository can be assigned to. `refresh` as `issues.labels`. A
    /// read.
    #[method(name = "issues.assignableUsers", param_kind = map)]
    async fn issues_assignable_users(
        &self,
        repository_id: RepositoryId,
        refresh: Option<bool>,
    ) -> RpcResult<Vec<IssueUser>>;

    /// The repository's milestones. `refresh` as `issues.labels`. A read.
    #[method(name = "issues.milestones", param_kind = map)]
    async fn issues_milestones(
        &self,
        repository_id: RepositoryId,
        refresh: Option<bool>,
    ) -> RpcResult<Vec<IssueMilestone>>;

    /// The issue types the repository's tracker offers. `refresh` as `issues.labels`. A read.
    #[method(name = "issues.types", param_kind = map)]
    async fn issues_types(
        &self,
        repository_id: RepositoryId,
        refresh: Option<bool>,
    ) -> RpcResult<Vec<IssueType>>;

    /// Change an issue's title and/or body (Markdown); at least one is required, else `INVALID`.
    /// Returns the issue afterwards.
    #[method(name = "issues.update", param_kind = map)]
    async fn issues_update(
        &self,
        repository_id: RepositoryId,
        key: String,
        title: Option<String>,
        body: Option<String>,
    ) -> RpcResult<Issue>;

    /// Change a comment's body. An empty body is `INVALID`. Returns the comment afterwards.
    #[method(name = "issues.updateComment", param_kind = map)]
    async fn issues_update_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        comment_id: String,
        body: String,
    ) -> RpcResult<IssueComment>;

    /// Delete a comment. It cannot be undone.
    #[method(name = "issues.deleteComment", param_kind = map)]
    async fn issues_delete_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        comment_id: String,
    ) -> RpcResult<()>;

    /// Hide a comment, with a reason.
    #[method(name = "issues.hideComment", param_kind = map)]
    async fn issues_hide_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        comment_id: String,
        reason: HideReason,
    ) -> RpcResult<IssueComment>;

    /// Show a hidden comment again.
    #[method(name = "issues.unhideComment", param_kind = map)]
    async fn issues_unhide_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        comment_id: String,
    ) -> RpcResult<IssueComment>;

    /// Pin an issue to the top of its repository's list.
    #[method(name = "issues.pin", param_kind = map)]
    async fn issues_pin(&self, repository_id: RepositoryId, key: String) -> RpcResult<Issue>;

    /// Unpin an issue.
    #[method(name = "issues.unpin", param_kind = map)]
    async fn issues_unpin(&self, repository_id: RepositoryId, key: String) -> RpcResult<Issue>;

    /// Delete an issue. It cannot be undone.
    #[method(name = "issues.delete", param_kind = map)]
    async fn issues_delete(&self, repository_id: RepositoryId, key: String) -> RpcResult<()>;

    /// Replace an issue's assignees with `assignees`, each an `IssueUser.id`. A tracker with one
    /// assignee takes at most one. Returns the issue afterwards.
    #[method(name = "issues.setAssignees", param_kind = map)]
    async fn issues_set_assignees(
        &self,
        repository_id: RepositoryId,
        key: String,
        assignees: Vec<String>,
    ) -> RpcResult<Issue>;

    /// Replace an issue's labels with `labels`, by name. Returns the issue afterwards.
    #[method(name = "issues.setLabels", param_kind = map)]
    async fn issues_set_labels(
        &self,
        repository_id: RepositoryId,
        key: String,
        labels: Vec<String>,
    ) -> RpcResult<Issue>;

    /// Set an issue's type (an `IssueType.id`), or clear it with `null`.
    #[method(name = "issues.setType", param_kind = map)]
    async fn issues_set_type(
        &self,
        repository_id: RepositoryId,
        key: String,
        type_id: Option<String>,
    ) -> RpcResult<Issue>;

    /// Set an issue's milestone (an `IssueMilestone.id`), or clear it with `null`.
    #[method(name = "issues.setMilestone", param_kind = map)]
    async fn issues_set_milestone(
        &self,
        repository_id: RepositoryId,
        key: String,
        milestone_id: Option<String>,
    ) -> RpcResult<Issue>;

    /// The priorities the repository's tracker offers, for the priority picker. `refresh` as
    /// `issues.labels`. A read.
    #[method(name = "issues.priorities", param_kind = map)]
    async fn issues_priorities(
        &self,
        repository_id: RepositoryId,
        refresh: Option<bool>,
    ) -> RpcResult<Vec<IssuePriority>>;

    /// Set an issue's priority (an `IssuePriority.id` from `issues.priorities`), or clear it with
    /// `null`. Returns the issue afterwards.
    #[method(name = "issues.setPriority", param_kind = map)]
    async fn issues_set_priority(
        &self,
        repository_id: RepositoryId,
        key: String,
        priority_id: Option<String>,
    ) -> RpcResult<Issue>;

    /// How many issues each tab of a repository's list holds: open, assigned to the signed-in
    /// account, closed and all. A tab the tracker cannot count is `null`, and a count it stopped
    /// at carries `atLeast`. A read.
    #[method(name = "issues.counts", param_kind = map)]
    async fn issues_counts(&self, repository_id: RepositoryId) -> RpcResult<IssueCounts>;

    /// The OpenThrottle work linked to each of up to 100 issue keys of a repository, in one
    /// call: one entry per key given (in that order, duplicates once), each listing the plans the
    /// issue is linked to (title, status, completed and total tasks), then every thread it is
    /// linked to with its title, run state and first pull request, oldest link first within each
    /// kind. Nothing is written back to the tracker. A key nothing is
    /// linked to has no entries. More than 100 keys is `INVALID`. A read.
    #[method(name = "issues.linkedWork", param_kind = map)]
    async fn issues_linked_work(
        &self,
        repository_id: RepositoryId,
        keys: Vec<String>,
    ) -> RpcResult<Vec<LinkedWork>>;

    /// File an issue in the repository's tracker; returns it as filed. An empty title, an unknown
    /// label or assignee is `INVALID`. `chatId` is the thread whose agent files it, when one does:
    /// an automation never starts on an issue one of its own threads filed.
    #[method(name = "issues.create", param_kind = map)]
    async fn issues_create(
        &self,
        repository_id: RepositoryId,
        issue: NewIssue,
        chat_id: Option<ChatId>,
    ) -> RpcResult<IssueSummary>;

    /// File a bug report or feature request against apex's own repository (`FEEDBACK_REPO`),
    /// through the signed-in `gh`, whatever repositories are registered. Bug carries the label
    /// `bug`, Feature `enhancement`; a label GitHub refuses is dropped and the filing retried
    /// once. With `includeDiagnostics` the body gains the app version, OS and build commit,
    /// nothing else. An empty title is `INVALID`; so is `gh` missing or signed out, with the
    /// message to show. Local clients only.
    #[method(name = "feedback.file", param_kind = map)]
    async fn feedback_file(&self, feedback: NewFeedback) -> RpcResult<FiledFeedback>;

    /// Keep an agent's report about OpenThrottle (plan 01a2d21b), pending until the user answers.
    /// Nothing is filed by this. The text is scrubbed before it is stored. `FORBIDDEN` for a
    /// paired device; `INVALID` when `feedback.agents` is `off`, when it is `whenAsked` and an
    /// agent's tool server says `userAsked` is false, for a text over its limit, for a fourth report
    /// in a turn and for a subject reported in the last 24 hours.
    #[method(name = "agentFeedback.submit", param_kind = map)]
    async fn agent_feedback_submit(&self, report: NewAgentFeedback) -> RpcResult<AgentFeedback>;

    /// Every report, newest first, with the exact `title` and `body` approving files. A local client
    /// or a device with `admin`; never an agent.
    #[method(name = "agentFeedback.list", param_kind = map)]
    async fn agent_feedback_list(&self) -> RpcResult<Vec<AgentFeedback>>;

    /// File a pending or failed report as an issue on `FEEDBACK_REPO` through the user's `gh`, and
    /// answer with how it ended: `filed`, or `failed` with the reason, which may be approved again.
    /// `INVALID` for one already filing, filed or declined. Local clients only.
    #[method(name = "agentFeedback.approve", param_kind = map)]
    async fn agent_feedback_approve(&self, id: AgentFeedbackId) -> RpcResult<AgentFeedback>;

    /// Never file a pending or failed report. Local clients only.
    #[method(name = "agentFeedback.decline", param_kind = map)]
    async fn agent_feedback_decline(&self, id: AgentFeedbackId) -> RpcResult<AgentFeedback>;

    /// Make a thread for an agent to investigate a problem with apex itself (plan 01a2c5bb): in a
    /// folder of its own under the data folder, with a masked report, a playbook and the source of
    /// the installed version, and a draft with both files attached. `title` and `body` are what the
    /// user wrote so far. Nothing runs until the user sends, which may be on another agent than
    /// `driver`. Without a network there is no source, and the report says so. Local clients only.
    #[method(name = "triage.prepare", param_kind = map)]
    async fn triage_prepare(
        &self,
        title: Option<String>,
        body: Option<String>,
        driver: Option<String>,
    ) -> RpcResult<TriagePrepared>;

    /// The issue settings resolved for a scope (`issues.tracker`, `issues.linear.team`), whether
    /// the scope's tracker logins are saved (masked), and at a repository's scope the tracker its
    /// issues come from, or why they cannot be read. Give `projectId` for a project's own view
    /// (with the account's logins: a project has none of its own) and neither id for All
    /// repositories; both is `INVALID`. A read, so a phone may call it.
    #[method(name = "issues.status", param_kind = map)]
    async fn issues_status(
        &self,
        repository_id: Option<RepositoryId>,
        project_id: Option<ProjectId>,
    ) -> RpcResult<IssuesStatus>;

    /// Save a tracker login in the daemon's secret store: Linear's API key, or Jira's email and
    /// API token for a site. With `repositoryId`, that repository's own; else the account's (the
    /// site's for Jira). A forge's tracker signs in through its CLI and is `INVALID`, as are an
    /// empty secret, a Jira login without a site or email, and a platform with no secure store.
    /// Write-only: the reply carries a masked hint. Local clients only.
    #[method(name = "issues.setCredential", param_kind = map)]
    async fn issues_set_credential(
        &self,
        update: IssueCredentialUpdate,
    ) -> RpcResult<IssueCredentialStatus>;

    /// Delete a tracker login. Deleting one that is not there is not an error. Local clients
    /// only.
    #[method(name = "issues.clearCredential", param_kind = map)]
    async fn issues_clear_credential(
        &self,
        kind: IssueTrackerKind,
        site: Option<String>,
        repository_id: Option<RepositoryId>,
    ) -> RpcResult<IssueCredentialStatus>;

    /// The Linear teams the saved API key (the repository's own, else the account's) can see,
    /// by name, for binding one to a repository with `issues.linear.team`. No key, a refused key
    /// or Linear unreachable is `INVALID` with the reason. A read, so a phone may call it.
    #[method(name = "issues.linearTeams", param_kind = map)]
    async fn issues_linear_teams(
        &self,
        repository_id: Option<RepositoryId>,
    ) -> RpcResult<Vec<LinearTeam>>;

    /// The Jira projects the saved login for the resolved `issues.jira.site` can see, by name,
    /// for binding one to a repository with `issues.jira.project`. No site, no login, a refused
    /// login or Jira unreachable is `INVALID` with the reason. `projectId` resolves the site for
    /// a project instead, with the account's login. A read, so a phone may call it.
    #[method(name = "issues.jiraProjects", param_kind = map)]
    async fn issues_jira_projects(
        &self,
        repository_id: Option<RepositoryId>,
        project_id: Option<ProjectId>,
    ) -> RpcResult<Vec<JiraProject>>;

    /// The effective value of a key and where it came from: the repository's override, else that of
    /// the project it follows (the first by name that holds it), else the global one, else the
    /// default. Give `projectId` instead for a project's own view, and neither for the global one;
    /// both is `INVALID`.
    #[method(name = "settings.resolve", param_kind = map)]
    async fn settings_resolve(
        &self,
        key: SettingKey,
        repository_id: Option<RepositoryId>,
        project_id: Option<ProjectId>,
    ) -> RpcResult<ResolvedSetting>;

    /// Where a setting's value at `scope` comes from: its layers (repository, the project it
    /// follows, global, built-in default) with what each sets and which applies, the projects that
    /// hold the repository, and every project and repository with a value of its own. `setting` is
    /// `{"key": …}` or, for a worktree setting, `{"worktree": …}`. A project or repository that
    /// does not exist is `NOT_FOUND`. A read, so a phone may call it.
    #[method(name = "settings.inspect", param_kind = map)]
    async fn settings_inspect(
        &self,
        setting: ScopedSetting,
        scope: SettingsScope,
    ) -> RpcResult<SettingInspection>;

    /// Clear a setting in every project and repository that sets it, in one transaction, so all of
    /// them inherit again; the global value and every other setting stay. Returns how many were
    /// cleared. Local clients only, and never an agent.
    #[method(name = "settings.clearOverrides", param_kind = map)]
    async fn settings_clear_overrides(&self, setting: ScopedSetting) -> RpcResult<u32>;

    /// What worktree cleanup (OT plan 4ae66d2c) would do right now, never removing anything. `scope` is
    /// `global` (every repository, each with its effective settings), a project (the repositories
    /// that follow it) or one repository. One entry
    /// per managed worktree an enabled policy picks: `wouldRemove`, or `refused` with the guard's
    /// reason (uncommitted changes, an unsettled run, a running chat turn). A repository that does
    /// not exist is `NOT_FOUND`.
    #[method(name = "worktrees.cleanupPreview", param_kind = map)]
    async fn worktrees_cleanup_preview(
        &self,
        scope: SettingsScope,
    ) -> RpcResult<Vec<WorktreeCleanupEntry>>;

    /// Run one cleanup pass now, for `scope`, and return what it did: `removed` or `refused`
    /// entries, or `wouldRemove` ones where the repository's dry run is on. Every decision is
    /// also recorded as a `worktree.*` event. Same errors as `worktrees.cleanupPreview`.
    #[method(name = "worktrees.cleanupNow", param_kind = map)]
    async fn worktrees_cleanup_now(
        &self,
        scope: SettingsScope,
    ) -> RpcResult<Vec<WorktreeCleanupEntry>>;

    /// The recorded cleanup decisions (`worktree.removed`, `worktree.refused`, `worktree.wouldRemove`),
    /// newest first, for `scope`: `global` is every repository's, a project's is that of the
    /// repositories that follow it now, a repository scope is that repository's. A page's `next` is the cursor to pass back as `after`. `limit` defaults to
    /// [`CLEANUP_LOG_DEFAULT`] and is clamped to `1..=`[`CLEANUP_LOG_MAX`]. A repository that does
    /// not exist is `NOT_FOUND`.
    #[method(name = "worktrees.cleanupLog", param_kind = map)]
    async fn worktrees_cleanup_log(
        &self,
        scope: SettingsScope,
        after: Option<Cursor>,
        limit: Option<u32>,
    ) -> RpcResult<Page<WorktreeCleanupEvent>>;

    /// The built-in MCP server catalog (OT plan c95247a4), sorted by key, each preset with the
    /// runtimes this machine lacks ("needs uv").
    #[method(name = "mcp.catalog")]
    async fn mcp_catalog(&self) -> RpcResult<Vec<McpCatalogEntry>>;

    /// Every MCP server instance, the built-in one first and then by name, with where each is
    /// enabled. Secrets appear only as masked hints.
    #[method(name = "mcp.list")]
    async fn mcp_list(&self) -> RpcResult<Vec<McpInstanceState>>;

    /// Add an instance from a preset (its template unless `transport` is given; named after the
    /// preset unless `name` is) or as a custom stdio or HTTP server. Its secret fields start
    /// empty: save each with `mcp.setSecret`. A taken name, a name that is not a slug or a bad
    /// URL is `INVALID`. Local clients only; records a change event.
    #[method(name = "mcp.add", param_kind = map)]
    async fn mcp_add(&self, instance: NewMcpInstance) -> RpcResult<McpInstanceState>;

    /// Rename an instance, replace its transport or narrow its allowed tools. A secret field the
    /// new transport keeps keeps its saved value; one it drops is deleted from the Keychain. The
    /// built-in instance takes only `allowedTools`. Local clients only; records a change event.
    #[method(name = "mcp.update", param_kind = map)]
    async fn mcp_update(
        &self,
        instance: McpInstanceRef,
        patch: McpInstancePatch,
    ) -> RpcResult<McpInstanceState>;

    /// Save a secret field's value in the daemon's secret store (the macOS Keychain); only its
    /// masked hint is kept in the database and returned. Write-only: no method reads a value back.
    /// `INVALID` where the platform has no secure store (Linux), for an empty value, or for a field
    /// that is not a secret of the instance. Local clients only; records a change event.
    #[method(name = "mcp.setSecret", param_kind = map)]
    async fn mcp_set_secret(
        &self,
        instance: McpInstanceRef,
        field: McpField,
        value: String,
    ) -> RpcResult<McpSecretSaved>;

    /// Remove an instance, its enablements and its saved secrets. The built-in instance is
    /// `INVALID`: disable it instead. Local clients only; records a change event.
    #[method(name = "mcp.remove", param_kind = map)]
    async fn mcp_remove(&self, instance: McpInstanceRef) -> RpcResult<()>;

    /// Turn an instance on or off globally or for one repository. For a repository, `enabled:
    /// null` clears its override so it follows the global setting again. Local clients only;
    /// records a change event.
    #[method(name = "mcp.setEnabled", param_kind = map)]
    async fn mcp_set_enabled(
        &self,
        instance: McpInstanceRef,
        scope: McpScope,
        enabled: Option<bool>,
    ) -> RpcResult<McpInstanceState>;

    /// Run an instance with its own transport for one repository (OT plan 01a23a7f), or with
    /// `transport: null` go back to the instance's. Resolution stays global → repository:
    /// whether a run gets the server is decided as before, then this transport is how it runs.
    /// Of the same kind as the server's, only its command and arguments, or its URL, are the
    /// repository's: a run takes the
    /// environment or headers from the server as they are then, so later changes reach it, and an
    /// override an OAuth server can no longer use is ignored.
    /// It may keep the instance's secret fields (their saved values are used) but add none; use a
    /// `${NAME}` reference instead. The built-in server and a change of an OAuth server to stdio
    /// are `INVALID`. Local clients only; records a change event.
    #[method(name = "mcp.setRepositoryTransport", param_kind = map)]
    async fn mcp_set_repository_transport(
        &self,
        instance: McpInstanceRef,
        repository_id: RepositoryId,
        transport: Option<McpTransport>,
    ) -> RpcResult<McpInstanceState>;

    /// Start an OAuth sign-in for an OAuth instance (OT plan c95247a4): discover the server's
    /// authorization server, register a client when it offers dynamic registration (else use the
    /// one set with `mcp.oauthClient`), listen on a random 127.0.0.1 port, and return the URL to
    /// open in a browser. The daemon finishes the sign-in itself when the browser comes back
    /// (within 10 minutes), saves the tokens in its secret store and records a change event; the
    /// instance's `auth.status` becomes `connected`. Starting again replaces a pending sign-in.
    /// `INVALID` for a static instance, one that needs its own client first, or a server without
    /// OAuth metadata. Local clients only (a phone cannot sign in, ADR-16).
    #[method(name = "mcp.oauthStart", param_kind = map)]
    async fn mcp_oauth_start(&self, instance: McpInstanceRef) -> RpcResult<McpOAuthStarted>;

    /// Set (or with `clientId: null`, clear) the OAuth client the user registered with the
    /// provider, for a server without dynamic registration. `clientSecret` is saved in the secret
    /// store; only its masked hint is kept. Changing the client signs the instance out. Local
    /// clients only; records a change event.
    #[method(name = "mcp.oauthClient", param_kind = map)]
    async fn mcp_oauth_client(
        &self,
        instance: McpInstanceRef,
        client_id: Option<String>,
        client_secret: Option<String>,
    ) -> RpcResult<McpInstanceState>;

    /// Forget an OAuth instance's tokens: it is signed out until the next sign-in. Local clients
    /// only; records a change event.
    #[method(name = "mcp.oauthSignOut", param_kind = map)]
    async fn mcp_oauth_sign_out(&self, instance: McpInstanceRef) -> RpcResult<McpInstanceState>;

    /// The servers a run would get: for the checkout at `path` (its repository's set; an
    /// unregistered folder gets the global set), or for `repositoryId`, or with neither the global
    /// set. An enabled server that cannot be set up (no secret saved, a runtime missing) is in
    /// `skipped` with why, never an error.
    #[method(name = "mcp.resolve", param_kind = map)]
    async fn mcp_resolve(
        &self,
        path: Option<String>,
        repository_id: Option<RepositoryId>,
    ) -> RpcResult<McpResolved>;

    /// The MCP config files in a repository's primary checkout (`.mcp.json`, `.cursor/mcp.json`,
    /// `.vscode/mcp.json`; OT plan 01a23052) and the servers in them that can be imported. Each
    /// candidate names an existing instance with its name or its command or URL; each file says
    /// whether it changed since it was last imported. A literal secret appears only as its masked
    /// hint. `INVALID` for a repository with no primary checkout. Local clients only.
    #[method(name = "mcp.importScan", param_kind = map)]
    async fn mcp_import_scan(&self, repository_id: RepositoryId) -> RpcResult<McpImportScan>;

    /// Import the picked servers from a repository's MCP config files as custom instances, each
    /// enabled for that repository only (never globally). A literal secret is moved into the
    /// secret store and kept only as its masked hint; a `${VAR}` reference is kept, and a run
    /// passes the variable through from the daemon's environment. A name already taken gets a
    /// `-2`, `-3`… suffix, unless the pick names one, which must be free. Records the import, so a
    /// later scan flags a changed file. Local clients only; records a change event.
    #[method(name = "mcp.import", param_kind = map)]
    async fn mcp_import(
        &self,
        repository_id: RepositoryId,
        picks: Vec<McpImportPick>,
    ) -> RpcResult<Vec<McpImported>>;

    /// Instances that are copies of one another (OT plan 01a29ee7): the same command or URL, the
    /// same env or headers, and equal secret values read from the secret store, such as the
    /// `datadog`, `datadog-2` and `datadog-3` earlier imports left. Each set names the instance a
    /// merge keeps (the shortest name, the oldest on a tie) and the ones it removes. Copies that
    /// differ in anything are listed in `differing` and never merged. Reads only. Local clients
    /// only.
    #[method(name = "mcp.findDuplicates")]
    async fn mcp_find_duplicates(&self) -> RpcResult<McpDuplicates>;

    /// Merge every set `mcp.findDuplicates` finds, in one transaction: a repository's On
    /// override on any copy, and a global On, carry over to the kept instance; then the copies,
    /// their overrides, their import records' names and their secrets are removed (the secrets
    /// only after the transaction commits). Returns what was merged. Nothing merges by itself.
    /// Local clients only; records a change event.
    #[method(name = "mcp.mergeDuplicates")]
    async fn mcp_merge_duplicates(&self) -> RpcResult<McpDuplicates>;

    /// Every skill someone hid or showed (OT plan 01a23a7f), by name, with whether it is hidden
    /// globally and the repositories that override that. A skill not listed is shown everywhere.
    #[method(name = "skills.list")]
    async fn skills_list(&self) -> RpcResult<Vec<SkillVisibility>>;

    /// Every skill on this Mac, by name, called or not: what `repository.skills` finds for each
    /// repository that is not archived, in one list. Copies of a skill (the same name in several
    /// repositories, the home or a plugin) are one entry, with how their files differ and
    /// whether Settings hides it. A folder reached through two symlinks in one repository is one
    /// copy. Scans the disk on each call; a missing folder is skipped. Read-only.
    #[method(name = "skills.catalog")]
    async fn skills_catalog(&self) -> RpcResult<SkillCatalog>;

    /// One file (`SKILL.md` unless named) compared between two copies of a skill, as the change
    /// from `from` to `to`. Both are the `path` of a copy `skills.catalog` lists under `name`, else
    /// `NOT_FOUND`; so is a file neither has. A file outside the skill's folder is `INVALID`.
    /// Read-only.
    #[method(name = "skills.compareCopies", param_kind = map)]
    async fn skills_compare_copies(
        &self,
        name: String,
        from: String,
        to: String,
        file: Option<String>,
    ) -> RpcResult<SkillFileComparison>;

    /// The skills a chat's agent can run as `/` commands: the `SKILL.md` frontmatter (`name`,
    /// `description`) of every skill in the folders `driver` loads, first in each of
    /// `checkout_ids` (in order), then under the user's home (and, for `claude`, its enabled
    /// plugins as `plugin:skill`). A slug found twice keeps the first, so a checkout's skill wins
    /// over the home's. Sorted by slug; a name with whitespace is left out, since it cannot be
    /// typed after `/`. Which folders each driver reads is listed in `crates/service/src/skills.rs`.
    /// An unknown checkout is `NOT_FOUND`, an unknown driver `INVALID`; a missing folder is
    /// skipped. Read-only.
    #[method(name = "skills.available", param_kind = map)]
    async fn skills_available(
        &self,
        checkout_ids: Vec<CheckoutId>,
        driver: String,
    ) -> RpcResult<Vec<SkillEntry>>;

    /// The `/` commands `driver`'s CLI last reported in the first of `checkout_ids`, built in and
    /// custom, else in another checkout of its repository: its own names and descriptions, in
    /// its order. Empty for an agent that reports none, for one that has not run there yet, and
    /// without a checkout. Read-only.
    #[method(name = "commands.available", param_kind = map)]
    async fn commands_available(
        &self,
        checkout_ids: Vec<CheckoutId>,
        driver: String,
    ) -> RpcResult<Vec<crate::domain::AgentCommand>>;

    /// The body of a skill's SKILL.md, without its frontmatter: the skill `slug` that
    /// `skills.available` lists for the same checkouts and driver. `NotFound` for any other.
    #[method(name = "skills.read", param_kind = map)]
    async fn skills_read(
        &self,
        checkout_ids: Vec<CheckoutId>,
        driver: String,
        slug: String,
    ) -> RpcResult<String>;

    /// Hide or show a skill for a scope, and return every skill's visibility. Globally, `hidden:
    /// true` hides it from every run and `false` or `null` shows it again. For a repository,
    /// `hidden` overrides the global setting there (hiding a skill, or showing one hidden
    /// globally) and `null` clears the override. A run hides a skill with its driver's own switch
    /// (Claude Code's `--disallowedTools Skill(<name>)`) and records it in `run.skills` with why.
    /// A name that is not a skill name is `INVALID`. Local clients only; records a change event.
    #[method(name = "skills.setHidden", param_kind = map)]
    async fn skills_set_hidden(
        &self,
        name: SkillName,
        scope: SkillScope,
        hidden: Option<bool>,
    ) -> RpcResult<Vec<SkillVisibility>>;

    /// The MCP servers a run was given, and the enabled ones it was left without (with why).
    #[method(name = "run.mcpServers", param_kind = map)]
    async fn run_mcp_servers(&self, id: RunId) -> RpcResult<Vec<RunMcpServer>>;

    /// Project, repository and settings changes: a client refreshes the entity named.
    ///
    /// With `since` (the `eventId` of the last event the client saw) every later change is
    /// replayed first, in order, then the stream goes live with nothing repeated or skipped.
    /// Without it the stream starts from now. Event ids share one log with `task.statusChanged`.
    #[subscription(
        name = "entity.subscribeChanges" => "entity.changed",
        unsubscribe = "entity.unsubscribeChanges",
        item = EntityChanged,
        param_kind = map
    )]
    async fn entity_subscribe_changes(&self, since: Option<i64>) -> SubscriptionResult;

    /// Every automation that is not deleted, newest first, each with its timing in words and its
    /// newest run.
    #[method(name = "automation.list")]
    async fn automation_list(&self) -> RpcResult<Vec<AutomationListItem>>;

    /// An automation, soft-deleted or not; null when there is none.
    #[method(name = "automation.get", param_kind = map)]
    async fn automation_get(&self, id: AutomationId) -> RpcResult<Option<AutomationListItem>>;

    /// Create an automation (enabled unless `enabled` is false). Checked whole before it is saved
    /// (plan 9be2c046, D13); a wrong field is an [`ApiError::Field`] naming it.
    ///
    /// On a connection that identified itself as an agent (`ot-mcp`) the automation is
    /// `createdVia: mcp`, disabled and `approvalState: pending` whatever the request says; it needs
    /// an `idempotencyKey`, may not have full access, and is counted against a cap.
    #[method(name = "automation.create", param_kind = map)]
    async fn automation_create(&self, automation: NewAutomation) -> RpcResult<AutomationListItem>;

    /// Replace an automation's editable fields, checked as on create. Its next fire is recomputed
    /// from now.
    #[method(name = "automation.update", param_kind = map)]
    async fn automation_update(
        &self,
        id: AutomationId,
        automation: AutomationDraft,
    ) -> RpcResult<AutomationListItem>;

    /// Add one command, in OT's format (`git diff` or `git diff *`), to an automation's
    /// `allowedCommands`: "Allow on every run of <automation>" on an automation run's permission card
    /// (plan 01a2804e). Only the list changes: the automation's timing, `enabled` and
    /// `approvalState` stay as they are, since this is the person's own write. A command already
    /// on the list changes nothing. A full list is a [`Conflict::AllowedCommandsFull`]; a command
    /// the format refuses, or one the automation's driver cannot express, is an [`ApiError::Field`]
    /// on `allowedCommands`; a deleted automation is not found. Refused to an agent.
    #[method(name = "automation.addAllowedCommand", param_kind = map)]
    async fn automation_add_allowed_command(
        &self,
        id: AutomationId,
        command: String,
    ) -> RpcResult<AutomationListItem>;

    /// Copy an automation as a new, disabled one named `<name> (copy)`.
    #[method(name = "automation.duplicate", param_kind = map)]
    async fn automation_duplicate(&self, id: AutomationId) -> RpcResult<AutomationListItem>;

    /// Enable or disable an automation. Enabling checks it again (a checkout or branch may be gone).
    #[method(name = "automation.setEnabled", param_kind = map)]
    async fn automation_set_enabled(
        &self,
        id: AutomationId,
        enabled: bool,
    ) -> RpcResult<AutomationListItem>;

    /// Approve an automation an agent made (`approvalState: pending`): it is enabled and fires from
    /// now on. Refused on a connection that identified itself as an agent (`ot-mcp`), which has
    /// no way to approve its own automations; approving one already approved changes nothing.
    #[method(name = "automation.approve", param_kind = map)]
    async fn automation_approve(&self, id: AutomationId) -> RpcResult<AutomationListItem>;

    /// Soft-delete an automation: it stops firing and leaves the list; its runs and chats stay.
    #[method(name = "automation.delete", param_kind = map)]
    async fn automation_delete(&self, id: AutomationId) -> RpcResult<AutomationListItem>;

    /// Fire an automation now (trigger `runNow`), whatever else is running, unless the automation queues
    /// (`overlap` is `queue` or `parallel`): then it waits its turn as any fire does, and is refused
    /// when the queue is full. A `chat` automation whose
    /// chat is running a turn queues behind it. The automation's clock is left alone.
    ///
    /// One that new issues or pull requests start needs `item`, the key of the one to run on (`42`,
    /// `ENG-42`), whatever its state, author and labels: that item still gets its one automatic run.
    /// Any other automation refuses an `item`.
    #[method(name = "automation.runNow", param_kind = map)]
    async fn automation_run_now(
        &self,
        id: AutomationId,
        item: Option<String>,
    ) -> RpcResult<AutomationRunStarted>;

    /// Stop a run: a running turn is flagged and the runner kills the agent; a queued one is
    /// removed; a command's whole process group is stopped, and the run settles once it has gone. A run that has settled is returned as it is.
    #[method(name = "automation.cancelRun", param_kind = map)]
    async fn automation_cancel_run(&self, run_id: AutomationRunId) -> RpcResult<AutomationRun>;

    /// Run a command run that failed, timed out, was cancelled or was interrupted again (plan
    /// 735b50a9, C7): the same run, from the top, in the folder it started in, with its event file
    /// and the steps it finished. Its timeout counts anew. It waits its turn (`queuedReason`) while
    /// another run of its automation goes. Refused when the folder or a webhook's event file is gone,
    /// and after a changed step. Refused to an agent.
    #[method(name = "automation.resumeRun", param_kind = map)]
    async fn automation_resume_run(&self, run_id: AutomationRunId) -> RpcResult<AutomationRun>;

    /// Start such a run over: a new run of the automation's command as it is now, in the same folder
    /// and with the same event, with none of the steps. Refused as `automation.resumeRun` is, but
    /// not after a changed step.
    #[method(name = "automation.startRunOver", param_kind = map)]
    async fn automation_start_run_over(&self, run_id: AutomationRunId) -> RpcResult<AutomationRun>;

    /// One page of an automation's run history, or without `automationId` of every automation's,
    /// deleted ones included, newest first, each with its chat and turn ids. `subject` and `tag` leave
    /// only the runs about that and with exactly that tag (plan a499dbeb, A16). An issue's key that names no
    /// repository matches it in every one. Keyset
    /// paging as `chat.list`: pass a page's `next` as `after`. `limit` defaults to
    /// [`AUTOMATION_RUNS_DEFAULT`] and is clamped to `1..=`[`AUTOMATION_RUNS_MAX`].
    #[method(name = "automation.runs", param_kind = map)]
    async fn automation_runs(
        &self,
        automation_id: Option<AutomationId>,
        after: Option<Cursor>,
        limit: Option<u32>,
        subject: Option<RunSubjectName>,
        tag: Option<String>,
    ) -> RpcResult<Page<AutomationRun>>;

    /// Every tag a run has, each once, in alphabetical order.
    #[method(name = "automation.runTags")]
    async fn automation_run_tags(&self) -> RpcResult<Vec<String>>;

    /// The next five fire times of a timing and the timing in words, so the editor can show them
    /// before saving. An interval counts from now. A wrong `spec` or `timezone` is an
    /// [`ApiError::Field`].
    #[method(name = "automation.preview", param_kind = map)]
    async fn automation_preview(
        &self,
        spec: AutomationSpec,
        timezone: String,
    ) -> RpcResult<AutomationPreview>;

    /// What each of `commands`, entries in OT's format, grants on the driver named `driver`, in
    /// the same order (plan 01a2804e): the automation editor shows a widened form beside its entry
    /// and refuses one the driver cannot take. An unknown driver refuses every entry. It does not
    /// check the format itself; a save does.
    #[method(name = "automation.allowedCommandForms", param_kind = map)]
    async fn automation_allowed_command_forms(
        &self,
        driver: String,
        commands: Vec<String>,
    ) -> RpcResult<Vec<AllowedCommandGrant>>;

    /// The per-run worktrees automation runs made, newest run first, each with its automation, run,
    /// and whether it is dirty or has unpushed commits. `automationId` narrows to one automation. It
    /// asks git about each folder (no sizes: see `automation.worktreeSizes`).
    #[method(name = "automation.worktrees", param_kind = map)]
    async fn automation_worktrees(
        &self,
        automation_id: Option<AutomationId>,
    ) -> RpcResult<Vec<AutomationWorktree>>;

    /// The disk size of some of those worktrees, one entry per id, computed off the request
    /// thread with a capped walk (`capped` says it stopped early). An unknown id is left out.
    #[method(name = "automation.worktreeSizes", param_kind = map)]
    async fn automation_worktree_sizes(
        &self,
        checkout_ids: Vec<CheckoutId>,
    ) -> RpcResult<Vec<AutomationWorktreeSize>>;

    /// Remove the named per-run worktrees. Without `force` one with uncommitted or unpushed work
    /// is kept and reported in `kept`; with `force` (the user confirmed that very worktree) it is
    /// removed anyway. A worktree a run is working in is never removed. A removed worktree's
    /// branch is deleted only when it is merged or was never pushed and has nothing beyond its
    /// base; an unpushed or unmerged one stays.
    #[method(name = "automation.removeWorktrees", param_kind = map)]
    async fn automation_remove_worktrees(
        &self,
        checkout_ids: Vec<CheckoutId>,
        force: bool,
    ) -> RpcResult<WorktreeRemoval>;

    /// Remove every clean worktree (one automation's with `automationId`), never touching one with
    /// uncommitted or unpushed work. Takes no `force`.
    #[method(name = "automation.removeCleanWorktrees", param_kind = map)]
    async fn automation_remove_clean_worktrees(
        &self,
        automation_id: Option<AutomationId>,
    ) -> RpcResult<WorktreeRemoval>;

    /// Delete `automation/...` (and older `schedule/...`) branches left behind in every repository whose worktree is gone:
    /// only those merged into their base, or never pushed with no commits beyond it.
    #[method(name = "automation.pruneBranches")]
    async fn automation_prune_branches(&self) -> RpcResult<Vec<PrunedBranch>>;

    /// Follow the automations list: a [`AutomationListChanged`] each time an automation is created,
    /// edited, enabled, disabled, deleted, fires (its next fire moves), or one of its runs starts
    /// or settles. With `since` (the `eventId` of the last one seen) every later change is
    /// replayed first; without it the stream starts from now: list first, then subscribe.
    #[subscription(
        name = "automation.subscribeList" => "automation.listChanged",
        unsubscribe = "automation.unsubscribeList",
        item = AutomationListChanged,
        param_kind = map
    )]
    async fn automation_subscribe_list(&self, since: Option<i64>) -> SubscriptionResult;

    /// Create a webhook automation (plan 01a2a1b8): `automation.draft.spec` must be `{"kind":"webhook"}`
    /// and `webhook` its filters, dedupe, coalescing and rate caps (W9). Checked whole first. The
    /// reply carries the URL and HMAC secret, the only time the secret is ever returned. Local
    /// clients only; an agent can never make one (W8).
    #[method(name = "automation.createWebhook", param_kind = map)]
    async fn automation_create_webhook(
        &self,
        automation: NewAutomation,
        webhook: WebhookConfig,
    ) -> RpcResult<WebhookCreated>;

    /// Replace a webhook automation's editable fields and its [`WebhookConfig`], checked as on
    /// create. Its URL and secret stay as they are. The timing cannot change kind: a clock
    /// automation does not become a webhook one or the reverse. Local clients only.
    #[method(name = "automation.updateWebhook", param_kind = map)]
    async fn automation_update_webhook(
        &self,
        id: AutomationId,
        automation: AutomationDraft,
        webhook: WebhookConfig,
    ) -> RpcResult<AutomationListItem>;

    /// A webhook automation's settings and relay, never its secret or token. Null when the automation
    /// has no webhook endpoint. Local clients only.
    #[method(name = "automation.webhook", param_kind = map)]
    async fn automation_webhook(&self, id: AutomationId) -> RpcResult<Option<WebhookInfo>>;

    /// Give a webhook automation a new URL token. The old URL stops accepting at once (it is revoked
    /// at the relay, and `otd` refuses it meanwhile); the reply carries the new URL. Local
    /// clients only.
    #[method(name = "automation.rotateWebhookToken", param_kind = map)]
    async fn automation_rotate_webhook_token(&self, id: AutomationId) -> RpcResult<WebhookRotated>;

    /// Give a webhook automation a new HMAC secret. The old secret fails at once; the reply carries
    /// the new one, shown this once. Local clients only.
    #[method(name = "automation.rotateWebhookSecret", param_kind = map)]
    async fn automation_rotate_webhook_secret(&self, id: AutomationId)
    -> RpcResult<WebhookRotated>;

    /// One page of a webhook automation's deliveries, newest first: at most the last 200 within 7
    /// days (W10), headers with secrets redacted, payload, rendered prompt (none for a command: see
    /// `runsCommand`) and run. Keyset paging as `automation.runs`. Local clients only.
    #[method(name = "automation.deliveries", param_kind = map)]
    async fn automation_deliveries(
        &self,
        automation_id: AutomationId,
        after: Option<Cursor>,
        limit: Option<u32>,
    ) -> RpcResult<Page<WebhookDelivery>>;

    /// Render a sample request through a webhook automation's filters and template without firing
    /// anything or recording a delivery. `payload` is the JSON body as text; `headers` are
    /// `[name, value]` pairs. Local clients only.
    #[method(name = "automation.testDelivery", param_kind = map)]
    async fn automation_test_delivery(
        &self,
        automation_id: AutomationId,
        headers: Vec<(String, String)>,
        payload: String,
    ) -> RpcResult<WebhookTestResult>;

    /// Render the prompt of an automation that new issues or pull requests start for `item`, the key
    /// of one the user picked (`42`, `ENG-42`), whatever its state, author and labels. Starts and
    /// records nothing. Local clients only.
    #[method(name = "automation.testItem", param_kind = map)]
    async fn automation_test_item(
        &self,
        id: AutomationId,
        item: String,
    ) -> RpcResult<ItemTestResult>;

    /// What an automation that `trigger` (`issue` or `pullRequest`) starts would watch in the
    /// repository: the service, the account signed in to it and the labels to pick from. A
    /// repository whose service cannot be asked at all is `INVALID` with what to do. Local clients
    /// only.
    #[method(name = "automation.itemSource", param_kind = map)]
    async fn automation_item_source(
        &self,
        repository_id: RepositoryId,
        trigger: domain::AutomationRunTrigger,
    ) -> RpcResult<ItemSourceInfo>;

    /// Fire a webhook automation from this machine (`ot automation fire`, W11): the same templating
    /// as a delivery (for a command, the same event file), trigger `webhook`, no signature (the
    /// local API is already authenticated),
    /// no filters, dedupe or rate caps. `payload` is the JSON body as text; without it the body
    /// is `{}`. Refused to an agent.
    #[method(name = "automation.fireWebhook", param_kind = map)]
    async fn automation_fire_webhook(
        &self,
        id: AutomationId,
        payload: Option<String>,
    ) -> RpcResult<AutomationRunStarted>;

    /// `ot step` is about to run a step of a command run (plan 735b50a9). A step the run has already
    /// finished comes back as `finished` with what it printed. When it finished with another
    /// command the whole run is stopped and settles `FAILED` (C15). Refused while the same name is
    /// still running, and when the run is not running here. Local clients only.
    #[method(name = "commandRuns.startStep", param_kind = map)]
    async fn command_runs_start_step(&self, step: CommandStepCall) -> RpcResult<CommandStepStart>;

    /// The step `commandRuns.startStep` answered `run` to has ended: a finished one is saved, a
    /// failed one only recorded. Local clients only.
    #[method(name = "commandRuns.endStep", param_kind = map)]
    async fn command_runs_end_step(
        &self,
        step: CommandStepCall,
        end: CommandStepEnd,
    ) -> RpcResult<()>;

    /// `ot ask`: ask a person a question in a command run (plan 735b50a9, C12), or go on waiting for
    /// its answer. The first call records it and fixes its deadline; the run is `WAITING`, its
    /// timeout paused, while any question is open. The call is held for some seconds and answers
    /// `open` when there is still no answer: call again, also after `otd` restarted. The same name
    /// with other choices stops the run (C15). Local clients only.
    #[method(name = "commandRuns.ask", param_kind = map)]
    async fn command_runs_ask(&self, ask: CommandAsk) -> RpcResult<CommandAskState>;

    /// `ot run subject`: say what a running command run is about (plan a499dbeb, A15), in place of what it
    /// was about. An issue's key alone is one of the automation's repository. A key that cannot be read
    /// is refused; an issue's or pull request's URL then counts without its title. Local clients only.
    #[method(name = "commandRuns.setSubject", param_kind = map)]
    async fn command_runs_set_subject(
        &self,
        run_id: AutomationRunId,
        subject: RunSubjectName,
    ) -> RpcResult<AutomationRun>;

    /// `ot run tag`: add `tags` to a running command run, or take them off it. Past
    /// [`MAX_RUN_TAGS`](domain::MAX_RUN_TAGS), its automation's fixed ones included, none is added.
    /// Local clients only.
    #[method(name = "commandRuns.tag", param_kind = map)]
    async fn command_runs_tag(
        &self,
        run_id: AutomationRunId,
        tags: Vec<String>,
        remove: bool,
    ) -> RpcResult<AutomationRun>;

    /// `ot state get`: the value an automation's scripts saved under `key` (plan 01a2cfe3, B4), null when
    /// there is none. Refused to an agent.
    #[method(name = "automation.state.get", param_kind = map)]
    async fn automation_state_get(
        &self,
        of: AutomationStateOf,
        key: String,
    ) -> RpcResult<Option<SavedValue>>;

    /// What an automation's scripts saved, by key and without the values. `automation.subscribeList`
    /// tells of its automation when it changes. Refused to an agent.
    #[method(name = "automation.state.list", param_kind = map)]
    async fn automation_state_list(
        &self,
        of: AutomationStateOf,
    ) -> RpcResult<Vec<AutomationStateEntry>>;

    /// `ot state set`: save `value` under `key`, in place of what was there. Refused past
    /// [`MAX_STATE_KEYS`](domain::MAX_STATE_KEYS) keys or
    /// [`MAX_STATE_VALUE_BYTES`](domain::MAX_STATE_VALUE_BYTES), and for a key that may not be one;
    /// then nothing changes. Kept unencrypted until the automation is deleted. Local clients only.
    #[method(name = "automation.state.set", param_kind = map)]
    async fn automation_state_set(
        &self,
        of: AutomationStateOf,
        key: String,
        value: SavedValue,
    ) -> RpcResult<()>;

    /// `ot state delete`: forget one key. One that is not there is no error. Local clients only.
    #[method(name = "automation.state.delete", param_kind = map)]
    async fn automation_state_delete(&self, of: AutomationStateOf, key: String) -> RpcResult<()>;

    /// Forget everything an automation's scripts saved. Local clients only.
    #[method(name = "automation.state.clear", param_kind = map)]
    async fn automation_state_clear(&self, id: AutomationId) -> RpcResult<()>;

    /// The chats a command run's script started, and those their agents delegated, oldest first
    /// (plan 735b50a9, C11). `chat.list` leaves them out unless they need the user.
    #[method(name = "commandRuns.chats", param_kind = map)]
    async fn command_runs_chats(&self, run_id: AutomationRunId) -> RpcResult<Vec<ChatListItem>>;

    /// One command run with its steps, questions and threads. `NOT_FOUND` for a prompt's run. Read it
    /// again when `automation.subscribeList` tells of its automation: every step, question and
    /// status change does. Refused to an agent, as is all of what a run printed.
    #[method(name = "commandRuns.get", param_kind = map)]
    async fn command_runs_get(&self, run_id: AutomationRunId) -> RpcResult<CommandRunDetail>;

    /// What a finished step printed on stdout, its first MiB. `NOT_FOUND` when the run has finished
    /// no step of that name, or its output was deleted.
    #[method(name = "commandRuns.stepOutput", param_kind = map)]
    async fn command_runs_step_output(
        &self,
        run_id: AutomationRunId,
        name: String,
    ) -> RpcResult<CommandStepOutput>;

    /// What started a command run: the JSON its command reads from `OT_EVENT_FILE`, the first
    /// [`COMMAND_EVENT_MAX`] bytes of it. Refused to an agent.
    #[method(name = "commandRuns.event", param_kind = map)]
    async fn command_runs_event(&self, run_id: AutomationRunId) -> RpcResult<CommandRunEvent>;

    /// One page of a command run's log, from its end backwards: pass a page's `start` as `before`
    /// for the one before it. `limit` is in bytes, defaults to [`COMMAND_LOG_PAGE_DEFAULT`] and is
    /// clamped to `1..=`[`COMMAND_LOG_PAGE_MAX`]. Empty before the run starts and once its log was
    /// deleted (`run.command.cleanedAt`).
    #[method(name = "commandRuns.log", param_kind = map)]
    async fn command_runs_log(
        &self,
        run_id: AutomationRunId,
        before: Option<u64>,
        limit: Option<u32>,
    ) -> RpcResult<CommandLogPage>;

    /// Follow a command run's log from the offset `from` (a page's `end`), or from its last page:
    /// [`CommandLogEvent`]s until the run has ended. Any number of clients may, and a run that has
    /// not started yet can be followed already.
    #[subscription(
        name = "commandRuns.subscribeLog" => "commandRuns.logEvent",
        unsubscribe = "commandRuns.unsubscribeLog",
        item = CommandLogEvent,
        param_kind = map
    )]
    async fn command_runs_subscribe_log(
        &self,
        run_id: AutomationRunId,
        from: Option<u64>,
    ) -> SubscriptionResult;

    /// The questions that wait for a person, longest waiting first.
    #[method(name = "commandRuns.openQuestions")]
    async fn command_runs_open_questions(&self) -> RpcResult<Vec<OpenCommandQuestion>>;

    /// Answer a run's question `name` with one of its choices. The first answer wins: a later one is
    /// refused, saying what the first was, as is one after the deadline or once the run has ended.
    /// `answered_by` tells `ot` from the app for a local caller; a paired device's is always
    /// `phone`. Refused to an agent (C12).
    #[method(name = "commandRuns.answer", param_kind = map)]
    async fn command_runs_answer(
        &self,
        run_id: AutomationRunId,
        name: String,
        choice: String,
        note: Option<String>,
        answered_by: Option<AnsweredBy>,
    ) -> RpcResult<CommandQuestion>;

    /// Follow one webhook automation's deliveries: a [`WebhookDeliveriesChanged`] each time one is
    /// recorded or its run changes. `since` replays from the event log as `automation.subscribeList`.
    /// Local clients only.
    #[subscription(
        name = "automation.subscribeDeliveries" => "automation.deliveriesChanged",
        unsubscribe = "automation.unsubscribeDeliveries",
        item = WebhookDeliveriesChanged,
        param_kind = map
    )]
    async fn automation_subscribe_deliveries(
        &self,
        automation_id: AutomationId,
        since: Option<i64>,
    ) -> SubscriptionResult;

    /// A repository's actions in their order (`sortOrder`): the user's own, then those its
    /// `.openthrottle/project.json` shares, read now, less any that an own action of the same name
    /// replaces. Changes to the own ones, and to what the user decided about a shared one, arrive on
    /// `entity.subscribeChanges` as `projectActionsChanged`; an edit of the file does not.
    #[method(name = "actions.list", param_kind = map)]
    async fn actions_list(&self, repository_id: RepositoryId) -> RpcResult<Vec<ProjectAction>>;

    /// Candidate actions read on demand from the repository's primary checkout: one per root
    /// `package.json` script, in file order, run with the project's package manager. Every script
    /// is answered, saved or not. `NOT_FOUND` for an unknown repository; no primary checkout, no
    /// `package.json` or one over 1 MiB is an empty list.
    #[method(name = "actions.suggest", param_kind = map)]
    async fn actions_suggest(
        &self,
        repository_id: RepositoryId,
    ) -> RpcResult<Vec<ActionSuggestion>>;

    /// One action; `NOT_FOUND` for an unknown id.
    #[method(name = "actions.get", param_kind = map)]
    async fn actions_get(&self, id: ProjectActionId) -> RpcResult<ProjectAction>;

    /// Save an action at the end of its repository's list. A taken name or shortcut, or a
    /// repository already holding 50 actions, is `ACTION_REFUSED` (needs `terminal`).
    #[method(name = "actions.create", param_kind = map)]
    async fn actions_create(&self, action: NewProjectAction) -> RpcResult<ProjectAction>;

    /// Change an action; what the patch leaves out stays. A running terminal keeps the command it
    /// started with. A shared action is `ACTION_REFUSED`, here and in the next two: only the file
    /// changes it (needs `terminal`).
    #[method(name = "actions.update", param_kind = map)]
    async fn actions_update(
        &self,
        id: ProjectActionId,
        patch: ProjectActionPatch,
    ) -> RpcResult<ProjectAction>;

    /// Delete an action. Its terminals are left as they are (needs `terminal`).
    #[method(name = "actions.delete", param_kind = map)]
    async fn actions_delete(&self, id: ProjectActionId) -> RpcResult<()>;

    /// Put a repository's actions in the order of `ids`; ids left out follow in their old order.
    /// Answers the new list (needs `terminal`).
    #[method(name = "actions.reorder", param_kind = map)]
    async fn actions_reorder(
        &self,
        repository_id: RepositoryId,
        ids: Vec<ProjectActionId>,
    ) -> RpcResult<Vec<ProjectAction>>;

    /// Run an action in a checkout of its repository, in a terminal. While one is running for the
    /// same action and checkout that one is returned, and nothing starts; a finished one is
    /// replaced. `chat_id` is the thread it is run from, if any (`NOT_FOUND` for an unknown one): a
    /// `stopOnSettle` action's terminal stops with that thread, and a page its command opens goes to
    /// that thread's Browser pane ([`Self::terminals_open_url`]). A shared action is read from the file again and is `ACTION_REFUSED`
    /// ([`Conflict::SharedActionNotApproved`]) unless approved as it is now (needs `terminal`). With
    /// `openPreview`, a [`TerminalEvent::Preview`] says once its preview URL answers.
    #[method(name = "actions.run", param_kind = map)]
    async fn actions_run(
        &self,
        action_id: ProjectActionId,
        checkout_id: CheckoutId,
        chat_id: Option<ChatId>,
    ) -> RpcResult<TerminalSummary>;

    /// A repository's shared config, its `.openthrottle/project.json`, as the primary checkout has it
    /// now, with a warning for each value that could not be used. Empty without a file; `NOT_FOUND`
    /// for an unknown repository.
    #[method(name = "projectConfig.get", param_kind = map)]
    async fn project_config_get(&self, repository_id: RepositoryId) -> RpcResult<ProjectConfig>;

    /// Approve the shared action `name` (its case does not count) as the file has it now, so that it
    /// may run until something other than its name changes. `hash` is the one the user was shown
    /// ([`SharedActionInfo::hash`](ot_domain::SharedActionInfo::hash)): when the file has moved on
    /// it is refused as `INVALID_PARAMS` and nothing is approved. Answers `actions.list`, as do the
    /// next three. Local clients only.
    #[method(name = "actions.approveShared", param_kind = map)]
    async fn actions_approve_shared(
        &self,
        repository_id: RepositoryId,
        name: String,
        hash: String,
    ) -> RpcResult<Vec<ProjectAction>>;

    /// Withdraw the approval of a shared action, also of one that is no longer in the file. A
    /// terminal running it goes on. Local clients only.
    #[method(name = "actions.revokeShared", param_kind = map)]
    async fn actions_revoke_shared(
        &self,
        repository_id: RepositoryId,
        name: String,
    ) -> RpcResult<Vec<ProjectAction>>;

    /// Hide a shared action, or show it again; it stays listed, marked hidden. Local clients only.
    #[method(name = "actions.setSharedHidden", param_kind = map)]
    async fn actions_set_shared_hidden(
        &self,
        repository_id: RepositoryId,
        name: String,
        hidden: bool,
    ) -> RpcResult<Vec<ProjectAction>>;

    /// Give a shared action a personal shortcut, or take it away with null. One that another action
    /// of the repository has is `ACTION_REFUSED`. Local clients only.
    #[method(name = "actions.setSharedShortcut", param_kind = map)]
    async fn actions_set_shared_shortcut(
        &self,
        repository_id: RepositoryId,
        name: String,
        shortcut: Option<ActionShortcut>,
    ) -> RpcResult<Vec<ProjectAction>>;

    /// Open the user's login shell in a new terminal: in the checkout's folder, or the home folder
    /// without one. `chat_id` is the thread it is opened from, if any (`NOT_FOUND` for an unknown
    /// one), where a page its commands open goes ([`Self::terminals_open_url`]). Always a new
    /// terminal. A shell that exits with status 0 is dismissed; one that
    /// fails stays listed. Refused while [`MAX_RUNNING_SHELLS`] shells run (needs `terminal`).
    #[method(name = "terminals.open", param_kind = map)]
    async fn terminals_open(
        &self,
        checkout_id: Option<CheckoutId>,
        chat_id: Option<ChatId>,
    ) -> RpcResult<TerminalSummary>;

    /// Every terminal, running and finished, in start order.
    #[method(name = "terminals.list")]
    async fn terminals_list(&self) -> RpcResult<Vec<TerminalSummary>>;

    /// Run the terminal's action again in the same checkout, or a fresh shell in the same folder:
    /// a running terminal is stopped first, a finished one is replaced. Reads the action's command
    /// afresh; `NOT_FOUND` once the action or the checkout is gone (needs `terminal`).
    #[method(name = "terminals.restart", param_kind = map)]
    async fn terminals_restart(&self, terminal_id: TerminalId) -> RpcResult<TerminalSummary>;

    /// Follow a terminal's output: first a `snapshot`, then `data` chunks with none missed or
    /// repeated, then `exited` and the end of the stream. A finished terminal gets its snapshot and
    /// `exited`. A client that falls behind gets a fresh `snapshot`.
    ///
    /// The snapshot is the screen rendered as output (plan 01a2445b), except for a client that says
    /// it holds everything printed before offset `from` (a tab it followed before): while the
    /// daemon still keeps the raw bytes after `from`, it gets those instead, so it adds only what
    /// it missed and keeps what it drew.
    #[subscription(
        name = "terminals.subscribeOutput" => "terminals.output",
        unsubscribe = "terminals.unsubscribeOutput",
        item = TerminalOutput,
        param_kind = map
    )]
    async fn terminals_subscribe_output(
        &self,
        terminal_id: TerminalId,
        from: Option<u64>,
    ) -> SubscriptionResult;

    /// Send keystrokes or a paste to a running terminal (needs `terminal`).
    #[method(name = "terminals.input", param_kind = map)]
    async fn terminals_input(&self, terminal_id: TerminalId, data: Base64Bytes) -> RpcResult<()>;

    /// Clear a running terminal as ⌘K does in macOS Terminal (needs `terminal`): its scrollback
    /// and every row above the cursor's go, from the screen, `terminals.search` and
    /// `terminals.readScreen` alike, and each `terminals.output` subscriber gets the cleared screen
    /// as a `snapshot` with `replace`. A program on the alternate screen (vim, less) keeps it: the
    /// call succeeds and changes nothing. `INVALID` once the terminal has exited.
    #[method(name = "terminals.clear", param_kind = map)]
    async fn terminals_clear(&self, terminal_id: TerminalId) -> RpcResult<()>;

    /// Open a page for a command that runs in a terminal (plan 01a2bf4e; needs `terminal`): what the
    /// launcher `otd` names in the terminal's `BROWSER` calls. An http or https `url` becomes a new,
    /// selected tab of the thread the terminal was started from, and followers of
    /// `terminals.subscribe` get [`TerminalEvent::OpenedUrl`]. The answer is
    /// [`TerminalUrlTarget::Computer`], and nothing is opened, for any other address, a terminal with
    /// no thread (or whose thread takes no tabs any more), a profile whose browser cannot be used, or
    /// `terminal.openPagesIn` set to `computer`. `NOT_FOUND` for an unknown terminal.
    #[method(name = "terminals.openUrl", param_kind = map)]
    async fn terminals_open_url(
        &self,
        terminal_id: TerminalId,
        url: String,
    ) -> RpcResult<TerminalUrlTarget>;

    /// Search a terminal's scrollback and screen (a running or finished one) for the regex `query`.
    /// `caseSensitive` is exact: false matches any case, true only the case written. At most
    /// `maxMatches` (default and cap [`TERMINAL_SEARCH_MAX_MATCHES`]) come back, with `truncated`
    /// set when there were more. Lines count from the oldest kept line (see
    /// [`TerminalSearchMatch`]). An empty query finds nothing; a query that is not a valid regex is
    /// `INVALID`.
    #[method(name = "terminals.search", param_kind = map)]
    async fn terminals_search(
        &self,
        terminal_id: TerminalId,
        query: String,
        case_sensitive: bool,
        max_matches: Option<u32>,
    ) -> RpcResult<TerminalSearchResult>;

    /// A terminal's text as plain characters (a running or finished one): the visible rows, and
    /// with `scrollbackLines` the last that many lines of history above them, capped at the
    /// history kept and [`TERMINAL_READ_MAX_SCROLLBACK`]. No escape codes; see
    /// [`TerminalScreenText`] for wrapped lines, the cursor and `altScreen`. Read-only: it never
    /// changes the terminal, and agents may call it.
    #[method(name = "terminals.readScreen", param_kind = map)]
    async fn terminals_read_screen(
        &self,
        terminal_id: TerminalId,
        scrollback_lines: Option<u32>,
    ) -> RpcResult<TerminalScreenText>;

    /// Resize a running terminal's window (needs `terminal`).
    #[method(name = "terminals.resize", param_kind = map)]
    async fn terminals_resize(
        &self,
        terminal_id: TerminalId,
        rows: u16,
        cols: u16,
    ) -> RpcResult<()>;

    /// Stop a running terminal (SIGTERM, then SIGKILL after a grace) and keep it listed, now
    /// exited. Stopping a finished one changes nothing (needs `terminal`).
    #[method(name = "terminals.stop", param_kind = map)]
    async fn terminals_stop(&self, terminal_id: TerminalId) -> RpcResult<TerminalSummary>;

    /// Whether closing the terminal would kill a job the user started (needs `terminal`): a
    /// running shell with a foreground job other than itself, `tmux` and `screen` excepted. An
    /// action terminal or an exited one is never busy. A UI calls it before closing a shell and
    /// asks first when busy.
    #[method(name = "terminals.foreground", param_kind = map)]
    async fn terminals_foreground(&self, terminal_id: TerminalId) -> RpcResult<TerminalForeground>;

    /// Stop the terminal if it runs and remove it from the list (needs `terminal`).
    #[method(name = "terminals.dismiss", param_kind = map)]
    async fn terminals_dismiss(&self, terminal_id: TerminalId) -> RpcResult<()>;

    /// Follow the terminal list: a [`TerminalEvent`] when one starts, ends, is dismissed or flips busy.
    /// Starts from now: list first, then subscribe.
    #[subscription(
        name = "terminals.subscribe" => "terminals.event",
        unsubscribe = "terminals.unsubscribe",
        item = TerminalEvent,
    )]
    async fn terminals_subscribe(&self) -> SubscriptionResult;
}
