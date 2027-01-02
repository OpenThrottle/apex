//! The API methods.

use std::path::Path;

use jsonrpsee::PendingSubscriptionSink;
use jsonrpsee::core::{SubscriptionResult, async_trait};
use ot_api::OpenCommandQuestion;
use ot_api::SavedValue;
use ot_api::TriagePrepared;
use ot_api::domain::secret_file_reference;
use ot_api::domain::{
    AccessDefaults, ActionShortcut, Activity, AddedFolder, AgentClient, AgentClientId,
    AgentDefaults, AgentModels, AgentSessionEnd, AgentStatus, AgentTier, AgentUpdateResult,
    AgentsOff, ArtifactId, ArtifactKind, Attachment, AttachmentId, Automation, AutomationDraft,
    AutomationId, AutomationRun, AutomationRunId, AutomationRunStatus, AutomationRunTrigger,
    AutomationSpec, BrowserProfileId, BrowserSites, BrowserTabId, ChainId, ChainSettings, Chat,
    ChatAccess, ChatAgentEvent, ChatBulkAction, ChatBulkFailure, ChatBulkResult, ChatChild,
    ChatCounts, ChatGoal, ChatGroup, ChatGroupId, ChatId, ChatIssueLink, ChatListItem,
    ChatListView, ChatRule, ChatRuleId, ChatSecretFile, ChatSecretId, ChatSettledBy, ChatSort,
    ChatState, ChatSubject, ChatTurn, ChatTurnId, Checkout, CheckoutId, CheckoutKind, CloneEvent,
    CloneStart, CloneStatus, ContextCreator, ContextItem, ContextItemId, ContextItemPatch,
    ContextOverrideMode, CreatedRepository, DEFAULT_GOAL_TURNS, Destination, Device, DeviceId,
    DeviceScope, DeviceScopes, DiscoveryReport, DraftReviewComment, DraftReviewCommentId,
    DriverCapabilities, FiledFeedback, ForgeKind, GoalAction, HideReason, IdQuery, Issue,
    IssueComment, IssueCounts, IssueFilter, IssueLabel, IssueMilestone, IssuePriority,
    IssueStateReason, IssueSummary, IssueTrackerKind, IssueTransition, IssueType, IssueUser,
    JiraProject, JobId, LastActivity, LinearTeam, LinkedWork, Loop, LoopCommands,
    LoopCommandsSetting, LoopId, LoopListKind, LoopOverrides, MAX_GOAL_TURNS, MAX_TURN_ATTACHMENTS,
    McpField, McpScope, McpToolsets, McpTransport, MergeMethod, MessageKind, MessageStatus,
    NewArtifact, NewAutomation, NewChat, NewChatTurn, NewCheckout, NewContextItem,
    NewDraftReviewComment, NewFeedback, NewIssue, NewNote, NewPlan, NewProject, NewProjectAction,
    NewProjectRemote, NewRepository, NewTask, Note, NoteId, NotePatch, OutputChunk,
    PermissionAnswer, PermissionChoice, PermissionRequest, PermissionResolvedBy, Plan, PlanDraft,
    PlanId, PlanIssueLink, PlanMessage, PlanPatch, PlanRun, PlanSort, PlanTag, ProjectAction,
    ProjectActionId, ProjectActionPatch, ProjectConfig, ProjectFolder, ProjectFolderId,
    ProjectFolderKind, ProjectId, ProjectPatch, ProjectWorktreeDefaults, PublishedRepository,
    PullRequestCapabilities, PullRequestDetail, PullRequestFilesPage, PullRequestFilter,
    PullRequestSearch, PullRequestSort, PullRequestSortOrder, PullRequestStack, PullRequestViewId,
    PullRequestWrite, QuestionAnswers, QuestionAttachments, RemoteOwner, RemoteRepository,
    Repository, RepositoryId, RepositoryPatch, RepositoryPullRequest, RepositoryRule,
    RepositoryRuleId, RepositoryScopes, ResolvedCheckout, ResolvedLoopCommands, ResolvedSetting,
    ReviewGuide, ReviewVerdict, RuleSpec, RunId, RunMcpServer, RunSkill, RunStatus,
    SavedPullRequestView, ScopedSetting, SearchResults, SearchSource, SessionId, SettingInspection,
    SettingKey, SettingsScope, SkillCallEntry, SkillCallPath, SkillName, SkillScope,
    SkillUsageFilter, SkillUsageWindow, SkillVisibility, StackActionResult, Task, TaskDraft,
    TaskId, TaskOutcomeSummary, TaskPatch, ThreadModeDefaults, TurnEdit, TurnStatus, UnixMillis,
    UsageConsent, UsageConsentKind, UsageModelPricing, UsagePrice, UsageRange, UsageSource,
    UsageSourceId, ViewedFile, WhenBusy, WorkArtifact, WorkSession, WorkStatus, WorkspaceImport,
    WorktreeCommandKind, WorktreeCommands, WorktreeRequest, WorktreeSettingsPatch, activity_window,
    derive_title, describe_in_zone, prompt_length_refusal,
};
use ot_api::domain::{
    AnsweredBy, CommandQuestion, ResolvedWorktreeSettings, WebhookConfig, WebhookDelivery,
};
use ot_api::{
    AgentSessionChange, AgentWork, AllowedCommandGrant, ApiError, AttachmentData,
    AutomationGrantOffer, AutomationListChanged, AutomationListItem, AutomationPreview,
    AutomationRunStarted, AutomationStateEntry, AutomationStateOf, AutomationWorktree,
    AutomationWorktreeSize, Base64Bytes, BrowserAgentOwner, BrowserAgentTabReport,
    BrowserAgentTabs, BrowserEndpoint, BrowserFound, BrowserImportSites, BrowserImportSource,
    BrowserImported, BrowserInput, BrowserOpened, BrowserProfile, BrowserStatus, BrowserTab,
    BrowserTabs, BrowserViewport, CHILD_STARTED_EVENT, ChainDetail, ChainPlan, ChainSettingsPatch,
    Change, ChatAppCall, ChatAppResolution, ChatAppResource, ChatFindResult, ChatFindTurn,
    ChatSent, ChatSession, ChatStreamEvent, ChatTurnEvents, ChatTurnsPage, CheckoutFiles,
    ChildStarted, CommandAsk, CommandAskState, CommandLogPage, CommandRunDetail, CommandRunEvent,
    CommandStepCall, CommandStepEnd, CommandStepOutput, CommandStepStart, Conflict, ContextImage,
    ContextItemSummary, Cursor, DaemonInfo, DelegateTarget, DirectoryListing, Endpoints, FeedKind,
    FeedPage, FileSearchParams, FileSearchResult, ForgeCredentialStatus, ForgeCredentialUpdate,
    HostStats, IdMatch, IssueCredentialStatus, IssueCredentialUpdate, IssueList, IssuedAgentClient,
    IssuesStatus, KeepAwakeSetting, KeepAwakeSettingUpdate, LocalEndpointConfig,
    LocalEndpointState, LocalEndpointUpdate, LocalModelsTest, LoopChildren, LoopDelegated,
    LoopSettingsPatch, LoopStartOutcome, LoopStarted, LoopsOverview, McpCatalogEntry,
    McpDuplicates, McpImportPick, McpImportScan, McpImported, McpInstancePatch, McpInstanceRef,
    McpInstanceState, McpOAuthStarted, McpResolved, McpSecretSaved, ModelCacheInfo,
    ModelFetchEvent, ModelFetchStart, ModelStatus, NewAgentClient, NewBrowserProfile,
    NewChatSecret, NewMcpInstance, NewWorktree, NextTask, OnePasswordStatus, OnePasswordUpdate,
    OtApiServer, Page, PairedDevice, PairedDevices, PairingInvite, PathInfo, PathUpdate,
    Permission, PermissionStatus, PhoneAccess, PhoneAccessUpdate, PlanContext, PlanPage,
    PowerStatus, ProjectAvatar, ProjectSummary, PrunedBranch, PushConfirmation, RecordedVisual,
    RelayAccess, RelayUpdate, RepositoryActivity, RepositoryGrantOffer, RepositoryPullStatus,
    RepositorySkills, ResolvedItem, RetentionPreview, RpcResult, RunSettled, RunTarget,
    SKILL_USAGE_MAX_DAYS, ScreenshotData, SecretCheck, SessionActivity, SessionContext,
    SessionCost, SessionImportProgress, SessionImportRequest, SessionImportScan, SessionSettings,
    SessionTarget, SessionToolCall, SettingEntry, SettingsOverrides, SkillCatalog,
    SkillFileComparison, SkillFolder, SkillUsageDetail, SkillUsageSummary, SourceControlStatus,
    StorageReclaimed, StorageSummary, StorageUsage, TerminalForeground, TerminalId,
    TerminalScreenText, TerminalSearchResult, TerminalSummary, TerminalUrlTarget, TextGenConfig,
    TextGenState, TextGenTest, TextGenUpdate, TurnSettings, UpdateStatus, UsageDays, UsageLimits,
    UsageSourceDraft, UsageSourceTest, UsageSummary, Uuid, WakeSetting, WakeSettingUpdate,
    WebhookRelayStatus, WebhookRelayUpdate, WorktreeCleanupEntry, WorktreeCleanupEvent,
    WorktreePrepared, WorktreeRemoval, WorktreeSettingsState, automation_runs_limit,
    chat_page_limit, chat_turns_limit, cleanup_log_limit, feed_page_limit, id_resolve_limit,
    item_resolve_ids, plan_page_limit, skill_calls_limit,
};
use ot_api::{
    AutomationField, FieldError, ItemSourceInfo, ItemTestResult, RunSubjectName, WebhookCreated,
    WebhookDeliveriesChanged, WebhookInfo, WebhookRotated, WebhookTestResult,
};
use ot_api::{ChatContinuation, ContinueManifest, ContinueResult, ContinueTarget, ReceivedChat};
use ot_api::{
    ComposerDraft, ComposerDraftItem, ComposerDraftTarget, ComposerStash, ComposerStashContent,
};
use ot_chat::apps::{AppError, ServerSpec, server_spec};
use ot_git::Git;
use ot_loop::{LoopError, ReapError, ReapMode, SearchError};
use ot_store::{
    AccessCeiling, AutomationGuard, ChatPageKey, ChatPageQuery, ChatRest, ChatSettingsUpdate,
    ChatStreamItem, FeedFilter, LiveOutput, NewChain, PlanKey, PlanPageQuery, ProjectActionRefusal,
    Refusal as StoreRefusal, RunsWhere, StoreError,
};
use tokio::sync::broadcast::error::RecvError;

use crate::agent_switches::automation_repositories;
use crate::command_runs::{Fired, Stop};
use crate::local_models::KeyUse;
use crate::loops::{LoopRequest, check_request};
use crate::pairing::{Refusal, new_token};
use crate::project_context::summaries;
use crate::secret_files::ReadSecret;
use crate::{Caller, Service};

/// The reason `loop.stop` records.
const STOPPED_BY_USER: &str = "stopped by the user";

/// How many turns `chat.find` reads at a time.
const FIND_BATCH_TURNS: u32 = 50;

/// How many events one replay query reads.
const REPLAY_PAGE: i64 = 500;

/// How many output chunks `output.list` returns when the caller names no limit, and the most it
/// ever returns.
const OUTPUT_PAGE: i64 = 1000;
const OUTPUT_PAGE_MAX: i64 = 5000;

/// How many hits `search.query` returns when the caller names no limit, and the most it returns.
const SEARCH_LIMIT: u32 = 10;
const SEARCH_LIMIT_MAX: u32 = 100;

fn invalid<T>(why: &str) -> RpcResult<T> {
    Err(ApiError::Invalid(why.to_owned()).into())
}

/// A native subagent's thread is read-only (OT plan 95d8cd91, P8): nothing is sent to it, forked,
/// switched, rewound, cleared, compacted or restarted. Refused here, not just hidden by the apps.
pub(crate) fn refuse_native(chat: &Chat) -> RpcResult<()> {
    if chat.native_subagent {
        return invalid(
            "this is a subagent its agent started; its thread is read-only. Use the thread that started it",
        );
    }
    Ok(())
}

/// The commit a failed run's recovered work ended on: the head of the run's worktree, where the
/// work was finished by hand. `Err` says why it cannot be told.
async fn recovered_head(run: &PlanRun) -> Result<String, String> {
    let checkout = run
        .checkout
        .as_deref()
        .map(std::path::Path::new)
        .filter(|path| path.is_dir())
        .ok_or_else(|| "its worktree is gone".to_owned())?;
    let git = ot_git::Git::new("git");
    git.run(
        checkout,
        &["rev-parse", "--verify", "HEAD^{commit}"],
        &tokio_util::sync::CancellationToken::new(),
    )
    .await
    .map(|sha| sha.trim().to_owned())
    .map_err(|err| err.to_string())
}

/// The agent filter of the skill usage methods: trimmed and lower-case, blank for none.
fn skill_agent(agent: Option<String>) -> Option<String> {
    agent
        .map(|agent| agent.trim().to_ascii_lowercase())
        .filter(|agent| !agent.is_empty())
}

fn blank(text: &str) -> bool {
    text.trim().is_empty()
}

/// A new chain's plans from `chain.create` or `chain.delegate`: a flat list (a line) or a tree,
/// not both. Neither is an empty chain.
fn chain_plans(
    plan_ids: Option<Vec<PlanId>>,
    tree: Option<Vec<ChainPlan>>,
) -> RpcResult<(Vec<PlanId>, Vec<ChainPlan>)> {
    let (plan_ids, tree) = (plan_ids.unwrap_or_default(), tree.unwrap_or_default());
    if !plan_ids.is_empty() && !tree.is_empty() {
        return invalid("give a chain's plans as `planIds` or as `tree`, not both");
    }
    Ok((plan_ids, tree))
}

fn check_wave(wave: Option<i64>) -> RpcResult<()> {
    match wave {
        Some(wave) if wave < 1 => invalid("a wave starts at 1"),
        _ => Ok(()),
    }
}

/// What [`Service::approver`] guards for the methods that change a model's price or mapping.
const CHANGE_PRICES: &str = "change what a model costs";
/// The same for `usage.limits.*`.
const READ_LIMITS: &str = "read what is left of a subscription";
/// The same for `usage.sources.*`.
const USE_SOURCES: &str = "see or change the HTTP quota sources";

pub(crate) fn store_error(err: StoreError) -> jsonrpsee::types::ErrorObjectOwned {
    match err {
        StoreError::NotFound(what) => ApiError::NotFound(what.to_owned()),
        StoreError::Invalid(why) | StoreError::CheckOutRefused(why) => ApiError::Invalid(why),
        StoreError::Refused(refusal) => refusal_error(refusal),
        other => {
            tracing::error!(err = %other, "store call failed");
            ApiError::Internal(other.to_string())
        }
    }
    .into()
}

fn refusal_error(refusal: StoreRefusal) -> ApiError {
    let sized = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
    match refusal {
        StoreRefusal::RepositoryInUse {
            project_id,
            repository_id,
            plans,
        } => ApiError::Conflict(Conflict::RepositoryInUse {
            project_id,
            repository_id,
            plans,
        }),
        StoreRefusal::RepositoryHasHistory {
            repository_id,
            checkouts,
            artifacts,
        } => ApiError::Conflict(Conflict::RepositoryHasHistory {
            repository_id,
            checkouts,
            artifacts,
        }),
        StoreRefusal::RepositoryNotInProject {
            project_id,
            repository_id,
        } => ApiError::Conflict(Conflict::RepositoryNotInProject {
            project_id,
            repository_id,
        }),
        StoreRefusal::AvatarType(mime) => ApiError::Conflict(Conflict::AvatarType { mime }),
        StoreRefusal::AvatarTooLarge { len, max } => ApiError::Conflict(Conflict::AvatarTooLarge {
            len: sized(len),
            max: sized(max),
        }),
        StoreRefusal::AvatarEmpty => ApiError::Invalid("an avatar cannot be empty".to_owned()),
        StoreRefusal::RunTargetAmbiguous {
            plan_id,
            project_id,
            candidates,
        } => ApiError::Conflict(Conflict::RunTargetAmbiguous {
            plan_id,
            project_id,
            candidates,
        }),
        StoreRefusal::RunTargetNone {
            plan_id,
            project_id,
        } => ApiError::Conflict(Conflict::RunTargetNone {
            plan_id,
            project_id,
        }),
        StoreRefusal::PermissionAlreadyAnswered {
            turn_id,
            request_id,
        } => ApiError::Conflict(Conflict::PermissionAlreadyAnswered {
            turn_id,
            request_id,
        }),
        StoreRefusal::ChatArchived { chat_id } => {
            ApiError::Conflict(Conflict::ChatArchived { chat_id })
        }
        StoreRefusal::ChatActiveSince { chat_id } => {
            ApiError::Conflict(Conflict::ChatActiveSince { chat_id })
        }
        StoreRefusal::PermissionTurnSettled { turn_id } => {
            ApiError::Conflict(Conflict::PermissionTurnSettled { turn_id })
        }
        StoreRefusal::ProjectAction(refusal) => ApiError::Conflict(match refusal {
            ProjectActionRefusal::CapReached { max } => Conflict::ActionCapReached {
                max: u32::try_from(max).unwrap_or(u32::MAX),
            },
            ProjectActionRefusal::NameTaken { name } => Conflict::ActionNameTaken { name },
            ProjectActionRefusal::ShortcutTaken { shortcut, action } => {
                Conflict::ActionShortcutTaken { shortcut, action }
            }
        }),
        StoreRefusal::ProjectFolderCap { max } => {
            ApiError::Conflict(Conflict::ProjectFolderCapReached {
                max: u32::try_from(max).unwrap_or(u32::MAX),
            })
        }
        StoreRefusal::ProjectRepositoryCap { max } => {
            ApiError::Conflict(Conflict::ProjectRepositoryCapReached {
                max: u32::try_from(max).unwrap_or(u32::MAX),
            })
        }
        StoreRefusal::Loop(refusal) => ApiError::Conflict(Conflict::Loop(refusal)),
        StoreRefusal::Chain(refusal) => ApiError::Conflict(Conflict::Chain(refusal)),
        StoreRefusal::Automation(err) => crate::automations::automation_error(err),
        StoreRefusal::AutomationGuard(guard) => match guard {
            AutomationGuard::KeyRequired => ApiError::Invalid(guard.to_string()),
            AutomationGuard::ApprovalPending => ApiError::Invalid(guard.to_string()),
            AutomationGuard::FullAccess
            | AutomationGuard::Auto
            | AutomationGuard::CapReached { .. }
            | AutomationGuard::NotAgentOwned => ApiError::Forbidden(guard.to_string()),
            AutomationGuard::AllowedCommandsFull { max } => {
                ApiError::Conflict(Conflict::AllowedCommandsFull {
                    max: u32::try_from(max).unwrap_or(u32::MAX),
                })
            }
        },
    }
}

pub(crate) fn loop_error(err: LoopError) -> jsonrpsee::types::ErrorObjectOwned {
    match err {
        LoopError::PlanNotFound => ApiError::NotFound("plan".to_owned()).into(),
        LoopError::RepositoryNotFound => ApiError::NotFound("repository".to_owned()).into(),
        LoopError::Store(err) => store_error(err),
        LoopError::Jobs(err) => ApiError::Internal(err.to_string()).into(),
    }
}

fn search_error(err: SearchError) -> jsonrpsee::types::ErrorObjectOwned {
    tracing::error!(%err, "search failed");
    ApiError::Internal(err.to_string()).into()
}

/// The stored event kinds after which a chat's session may have changed: turn and queue changes,
/// tool calls and results, and a turn finishing with its usage.
const SESSION_EVENT_KINDS: [&str; 6] = [
    "turnAdded",
    "turnUpdated",
    "turnRemoved",
    "toolCall",
    "toolResult",
    "finished",
];

/// A running call's output as `chat.subscribe` sends it.
fn tool_output(live: LiveOutput) -> ChatStreamEvent {
    ChatStreamEvent::ToolOutput {
        chat_id: live.chat_id,
        turn_id: live.turn_id,
        call_id: live.call_id,
        output: live.output,
    }
}

impl Service {
    /// One cleanup pass over a scope: a preview removes and records nothing.
    async fn worktree_cleanup(
        &self,
        scope: SettingsScope,
        mode: ReapMode,
    ) -> RpcResult<Vec<WorktreeCleanupEntry>> {
        self.reaper
            .reap(
                scope,
                mode,
                UnixMillis::now(),
                &tokio_util::sync::CancellationToken::new(),
            )
            .await
            .map_err(|err| match err {
                ReapError::Store(err) => store_error(err),
                ReapError::Cancelled => {
                    ApiError::Internal("cleanup was cancelled".to_owned()).into()
                }
            })
    }

    /// This daemon's name: the one the user gave it, else the host's.
    pub(crate) async fn environment(&self) -> RpcResult<ot_api::Environment> {
        let host_name = host_name();
        let name = self
            .store
            .environment_name()
            .await
            .map_err(store_error)?
            .unwrap_or_else(|| host_name.clone());
        Ok(ot_api::Environment { name, host_name })
    }

    /// The scope a call's optional ids name, which must exist.
    async fn settings_scope(
        &self,
        repository_id: Option<RepositoryId>,
        project_id: Option<ProjectId>,
    ) -> RpcResult<SettingsScope> {
        let scope = match (repository_id, project_id) {
            (Some(_), Some(_)) => return invalid("give repositoryId or projectId, not both"),
            (Some(id), None) => SettingsScope::Repository(id),
            (None, Some(id)) => SettingsScope::Project(id),
            (None, None) => SettingsScope::Global,
        };
        self.ensure_settings_scope(scope).await?;
        Ok(scope)
    }

    /// `NOT_FOUND` for a scope whose project or repository does not exist.
    async fn ensure_settings_scope(&self, scope: SettingsScope) -> RpcResult<()> {
        let (what, found) = match scope {
            SettingsScope::Global => return Ok(()),
            SettingsScope::Project(id) => (
                "project",
                self.store
                    .get_project(id)
                    .await
                    .map_err(store_error)?
                    .is_some(),
            ),
            SettingsScope::Repository(id) => (
                "repository",
                self.store
                    .get_repository(id)
                    .await
                    .map_err(store_error)?
                    .is_some(),
            ),
        };
        if found {
            Ok(())
        } else {
            Err(ApiError::NotFound(what.to_owned()).into())
        }
    }

    /// A scoped setting as the API shows it.
    async fn setting_entry(
        &self,
        scope: SettingsScope,
        key: SettingKey,
    ) -> RpcResult<SettingEntry> {
        self.ensure_settings_scope(scope).await?;
        let stored = self
            .store
            .get_setting(scope, key)
            .await
            .map_err(store_error)?;
        Ok(SettingEntry {
            scope,
            key,
            is_set: stored.is_some(),
            value: stored.unwrap_or_else(|| key.default_value()),
        })
    }

    /// A scope's stored overrides, effective values and sources, for the three settings methods.
    async fn worktree_settings_state(
        &self,
        scope: SettingsScope,
    ) -> RpcResult<WorktreeSettingsState> {
        let defaults = self.worktree_defaults();
        let stored = self
            .store
            .worktree_overrides(scope)
            .await
            .map_err(store_error)?;
        self.ensure_settings_scope(scope).await?;
        let file = match scope {
            SettingsScope::Repository(id) => self.read_project_config(id).await?.worktree,
            SettingsScope::Global | SettingsScope::Project(_) => ProjectWorktreeDefaults::default(),
        };
        let resolved = self
            .store
            .resolve_worktree_settings_at(scope, file, &defaults)
            .await
            .map_err(store_error)?;
        let repositories_location = self
            .store
            .get_setting(SettingsScope::Global, SettingKey::RepositoriesLocation)
            .await
            .map_err(store_error)?
            .and_then(|value| value.as_str().map(str::to_owned));
        Ok(
            WorktreeSettingsState::new(scope, stored, resolved, defaults)
                .with_repositories_location(repositories_location),
        )
    }
}

/// The driver a new chat uses when none is named.
pub(crate) const DEFAULT_CHAT_DRIVER: &str = "claude";

/// The longest chat title a user may set, in characters.
const CHAT_TITLE_MAX: usize = 200;

/// The longest id a client may give an unsent message (`chat.worktree.prepare`).
const PREPARE_DRAFT_MAX: usize = 200;

/// The title of a chat created before its first prompt.
const NEW_CHAT_TITLE: &str = "New thread";

/// The composer settings of one turn, as checked against a driver's capabilities.
struct ChatSettings {
    /// The chat's last model, when the driver no longer offers it and the turn runs on
    /// [`Self::model`] instead.
    replaced_model: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    access: ChatAccess,
    targets: Vec<CheckoutId>,
    /// The turn runs in a new worktree, so it has no target until it starts.
    new_worktree: bool,
    /// The chat works in a folder of its own ([`Chat::own_folder`]), so it takes no target.
    own_folder: bool,
}

/// A checked new-worktree request whose branch may still be the chat's default.
struct PendingWorktree {
    /// The first repository's settings, which name the default branch.
    settings: ResolvedWorktreeSettings,
    repository_id: RepositoryId,
    base: Option<String>,
    branch: Option<String>,
    /// The rest of a multi-repository set, checked the same way.
    additional: Vec<ot_api::domain::WorktreeRepository>,
    prepared: Option<ot_api::domain::PreparedWorktreeId>,
}

impl PendingWorktree {
    fn repositories(&self) -> impl Iterator<Item = RepositoryId> + '_ {
        let more = self.additional.iter().map(|more| more.repository_id);
        std::iter::once(self.repository_id).chain(more)
    }

    /// The request the runner gets, with the thread's static branch name when none was asked for.
    fn for_chat(self, chat: ChatId) -> WorktreeRequest {
        let branch = self
            .branch
            .unwrap_or_else(|| self.settings.thread_branch(chat));
        WorktreeRequest {
            repository_id: self.repository_id,
            base: self.base,
            branch,
            additional_repositories: self.additional,
            prepared: self.prepared,
        }
    }
}

fn default_model(caps: &DriverCapabilities) -> Option<String> {
    caps.default_model().map(|model| model.id.clone())
}

impl Service {
    /// `agents.list`: every driver's status, probed while the local endpoint is asked for its
    /// models (now when `refresh`), so a slow endpoint holds no other driver up.
    async fn agent_statuses(&self, refresh: bool) -> Vec<AgentStatus> {
        let (mut statuses, ()) = tokio::join!(
            self.drivers.statuses(),
            self.refresh_local_models(refresh, KeyUse::NoPrompt)
        );
        // The probe may have read the reason before the endpoint answered.
        for status in &mut statuses {
            if status.id == ot_agents::local::ID {
                status.unavailable = self.drivers.local().unavailable().or_else(|| {
                    status
                        .version
                        .as_deref()
                        .and_then(ot_agents::opencode::unsupported_version)
                });
            }
        }
        self.add_latest_versions(&mut statuses).await;
        statuses
    }

    async fn driver_caps(&self, driver: &str) -> RpcResult<DriverCapabilities> {
        self.discover_models_briefly(driver).await;
        self.drivers
            .capabilities()
            .into_iter()
            .find(|caps| caps.id == driver)
            .ok_or_else(|| ApiError::Invalid(format!("unknown driver {driver:?}")).into())
    }

    /// The capabilities of an existing chat's driver. A chat whose driver is not registered in this
    /// build (cursor, grok or opencode, imported from v1) is read-only: nothing is sent on it, and
    /// never on another driver in its place.
    async fn chat_driver_caps(&self, chat: &Chat) -> RpcResult<DriverCapabilities> {
        self.discover_models_briefly(&chat.driver).await;
        self.drivers
            .capabilities()
            .into_iter()
            .find(|caps| caps.id == chat.driver)
            .ok_or_else(|| {
                ApiError::Invalid(format!(
                    "the {:?} driver is not available in this version, so this chat is read-only",
                    chat.driver
                ))
                .into()
            })
    }

    /// Check settings against what the driver lists, and that every target is a registered
    /// checkout. A `None` model or effort is left to the driver's default.
    async fn check_chat_settings(
        &self,
        caps: &DriverCapabilities,
        settings: &ChatSettings,
    ) -> RpcResult<()> {
        if let Some(model) = &settings.model
            && !caps.models.iter().any(|option| &option.id == model)
        {
            return invalid(&format!("{} has no model {model:?}", caps.name));
        }
        if let Some(effort) = &settings.effort
            && !caps.efforts.contains(effort)
        {
            return invalid(&format!("{} has no effort {effort:?}", caps.name));
        }
        if !caps.access_modes.contains(&settings.access) {
            return invalid(&format!(
                "{} does not offer access {:?}",
                caps.name,
                settings.access.as_str()
            ));
        }
        if settings.targets.len() > caps.max_targets as usize {
            return invalid(&format!(
                "{} takes at most {} targets",
                caps.name, caps.max_targets
            ));
        }
        if settings.own_folder && !settings.targets.is_empty() {
            return invalid("this thread works in its own folder and takes no targets");
        }
        if caps.target_required
            && settings.targets.is_empty()
            && !settings.new_worktree
            && !settings.own_folder
        {
            return invalid(&format!("{} needs at least one target", caps.name));
        }
        for (index, target) in settings.targets.iter().enumerate() {
            if settings.targets[..index].contains(target) {
                return invalid(&format!("target {target} is listed twice"));
            }
            if self
                .store
                .get_checkout(*target)
                .await
                .map_err(store_error)?
                .is_none()
            {
                return invalid(&format!("unknown checkout {target}"));
            }
        }
        Ok(())
    }

    /// Store a warning in `turn`'s chat events: something the user should know that the agent
    /// will not say. Not being able to store it never fails the send.
    async fn chat_warning(&self, turn: &ChatTurn, message: String) {
        let event = ChatAgentEvent::Warning {
            message,
            unapproved_create: None,
        };
        let stored = match serde_json::to_value(&event) {
            Ok(payload) => self
                .store
                .append_chat_event(turn.chat_id, Some(turn.id), event.kind(), &payload)
                .await
                .map(|_| ())
                .map_err(|err| err.to_string()),
            Err(err) => Err(err.to_string()),
        };
        if let Err(err) = stored {
            tracing::warn!(%err, chat = %turn.chat_id, "could not store a warning");
        }
    }

    /// Remove what the drivers keep for a deleted chat's agent sessions: a Hermes home with its
    /// copy of the provider keys, a Cline thread's transcripts. The chat's own id is one too (its
    /// first turn opens a session under it before the CLI reports anything). Best effort: the chat
    /// is deleted either way, and a restored one starts its agent afresh.
    async fn forget_chat_sessions(&self, chat: ChatId) {
        let mut ids = vec![chat.to_string()];
        match self.store.agent_sessions(chat).await {
            Ok(sessions) => ids.extend(sessions.into_iter().filter_map(|s| s.session_id)),
            Err(err) => {
                tracing::warn!(%chat, %err, "could not list a deleted chat's agent sessions");
            }
        }
        let drivers = self.drivers.clone();
        if let Err(err) = tokio::task::spawn_blocking(move || drivers.forget_sessions(&ids)).await {
            tracing::warn!(%chat, %err, "removing a deleted chat's agent sessions failed");
        }
    }

    /// Refused `CHILDREN_RUNNING` while a chat below `chat` has a turn in flight (plan 01a2344c).
    async fn refuse_running_children(&self, chat: ChatId) -> RpcResult<()> {
        let running = self
            .store
            .running_descendants(chat)
            .await
            .map_err(store_error)?;
        if running.is_empty() {
            return Ok(());
        }
        Err(ApiError::Conflict(Conflict::ChildrenRunning {
            chat_id: chat,
            running: u32::try_from(running.len()).unwrap_or(u32::MAX),
        })
        .into())
    }

    /// Cancel the turn in flight of every chat below `chat` (the stop cascade, plan 01a2344c).
    async fn cancel_descendants(&self, chat: ChatId) -> RpcResult<()> {
        for child in self
            .store
            .running_descendants(chat)
            .await
            .map_err(store_error)?
        {
            if let Some(turn) = self
                .store
                .request_chat_cancel(child)
                .await
                .map_err(store_error)?
            {
                tracing::info!(parent = %chat, child = %child, turn = %turn.id, "stopping a delegated chat with its parent");
            }
        }
        Ok(())
    }

    /// The permission ceiling of `chat`: the lowest mode of the chats above it (plan 01a2344c) and
    /// of the automations whose scripts started them (plan 735b50a9), or none.
    async fn access_ceiling(&self, chat: ChatId) -> RpcResult<Option<AccessCeiling>> {
        self.store.access_ceiling(chat).await.map_err(store_error)
    }

    /// `access` under `ceiling`: refused when the caller named a mode above it, else lowered to it.
    fn under_ceiling(
        access: ChatAccess,
        explicit: bool,
        ceiling: Option<&AccessCeiling>,
    ) -> RpcResult<ChatAccess> {
        match ceiling {
            Some(ceiling) if explicit && access.exceeds(ceiling.access) => {
                let most = ceiling.access.as_str();
                invalid(&match &ceiling.automation {
                    Some(name) => format!(
                        "{} access is more than the automation {name:?} allows the agents its script \
                         starts ({most})",
                        access.as_str()
                    ),
                    None => {
                        format!("a delegated chat's access cannot exceed its parent's ({most})")
                    }
                })
            }
            Some(ceiling) => Ok(access.capped_at(ceiling.access)),
            None => Ok(access),
        }
    }

    /// `settings.access` under the ceiling, in a mode the driver offers when that lowers it.
    fn hold_to_ceiling(
        settings: &mut ChatSettings,
        caps: &DriverCapabilities,
        explicit: bool,
        ceiling: Option<&AccessCeiling>,
    ) -> RpcResult<()> {
        let access = Self::under_ceiling(settings.access, explicit, ceiling)?;
        if access != settings.access {
            let Some(offered) = caps.access_for(access) else {
                return invalid(&format!(
                    "{} does not offer {} access or any mode below it, and this thread may not \
                     have more",
                    caps.name,
                    access.as_str()
                ));
            };
            settings.access = offered;
        }
        Ok(())
    }

    /// The ceiling a command run sets on what its script starts, when `run` is one that this local
    /// caller's script runs in.
    async fn script_ceiling(
        &self,
        run: Option<AutomationRunId>,
    ) -> RpcResult<Option<AccessCeiling>> {
        let Some(run) = run else {
            return Ok(None);
        };
        self.local_only("start a thread for a command run")?;
        self.commands.running(run).map_err(ApiError::Invalid)?;
        self.store
            .command_run_ceiling(run)
            .await
            .map_err(store_error)
    }

    /// A new-worktree request checked against the store: the repository is registered and has a
    /// primary checkout to branch from, and a named branch is not blank.
    async fn check_new_worktree(&self, wanted: &NewWorktree) -> RpcResult<PendingWorktree> {
        let clean = |base: &Option<String>| {
            base.as_deref()
                .map(str::trim)
                .filter(|base| !base.is_empty())
                .map(str::to_owned)
        };
        let mut checked = Vec::new();
        let named = std::iter::once((wanted.repository_id, &wanted.base)).chain(
            wanted
                .additional_repositories
                .iter()
                .map(|more| (more.repository_id, &more.base)),
        );
        for (repository_id, base) in named {
            let repository = self
                .store
                .get_repository(repository_id)
                .await
                .map_err(store_error)?
                .ok_or_else(|| ApiError::Invalid(format!("unknown repository {repository_id}")))?;
            let has_primary = self
                .store
                .list_checkouts(Some(repository.id))
                .await
                .map_err(store_error)?
                .iter()
                .any(|checkout| checkout.kind == CheckoutKind::Primary);
            if !has_primary {
                return invalid(&format!(
                    "repository {} has no primary checkout to branch from",
                    repository.name
                ));
            }
            checked.push(ot_api::domain::WorktreeRepository {
                repository_id: repository.id,
                base: clean(base),
            });
        }
        let branch = match wanted.branch.as_deref().map(str::trim) {
            Some("") => return invalid("a worktree branch name cannot be blank"),
            Some(branch) => Some(branch.to_owned()),
            None => None,
        };
        let first = checked.remove(0);
        let settings = self
            .store
            // The branch's name is taken from these, which the project file never gives.
            .resolve_worktree_settings(
                Some(first.repository_id),
                ProjectWorktreeDefaults::default(),
                &self.worktree_defaults(),
            )
            .await
            .map_err(store_error)?;
        Ok(PendingWorktree {
            settings,
            repository_id: first.repository_id,
            base: first.base,
            branch,
            additional: checked,
            prepared: wanted.prepared,
        })
    }

    /// The mode a new chat starts in when the caller names none (plan 01a29438): the lowest
    /// default of the repositories it works in, else the global one, lowered to what the driver
    /// offers. `None` when no default is set.
    async fn default_access(
        &self,
        caps: &DriverCapabilities,
        given: &TurnSettings,
    ) -> RpcResult<Option<ChatAccess>> {
        let mut repositories = Vec::new();
        match &given.worktree {
            Some(wanted) => {
                repositories.push(wanted.repository_id);
                repositories.extend(
                    wanted
                        .additional_repositories
                        .iter()
                        .map(|more| more.repository_id),
                );
            }
            None => {
                // An unknown checkout is refused by the check that follows.
                let targets = given.targets.as_deref().unwrap_or_default();
                repositories = self.repositories_of(targets).await?;
            }
        }
        let defaults = self.store.access_defaults().await.map_err(store_error)?;
        let Some((wanted, _)) = defaults.resolve(&repositories) else {
            return Ok(None);
        };
        match caps.access_for(wanted) {
            Some(access) => Ok(Some(access)),
            None => invalid(&format!(
                "the default access is {}, and {} offers neither it nor any mode below it: \
                 pick one",
                wanted.as_str(),
                caps.name
            )),
        }
    }

    /// Settings for a new chat or turn: what the caller gave, else `fallback`, else for a new chat
    /// the default access setting, else the driver's defaults; then checked.
    async fn resolve_chat_settings(
        &self,
        caps: &DriverCapabilities,
        given: TurnSettings,
        fallback: Option<&Chat>,
    ) -> RpcResult<ChatSettings> {
        // An imported session's chat may hold the id its CLI recorded: the driver maps that to
        // the one it lists. A model may also be gone from a driver's list: a local model that was
        // removed, or one an imported session ran on that the driver does not offer. Unless the
        // caller names one, the turn runs on the default instead and says so, rather than being
        // refused.
        let carried = fallback.and_then(|chat| chat.model.clone());
        let (carried, replaced_model) = match carried {
            Some(saved) if given.model.is_none() && !caps.models.is_empty() => {
                match self.drivers.listed_model(caps, &saved) {
                    Some(listed) => (Some(listed), None),
                    None => (None, Some(saved)),
                }
            }
            carried => (carried, None),
        };
        // The setting seeds a new chat only: an existing one keeps its own mode.
        let default_access = match (given.access, fallback) {
            (None, None) => self.default_access(caps, &given).await?,
            _ => None,
        };
        let settings = ChatSettings {
            replaced_model,
            model: given.model.or(carried).or_else(|| default_model(caps)),
            effort: given
                .effort
                .or_else(|| fallback.and_then(|chat| chat.effort.clone()))
                .or_else(|| caps.preselected_effort()),
            access: match given.access.or(default_access) {
                Some(access) => access,
                // A saved mode the driver does not offer runs in the highest offered one below it,
                // never a higher one (OT plan 01a29438, P1).
                None => {
                    let saved = fallback.map(|chat| chat.access).unwrap_or_default();
                    match caps.access_for(saved) {
                        Some(access) => access,
                        None => {
                            return invalid(&format!(
                                "{} does not offer {} access or any mode below it",
                                caps.name,
                                saved.as_str()
                            ));
                        }
                    }
                }
            },
            targets: given
                .targets
                .or_else(|| fallback.map(|chat| chat.targets.clone()))
                .unwrap_or_default(),
            new_worktree: given.worktree.is_some(),
            own_folder: fallback.is_some_and(|chat| chat.own_folder().is_some()),
        };
        self.check_chat_settings(caps, &settings).await?;
        Ok(settings)
    }

    /// The session drawer's value for a chat (OT plan 180bae08), rebuilt from the store each time.
    /// The branch of a target is the one its checkout last reported; nothing shells out to git.
    async fn build_chat_session(&self, chat: &Chat) -> RpcResult<ChatSession> {
        let caps = self
            .drivers
            .capabilities()
            .into_iter()
            .find(|caps| caps.id == chat.driver);
        let mut targets = Vec::new();
        for id in &chat.targets {
            if let Some(checkout) = self.store.get_checkout(*id).await.map_err(store_error)? {
                targets.push(SessionTarget {
                    checkout_id: checkout.id,
                    display_name: checkout.display_name,
                    kind: checkout.kind,
                    path: checkout.path,
                    branch: checkout.branch,
                    is_working_directory: targets.is_empty(),
                });
            }
        }
        let model_id = chat
            .model
            .clone()
            .or_else(|| caps.as_ref().and_then(default_model));
        let model = caps.as_ref().and_then(|caps| {
            caps.models
                .iter()
                .find(|option| Some(&option.id) == model_id.as_ref())
        });
        let settings = SessionSettings {
            driver_id: chat.driver.clone(),
            driver_name: caps
                .as_ref()
                .map_or_else(|| chat.driver.clone(), |caps| caps.name.clone()),
            model_name: model.map(|option| option.name.clone()),
            model_id,
            effort: chat.effort.clone().or_else(|| {
                caps.as_ref()
                    .and_then(DriverCapabilities::preselected_effort)
            }),
            access: chat.access,
            full_access_on_primary: chat.access == ChatAccess::FullAccess
                && targets
                    .iter()
                    .any(|target| target.kind == CheckoutKind::Primary),
        };
        let rows = self
            .store
            .chat_session_rows(chat.id)
            .await
            .map_err(store_error)?;
        let allowed = self
            .store
            .list_chat_rules(chat.id)
            .await
            .map_err(store_error)?;
        let secrets = self
            .store
            .chat_secret_files(chat.id)
            .await
            .map_err(store_error)?;
        let window = rows
            .usage
            .and_then(|row| row.context_window)
            .or_else(|| model.and_then(|option| option.context_window));
        let context = (window.is_some() || rows.usage.is_some()).then(|| SessionContext {
            window,
            used: rows.usage.map(|row| row.usage.prompt_tokens()),
            usage: rows.usage.map(|row| row.usage),
        });
        Ok(ChatSession {
            chat_id: chat.id,
            takes_secrets: true,
            allowed,
            secrets,
            targets,
            settings,
            context,
            cost: SessionCost {
                last_turn_usd: rows.last_turn_cost,
                total_usd: rows.total_cost,
            },
            activity: SessionActivity {
                running: rows.running,
                in_flight: rows
                    .in_flight
                    .into_iter()
                    .map(|call| SessionToolCall {
                        id: call.id,
                        name: call.name,
                        started_at: call.started_at,
                    })
                    .collect(),
                finished_tool_calls: rows.finished_tool_calls,
                queued_turns: rows.queued_turns,
            },
        })
    }

    /// The chat's session, or none when it cannot be built (logged).
    async fn session_for(&self, chat_id: ChatId) -> Option<ChatSession> {
        let chat = match self.require_chat(chat_id).await {
            Ok(chat) => chat,
            Err(err) => {
                tracing::warn!(?err, chat = %chat_id, "could not read a chat for its session");
                return None;
            }
        };
        match self.build_chat_session(&chat).await {
            Ok(session) => Some(session),
            Err(err) => {
                tracing::warn!(?err, chat = %chat_id, "could not build a chat session");
                None
            }
        }
    }

    /// Rebuild the chat's session and send it when it differs from `last`.
    async fn send_session(
        &self,
        sink: &jsonrpsee::SubscriptionSink,
        chat_id: ChatId,
        last: &mut Option<ChatSession>,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let Some(session) = self.session_for(chat_id).await else {
            return Ok(());
        };
        if last.as_ref() != Some(&session) {
            let event = ChatStreamEvent::SessionChanged {
                session: session.clone(),
            };
            sink.send(serde_json::value::to_raw_value(&event)?).await?;
            *last = Some(session);
        }
        Ok(())
    }

    /// `NOT_FOUND` unless the plan exists. Checked before a chat or turn that names it is written.
    pub(crate) async fn ensure_plan(&self, plan_id: PlanId) -> RpcResult<()> {
        match self.store.get_plan(plan_id).await.map_err(store_error)? {
            Some(_) => Ok(()),
            None => Err(ApiError::NotFound("plan".to_owned()).into()),
        }
    }

    pub(crate) async fn require_chat(&self, id: ChatId) -> RpcResult<Chat> {
        self.store
            .get_chat(id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("chat".to_owned()).into())
    }

    /// Settle, reactivate, snooze or wake a chat as the user asked at `since`, unless it was active
    /// or changed after that (`CHAT_ACTIVE_SINCE`).
    async fn rest_chat_since(
        &self,
        id: ChatId,
        rest: ChatRest,
        since: UnixMillis,
    ) -> RpcResult<Chat> {
        if self.require_chat(id).await?.archived_at.is_some() {
            return invalid("an archived chat cannot be settled or snoozed; unarchive it first");
        }
        let chat = self
            .store
            .rest_chat_since(id, rest, since)
            .await
            .map_err(store_error)?;
        self.snooze_changed.notify_one();
        Ok(chat)
    }

    /// A queued turn that a user may still change: not started, and not already given its job.
    async fn editable_turn(&self, id: ChatTurnId, what: &str) -> RpcResult<ChatTurn> {
        let turn = self
            .store
            .get_chat_turn(id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("turn".to_owned()))?;
        if turn.status != TurnStatus::Queued || turn.job_id.is_some() {
            return invalid(&format!(
                "only a queued turn that has not started can be {what}"
            ));
        }
        Ok(turn)
    }

    /// Start the chat's compaction turn: the CLI's own `/compact`, or a summary for a new session.
    pub(crate) async fn start_compaction(&self, chat_id: ChatId) -> RpcResult<ChatTurn> {
        let chat = self.require_chat(chat_id).await?;
        refuse_native(&chat)?;
        if chat.deleted_at.is_some() {
            return invalid("the chat is deleted; restore it first");
        }
        if chat.archived_at.is_some() {
            return Err(ApiError::Conflict(Conflict::ChatArchived { chat_id }).into());
        }
        let caps = self.chat_driver_caps(&chat).await?;
        let repositories = self.repositories_of(&chat.targets).await?;
        self.refuse_agent_off(&chat.driver, &repositories).await?;
        let prompt = if caps.native_compact {
            "/compact"
        } else {
            ot_chat::SUMMARY_PROMPT
        };
        self.store
            .send_compact_turn(NewChatTurn {
                chat_id,
                prompt: prompt.to_owned(),
                model: chat.model,
                effort: chat.effort,
                access: chat.access,
                targets: chat.targets,
                enqueue: true,
                subject: None,
                attachments: Vec::new(),
            })
            .await
            .map_err(store_error)
    }

    /// Why `running` cannot take a message while it works, or `None` when it can: the driver does
    /// not take one, the run's access mode or unattended run does not, or the turn is a
    /// compaction (its run is the compaction).
    async fn steer_refusal(
        &self,
        driver_id: &str,
        running: &ChatTurn,
    ) -> RpcResult<Option<String>> {
        let Some(driver) = self.drivers.get(driver_id) else {
            return invalid(&format!("no agent driver named {driver_id:?}"));
        };
        let name = driver.capabilities().name;
        if !driver.capabilities().steer {
            return Ok(Some(format!("{name} cannot take a message while it works")));
        }
        let unattended = self
            .store
            .automation_run_for_turn(running.id)
            .await
            .map_err(store_error)?
            .is_some();
        if !driver.steers_run(ot_agents::PermissionMode::from(running.access), unattended) {
            return Ok(Some(format!(
                "{name} cannot take a message during {} {} turn",
                if unattended { "an automation's" } else { "a" },
                running.access.as_str()
            )));
        }
        let compacting = self
            .store
            .agent_sessions(running.chat_id)
            .await
            .map_err(store_error)?
            .last()
            .and_then(|session| session.compact_turn_seq)
            == Some(running.seq);
        if compacting {
            return Ok(Some(format!(
                "{name} is compacting the chat, and a message waits for the next turn"
            )));
        }
        Ok(None)
    }

    /// A fire of an automation set to Steer (plan 01a2a1b8, S1): when its prompt waited behind a
    /// running turn, hand it to that turn instead. When it cannot be steered it stays queued and
    /// the run records why. Never fails the fire: the prompt is queued either way.
    pub(crate) async fn steer_fired_run(
        &self,
        automation: &Automation,
        fired: &ot_store::FiredRun,
    ) {
        if automation.draft.when_busy != WhenBusy::Steer
            || automation.draft.destination != Destination::Chat
            || fired.turn.job_id.is_some()
            || fired.turn.status != TurnStatus::Queued
        {
            return;
        }
        let outcome: Result<(), String> = async {
            let running = self
                .store
                .active_chat_turn(fired.turn.chat_id)
                .await
                .map_err(|err| err.to_string())?
                .filter(|running| running.status == TurnStatus::Running)
                .ok_or_else(|| "no turn was running to steer".to_owned())?;
            if let Some(why) = self
                .steer_refusal(&fired.chat.driver, &running)
                .await
                .map_err(|err| err.to_string())?
            {
                return Err(why);
            }
            self.store
                .request_steer(fired.turn.id, running.id)
                .await
                .map(|_| ())
                .map_err(|err| err.to_string())
        }
        .await;
        if let Err(why) = outcome {
            let reason = format!("queued behind the running turn: {why}");
            if let Err(err) = self
                .store
                .set_run_queued_reason(fired.run.id, &reason)
                .await
            {
                tracing::warn!(%err, run = %fired.run.id, "could not record why a run queued");
            }
        }
    }

    /// `chat.steer`: mark a waiting message for the running turn, for its runner to hand over.
    /// Every refusal leaves the message queued.
    async fn chat_steer(&self, turn_id: ChatTurnId) -> RpcResult<ChatTurn> {
        let turn = self.editable_turn(turn_id, "steered").await?;
        if turn.kind != ot_api::domain::ChatTurnKind::Prompt || turn.app_sent {
            return invalid("only a message you wrote can be steered");
        }
        let running = self
            .store
            .active_chat_turn(turn.chat_id)
            .await
            .map_err(store_error)?
            .filter(|running| running.status == TurnStatus::Running);
        let Some(running) = running else {
            return invalid("no turn is running to steer");
        };
        let chat = self.require_chat(turn.chat_id).await?;
        if let Some(why) = self.steer_refusal(&chat.driver, &running).await? {
            return Err(ApiError::Conflict(Conflict::CannotSteer {
                driver: chat.driver.clone(),
                why,
            })
            .into());
        }
        self.store
            .request_steer(turn_id, running.id)
            .await
            .map_err(store_error)
    }

    /// The repository rules `request_id` of `turn` can be allowed by (plan 01a29438), formed
    /// from the stored request and the checkouts the turn works in.
    async fn repository_scopes(
        &self,
        turn: &ChatTurn,
        request_id: &str,
    ) -> RpcResult<Option<RepositoryScopes>> {
        let request = self
            .store
            .get_permission_request(turn.id, request_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("permission request".to_owned()))?;
        if !request.is_tool_prompt() {
            return Ok(None);
        }
        let checkouts = self
            .store
            .thread_checkouts(&turn.targets)
            .await
            .map_err(store_error)?;
        Ok(RepositoryScopes::for_request(
            &request.tool,
            &request.input,
            request.blocked_path.as_deref(),
            &checkouts,
        ))
    }

    /// "Allow on every run of <automation>" (plan 01a2804e, Q4 to Q7): add the entry formed from
    /// `spec`, the scope the daemon formed from the stored `request`, to the `allowedCommands` of
    /// the automation that started `turn`. Only a pending prompt of a running turn the automation
    /// started, in a chat an automation made; an entry already listed adds nothing. An error answers
    /// nothing, so the card stays open: a chat no automation made or the user's own follow-up turn is
    /// invalid, a scope that is no shell command is invalid, a refused entry or driver is a field
    /// error on `allowedCommands`, a full list is `ALLOWED_COMMANDS_FULL`, and a deleted automation
    /// is not found.
    async fn allow_on_automation(
        &self,
        chat: &Chat,
        turn: &ChatTurn,
        request: &PermissionRequest,
        spec: &RuleSpec,
    ) -> RpcResult<()> {
        if chat.automation_id.is_none() {
            return invalid(
                "this thread was not started by an automation; allow it in this thread",
            );
        }
        // The turn records its origin as the automation run that wraps it: the user's own follow-up
        // in the thread has none (Q7).
        let Some(run) = self
            .store
            .automation_run_for_turn(turn.id)
            .await
            .map_err(store_error)?
        else {
            return invalid(
                "only a turn the automation started can allow a command on every run; \
                 allow it in this thread",
            );
        };
        // Refused here as the answer would be, so a settled prompt never widens the automation.
        if request.answer.is_some() {
            return Err(store_error(
                StoreRefusal::PermissionAlreadyAnswered {
                    turn_id: turn.id,
                    request_id: request.request_id.clone(),
                }
                .into(),
            ));
        }
        if turn.status != TurnStatus::Running {
            return Err(store_error(
                StoreRefusal::PermissionTurnSettled { turn_id: turn.id }.into(),
            ));
        }
        let entry = match ot_automation::entry_for_rule(spec) {
            Some(Ok(entry)) => entry,
            Some(Err(err)) => return Err(store_error(err.into())),
            None => {
                return invalid(
                    "only a shell command can be allowed on every run; allow it in this thread",
                );
            }
        };
        OtApiServer::automation_add_allowed_command(self, run.automation_id, entry).await?;
        Ok(())
    }
}

/// An MCP App call of a chat (plan 01a2344c): the folder its agent worked in, and the MCP server
/// and tool it called, read from the stored call, never from the request.
struct AppCall {
    cwd: std::path::PathBuf,
    /// How the turn's agent started the server: the chat's resolved MCP set, as now. Why there is
    /// none is kept typed, since an unknown server means "no app" to a resolve and fails a call.
    spec: Result<ServerSpec, AppError>,
    server: String,
    tool: String,
    /// The `ui://` URI the call's result names, if it names one.
    hint: Option<String>,
}

/// The most tool calls one `chat.app.resolveMany` resolves.
const APP_RESOLVE_MAX: usize = 500;

fn app_error(server: &str, err: &AppError) -> jsonrpsee::types::ErrorObjectOwned {
    ApiError::Conflict(Conflict::AppUnavailable {
        server: server.to_owned(),
        message: err.to_string(),
    })
    .into()
}

impl Service {
    async fn app_call(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        call_id: &str,
    ) -> RpcResult<AppCall> {
        let chat = self.require_chat(chat_id).await?;
        let turn = self
            .store
            .get_chat_turn(turn_id)
            .await
            .map_err(store_error)?
            .filter(|turn| turn.chat_id == chat_id)
            .ok_or_else(|| ApiError::NotFound("turn".to_owned()))?;
        let (call, result) = self
            .store
            .chat_tool_call(chat_id, turn.id, call_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("tool call".to_owned()))?;
        let Ok(ChatAgentEvent::ToolCall { name, .. }) = serde_json::from_value(call.payload) else {
            return Err(ApiError::NotFound("tool call".to_owned()).into());
        };
        let (server, tool) = ot_api::domain::mcp_tool_parts(&name)
            .ok_or_else(|| ApiError::NotFound("an MCP tool call".to_owned()))?;
        let hint = result
            .and_then(|result| serde_json::from_value::<ChatAgentEvent>(result.payload).ok())
            .and_then(|result| match result {
                ChatAgentEvent::ToolResult { output, .. } => {
                    ot_api::domain::ui_resource_uri(&output).map(str::to_owned)
                }
                _ => None,
            });
        // The agent worked in the turn's first target (an automation turn's new worktree), else the
        // chat's.
        let target = turn
            .targets
            .first()
            .or_else(|| chat.targets.first())
            .copied()
            .ok_or_else(|| ApiError::NotFound("the chat's working directory".to_owned()))?;
        let checkout = self
            .store
            .get_checkout(target)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("the chat's working directory".to_owned()))?;
        // The servers a turn in this checkout gets (plan c95247a4), prepared as the runner does.
        let instances = self
            .store
            .resolve_effective_mcp(Some(checkout.repository_id))
            .await
            .map_err(store_error)?;
        let prepared = self.mcp.prepare(&instances).await;
        Ok(AppCall {
            cwd: checkout.path.into(),
            spec: server_spec(&prepared, server),
            server: server.to_owned(),
            tool: tool.to_owned(),
            hint,
        })
    }
}

/// The longest device name `pairing.complete` accepts.
pub(crate) const DEVICE_NAME_MAX: usize = 64;

impl Service {
    /// Refuse a call a paired phone or an agent's tool server must not make. (An agent never
    /// reaches these methods, since its method set is an allowlist; this is the second lock.)
    pub(crate) fn local_only(&self, what: &str) -> RpcResult<()> {
        match self.caller {
            Caller::Local => Ok(()),
            Caller::Device(_) | Caller::Anonymous | Caller::Agent { .. } => {
                Err(ApiError::Forbidden(format!("only a local client may {what}")).into())
            }
        }
    }
}

impl Service {
    /// Refuse a change to an automation that only a local client may make, before or after it:
    /// `drafts` are the automation as it is and as it would be.
    ///
    /// For one that runs a command (plan 735b50a9, C17) that is a paired device's. An agent may
    /// propose one, which waits for approval, and is held to its own automations by the store. One
    /// that new issues or pull requests start (plan a499dbeb, A11) is the user's alone: refused to
    /// both.
    fn may_change_automation(&self, drafts: &[&AutomationDraft], verb: &str) -> RpcResult<()> {
        if drafts.iter().any(|draft| draft.spec.watches_items()) {
            let what = format!("{verb} an automation that new issues or pull requests start");
            if self.caller.is_agent() {
                return Err(ApiError::Forbidden(format!("an agent may not {what}")).into());
            }
            return self.local_only(&what);
        }
        if self.caller.is_agent() || drafts.iter().all(|draft| draft.command().is_none()) {
            return Ok(());
        }
        self.local_only(&format!("{verb} an automation that runs a command"))
    }

    /// Who may write the setting `key`: a local client, and for the keys
    /// [`SettingKey::admin_device_may_write`] names (the scoped Settings pages edited from a linked
    /// machine, plan 01a2bf4f) also a paired device, which holds `settings.set` only with `admin`.
    fn settings_writer(&self, key: SettingKey, what: &str) -> RpcResult<()> {
        match &self.caller {
            Caller::Device(_) if key.admin_device_may_write() => Ok(()),
            _ => self.local_only(what),
        }
    }

    /// Who may see and settle access requests: a local client, or a device whose registered
    /// methods include these (it holds `admin`; the second lock against any other caller).
    /// Refuse an agent whose usage `otd` cannot read.
    fn usage_provider(&self, agent: &str) -> RpcResult<()> {
        if self.usage.agents().any(|known| known == agent) {
            return Ok(());
        }
        invalid(&format!("no usage can be read for an agent called {agent}"))
    }

    fn approver(&self, what: &str) -> RpcResult<()> {
        match self.caller {
            Caller::Local | Caller::Device(_) => Ok(()),
            Caller::Anonymous | Caller::Agent { .. } => {
                Err(ApiError::Forbidden(format!("only a paired admin may {what}")).into())
            }
        }
    }
}

impl Service {
    /// `chat.send`, and `chat.startWithSecrets`, whose `secrets` are put in files of the new chat
    /// before its first turn starts.
    async fn send_chat(
        &self,
        chat_id: Option<ChatId>,
        mut prompt: String,
        driver: Option<String>,
        settings: Option<TurnSettings>,
        attachments: Option<Vec<AttachmentId>>,
        secrets: Vec<ReadSecret>,
    ) -> RpcResult<ChatSent> {
        self.refuse_while_updating()?;
        let title = derive_title(&prompt);
        if title.is_empty() {
            return invalid("a prompt needs words");
        }
        if let Some(reason) = prompt_length_refusal(prompt.chars().count()) {
            return invalid(&reason);
        }
        let attachments = attachments.unwrap_or_default();
        check_turn_attachments(&attachments)?;
        if self.caller.is_agent() {
            agent_send_allowed(chat_id, driver.as_deref(), settings.as_ref())?;
        }
        let given = settings.unwrap_or_default();
        let run = given.command_run_id;
        let run_ceiling = self.script_ceiling(run).await?;
        let goal = given
            .goal
            .map(|goal| goal.turn_limit.unwrap_or(DEFAULT_GOAL_TURNS));
        if goal.is_some_and(|limit| !(1..=MAX_GOAL_TURNS).contains(&limit)) {
            return invalid(&format!("a goal takes 1 to {MAX_GOAL_TURNS} turns"));
        }
        let subject = given.subject;
        let new_chat_plan = given.plan_id.filter(|_| chat_id.is_none());
        if let Some(plan_id) = new_chat_plan {
            if run.is_some() {
                return invalid("a thread a command run starts cannot be a plan's thread");
            }
            self.ensure_plan(plan_id).await?;
        }
        if let Some(subject) = subject {
            self.ensure_plan(subject.plan_id).await?;
        }
        if given.worktree.is_some() {
            if chat_id.is_some() {
                return invalid("only a new chat can start in a new worktree");
            }
            if given
                .targets
                .as_ref()
                .is_some_and(|targets| !targets.is_empty())
            {
                return invalid("a chat in a new worktree takes no targets");
            }
        }
        let worktree = match &given.worktree {
            Some(wanted) => Some(self.check_new_worktree(wanted).await?),
            None => None,
        };
        let existing = match chat_id {
            Some(id) => {
                let chat = self.require_chat(id).await?;
                refuse_native(&chat)?;
                if chat.deleted_at.is_some() {
                    return invalid("the chat is deleted; restore it first");
                }
                if chat.archived_at.is_some() {
                    return Err(
                        ApiError::Conflict(Conflict::ChatArchived { chat_id: chat.id }).into(),
                    );
                }
                self.refuse_continued(&chat).await?;
                if let Some(gone) = Self::own_folder_gone(&chat) {
                    return invalid(&gone);
                }
                Some(chat)
            }
            None => None,
        };
        // Naming another driver on an existing chat switches its agent (below).
        let switching = existing
            .as_ref()
            .zip(driver.as_deref())
            .is_some_and(|(chat, named)| named != chat.driver);
        let driver = match (&existing, driver) {
            (Some(_), Some(named)) if switching => named,
            (Some(chat), _) => chat.driver.clone(),
            (None, named) => named.unwrap_or_else(|| DEFAULT_CHAT_DRIVER.to_owned()),
        };
        if driver == ot_agents::local::ID {
            // The models are the endpoint's: check the turn against what it serves now.
            self.refresh_local_models(false, KeyUse::Read).await;
        }
        let caps = match &existing {
            Some(chat) if !switching => self.chat_driver_caps(chat).await?,
            _ => self.driver_caps(&driver).await?,
        };
        let explicit_access = given.access.is_some();
        let given_browser = given.browser;
        let given_devices = given.devices;
        // A new chat's browser profile: checked here, before anything is written.
        let given_profile = given.browser_profile_id.filter(|_| existing.is_none());
        if let Some(profile) = given_profile {
            self.store
                .browser_profile(profile)
                .await
                .map_err(store_error)?;
        }
        let ceiling = match &existing {
            Some(chat) => AccessCeiling::lower(self.access_ceiling(chat.id).await?, run_ceiling),
            None => run_ceiling,
        };
        let mut lost = Vec::new();
        let mut settings = match existing.as_ref().filter(|_| switching) {
            Some(chat) => {
                let (base, notes) =
                    switch_base(chat, &caps, &given, ceiling.as_ref().map(|c| c.access))?;
                lost = notes;
                self.resolve_chat_settings(&caps, given, Some(&base))
                    .await?
            }
            None => {
                self.resolve_chat_settings(&caps, given, existing.as_ref())
                    .await?
            }
        };
        Self::hold_to_ceiling(&mut settings, &caps, explicit_access, ceiling.as_ref())?;
        if existing
            .as_ref()
            .is_some_and(|chat| switching && chat.browser)
            && !caps.mcp
        {
            lost.push(format!(
                "{} cannot take MCP servers, so the browser is off for this thread.",
                caps.name
            ));
        }

        let mut repositories = self.repositories_of(&settings.targets).await?;
        repositories.extend(worktree.iter().flat_map(PendingWorktree::repositories));
        if let Some(chat) = &existing {
            let joining = self.store.chat_pending_repositories(chat.id).await;
            let joining = joining.map_err(store_error)?;
            repositories.extend(joining.iter().map(|more| more.repository_id));
        }
        self.refuse_agent_off(&driver, &repositories).await?;

        // Validated: now write. A chat made for this send is dropped again if the send fails. An
        // existing chat's settings, and a switch of its agent, are written with the send in one
        // transaction (below): the store refuses a switch while a turn is in flight before it
        // writes anything, and a send that fails leaves the chat as it was.
        let created = existing.is_none();
        // A chat that a run started follows the run that uses it now. The user's own stays theirs:
        // a message from a script must not take it out of their list.
        let of_a_run = existing
            .as_ref()
            .map_or(run, |chat| chat.command_run_id.and(run));
        if let (Some(chat), Some(run)) = (&existing, of_a_run)
            && chat.command_run_id != Some(run)
        {
            self.store
                .set_chat_command_run(chat.id, run)
                .await
                .map_err(store_error)?;
        }
        let previous_driver = existing.as_ref().map(|chat| chat.driver.clone());
        let browser_off = existing
            .as_ref()
            .is_some_and(|chat| switching && chat.browser && !caps.mcp);
        let chat_key = match &existing {
            Some(chat) => chat.id,
            None => {
                let new = NewChat {
                    id: None,
                    title: title.clone(),
                    title_set_by_user: false,
                    driver: driver.clone(),
                    model: settings.model.clone(),
                    effort: settings.effort.clone(),
                    access: settings.access,
                    targets: settings.targets.clone(),
                };
                let chat = match (new_chat_plan, run) {
                    (Some(plan), _) => self.store.create_plan_chat(new, plan).await,
                    (None, Some(run)) => self.store.create_command_run_chat(new, run).await,
                    (None, None) => self.store.create_chat(new).await,
                }
                .map_err(store_error)?;
                if given_browser == Some(true) {
                    self.store
                        .set_chat_browser(chat.id, true)
                        .await
                        .map_err(store_error)?;
                }
                if given_devices == Some(true) {
                    self.store
                        .set_chat_devices(chat.id, true)
                        .await
                        .map_err(store_error)?;
                }
                if given_profile.is_some() {
                    self.store
                        .set_chat_browser_profile(chat.id, given_profile)
                        .await
                        .map_err(store_error)?;
                }
                chat.id
            }
        };
        if !secrets.is_empty() {
            match self.add_secret_files(chat_key, &secrets).await {
                Ok(files) => {
                    prompt.push('\n');
                    for file in files {
                        prompt.push('\n');
                        prompt.push_str(&secret_file_reference(&file.name, &file.path));
                    }
                }
                Err(err) => {
                    // Only a new chat comes with secrets.
                    self.drop_unsent_chat(chat_key).await;
                    return Err(err);
                }
            }
        }
        let replaced = settings
            .replaced_model
            .take()
            .zip(settings.model.clone())
            .map(|(gone, instead)| {
                format!(
                    "{} no longer lists the model {gone}, so this turn runs on {instead}.",
                    caps.name
                )
            });
        let new_turn = NewChatTurn {
            chat_id: chat_key,
            prompt,
            model: settings.model.clone(),
            effort: settings.effort.clone(),
            access: settings.access,
            targets: settings.targets.clone(),
            enqueue: false,
            subject,
            attachments,
        };
        let update = ChatSettingsUpdate {
            model: settings.model.as_deref(),
            effort: settings.effort.as_deref(),
            access: settings.access,
            targets: &settings.targets,
            switch_to: switching.then_some(driver.as_str()),
            browser_off,
        };
        // A worktree started on a pull request's head links that pull request to the thread.
        let pull_link = worktree.as_ref().and_then(|request| {
            let number = ot_chat::worktrees::pull_request_ref_number(request.base.as_deref()?)?;
            Some((request.repository_id, number))
        });
        let sent = match worktree {
            // Only a new chat starts in a new worktree (checked above).
            None if !created => {
                self.store
                    .send_chat_turn_with_settings(new_turn, &update, self.caller.is_agent(), goal)
                    .await
            }
            worktree if goal.is_some() => {
                let request = worktree.map(|request| request.for_chat(chat_key));
                let limit = goal.unwrap_or(DEFAULT_GOAL_TURNS);
                self.store
                    .send_goal_turn(new_turn, request.as_ref(), limit)
                    .await
            }
            Some(request) => {
                let request = request.for_chat(chat_key);
                if self.caller.is_agent() {
                    self.store
                        .send_app_chat_turn_in_worktree(new_turn, &request)
                        .await
                } else {
                    self.store
                        .send_chat_turn_in_worktree(new_turn, &request)
                        .await
                }
            }
            None if self.caller.is_agent() => self.store.send_app_chat_turn(new_turn).await,
            None => self.store.send_chat_turn(new_turn).await,
        };
        let turn = match sent {
            Ok(turn) => turn,
            Err(err) => {
                if created {
                    self.drop_unsent_chat(chat_key).await;
                }
                return Err(store_error(err));
            }
        };
        // Stopping the run stops the chats it has; it may have looked before this one was sent.
        if let Some(run) = of_a_run
            && let Err(why) = self.commands.running(run)
        {
            self.stop_chat_turns(chat_key).await.map_err(store_error)?;
            return invalid(&why);
        }
        if let Some((repository_id, number)) = pull_link {
            self.link_worktree_pull_request(chat_key, repository_id, number)
                .await;
        }
        if let Some(message) = replaced {
            self.chat_warning(&turn, message).await;
        }
        if previous_driver.is_some() {
            for message in lost {
                self.chat_warning(&turn, message).await;
            }
        }
        // The first prompt names a chat that is still called by its default title.
        let chat = if turn.seq == 1 {
            self.store
                .set_derived_title(chat_key, &title)
                .await
                .map_err(store_error)?
        } else {
            // The send also unarchived the chat and marked it read: return it as it stands now.
            self.require_chat(chat_key).await?
        };
        Ok(ChatSent {
            queued: turn.job_id.is_none(),
            chat,
            turn,
        })
    }

    /// Delete the chat made for a send that failed, and the files of the secrets it came with.
    async fn drop_unsent_chat(&self, chat: ChatId) {
        match self.store.chat_secret_files(chat).await {
            Ok(files) => {
                for file in files {
                    if let Err(err) = self.secret_files.remove(file.id, self.now()).await {
                        tracing::warn!(%err, secret = %file.id, "could not delete the file of a secret that was not sent");
                    }
                }
            }
            // The sweep deletes them, as their chat is gone.
            Err(err) => tracing::warn!(%err, "could not list the secrets of a failed send"),
        }
        match self.store.delete_chat(chat).await {
            Ok(_) => self.discard_chat_snapshots(chat).await,
            Err(err) => tracing::warn!(%err, "could not drop the chat of a failed send"),
        }
    }
}

#[async_trait]
impl OtApiServer for Service {
    async fn ping(&self) -> RpcResult<String> {
        Ok("pong".to_owned())
    }

    async fn system_info(&self) -> RpcResult<DaemonInfo> {
        let schema_version = self.store.schema_version().await.map_err(store_error)?;
        let model = self.search.model_status();
        let data_dir = self
            .db_path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let path = self.path.info();
        Ok(DaemonInfo {
            version: ot_api::version::version(),
            track: ot_api::version::track(),
            install_method: ot_api::version::install_method(),
            takes_secrets: true,
            pid: std::process::id(),
            started_at: self.started_at,
            uptime_ms: u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX),
            data_dir: data_dir.display().to_string(),
            schema_version,
            log_dir: self
                .config
                .log_dir
                .as_ref()
                .map(|dir| dir.display().to_string()),
            model: ModelCacheInfo {
                dir: model.dir.display().to_string(),
                present: model.present,
                size_bytes: model.size_bytes,
                loaded: model.loaded,
                idle_drop_ms: u64::try_from(model.idle.as_millis()).unwrap_or(u64::MAX),
            },
            phone_access: self.phone.status().await,
            git: crate::path_env::find_program("git", &path.effective),
            gh: crate::path_env::find_program("gh", &path.effective),
            login_shell: crate::actions::user_shell().map(|shell| shell.display().to_string()),
            path,
            paired_devices: {
                let endpoint = self.pairing.endpoint();
                PairedDevices {
                    supported: endpoint.is_some(),
                    count: self.store.count_devices().await.map_err(store_error)?,
                    fingerprint: endpoint.as_ref().map(|e| e.fingerprint.clone()),
                    listen: endpoint.map(|e| e.listen),
                }
            },
        })
    }

    async fn path_get(&self) -> RpcResult<PathInfo> {
        if matches!(self.caller, Caller::Anonymous) {
            return Err(ApiError::Forbidden("not authenticated".to_owned()).into());
        }
        Ok(self.path.info())
    }

    async fn path_set(&self, update: PathUpdate) -> RpcResult<PathInfo> {
        self.local_only("change extra_path")?;
        let info = self.path.update(&update)?;
        // Agents in a folder just added are looked up again.
        self.drivers.forget();
        Ok(info)
    }

    async fn phone_access_get(&self) -> RpcResult<PhoneAccess> {
        if matches!(self.caller, Caller::Anonymous) {
            return Err(ApiError::Forbidden("not authenticated".to_owned()).into());
        }
        Ok(self.phone.refreshed(self).await)
    }

    async fn endpoints_get(&self) -> RpcResult<Endpoints> {
        if matches!(self.caller, Caller::Anonymous) {
            return Err(ApiError::Forbidden("not authenticated".to_owned()).into());
        }
        let status = self.phone.refreshed(self).await;
        Ok(Endpoints {
            endpoints: status.endpoints,
            fingerprint: status.fingerprint,
        })
    }

    async fn relay_get(&self) -> RpcResult<RelayAccess> {
        if matches!(self.caller, Caller::Anonymous) {
            return Err(ApiError::Forbidden("not authenticated".to_owned()).into());
        }
        Ok(self.relay.status().await)
    }

    async fn relay_set(&self, update: RelayUpdate) -> RpcResult<RelayAccess> {
        // A phone must never open or close the way around the network it came in by.
        self.local_only("change the relay")?;
        Ok(self.relay.update(self, update).await?)
    }

    async fn webhook_relay_get(&self) -> RpcResult<WebhookRelayStatus> {
        self.local_only("read the webhook relay")?;
        Ok(self.webhook_relay_status().await?)
    }

    async fn webhook_relay_set(&self, update: WebhookRelayUpdate) -> RpcResult<WebhookRelayStatus> {
        self.local_only("change the webhook relay")?;
        Ok(self.webhook_relay_update(update).await?)
    }

    async fn webhook_relay_dismiss(
        &self,
        automation_id: Option<AutomationId>,
    ) -> RpcResult<WebhookRelayStatus> {
        self.local_only("dismiss a webhook relay notice")?;
        Ok(self.dismiss_webhook_notice(automation_id).await?)
    }

    async fn phone_access_set(&self, update: PhoneAccessUpdate) -> RpcResult<PhoneAccess> {
        // A phone must never open, close or re-point the door it came in by.
        self.local_only("change phone access")?;
        Ok(self.phone.update(self, update).await?)
    }

    async fn session_import_scan(&self) -> RpcResult<SessionImportScan> {
        self.local_only("scan the agents' sessions")?;
        Ok(Service::session_import_scan(self).await?)
    }

    async fn session_import_start(
        &self,
        request: SessionImportRequest,
    ) -> RpcResult<SessionImportProgress> {
        self.local_only("import the agents' sessions")?;
        Ok(Service::session_import_start(self, request).await?)
    }

    async fn session_import_progress(&self) -> RpcResult<SessionImportProgress> {
        self.local_only("read the session import")?;
        Ok(Service::session_import_progress(self).await?)
    }

    async fn session_import_cancel(&self) -> RpcResult<SessionImportProgress> {
        self.local_only("cancel the session import")?;
        Ok(Service::session_import_cancel(self).await?)
    }

    async fn session_import_dismiss_card(&self) -> RpcResult<()> {
        self.local_only("dismiss the import card")?;
        Ok(Service::session_import_dismiss_card(self)?)
    }

    async fn host_stats(&self) -> RpcResult<HostStats> {
        if matches!(self.caller, Caller::Anonymous) {
            return Err(ApiError::Forbidden("not authenticated".to_owned()).into());
        }
        let mut stats = Service::host_stats(self).await?;
        // An agent reads the machine's load, not where the other runs work.
        if matches!(self.caller, Caller::Agent { .. }) {
            stats.runs.iter_mut().for_each(|run| run.cwd = None);
        }
        Ok(stats)
    }

    async fn host_subscribe(&self, pending: PendingSubscriptionSink) -> SubscriptionResult {
        if matches!(self.caller, Caller::Anonymous) {
            pending
                .reject(ApiError::Forbidden("not authenticated".to_owned()))
                .await;
            return Ok(());
        }
        let sink = pending.accept().await?;
        let mut every = tokio::time::interval(crate::host::BUSY_EVERY);
        every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = every.tick() => {
                    // A reading that fails is skipped: the next one may work.
                    if let Ok(stats) = Service::host_stats(self).await {
                        sink.send(serde_json::value::to_raw_value(&stats)?).await?;
                    }
                }
                () = sink.closed() => return Ok(()),
            }
        }
    }

    async fn host_subscribe_notices(&self, pending: PendingSubscriptionSink) -> SubscriptionResult {
        if matches!(self.caller, Caller::Anonymous) {
            pending
                .reject(ApiError::Forbidden("not authenticated".to_owned()))
                .await;
            return Ok(());
        }
        let sink = pending.accept().await?;
        let mut changed = self.host_notices_changed();
        // A reading now, so a client that just connected does not wait for the next idle one.
        let _ = self.sample_host().await;
        loop {
            let notices = changed.borrow_and_update().clone();
            sink.send(serde_json::value::to_raw_value(&notices)?)
                .await?;
            tokio::select! {
                result = changed.changed() => if result.is_err() { return Ok(()) },
                () = sink.closed() => return Ok(()),
            }
        }
    }

    async fn host_stop_run(&self, pid: u32) -> RpcResult<()> {
        self.approver("stop an agent run")?;
        Ok(self
            .stop_host_run(pid, &crate::host_notices::live_owners())
            .await?)
    }

    async fn updates_status(&self) -> RpcResult<UpdateStatus> {
        if matches!(self.caller, Caller::Anonymous) {
            return Err(ApiError::Forbidden("not authenticated".to_owned()).into());
        }
        Ok(Service::updates_status(self).await)
    }

    async fn updates_check(&self, track: Option<String>) -> RpcResult<UpdateStatus> {
        self.approver("check for updates")?;
        Service::updates_check(self, track).await
    }

    async fn updates_apply(&self, now: Option<bool>) -> RpcResult<UpdateStatus> {
        self.approver("install an update")?;
        Service::updates_apply(self, now.unwrap_or_default()).await
    }

    async fn updates_subscribe(&self, pending: PendingSubscriptionSink) -> SubscriptionResult {
        if matches!(self.caller, Caller::Anonymous) {
            pending
                .reject(ApiError::Forbidden("not authenticated".to_owned()))
                .await;
            return Ok(());
        }
        let sink = pending.accept().await?;
        // Subscribe before reading, so no change between the two is lost.
        let mut changed = self.updates_changed();
        let first = Service::updates_status(self).await;
        sink.send(serde_json::value::to_raw_value(&first)?).await?;
        loop {
            tokio::select! {
                state = changed.recv() => {
                    let mut status = Service::updates_status(self).await;
                    // A state passed by already waits for nothing.
                    if let Ok(state) = state && state != status.state {
                        status.state = state;
                        status.waiting_for = Vec::new();
                    }
                    sink.send(serde_json::value::to_raw_value(&status)?).await?;
                }
                () = sink.closed() => return Ok(()),
            }
        }
    }

    async fn themes_list(&self) -> RpcResult<ot_api::PublishedThemes> {
        self.theme_reader()?;
        self.published_themes().await
    }

    async fn themes_subscribe(&self, pending: PendingSubscriptionSink) -> SubscriptionResult {
        if self.theme_reader().is_err() {
            pending
                .reject(ApiError::Forbidden("not authenticated".to_owned()))
                .await;
            return Ok(());
        }
        let sink = pending.accept().await?;
        // Subscribe before reading, so no change between the two is lost.
        let mut changed = self.themes.changes();
        let mut sent = None;
        loop {
            let themes = self.published_themes().await?;
            // Reading the folder can itself be what noticed the change.
            if sent.as_ref() != Some(&themes) {
                sink.send(serde_json::value::to_raw_value(&themes)?).await?;
                sent = Some(themes);
            }
            tokio::select! {
                changed = changed.changed() => if changed.is_err() { return Ok(()) },
                () = sink.closed() => return Ok(()),
            }
        }
    }

    async fn themes_read(&self, id: String) -> RpcResult<ot_api::PublishedThemeFile> {
        self.theme_reader()?;
        self.themes_blocking(move |themes| themes.read(&id)).await
    }

    async fn themes_image(&self, id: String, offset: u64) -> RpcResult<ot_api::ThemeImageChunk> {
        self.theme_reader()?;
        self.themes_blocking(move |themes| themes.image(&id, offset))
            .await
    }

    async fn themes_publish(
        &self,
        name: Option<String>,
        json: String,
        image: Option<ot_api::Base64Bytes>,
    ) -> RpcResult<ot_api::PublishedTheme> {
        self.theme_writer("publish a theme")?;
        self.themes_blocking(move |themes| {
            themes.publish(
                name.as_deref(),
                &json,
                image.as_ref().map(|image| &*image.0),
            )
        })
        .await
    }

    async fn themes_remove(&self, id: String) -> RpcResult<()> {
        self.theme_writer("remove a theme")?;
        self.themes_blocking(move |themes| themes.remove(&id)).await
    }

    async fn themes_set_default(&self, id: String) -> RpcResult<ot_api::ThemeDefault> {
        self.theme_writer("set the default theme")?;
        let now = self.now();
        self.themes_blocking(move |themes| themes.set_default(&id, now))
            .await
    }

    async fn themes_clear_default(&self) -> RpcResult<()> {
        self.theme_writer("clear the default theme")?;
        self.themes_blocking(|themes| themes.clear_default()).await
    }

    async fn storage_summary(&self) -> RpcResult<StorageSummary> {
        if matches!(self.caller, Caller::Anonymous) {
            return Err(ApiError::Forbidden("not authenticated".to_owned()).into());
        }
        Service::storage_summary(self).await
    }

    async fn storage_usage(&self) -> RpcResult<StorageUsage> {
        if matches!(self.caller, Caller::Anonymous) {
            return Err(ApiError::Forbidden("not authenticated".to_owned()).into());
        }
        Service::storage_usage(self).await
    }

    async fn storage_reclaim(&self) -> RpcResult<StorageReclaimed> {
        self.local_only("reclaim storage")?;
        Service::storage_reclaim(self).await
    }

    async fn diagnostics_logs(&self, query: ot_api::LogQuery) -> RpcResult<ot_api::LogPage> {
        self.approver("read the log")?;
        Service::diagnostics_logs(self, query).await
    }

    async fn diagnostics_subscribe_logs(
        &self,
        pending: PendingSubscriptionSink,
        query: ot_api::LogFollow,
    ) -> SubscriptionResult {
        if self.approver("follow the log").is_err() {
            pending
                .reject(ApiError::Forbidden(
                    "only a paired admin may follow the log".to_owned(),
                ))
                .await;
            return Ok(());
        }
        self.follow_logs(pending, query).await
    }

    async fn diagnostics_failures(&self, range: ot_api::TimeRange) -> RpcResult<ot_api::Failures> {
        self.approver("read recent failures")?;
        Service::diagnostics_failures(self, range).await
    }

    async fn diagnostics_traces(&self, range: ot_api::TimeRange) -> RpcResult<ot_api::TraceReport> {
        self.approver("read traces")?;
        Service::diagnostics_traces(self, range).await
    }

    async fn diagnostics_history(
        &self,
        range: ot_api::TimeRange,
    ) -> RpcResult<ot_api::ResourceHistory> {
        self.approver("read the machine's history")?;
        Ok(Service::diagnostics_history(self, range))
    }

    async fn diagnostics_processes(&self) -> RpcResult<ot_api::ProcessList> {
        self.approver("list otd's processes")?;
        Service::diagnostics_processes(self).await
    }

    async fn diagnostics_stop_process(&self, pid: u32, started_at_ms: u64) -> RpcResult<()> {
        self.local_only("stop a process")?;
        Service::diagnostics_stop_process(self, pid, started_at_ms).await
    }

    async fn diagnostics_export_state(&self) -> RpcResult<ot_api::TraceExportState> {
        self.approver("read where traces are sent")?;
        Ok(self.config.trace_export.state())
    }

    async fn diagnostics_export_test(&self) -> RpcResult<ot_api::TraceExportTest> {
        self.approver("send a test span")?;
        self.test_trace_export().await
    }

    async fn storage_retention_preview(
        &self,
        key: SettingKey,
        value: serde_json::Value,
    ) -> RpcResult<RetentionPreview> {
        self.local_only("change how long files are kept")?;
        Service::storage_retention_preview(self, key, &value).await
    }

    async fn wake_get(&self) -> RpcResult<WakeSetting> {
        if matches!(self.caller, Caller::Anonymous) {
            return Err(ApiError::Forbidden("not authenticated".to_owned()).into());
        }
        Ok(self.wake_setting())
    }

    async fn wake_set(&self, update: WakeSettingUpdate) -> RpcResult<WakeSetting> {
        self.local_only("change the wake setting")?;
        Ok(self.wake_update(update).await?)
    }

    async fn keep_awake_get(&self) -> RpcResult<KeepAwakeSetting> {
        if matches!(self.caller, Caller::Anonymous) {
            return Err(ApiError::Forbidden("not authenticated".to_owned()).into());
        }
        Ok(self.keep_awake_setting())
    }

    async fn keep_awake_set(&self, update: KeepAwakeSettingUpdate) -> RpcResult<KeepAwakeSetting> {
        // The hold during turns is an ordinary daemon setting, which an `admin` device changes
        // too; keeping the display on and the Mac unlocked is not.
        if update.enabled.is_some() || !matches!(self.caller, Caller::Device(_)) {
            self.local_only("change the keep-awake setting")?;
        }
        Ok(self.keep_awake_update(&update)?)
    }

    async fn power_get(&self) -> RpcResult<PowerStatus> {
        if matches!(self.caller, Caller::Anonymous) {
            return Err(ApiError::Forbidden("not authenticated".to_owned()).into());
        }
        Ok(self.power_status().await)
    }

    async fn permissions_get(&self) -> RpcResult<Vec<PermissionStatus>> {
        if matches!(self.caller, Caller::Anonymous) {
            return Err(ApiError::Forbidden("not authenticated".to_owned()).into());
        }
        Ok(vec![self.screen_recording_status().await?])
    }

    async fn permissions_request(&self, permission: Permission) -> RpcResult<PermissionStatus> {
        self.local_only("ask for a permission")?;
        match permission {
            Permission::ScreenRecording => Ok(self.ask_screen_recording().await?),
        }
    }

    async fn textgen_get(&self) -> RpcResult<TextGenState> {
        if matches!(self.caller, Caller::Anonymous) {
            return Err(ApiError::Forbidden("not authenticated".to_owned()).into());
        }
        Ok(self.textgen_state().await)
    }

    async fn textgen_set(&self, update: TextGenUpdate) -> RpcResult<TextGenState> {
        self.local_only("change text generation")?;
        Ok(self.textgen_update(update).await?)
    }

    async fn textgen_test(&self, config: Option<TextGenConfig>) -> RpcResult<TextGenTest> {
        self.local_only("test text generation")?;
        Ok(self.textgen_try(config).await)
    }

    async fn secrets_status(&self) -> RpcResult<OnePasswordStatus> {
        self.local_only("read the 1Password settings")?;
        Ok(self.secrets_state().await?)
    }

    async fn secrets_set(&self, update: OnePasswordUpdate) -> RpcResult<OnePasswordStatus> {
        self.local_only("change the 1Password settings")?;
        Ok(self.secrets_update(update).await?)
    }

    async fn secrets_refresh(&self) -> RpcResult<OnePasswordStatus> {
        self.local_only("refresh the 1Password references")?;
        Ok(Self::secrets_reread(self).await?)
    }

    async fn secrets_check(&self, reference: String) -> RpcResult<SecretCheck> {
        self.local_only("check a 1Password reference")?;
        Ok(self.one_password.check(reference).await?)
    }

    async fn textgen_draft_issue(&self, summary: String, report: String) -> RpcResult<TextGenTest> {
        self.local_only("draft an issue")?;
        Ok(self.textgen_draft_issue(&summary, &report).await)
    }

    async fn local_models_get(&self) -> RpcResult<LocalEndpointState> {
        if matches!(self.caller, Caller::Anonymous) {
            return Err(ApiError::Forbidden("not authenticated".to_owned()).into());
        }
        Ok(self.local_models_state())
    }

    async fn local_models_set(&self, update: LocalEndpointUpdate) -> RpcResult<LocalEndpointState> {
        self.local_only("change the local models endpoint")?;
        Ok(self.local_models_update(update)?)
    }

    async fn local_models_test(
        &self,
        config: Option<LocalEndpointConfig>,
    ) -> RpcResult<LocalModelsTest> {
        self.local_only("test the local models endpoint")?;
        Ok(self.local_models_try(config).await)
    }

    async fn agent_models_list(&self) -> RpcResult<Vec<AgentModels>> {
        if matches!(self.caller, Caller::Anonymous) {
            return Err(ApiError::Forbidden("not authenticated".to_owned()).into());
        }
        Ok(self.agent_models_list().await)
    }

    async fn agent_models_save(
        &self,
        driver: String,
        id: String,
        name: Option<String>,
        context_window: Option<u64>,
    ) -> RpcResult<Vec<AgentModels>> {
        self.local_only("change an agent's models")?;
        self.agent_model_save(&driver, &id, name, context_window)?;
        Ok(self.agent_models_list().await)
    }

    async fn agent_models_remove(&self, driver: String, id: String) -> RpcResult<Vec<AgentModels>> {
        self.local_only("change an agent's models")?;
        self.agent_model_remove(&driver, &id)?;
        Ok(self.agent_models_list().await)
    }

    async fn browser_status(
        &self,
        profile_id: Option<BrowserProfileId>,
    ) -> RpcResult<BrowserStatus> {
        self.browser_status_now(profile_id).await
    }

    async fn browser_open(&self, profile_id: Option<BrowserProfileId>) -> RpcResult<BrowserOpened> {
        self.local_only("open the browser")?;
        self.browser_open_now(profile_id).await
    }

    async fn browser_clear_profile(
        &self,
        profile_id: Option<BrowserProfileId>,
    ) -> RpcResult<BrowserStatus> {
        self.local_only("clear the browser profile")?;
        self.browser_clear_now(profile_id).await
    }

    async fn browser_profiles_list(&self) -> RpcResult<Vec<BrowserProfile>> {
        self.local_only("list browser profiles")?;
        self.browser_profiles_now().await
    }

    async fn browser_profiles_create(
        &self,
        profile: NewBrowserProfile,
    ) -> RpcResult<BrowserProfile> {
        self.local_only("add a browser profile")?;
        self.browser_profile_create_now(profile).await
    }

    async fn browser_profiles_rename(
        &self,
        id: BrowserProfileId,
        name: String,
    ) -> RpcResult<BrowserProfile> {
        self.local_only("rename a browser profile")?;
        self.browser_profile_rename_now(id, &name).await
    }

    async fn browser_profiles_set_default(
        &self,
        id: BrowserProfileId,
    ) -> RpcResult<BrowserProfile> {
        self.local_only("change the default browser profile")?;
        self.browser_profile_set_default_now(id).await
    }

    async fn browser_profiles_delete(
        &self,
        id: BrowserProfileId,
    ) -> RpcResult<Vec<BrowserProfile>> {
        self.local_only("delete a browser profile")?;
        self.browser_profile_delete_now(id).await
    }

    async fn browser_import_sources(&self) -> RpcResult<Vec<BrowserImportSource>> {
        self.local_only("list browsers to import sign-ins from")?;
        self.browser_import_sources_now().await
    }

    async fn browser_import_sites(
        &self,
        browser: String,
        profile: String,
    ) -> RpcResult<BrowserImportSites> {
        self.local_only("list a browser's sites to import sign-ins from")?;
        self.browser_import_sites_now(&browser, &profile).await
    }

    async fn browser_import_cookies(
        &self,
        profile_id: Option<BrowserProfileId>,
        browser: String,
        profile: String,
        hosts: Vec<String>,
    ) -> RpcResult<BrowserImported> {
        self.local_only("import sign-ins")?;
        self.browser_import_cookies_now(profile_id, &browser, &profile, &hosts)
            .await
    }

    async fn browser_ensure(
        &self,
        grant: Option<String>,
        profile_id: Option<BrowserProfileId>,
    ) -> RpcResult<BrowserEndpoint> {
        if profile_id.is_some() && self.caller.is_agent() {
            return Err(ApiError::Invalid(
                "an agent cannot pick a browser profile: it uses its thread's".to_owned(),
            )
            .into());
        }
        self.browser_ensure_now(grant, profile_id).await
    }

    async fn browser_check_grant(&self, grant: String) -> RpcResult<bool> {
        Ok(self.browser_grants().lookup(&grant).is_some())
    }

    async fn browser_pages_create(&self) -> RpcResult<ChatId> {
        self.browser_pages_create_now().await
    }

    async fn browser_pages_remove(&self, page_id: ChatId) -> RpcResult<bool> {
        self.browser_pages_remove_now(page_id).await
    }

    async fn browser_tabs_list(&self, chat_id: ChatId) -> RpcResult<BrowserTabs> {
        self.browser_tabs_list_now(chat_id).await
    }

    async fn browser_tabs_open(&self, chat_id: ChatId, url: String) -> RpcResult<BrowserTab> {
        self.browser_tabs_open_now(chat_id, &url).await
    }

    async fn browser_tabs_close(&self, tab_id: BrowserTabId) -> RpcResult<BrowserTabs> {
        self.browser_tabs_close_now(tab_id).await
    }

    async fn browser_tabs_select(&self, tab_id: BrowserTabId) -> RpcResult<BrowserTabs> {
        self.browser_tabs_select_now(tab_id).await
    }

    async fn browser_tabs_move(&self, tab_id: BrowserTabId, index: u32) -> RpcResult<BrowserTabs> {
        self.browser_tabs_move_now(tab_id, index).await
    }

    async fn browser_tabs_navigate(&self, tab_id: BrowserTabId, url: String) -> RpcResult<()> {
        self.browser_tabs_navigate_now(tab_id, &url).await
    }

    async fn browser_tabs_back(&self, tab_id: BrowserTabId) -> RpcResult<()> {
        self.browser_tabs_back_now(tab_id).await
    }

    async fn browser_tabs_forward(&self, tab_id: BrowserTabId) -> RpcResult<()> {
        self.browser_tabs_forward_now(tab_id).await
    }

    async fn browser_tabs_reload(&self, tab_id: BrowserTabId) -> RpcResult<()> {
        self.browser_tabs_reload_now(tab_id).await
    }

    async fn browser_tabs_stop(&self, tab_id: BrowserTabId) -> RpcResult<()> {
        self.browser_tabs_stop_now(tab_id).await
    }

    async fn browser_tabs_input(
        &self,
        tab_id: BrowserTabId,
        viewport: BrowserViewport,
        input: BrowserInput,
    ) -> RpcResult<()> {
        self.browser_tabs_input_now(tab_id, viewport, input).await
    }

    async fn browser_tabs_find(
        &self,
        tab_id: BrowserTabId,
        query: String,
        index: u32,
    ) -> RpcResult<BrowserFound> {
        self.browser_tabs_find_now(tab_id, &query, index).await
    }

    async fn browser_tabs_pick(
        &self,
        tab_id: BrowserTabId,
        viewport: BrowserViewport,
        action: ot_api::BrowserPickAction,
        x: f64,
        y: f64,
    ) -> RpcResult<ot_api::BrowserPicked> {
        self.browser_tabs_pick_now(tab_id, viewport, action, x, y)
            .await
    }

    async fn browser_tabs_capture(
        &self,
        tab_id: BrowserTabId,
        viewport: BrowserViewport,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    ) -> RpcResult<ot_api::BrowserCaptured> {
        self.browser_tabs_capture_now(tab_id, viewport, (x, y, width, height))
            .await
    }

    async fn browser_tabs_record_start(
        &self,
        tab_id: BrowserTabId,
    ) -> RpcResult<ot_api::BrowserRecordingStarted> {
        self.browser_tabs_record_start_now(tab_id).await
    }

    async fn browser_tabs_record_stop(
        &self,
        tab_id: BrowserTabId,
    ) -> RpcResult<ot_api::BrowserRecording> {
        self.browser_tabs_record_stop_now(tab_id).await
    }

    async fn browser_tabs_resize(
        &self,
        tab_id: BrowserTabId,
        viewer: u64,
        viewport: BrowserViewport,
    ) -> RpcResult<()> {
        self.browser_tabs_resize_now(tab_id, viewer, viewport)
    }

    async fn browser_tabs_subscribe(
        &self,
        pending: PendingSubscriptionSink,
        chat_id: ChatId,
    ) -> SubscriptionResult {
        self.browser_tabs_subscribe_now(pending, chat_id).await
    }

    async fn browser_tabs_stream(
        &self,
        pending: PendingSubscriptionSink,
        tab_id: BrowserTabId,
        viewport: BrowserViewport,
    ) -> SubscriptionResult {
        self.browser_tabs_stream_now(pending, tab_id, viewport)
            .await
    }

    async fn devices_status(&self) -> RpcResult<ot_api::HostDevicesStatus> {
        Ok(self.devices_status_now().await)
    }

    async fn devices_list(&self) -> RpcResult<Vec<ot_api::HostDevice>> {
        Ok(self.devices_list_now().await)
    }

    async fn devices_start(&self, device_id: String) -> RpcResult<ot_api::HostDevice> {
        self.devices_start_now(&device_id).await
    }

    async fn devices_attach(&self, device_id: String) -> RpcResult<ot_api::HostDevice> {
        self.devices_attach_now(&device_id).await
    }

    async fn devices_stop(&self, device_id: String) -> RpcResult<()> {
        self.devices_stop_now(&device_id).await
    }

    async fn devices_sources_list(&self) -> RpcResult<Vec<ot_api::HostDeviceSource>> {
        Ok(self.device_sources_now().await)
    }

    async fn devices_sources_add(&self, target: String) -> RpcResult<ot_api::HostDeviceSource> {
        self.device_source_add_now(&target).await
    }

    async fn devices_sources_remove(&self, target: String) -> RpcResult<()> {
        self.device_source_remove_now(&target).await
    }

    async fn devices_sources_test(
        &self,
        target: String,
    ) -> RpcResult<Vec<ot_api::HostDeviceSourceCheck>> {
        self.device_source_test_now(&target).await
    }

    async fn devices_versions_check(&self) -> RpcResult<Vec<ot_api::HostDeviceVersions>> {
        Ok(self.device_versions_now().await)
    }

    async fn devices_versions_update(
        &self,
        host: Option<String>,
        helper: ot_api::HostDeviceHelper,
        device_id: Option<String>,
    ) -> RpcResult<bool> {
        self.device_helper_update_now(host, helper, device_id).await
    }

    async fn devices_input(
        &self,
        device_id: String,
        input: ot_api::HostDeviceInput,
    ) -> RpcResult<()> {
        self.devices_input_now(&device_id, input).await
    }

    async fn devices_button(
        &self,
        device_id: String,
        button: ot_api::HostDeviceButton,
    ) -> RpcResult<()> {
        self.devices_button_now(&device_id, button).await
    }

    async fn devices_rotate(
        &self,
        device_id: String,
        rotation: ot_api::HostDeviceRotation,
    ) -> RpcResult<()> {
        self.devices_rotate_now(&device_id, rotation).await
    }

    async fn devices_fold(&self, device_id: String, folded: bool) -> RpcResult<()> {
        self.devices_fold_now(&device_id, folded).await
    }

    async fn devices_controls(&self, device_id: String) -> RpcResult<ot_api::HostDeviceControls> {
        self.devices_controls_now(&device_id).await
    }

    async fn devices_change(
        &self,
        device_id: String,
        change: ot_api::HostDeviceChange,
    ) -> RpcResult<()> {
        self.devices_change_now(&device_id, change).await
    }

    async fn devices_inspect(&self, device_id: String) -> RpcResult<ot_api::HostDeviceInspection> {
        self.devices_inspect_now(&device_id).await
    }

    async fn devices_screenshot(
        &self,
        device_id: String,
    ) -> RpcResult<ot_api::HostDeviceScreenshot> {
        self.devices_screenshot_now(&device_id).await
    }

    async fn devices_resize(&self, viewer: u64, size: ot_api::HostDeviceSize) -> RpcResult<()> {
        self.devices_resize_now(viewer, size)
    }

    async fn devices_stream(
        &self,
        pending: PendingSubscriptionSink,
        device_id: String,
        size: ot_api::HostDeviceSize,
    ) -> SubscriptionResult {
        self.devices_stream_now(pending, &device_id, size).await
    }

    async fn devices_tabs_open(
        &self,
        chat_id: ChatId,
        device_id: String,
        name: String,
        kind: ot_api::HostDeviceKind,
    ) -> RpcResult<ot_api::HostDeviceTabs> {
        self.devices_tabs_open_now(chat_id, &device_id, &name, kind)
            .await
    }

    async fn devices_tabs_close(
        &self,
        chat_id: ChatId,
        device_id: String,
    ) -> RpcResult<ot_api::HostDeviceTabs> {
        self.devices_tabs_close_now(chat_id, &device_id).await
    }

    async fn devices_tabs_select(
        &self,
        chat_id: ChatId,
        device_id: String,
    ) -> RpcResult<ot_api::HostDeviceTabs> {
        self.devices_tabs_select_now(chat_id, &device_id).await
    }

    async fn devices_tabs_subscribe(
        &self,
        pending: PendingSubscriptionSink,
        chat_id: ChatId,
    ) -> SubscriptionResult {
        self.devices_tabs_subscribe_now(pending, chat_id).await
    }

    async fn devices_agent_list(
        &self,
        grant: Option<String>,
    ) -> RpcResult<ot_api::HostDeviceAgentList> {
        self.devices_agent_list_now(grant.as_deref()).await
    }

    async fn devices_agent_act(
        &self,
        grant: Option<String>,
        device_id: String,
        action: ot_api::HostDeviceAction,
    ) -> RpcResult<ot_api::HostDeviceReply> {
        self.devices_agent_act_now(grant.as_deref(), &device_id, action)
            .await
    }

    async fn devices_agent_take_control(
        &self,
        chat_id: ChatId,
        device_id: String,
    ) -> RpcResult<ot_api::HostDeviceTabs> {
        self.devices_agent_take_control_now(chat_id, &device_id)
            .await
    }

    async fn devices_agent_hand_back(
        &self,
        chat_id: ChatId,
        device_id: String,
    ) -> RpcResult<ot_api::HostDeviceTabs> {
        self.devices_agent_hand_back_now(chat_id, &device_id).await
    }

    async fn browser_agent_tabs_attach(
        &self,
        pending: PendingSubscriptionSink,
        grant: String,
    ) -> SubscriptionResult {
        self.browser_agent_tabs_attach_now(pending, &grant).await
    }

    async fn browser_agent_tabs_report(
        &self,
        grant: String,
        process: u64,
        report: BrowserAgentTabReport,
    ) -> RpcResult<()> {
        self.browser_agent_tabs_report_now(&grant, process, report)
    }

    async fn browser_agent_tabs_list(
        &self,
        owner: BrowserAgentOwner,
    ) -> RpcResult<BrowserAgentTabs> {
        Ok(self.browser_agent_tabs_list_now(owner))
    }

    async fn browser_agent_tabs_subscribe(
        &self,
        pending: PendingSubscriptionSink,
        owner: BrowserAgentOwner,
    ) -> SubscriptionResult {
        self.browser_agent_tabs_subscribe_now(pending, owner).await
    }

    async fn browser_agent_tabs_stream(
        &self,
        pending: PendingSubscriptionSink,
        owner: BrowserAgentOwner,
        target_id: String,
        viewport: BrowserViewport,
    ) -> SubscriptionResult {
        self.browser_agent_tabs_stream_now(pending, owner, target_id, viewport)
            .await
    }

    async fn browser_agent_tabs_resize(
        &self,
        viewer: u64,
        viewport: BrowserViewport,
    ) -> RpcResult<()> {
        self.browser_agent_tabs_resize_now(viewer, viewport)
    }

    async fn browser_agent_tabs_take_control(
        &self,
        owner: BrowserAgentOwner,
        target_id: String,
    ) -> RpcResult<()> {
        self.browser_agent_tabs_take_control_now(owner, &target_id)
    }

    async fn browser_agent_tabs_hand_back(
        &self,
        owner: BrowserAgentOwner,
        target_id: String,
    ) -> RpcResult<()> {
        self.browser_agent_tabs_hand_back_now(owner, &target_id)
            .await
    }

    async fn browser_agent_tabs_input(
        &self,
        owner: BrowserAgentOwner,
        target_id: String,
        viewport: BrowserViewport,
        input: BrowserInput,
    ) -> RpcResult<()> {
        self.browser_agent_tabs_input_now(owner, &target_id, viewport, input)
            .await
    }

    async fn pairing_begin(&self, scopes: Option<DeviceScopes>) -> RpcResult<PairingInvite> {
        self.local_only("start pairing")?;
        // The code carries where this Mac is now, not where it was at start.
        let _ = self.phone.refreshed(self).await;
        self.pairing.begin(scopes.unwrap_or(DeviceScopes::FULL)).map_err(|refusal| match refusal {
            Refusal::Unavailable => ApiError::Invalid(
                "phone access is off: turn it on (`ot phone-access on`, or Settings) to pair phones".to_owned(),
            )
            .into(),
            Refusal::Invalid | Refusal::TooManyAttempts | Refusal::TooManyRequests => {
                ApiError::Internal("could not start pairing".to_owned()).into()
            }
        })
    }

    async fn machines_list(&self) -> RpcResult<Vec<ot_api::LinkedMachine>> {
        self.machines_list_now().await
    }

    async fn machines_link(
        &self,
        target: String,
        name: Option<String>,
    ) -> RpcResult<ot_api::LinkedMachine> {
        self.machines_link_now(target, name).await
    }

    async fn machines_request_link(
        &self,
        address: String,
        name: Option<String>,
    ) -> RpcResult<ot_api::PendingLink> {
        self.machines_request_link_now(address, name).await
    }

    async fn machines_pending(&self) -> RpcResult<Vec<ot_api::PendingLink>> {
        self.machines_pending_now()
    }

    async fn machines_cancel_link(&self, id: String) -> RpcResult<()> {
        self.machines_cancel_link_now(&id)
    }

    async fn machines_rename(
        &self,
        name: String,
        new_name: String,
    ) -> RpcResult<ot_api::LinkedMachine> {
        self.machines_rename_now(name, new_name).await
    }

    async fn machines_unlink(&self, name: String) -> RpcResult<bool> {
        self.machines_unlink_now(name).await
    }

    async fn machines_test_ssh(&self, target: String) -> RpcResult<ot_api::SshTest> {
        self.machines_test_ssh_now(target).await
    }

    async fn machines_ssh_aliases(&self) -> RpcResult<Vec<String>> {
        self.machines_ssh_aliases_now()
    }

    async fn machines_ssh_login(&self, target: String) -> RpcResult<TerminalSummary> {
        self.machines_ssh_login_now(target)
    }

    async fn machines_add_ssh(
        &self,
        target: String,
        name: Option<String>,
    ) -> RpcResult<ot_api::LinkedMachine> {
        self.machines_add_ssh_now(target, name).await
    }

    async fn machines_offers(&self) -> RpcResult<Vec<ot_api::MachineOffer>> {
        self.machines_offers_now().await
    }

    async fn machines_accept_offers(
        &self,
        names: Vec<String>,
    ) -> RpcResult<Vec<ot_api::OfferResult>> {
        self.machines_accept_offers_now(names).await
    }

    async fn machines_decline_offers(&self, names: Vec<String>) -> RpcResult<()> {
        self.machines_decline_offers_now(names).await
    }

    async fn device_mint(&self, name: String, scopes: DeviceScopes) -> RpcResult<PairedDevice> {
        self.device_mint_now(name, scopes).await
    }

    async fn machines_credentials(&self, name: String) -> RpcResult<ot_api::MachineCredentials> {
        self.machines_credentials_now(name).await
    }

    async fn machines_seen(&self, name: String, addresses: Vec<String>) -> RpcResult<()> {
        self.machines_seen_now(name, addresses).await
    }

    async fn pairing_request(&self, name: String) -> RpcResult<ot_api::AccessTicket> {
        if !matches!(self.caller, Caller::Anonymous | Caller::Local) {
            return Err(ApiError::Forbidden("this device is already paired".to_owned()).into());
        }
        let name = name.trim();
        if name.is_empty()
            || name.chars().count() > DEVICE_NAME_MAX
            || name.chars().any(char::is_control)
        {
            return invalid("a device name is 1 to 64 characters, with no control characters");
        }
        self.pairing
            .request(name)
            .map_err(|refusal| match refusal {
                Refusal::Unavailable => {
                    ApiError::Invalid("phone access is off on this computer".to_owned())
                }
                Refusal::TooManyRequests => ApiError::Forbidden(
                    "too many devices are waiting for approval; try again in a few minutes"
                        .to_owned(),
                ),
                Refusal::TooManyAttempts => ApiError::Forbidden(
                    "too many wrong codes lately; wait a minute and ask again".to_owned(),
                ),
                Refusal::Invalid => ApiError::Internal("could not ask for access".to_owned()),
            })
            .map_err(Into::into)
    }

    async fn pairing_poll(&self, id: String, secret: String) -> RpcResult<ot_api::AccessOutcome> {
        if !matches!(self.caller, Caller::Anonymous | Caller::Local) {
            return Err(ApiError::Forbidden("this device is already paired".to_owned()).into());
        }
        Ok(self.pairing.poll(&id, &secret))
    }

    async fn pairing_requests(&self) -> RpcResult<Vec<ot_api::AccessRequest>> {
        self.approver("see access requests")?;
        Ok(self.pairing.requests())
    }

    async fn pairing_subscribe_requests(
        &self,
        pending: PendingSubscriptionSink,
    ) -> SubscriptionResult {
        if let Err(err) = self.approver("see access requests") {
            pending.reject(err).await;
            return Ok(());
        }
        let mut changes = self.pairing.watch_requests();
        let sink = pending.accept().await?;
        loop {
            sink.send(serde_json::value::to_raw_value(&self.pairing.requests())?)
                .await?;
            tokio::select! {
                changed = changes.changed() => {
                    if changed.is_err() {
                        return Ok(());
                    }
                }
                () = sink.closed() => return Ok(()),
            }
        }
    }

    async fn pairing_approve(
        &self,
        code: String,
        scopes: Option<DeviceScopes>,
    ) -> RpcResult<Device> {
        self.approver("approve a device")?;
        let (request, name) = self.pairing.claim(&code).map_err(|refusal| match refusal {
            Refusal::TooManyAttempts => {
                ApiError::Forbidden("too many wrong codes; wait a minute and try again".to_owned())
            }
            _ => ApiError::Invalid("no device is waiting with that code".to_owned()),
        })?;
        let scopes = DeviceScopes::new(
            scopes
                .unwrap_or_else(|| ot_api::domain::DevicePreset::Standard.scopes())
                .iter(),
        );
        let made = async {
            let id = DeviceId::new_v7();
            let (token, hash) = new_token(id)
                .map_err(|err| ApiError::Internal(format!("no randomness for a token: {err}")))?;
            let device = self
                .store
                .create_device(id, &name, &hash, scopes)
                .await
                .map_err(|err| ApiError::Internal(err.to_string()))?;
            Ok::<_, ApiError>(PairedDevice { device, token })
        }
        .await;
        match made {
            Ok(paired) => {
                let device = paired.device.clone();
                tracing::info!(device = %device.id, name = %device.name, "approved a device by its code");
                self.pairing.settle(&request, Some(paired));
                Ok(device)
            }
            Err(err) => {
                self.pairing.settle(&request, None);
                Err(err.into())
            }
        }
    }

    async fn pairing_deny(&self, id: String) -> RpcResult<()> {
        self.approver("turn a device down")?;
        if self.pairing.deny(&id) {
            Ok(())
        } else {
            Err(ApiError::NotFound("access request".to_owned()).into())
        }
    }

    async fn pairing_complete(&self, secret: String, name: String) -> RpcResult<PairedDevice> {
        if matches!(self.caller, Caller::Device(_)) {
            return Err(ApiError::Forbidden("this phone is already paired".to_owned()).into());
        }
        let name = name.trim();
        if name.is_empty()
            || name.chars().count() > DEVICE_NAME_MAX
            || name.chars().any(char::is_control)
        {
            return invalid("a device name is 1 to 64 characters, with no control characters");
        }
        let scopes = self
            .pairing
            .complete(&secret)
            .map_err(|refusal| match refusal {
                Refusal::Invalid | Refusal::Unavailable | Refusal::TooManyRequests => {
                    ApiError::Invalid("the pairing code is invalid or has expired".to_owned())
                }
                Refusal::TooManyAttempts => ApiError::Forbidden(
                    "too many wrong pairing codes; wait a minute and start again".to_owned(),
                ),
            })?;
        let id = DeviceId::new_v7();
        let (token, hash) = new_token(id)
            .map_err(|err| ApiError::Internal(format!("no randomness for a token: {err}")))?;
        let device = self
            .store
            .create_device(id, name, &hash, scopes)
            .await
            .map_err(store_error)?;
        tracing::info!(device = %device.id, name = %device.name, "paired a device");
        Ok(PairedDevice { device, token })
    }

    async fn device_list(&self) -> RpcResult<Vec<Device>> {
        match self.caller {
            Caller::Local => self.store.list_devices().await.map_err(store_error),
            Caller::Device(me) => Ok(self
                .store
                .get_device(me)
                .await
                .map_err(store_error)?
                .into_iter()
                .collect()),
            Caller::Anonymous | Caller::Agent { .. } => {
                Err(ApiError::Forbidden("not authenticated".to_owned()).into())
            }
        }
    }

    async fn device_revoke(&self, id: DeviceId) -> RpcResult<()> {
        match self.caller {
            Caller::Local => {}
            Caller::Device(me) if me == id => {}
            Caller::Device(_) | Caller::Anonymous | Caller::Agent { .. } => {
                return Err(
                    ApiError::Forbidden("a device may revoke only itself".to_owned()).into(),
                );
            }
        }
        if !self.store.delete_device(id).await.map_err(store_error)? {
            return Err(ApiError::NotFound("device".to_owned()).into());
        }
        tracing::info!(device = %id, "revoked a device");
        // The row is gone, so no new connection can authenticate; this closes the open ones.
        let _ = self.revoked.send(id);
        Ok(())
    }

    async fn environment_get(&self) -> RpcResult<ot_api::Environment> {
        if matches!(self.caller, Caller::Anonymous) {
            return Err(ApiError::Forbidden("not authenticated".to_owned()).into());
        }
        self.environment().await
    }

    async fn environment_rename(&self, name: Option<String>) -> RpcResult<ot_api::Environment> {
        // A device needs `admin` (its registered methods say so); the other callers are refused here.
        if matches!(self.caller, Caller::Anonymous | Caller::Agent { .. }) {
            return Err(ApiError::Forbidden("not authenticated".to_owned()).into());
        }
        let name = match name {
            Some(name) => {
                Some(ot_api::clean_name(&name).map_err(|why| ApiError::Invalid(why.to_owned()))?)
            }
            None => None,
        };
        self.store
            .set_environment_name(name.as_deref())
            .await
            .map_err(store_error)?;
        tracing::info!("renamed this environment");
        self.themes.announce();
        self.environment().await
    }

    async fn device_rename(&self, id: DeviceId, name: String) -> RpcResult<Device> {
        match self.caller {
            Caller::Local => {}
            Caller::Device(me) if me == id => {}
            Caller::Device(me) => {
                let admin = self
                    .store
                    .get_device(me)
                    .await
                    .map_err(store_error)?
                    .is_some_and(|device| device.scopes.contains(DeviceScope::Admin));
                if !admin {
                    return Err(ApiError::Forbidden(
                        "a device may rename only itself without admin access".to_owned(),
                    )
                    .into());
                }
            }
            Caller::Anonymous | Caller::Agent { .. } => {
                return Err(ApiError::Forbidden("not authenticated".to_owned()).into());
            }
        }
        let name = ot_api::clean_name(&name).map_err(|why| ApiError::Invalid(why.to_owned()))?;
        if !self
            .store
            .rename_device(id, &name)
            .await
            .map_err(store_error)?
        {
            return Err(ApiError::NotFound("device".to_owned()).into());
        }
        self.store
            .get_device(id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("device".to_owned()).into())
    }

    async fn device_set_scopes(&self, id: DeviceId, scopes: DeviceScopes) -> RpcResult<Device> {
        // A Local caller is the user; a device needs `admin`, which its registered methods already
        // say (this method is in the admin list), so only the other callers are refused here.
        if matches!(self.caller, Caller::Anonymous | Caller::Agent { .. }) {
            return Err(ApiError::Forbidden("not authenticated".to_owned()).into());
        }
        let scopes = DeviceScopes::new(scopes.iter());
        if !self
            .store
            .set_device_scopes(id, scopes)
            .await
            .map_err(store_error)?
        {
            return Err(ApiError::NotFound("device".to_owned()).into());
        }
        let device = self
            .store
            .get_device(id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("device".to_owned()))?;
        tracing::info!(device = %id, scopes = ?scopes, "changed a device's scopes");
        // Its open connections were registered with the old scopes: close them. The token is still
        // good, so the device reconnects with the new ones.
        let _ = self.rescoped.send(id);
        Ok(device)
    }

    async fn agent_client_list(&self) -> RpcResult<Vec<AgentClient>> {
        self.list_agent_clients().await
    }

    async fn agent_client_issue(&self, client: NewAgentClient) -> RpcResult<IssuedAgentClient> {
        self.issue_agent_client(client).await
    }

    async fn agent_client_set_tier(
        &self,
        id: AgentClientId,
        tier: AgentTier,
    ) -> RpcResult<AgentClient> {
        self.set_agent_client_tier(id, tier).await
    }

    async fn agent_client_renew(&self, id: AgentClientId) -> RpcResult<IssuedAgentClient> {
        self.renew_agent_client(id).await
    }

    async fn agent_client_revoke(&self, id: AgentClientId) -> RpcResult<()> {
        self.revoke_agent_client(id).await
    }

    async fn agent_client_current(&self) -> RpcResult<Option<AgentClient>> {
        self.current_agent_client().await
    }

    async fn agent_client_issuer(&self) -> RpcResult<Option<String>> {
        Ok(self.sign_in.issuer())
    }

    async fn system_shutdown(&self) -> RpcResult<()> {
        self.local_only("shut the daemon down")?;
        tracing::info!("shutdown requested over the API");
        self.shutdown_requested.notify_one();
        Ok(())
    }

    async fn plan_create(&self, plan: NewPlan) -> RpcResult<Plan> {
        if plan.title.trim().is_empty() {
            return Err(ApiError::Invalid("a plan needs a title".to_owned()).into());
        }
        self.store.create_plan(plan).await.map_err(store_error)
    }

    async fn plan_create_many(&self, plans: Vec<PlanDraft>) -> RpcResult<Vec<Plan>> {
        if plans.iter().any(|draft| draft.plan.title.trim().is_empty()) {
            return invalid("a plan needs a title");
        }
        self.store.create_plans(plans).await.map_err(store_error)
    }

    async fn plan_get(&self, id: PlanId) -> RpcResult<Option<Plan>> {
        self.store.get_plan(id).await.map_err(store_error)
    }

    async fn plan_tags(&self, id: PlanId) -> RpcResult<Vec<PlanTag>> {
        self.store.plan_tags(id).await.map_err(store_error)
    }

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
    ) -> RpcResult<PlanPage> {
        let sort = sort.unwrap_or_default();
        let after = after
            .map(|cursor| match sort {
                PlanSort::Title => cursor
                    .decode_title::<PlanId>()
                    .map(|(title, id)| PlanKey::Title(title, id)),
                PlanSort::Created | PlanSort::Updated => cursor
                    .decode::<PlanId>()
                    .map(|(at, id)| PlanKey::At(at, id)),
            })
            .transpose()?;
        let rows = self
            .store
            .query_plans(PlanPageQuery {
                after,
                limit: plan_page_limit(limit),
                statuses,
                project_id,
                repository_id,
                no_project: no_project.unwrap_or(false),
                title,
                sort,
            })
            .await
            .map_err(store_error)?;
        Ok(PlanPage {
            page: Page {
                items: rows.items,
                next: rows.next.map(|key| match key {
                    PlanKey::At(at, id) => Cursor::new(at, id),
                    PlanKey::Title(title, id) => Cursor::for_title(&title, id),
                }),
            },
            counts: rows.counts,
        })
    }

    async fn plan_run_target(&self, plan_id: PlanId) -> RpcResult<RunTarget> {
        self.store
            .resolve_run_target(plan_id)
            .await
            .map_err(store_error)
    }

    async fn plan_context_effective(&self, plan_id: PlanId) -> RpcResult<PlanContext> {
        self.plan_context(plan_id).await
    }

    async fn plan_context_set_override(
        &self,
        plan_id: PlanId,
        item_id: ContextItemId,
        mode: ContextOverrideMode,
    ) -> RpcResult<PlanContext> {
        self.set_plan_context(plan_id, item_id, mode).await
    }

    async fn plan_context_clear_override(
        &self,
        plan_id: PlanId,
        item_id: ContextItemId,
    ) -> RpcResult<PlanContext> {
        self.clear_plan_context(plan_id, item_id).await
    }

    async fn plan_context_promote(
        &self,
        plan_id: PlanId,
        item_id: ContextItemId,
    ) -> RpcResult<PlanContext> {
        self.promote_plan_context(plan_id, item_id).await
    }

    async fn plan_link_issue(
        &self,
        plan_id: PlanId,
        reference: String,
    ) -> RpcResult<Vec<PlanIssueLink>> {
        Self::plan_link_issue(self, plan_id, &reference).await
    }

    async fn plan_unlink_issue(
        &self,
        plan_id: PlanId,
        repository_id: RepositoryId,
        key: String,
    ) -> RpcResult<Vec<PlanIssueLink>> {
        Self::plan_unlink_issue(self, plan_id, repository_id, &key).await
    }

    async fn plan_issue_links(&self, plan_id: PlanId) -> RpcResult<Vec<PlanIssueLink>> {
        Self::plan_issue_links(self, plan_id).await
    }

    async fn plan_update(&self, id: PlanId, patch: PlanPatch) -> RpcResult<Plan> {
        if patch.title.as_deref().is_some_and(blank) {
            return invalid("a plan needs a title");
        }
        if patch.author.as_deref().is_some_and(blank)
            || patch.category.as_deref().is_some_and(blank)
        {
            return invalid("a plan needs an author and a category");
        }
        self.store.update_plan(id, patch).await.map_err(store_error)
    }

    async fn task_create(&self, task: NewTask) -> RpcResult<Task> {
        if task.title.trim().is_empty() {
            return Err(ApiError::Invalid("a task needs a title".to_owned()).into());
        }
        check_wave(task.wave)?;
        self.store.create_task(task).await.map_err(store_error)
    }

    async fn task_create_many(&self, tasks: Vec<TaskDraft>) -> RpcResult<Vec<Task>> {
        for draft in &tasks {
            if draft.task.title.trim().is_empty() {
                return invalid("a task needs a title");
            }
            check_wave(draft.task.wave)?;
        }
        self.store.create_tasks(tasks).await.map_err(store_error)
    }

    async fn task_get(&self, id: TaskId) -> RpcResult<Option<Task>> {
        self.store.get_task(id).await.map_err(store_error)
    }

    async fn task_list_by_plan(&self, plan_id: PlanId) -> RpcResult<Vec<Task>> {
        self.store.list_tasks(plan_id).await.map_err(store_error)
    }

    async fn task_list_by_category(
        &self,
        category: String,
        plan_id: Option<PlanId>,
        status: Option<WorkStatus>,
        limit: Option<u32>,
    ) -> RpcResult<Vec<Task>> {
        self.store
            .list_tasks_by_category(
                &category,
                plan_id,
                status,
                ot_api::task_by_category_limit(limit),
            )
            .await
            .map_err(store_error)
    }

    async fn task_next(&self, plan_id: PlanId) -> RpcResult<NextTask> {
        self.store.next_task(plan_id).await.map_err(store_error)
    }

    async fn task_changes(
        &self,
        id: TaskId,
        sha: Option<String>,
        ignore_whitespace: Option<bool>,
    ) -> RpcResult<ot_api::TaskChanges> {
        Self::task_changes(self, id, sha, ignore_whitespace.unwrap_or(false)).await
    }

    async fn task_review_get(&self, task_id: TaskId) -> RpcResult<ot_api::TaskReview> {
        Self::task_review_get(self, task_id).await
    }

    async fn task_review_add_comment(
        &self,
        task_id: TaskId,
        comment: ot_api::domain::NewTaskReviewComment,
    ) -> RpcResult<ot_api::domain::TaskReviewComment> {
        Self::task_review_add_comment(self, task_id, comment).await
    }

    async fn task_review_update_comment(
        &self,
        id: ot_api::domain::TaskReviewCommentId,
        body: String,
    ) -> RpcResult<ot_api::domain::TaskReviewComment> {
        Self::task_review_update_comment(self, id, &body).await
    }

    async fn task_review_delete_comment(
        &self,
        id: ot_api::domain::TaskReviewCommentId,
    ) -> RpcResult<()> {
        Self::task_review_delete_comment(self, id).await
    }

    async fn task_review_send(
        &self,
        task_id: TaskId,
    ) -> RpcResult<ot_api::domain::TaskReviewRound> {
        Self::task_review_send(self, task_id).await
    }

    async fn task_review_approve(&self, task_id: TaskId) -> RpcResult<Task> {
        Self::task_review_approve(self, task_id).await
    }

    async fn task_update(&self, id: TaskId, patch: TaskPatch) -> RpcResult<Task> {
        if let ot_api::domain::Patch::Set(wave) = patch.wave {
            check_wave(Some(wave))?;
        }
        if patch.title.as_deref().is_some_and(blank) {
            return invalid("a task needs a title");
        }
        // Ending a task at the review gate approves it, which is the reviewer's to do.
        if self.caller.is_agent()
            && patch.status.is_some_and(WorkStatus::is_resolved)
            && let Some(task) = self.store.get_task(id).await.map_err(store_error)?
            && task.in_review()
        {
            return invalid("the task is waiting for the user's review: only they can end it");
        }
        self.store.update_task(id, patch).await.map_err(store_error)
    }

    async fn plan_delete(&self, id: PlanId) -> RpcResult<()> {
        self.store.delete_plan(id).await.map_err(store_error)
    }

    async fn task_delete(&self, id: TaskId) -> RpcResult<()> {
        self.store.delete_task(id).await.map_err(store_error)
    }

    async fn task_reorder(&self, plan_id: PlanId, task_ids: Vec<TaskId>) -> RpcResult<Vec<Task>> {
        self.store
            .reorder_tasks(plan_id, &task_ids)
            .await
            .map_err(store_error)
    }

    async fn run_start(
        &self,
        plan_id: PlanId,
        model: Option<String>,
        branch: Option<String>,
        driver: Option<String>,
    ) -> RpcResult<PlanRun> {
        self.refuse_while_updating()?;
        if model.as_deref().is_some_and(blank)
            || branch.as_deref().is_some_and(blank)
            || driver.as_deref().is_some_and(blank)
        {
            return invalid("a run's model, branch and driver cannot be blank");
        }
        let request = LoopRequest {
            overrides: LoopOverrides {
                driver,
                model,
                ..LoopOverrides::default()
            },
            branch,
        };
        Ok(self.start_plan_loop(plan_id, request).await?.run)
    }

    async fn run_register(
        &self,
        plan_id: PlanId,
        model: Option<String>,
        branch: Option<String>,
        driver: Option<String>,
    ) -> RpcResult<PlanRun> {
        if model.as_deref().is_some_and(blank) || branch.as_deref().is_some_and(blank) {
            return invalid("a run's model and branch cannot be blank");
        }
        let driver = driver.unwrap_or_else(|| ot_loop::DEFAULT_DRIVER.to_owned());
        if blank(&driver) {
            return invalid("a run needs a driver");
        }
        self.store
            .register_run(plan_id, driver, model, branch)
            .await
            .map_err(store_error)
    }

    async fn run_set_checkout(&self, id: RunId, checkout: String) -> RpcResult<PlanRun> {
        if blank(&checkout) {
            return invalid("a checkout needs a path");
        }
        self.store
            .set_run_checkout(id, &checkout)
            .await
            .map_err(store_error)
    }

    async fn run_heartbeat(&self, id: RunId) -> RpcResult<PlanRun> {
        self.store.heartbeat_run(id).await.map_err(store_error)
    }

    async fn run_request_cancel(&self, id: RunId) -> RpcResult<PlanRun> {
        self.store.request_run_cancel(id).await.map_err(store_error)
    }

    async fn run_settle(
        &self,
        id: RunId,
        status: RunStatus,
        head_sha: Option<String>,
        pr_number: Option<i64>,
        reason: Option<String>,
    ) -> RpcResult<RunSettled> {
        if pr_number.is_some_and(|n| n < 1) {
            return invalid("a pull request number starts at 1");
        }
        let mut head_sha = head_sha
            .map(|sha| sha.trim().to_owned())
            .filter(|sha| !sha.is_empty());
        // "Mark recovered" from the app names only the pull request: the commit is the head of
        // the run's worktree, where the work was recovered.
        if status == RunStatus::Completed && pr_number.is_some() && head_sha.is_none() {
            let run = self
                .store
                .get_run(id)
                .await
                .map_err(store_error)?
                .ok_or_else(|| store_error(ot_store::StoreError::NotFound("run")))?;
            if run.status == RunStatus::Failed {
                match recovered_head(&run).await {
                    Ok(sha) => head_sha = Some(sha),
                    Err(why) => {
                        return invalid(&format!(
                            "could not tell which commit run {id} shipped as ({why}); pass headSha"
                        ));
                    }
                }
            }
        }
        let settled = self
            .store
            .settle_run_reporting(
                id,
                status,
                head_sha.as_deref(),
                pr_number,
                None,
                reason.as_deref(),
            )
            .await
            .map_err(store_error)?;
        Ok(RunSettled {
            run: settled.run,
            changed: settled.changed,
        })
    }

    async fn run_hook_event(
        &self,
        run_id: RunId,
        event: String,
        payload: Option<serde_json::Value>,
    ) -> RpcResult<OutputChunk> {
        ot_loop::hook_event(&self.store, run_id, &event, payload.as_ref())
            .await
            .map_err(store_error)
    }

    async fn run_record_skills(
        &self,
        run_id: RunId,
        slugs: Vec<String>,
        source: String,
    ) -> RpcResult<Vec<RunSkill>> {
        if blank(&source) || slugs.iter().any(|slug| blank(slug)) {
            return invalid("a skill needs a slug and a source");
        }
        self.store
            .record_run_skills(run_id, &slugs, source.trim())
            .await
            .map_err(store_error)
    }

    async fn run_skills(&self, run_id: RunId) -> RpcResult<Vec<RunSkill>> {
        self.store.run_skills(run_id).await.map_err(store_error)
    }

    async fn run_list(&self, plan_id: PlanId) -> RpcResult<Vec<PlanRun>> {
        self.store.list_runs(plan_id).await.map_err(store_error)
    }

    async fn run_get(&self, id: RunId) -> RpcResult<Option<PlanRun>> {
        self.runs.get(id).await.map_err(loop_error)
    }

    async fn loop_start(
        &self,
        plan_id: PlanId,
        driver: Option<String>,
        model: Option<String>,
        effort: Option<String>,
        auto_start_children: Option<bool>,
        branch: Option<String>,
    ) -> RpcResult<LoopStarted> {
        self.refuse_while_updating()?;
        let request = LoopRequest {
            overrides: LoopOverrides {
                driver,
                model,
                effort,
                auto_start_children,
            },
            branch,
        };
        check_request(&request)?;
        self.start_plan_loop(plan_id, request).await
    }

    async fn loop_start_many(&self, plan_ids: Vec<PlanId>) -> RpcResult<Vec<LoopStartOutcome>> {
        self.refuse_while_updating()?;
        self.start_plan_loops(plan_ids).await
    }

    async fn loop_get(&self, id: LoopId) -> RpcResult<Option<Loop>> {
        self.store.get_loop(id).await.map_err(store_error)
    }

    async fn loop_active(&self) -> RpcResult<Vec<Loop>> {
        self.store.active_loops().await.map_err(store_error)
    }

    async fn loop_overview(&self, recent_limit: Option<u32>) -> RpcResult<LoopsOverview> {
        let recent = recent_limit
            .unwrap_or(ot_api::RECENT_LOOPS_DEFAULT)
            .clamp(1, ot_api::RECENT_LOOPS_MAX);
        let (active, paused, recent) = self
            .store
            .loop_overview(recent)
            .await
            .map_err(store_error)?;
        let chains = self.store.list_chains().await.map_err(store_error)?;
        let max_concurrent = self
            .store
            .resolve_setting(SettingKey::LoopsMaxConcurrent, None)
            .await
            .map(|resolved| ot_api::domain::loop_slots(&resolved.value))
            .map_err(store_error)?;
        Ok(LoopsOverview {
            max_concurrent: u32::try_from(max_concurrent).unwrap_or(u32::MAX),
            active,
            paused,
            recent,
            chains,
        })
    }

    async fn loop_list_by_plan(&self, plan_id: PlanId) -> RpcResult<Vec<Loop>> {
        self.store.plan_loops(plan_id).await.map_err(store_error)
    }

    async fn loop_resume(&self, id: LoopId) -> RpcResult<LoopStarted> {
        self.resume_loop(id).await
    }

    async fn loop_stop(&self, id: LoopId, stop_children: Option<bool>) -> RpcResult<Loop> {
        self.stop_loop_tree(id, STOPPED_BY_USER, stop_children.unwrap_or(false))
            .await
    }

    async fn loop_children(&self, id: LoopId) -> RpcResult<LoopChildren> {
        Service::loop_children(self, id).await
    }

    async fn loop_delegate(
        &self,
        plan_id: PlanId,
        parent_loop_id: LoopId,
        driver: Option<String>,
        model: Option<String>,
        effort: Option<String>,
        auto_start_children: Option<bool>,
        branch: Option<String>,
    ) -> RpcResult<LoopDelegated> {
        let request = LoopRequest {
            overrides: LoopOverrides {
                driver,
                model,
                effort,
                auto_start_children,
            },
            branch,
        };
        check_request(&request)?;
        self.delegate_loop(parent_loop_id, plan_id, request).await
    }

    async fn chain_delegate(
        &self,
        parent_loop_id: LoopId,
        name: String,
        plan_ids: Option<Vec<PlanId>>,
        settings: Option<ChainSettings>,
        tree: Option<Vec<ChainPlan>>,
    ) -> RpcResult<ChainDetail> {
        if let Some(settings) = &settings {
            let blank_setting = |value: &Option<String>| value.as_deref().is_some_and(blank);
            if blank_setting(&settings.driver)
                || blank_setting(&settings.model)
                || blank_setting(&settings.effort)
            {
                return invalid(
                    "a chain's driver, model and effort cannot be blank; leave one out",
                );
            }
        }
        let (plan_ids, tree) = chain_plans(plan_ids, tree)?;
        self.delegate_chain(parent_loop_id, name, plan_ids, tree, settings)
            .await
    }

    async fn loop_update_settings(&self, id: LoopId, patch: LoopSettingsPatch) -> RpcResult<Loop> {
        self.store
            .update_loop_settings(id, patch)
            .await
            .map_err(store_error)
    }

    async fn loop_delete(&self, id: LoopId) -> RpcResult<()> {
        self.store.delete_loop(id).await.map_err(store_error)
    }

    async fn chain_list(&self) -> RpcResult<Vec<ChainDetail>> {
        self.store.list_chains().await.map_err(store_error)
    }

    async fn chain_get(&self, id: ChainId) -> RpcResult<ChainDetail> {
        self.store.chain(id).await.map_err(store_error)
    }

    async fn chain_create(
        &self,
        name: String,
        plan_ids: Option<Vec<PlanId>>,
        settings: Option<ChainSettings>,
        start: Option<bool>,
        tree: Option<Vec<ChainPlan>>,
    ) -> RpcResult<ChainDetail> {
        let settings = settings.unwrap_or_default();
        let blank_setting = |value: &Option<String>| value.as_deref().is_some_and(blank);
        if blank_setting(&settings.driver)
            || blank_setting(&settings.model)
            || blank_setting(&settings.effort)
        {
            return invalid("a chain's driver, model and effort cannot be blank; leave one out");
        }
        let (plan_ids, tree) = chain_plans(plan_ids, tree)?;
        self.store
            .create_chain(NewChain {
                name,
                settings,
                plan_ids,
                tree,
                parent_loop_id: None,
                access_cap: None,
                start: start.unwrap_or(false),
            })
            .await
            .map_err(store_error)
    }

    async fn chain_delete(&self, id: ChainId) -> RpcResult<()> {
        self.store.delete_chain(id).await.map_err(store_error)
    }

    async fn chain_add(&self, id: ChainId, plan_ids: Vec<PlanId>) -> RpcResult<ChainDetail> {
        self.store
            .chain_add(id, &plan_ids)
            .await
            .map_err(store_error)
    }

    async fn chain_add_under(
        &self,
        id: ChainId,
        plan_ids: Vec<PlanId>,
        parent_plan_id: Option<PlanId>,
    ) -> RpcResult<ChainDetail> {
        self.store
            .chain_add_under(id, &plan_ids, parent_plan_id)
            .await
            .map_err(store_error)
    }

    async fn chain_set_parent(
        &self,
        id: ChainId,
        plan_id: PlanId,
        parent_plan_id: Option<PlanId>,
    ) -> RpcResult<ChainDetail> {
        self.store
            .chain_set_parent(id, plan_id, parent_plan_id)
            .await
            .map_err(store_error)
    }

    async fn chain_reorder_children(
        &self,
        id: ChainId,
        parent_plan_id: Option<PlanId>,
        plan_ids: Vec<PlanId>,
    ) -> RpcResult<ChainDetail> {
        self.store
            .chain_reorder_children(id, parent_plan_id, &plan_ids)
            .await
            .map_err(store_error)
    }

    async fn chain_remove(&self, id: ChainId, plan_id: PlanId) -> RpcResult<ChainDetail> {
        self.store
            .chain_remove(id, plan_id)
            .await
            .map_err(store_error)
    }

    async fn chain_reorder(&self, id: ChainId, plan_ids: Vec<PlanId>) -> RpcResult<ChainDetail> {
        self.store
            .chain_reorder(id, &plan_ids)
            .await
            .map_err(store_error)
    }

    async fn chain_retry(&self, id: ChainId, plan_id: PlanId) -> RpcResult<ChainDetail> {
        self.store
            .chain_retry(id, plan_id)
            .await
            .map_err(store_error)
    }

    async fn chain_clear_finished(&self, id: ChainId) -> RpcResult<ChainDetail> {
        self.store
            .chain_clear_finished(id)
            .await
            .map_err(store_error)
    }

    async fn chain_update_settings(
        &self,
        id: ChainId,
        patch: ChainSettingsPatch,
    ) -> RpcResult<ChainDetail> {
        self.store
            .update_chain_settings(id, patch)
            .await
            .map_err(store_error)
    }

    async fn chain_start(&self, id: ChainId) -> RpcResult<ChainDetail> {
        self.store.start_chain(id).await.map_err(store_error)
    }

    async fn chain_pause(&self, id: ChainId) -> RpcResult<ChainDetail> {
        self.store.pause_chain(id).await.map_err(store_error)
    }

    async fn chain_stop(&self, id: ChainId) -> RpcResult<ChainDetail> {
        self.store.stop_chain(id).await.map_err(store_error)
    }

    async fn session_begin_task(
        &self,
        plan_id: PlanId,
        task_id: TaskId,
        model: Option<String>,
    ) -> RpcResult<WorkSession> {
        self.store
            .begin_task_session(plan_id, task_id, model.as_deref())
            .await
            .map_err(store_error)
    }

    async fn session_end(&self, id: SessionId) -> RpcResult<WorkSession> {
        self.store.end_session(id).await.map_err(store_error)
    }

    async fn session_list(&self, plan_id: PlanId) -> RpcResult<Vec<WorkSession>> {
        self.store.list_sessions(plan_id).await.map_err(store_error)
    }

    async fn output_append(
        &self,
        plan_id: PlanId,
        content: String,
        task_id: Option<TaskId>,
        iteration: Option<i64>,
    ) -> RpcResult<OutputChunk> {
        if content.is_empty() {
            return invalid("output needs content");
        }
        self.store
            .append_output(plan_id, task_id, iteration, &content)
            .await
            .map_err(store_error)
    }

    async fn output_list(
        &self,
        plan_id: PlanId,
        after: Option<i64>,
        task_id: Option<TaskId>,
        limit: Option<i64>,
    ) -> RpcResult<Vec<OutputChunk>> {
        let limit = limit.unwrap_or(OUTPUT_PAGE).clamp(1, OUTPUT_PAGE_MAX);
        self.store
            .list_output(plan_id, after.unwrap_or(0), task_id, limit)
            .await
            .map_err(store_error)
    }

    async fn output_delete(
        &self,
        plan_id: PlanId,
        chunk_id: Option<i64>,
        task_id: Option<TaskId>,
    ) -> RpcResult<u64> {
        self.store
            .delete_output(plan_id, chunk_id, task_id)
            .await
            .map_err(store_error)
    }

    async fn message_post(
        &self,
        plan_id: PlanId,
        kind: MessageKind,
        body: String,
    ) -> RpcResult<PlanMessage> {
        if blank(&body) {
            return invalid("a message needs a body");
        }
        self.store
            .post_message(plan_id, kind, &body)
            .await
            .map_err(store_error)
    }

    async fn message_list(
        &self,
        plan_id: PlanId,
        status: Option<MessageStatus>,
    ) -> RpcResult<Vec<PlanMessage>> {
        self.store
            .list_messages(plan_id, status)
            .await
            .map_err(store_error)
    }

    async fn message_claim(
        &self,
        plan_id: PlanId,
        run_id: Option<RunId>,
        task_id: Option<TaskId>,
    ) -> RpcResult<Vec<PlanMessage>> {
        self.store
            .claim_messages(plan_id, run_id, task_id)
            .await
            .map_err(store_error)
    }

    async fn note_create(&self, note: NewNote) -> RpcResult<Note> {
        if blank(&note.content) {
            return invalid("a note needs content");
        }
        self.store.create_note(note).await.map_err(store_error)
    }

    async fn note_get(&self, id: NoteId) -> RpcResult<Option<Note>> {
        self.store.get_note(id).await.map_err(store_error)
    }

    async fn note_list(&self, tag: Option<String>) -> RpcResult<Vec<Note>> {
        self.store
            .list_notes(tag.as_deref().map(str::trim))
            .await
            .map_err(store_error)
    }

    async fn note_update(&self, id: NoteId, patch: NotePatch) -> RpcResult<Note> {
        if patch.content.as_deref().is_some_and(blank) {
            return invalid("a note needs content");
        }
        self.store.update_note(id, patch).await.map_err(store_error)
    }

    async fn note_delete(&self, id: NoteId) -> RpcResult<()> {
        self.store.delete_note(id).await.map_err(store_error)
    }

    async fn repository_register(&self, repository: NewRepository) -> RpcResult<Repository> {
        self.store
            .register_repository(repository)
            .await
            .map_err(store_error)
    }

    async fn repository_add_folder(
        &self,
        path: String,
        initialise: Option<bool>,
    ) -> RpcResult<AddedFolder> {
        crate::folders::add_folder(
            &self.store,
            &Git::new("git"),
            &path,
            initialise.unwrap_or(false),
        )
        .await
    }

    async fn repository_clone(
        &self,
        url: Option<String>,
        kind: Option<ForgeKind>,
        host: Option<String>,
        owner: Option<String>,
        name: Option<String>,
        destination: Option<String>,
    ) -> RpcResult<CloneStart> {
        self.clone_repository(crate::clone::CloneRequest {
            url,
            kind,
            host,
            owner,
            name,
            destination,
        })
        .await
    }

    async fn repository_create(
        &self,
        name: String,
        destination: Option<String>,
        remote: Option<NewProjectRemote>,
    ) -> RpcResult<CreatedRepository> {
        self.create_repository(name, destination, remote).await
    }

    async fn repository_publish(
        &self,
        repository_id: RepositoryId,
        kind: ForgeKind,
        host: Option<String>,
        owner: Option<String>,
        name: Option<String>,
        private: Option<bool>,
    ) -> RpcResult<PublishedRepository> {
        self.publish_repository(crate::PublishRequest {
            repository_id,
            kind,
            host,
            owner,
            name,
            private,
            description: None,
        })
        .await
    }

    async fn repository_clone_status(&self, job_id: JobId) -> RpcResult<CloneStatus> {
        self.clones
            .status(job_id)
            .ok_or_else(|| ApiError::NotFound(format!("clone {job_id}")).into())
    }

    async fn repository_clone_cancel(&self, job_id: JobId) -> RpcResult<CloneStatus> {
        self.clones
            .cancel(job_id)
            .ok_or_else(|| ApiError::NotFound(format!("clone {job_id}")).into())
    }

    async fn model_status(&self) -> RpcResult<ModelStatus> {
        Ok(self.model_status_now())
    }

    async fn model_fetch(&self) -> RpcResult<ModelFetchStart> {
        self.local_only("download the embedding model")?;
        self.model_fetch_start().await
    }

    async fn model_fetch_cancel(&self) -> RpcResult<ModelStatus> {
        self.local_only("stop the model download")?;
        Ok(self.model_fetch_stop())
    }

    async fn model_subscribe_fetch(&self, pending: PendingSubscriptionSink) -> SubscriptionResult {
        let (state, progress, error, receiver) = self.model_fetches.subscribe();
        let sink = pending.accept().await?;
        let status = self.model_status_with(state, progress, error);
        sink.send(serde_json::value::to_raw_value(
            &ModelFetchEvent::Snapshot { status },
        )?)
        .await?;
        let Some(mut receiver) = receiver else {
            return Ok(());
        };
        loop {
            tokio::select! {
                event = receiver.recv() => match event {
                    Ok(event) => {
                        let last = matches!(
                            event,
                            ModelFetchEvent::Finished
                                | ModelFetchEvent::Failed { .. }
                                | ModelFetchEvent::Cancelled
                        );
                        sink.send(serde_json::value::to_raw_value(&event)?).await?;
                        if last {
                            return Ok(());
                        }
                    }
                    // A missed event cannot be replayed: end the stream; the client reads the
                    // status and joins again.
                    Err(RecvError::Lagged(_) | RecvError::Closed) => return Ok(()),
                },
                () = sink.closed() => return Ok(()),
            }
        }
    }

    async fn repository_subscribe_clone(
        &self,
        pending: PendingSubscriptionSink,
        job_id: JobId,
    ) -> SubscriptionResult {
        let Some((status, receiver)) = self.clones.subscribe(job_id) else {
            pending
                .reject(ApiError::NotFound(format!("clone {job_id}")))
                .await;
            return Ok(());
        };
        let sink = pending.accept().await?;
        sink.send(serde_json::value::to_raw_value(&CloneEvent::Snapshot {
            status,
        })?)
        .await?;
        let Some(mut receiver) = receiver else {
            return Ok(());
        };
        loop {
            tokio::select! {
                event = receiver.recv() => match event {
                    Ok(event) => {
                        let last = matches!(
                            event,
                            CloneEvent::Finished { .. } | CloneEvent::Failed { .. } | CloneEvent::Cancelled
                        );
                        sink.send(serde_json::value::to_raw_value(&event)?).await?;
                        if last {
                            return Ok(());
                        }
                    }
                    // A missed event cannot be replayed: end the stream; the client reads the
                    // status and joins again.
                    Err(RecvError::Lagged(_) | RecvError::Closed) => return Ok(()),
                },
                () = sink.closed() => return Ok(()),
            }
        }
    }

    async fn repository_get(&self, id: RepositoryId) -> RpcResult<Option<Repository>> {
        self.store.get_repository(id).await.map_err(store_error)
    }

    async fn repository_list(&self, include_archived: Option<bool>) -> RpcResult<Vec<Repository>> {
        self.store
            .list_repositories(include_archived.unwrap_or(false))
            .await
            .map_err(store_error)
    }

    async fn repository_activity(&self) -> RpcResult<Vec<RepositoryActivity>> {
        self.store.repository_activity().await.map_err(store_error)
    }

    async fn repository_pull_status(
        &self,
        repository_id: RepositoryId,
    ) -> RpcResult<RepositoryPullStatus> {
        Self::repository_pull_status(self, repository_id).await
    }

    async fn repository_pull_now(
        &self,
        repository_id: RepositoryId,
    ) -> RpcResult<RepositoryPullStatus> {
        Self::repository_pull_now(self, repository_id).await
    }

    async fn repository_skills(&self, repository_id: RepositoryId) -> RpcResult<RepositorySkills> {
        Self::repository_skills(self, repository_id).await
    }

    async fn repository_read_skill(
        &self,
        repository_id: RepositoryId,
        skill_path: String,
        file: Option<String>,
    ) -> RpcResult<SkillFolder> {
        Self::read_repository_skill(self, repository_id, skill_path, file).await
    }

    async fn repository_update(
        &self,
        id: RepositoryId,
        patch: RepositoryPatch,
    ) -> RpcResult<Repository> {
        self.store
            .update_repository(id, patch)
            .await
            .map_err(store_error)
    }

    async fn repository_archive(&self, id: RepositoryId) -> RpcResult<Repository> {
        self.store.archive_repository(id).await.map_err(store_error)
    }

    async fn repository_unarchive(&self, id: RepositoryId) -> RpcResult<Repository> {
        self.store
            .unarchive_repository(id)
            .await
            .map_err(store_error)
    }

    async fn repository_delete(&self, id: RepositoryId) -> RpcResult<()> {
        self.store.delete_repository(id).await.map_err(store_error)
    }

    async fn project_create(&self, project: NewProject) -> RpcResult<ProjectSummary> {
        let summary = self
            .store
            .create_project(project)
            .await
            .map_err(store_error)?;
        self.with_icon(summary).await
    }

    async fn project_get(&self, id: ProjectId) -> RpcResult<Option<ProjectSummary>> {
        match self.store.get_project(id).await.map_err(store_error)? {
            Some(summary) => self.with_icon(summary).await.map(Some),
            None => Ok(None),
        }
    }

    async fn project_list(&self, include_archived: Option<bool>) -> RpcResult<Vec<ProjectSummary>> {
        let summaries = self
            .store
            .list_projects(include_archived.unwrap_or(false))
            .await
            .map_err(store_error)?;
        self.with_icons(summaries).await
    }

    async fn project_pin(&self, id: ProjectId) -> RpcResult<ProjectSummary> {
        let summary = self.store.pin_project(id).await.map_err(store_error)?;
        self.with_icon(summary).await
    }

    async fn project_unpin(&self, id: ProjectId) -> RpcResult<ProjectSummary> {
        let summary = self.store.unpin_project(id).await.map_err(store_error)?;
        self.with_icon(summary).await
    }

    async fn project_archive(&self, id: ProjectId) -> RpcResult<ProjectSummary> {
        let summary = self.store.archive_project(id).await.map_err(store_error)?;
        self.with_icon(summary).await
    }

    async fn project_unarchive(&self, id: ProjectId) -> RpcResult<ProjectSummary> {
        let summary = self
            .store
            .unarchive_project(id)
            .await
            .map_err(store_error)?;
        self.with_icon(summary).await
    }

    async fn project_update(
        &self,
        id: ProjectId,
        patch: ProjectPatch,
    ) -> RpcResult<ProjectSummary> {
        let summary = self
            .store
            .update_project(id, patch)
            .await
            .map_err(store_error)?;
        self.with_icon(summary).await
    }

    async fn project_delete(&self, id: ProjectId) -> RpcResult<()> {
        self.store.delete_project(id).await.map_err(store_error)?;
        self.discovery.sync_watchers(&self.store).await;
        Ok(())
    }

    async fn project_link_repository(
        &self,
        project_id: ProjectId,
        repository_id: RepositoryId,
    ) -> RpcResult<ProjectSummary> {
        let summary = self
            .store
            .link_repository(project_id, repository_id)
            .await
            .map_err(store_error)?;
        self.with_icon(summary).await
    }

    async fn project_add_folder(
        &self,
        project_id: ProjectId,
        path: String,
    ) -> RpcResult<ProjectFolder> {
        let folder =
            crate::folders::add_project_folder(&self.store, &Git::new("git"), project_id, &path)
                .await?;
        if folder.kind == ProjectFolderKind::Root {
            // A scan never fails the add: what it could not do is in its report, and the log.
            let report = self.discovery.scan(&self.store, &folder).await;
            for warning in &report.warnings {
                tracing::warn!(path = folder.path, "discovery: {warning}");
            }
        }
        self.discovery.sync_watchers(&self.store).await;
        Ok(folder)
    }

    async fn project_import_workspace(
        &self,
        project_id: ProjectId,
        path: String,
    ) -> RpcResult<WorkspaceImport> {
        let import =
            crate::folders::import_workspace(&self.store, &Git::new("git"), project_id, &path)
                .await?;
        // A root the import added is scanned as `project.addFolder` scans one.
        for folder in import
            .added
            .iter()
            .filter(|folder| folder.kind == ProjectFolderKind::Root)
        {
            let report = self.discovery.scan(&self.store, folder).await;
            for warning in &report.warnings {
                tracing::warn!(path = folder.path, "discovery: {warning}");
            }
        }
        self.discovery.sync_watchers(&self.store).await;
        Ok(import)
    }

    async fn project_list_folders(&self, project_id: ProjectId) -> RpcResult<Vec<ProjectFolder>> {
        let mut folders = self
            .store
            .list_project_folders(project_id)
            .await
            .map_err(store_error)?;
        // A stat per folder, bounded by the 128-folder cap: what the needs-setup notice reads.
        for folder in &mut folders {
            folder.missing = !tokio::fs::try_exists(&folder.path).await.unwrap_or(true);
        }
        Ok(folders)
    }

    async fn project_remove_folder(
        &self,
        project_id: ProjectId,
        folder_id: ProjectFolderId,
    ) -> RpcResult<ProjectSummary> {
        let summary = self
            .store
            .remove_project_folder(project_id, folder_id)
            .await
            .map_err(store_error)?;
        self.discovery.sync_watchers(&self.store).await;
        self.with_icon(summary).await
    }

    async fn project_rescan_folders(
        &self,
        project_id: ProjectId,
    ) -> RpcResult<Vec<DiscoveryReport>> {
        let folders = self
            .store
            .list_project_folders(project_id)
            .await
            .map_err(store_error)?;
        let mut reports = Vec::with_capacity(folders.len());
        for folder in &folders {
            reports.push(self.discovery.scan(&self.store, folder).await);
        }
        self.discovery.sync_watchers(&self.store).await;
        Ok(reports)
    }

    async fn project_unlink_repository(
        &self,
        project_id: ProjectId,
        repository_id: RepositoryId,
    ) -> RpcResult<ProjectSummary> {
        let summary = self
            .store
            .unlink_repository(project_id, repository_id)
            .await
            .map_err(store_error)?;
        self.with_icon(summary).await
    }

    async fn project_set_avatar(
        &self,
        id: ProjectId,
        mime: String,
        data: Base64Bytes,
    ) -> RpcResult<ProjectSummary> {
        self.store
            .set_avatar(id, &mime, &data.0)
            .await
            .map_err(store_error)?;
        self.store
            .get_project(id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("project".to_owned()).into())
    }

    async fn project_clear_avatar(&self, id: ProjectId) -> RpcResult<()> {
        self.store.clear_avatar(id).await.map_err(store_error)
    }

    async fn project_avatar(&self, id: ProjectId) -> RpcResult<Option<ProjectAvatar>> {
        self.project_avatar_impl(id).await
    }

    async fn project_context_list(
        &self,
        project_id: ProjectId,
    ) -> RpcResult<Vec<ContextItemSummary>> {
        self.store
            .list_context_items(project_id)
            .await
            .map(summaries)
            .map_err(store_error)
    }

    async fn project_context_get(&self, id: ContextItemId) -> RpcResult<Option<ContextItem>> {
        self.store.get_context_item(id).await.map_err(store_error)
    }

    async fn project_context_create(
        &self,
        item: NewContextItem,
        agent_work: Option<AgentWork>,
    ) -> RpcResult<ContextItem> {
        // Who made it comes from the connection, never from an argument (plan 01a26736).
        let creator = if self.caller.is_agent() {
            self.agent_creator(agent_work.unwrap_or_default()).await?
        } else {
            ContextCreator::User
        };
        self.create_context(item, creator).await
    }

    async fn project_context_create_with_image(
        &self,
        item: NewContextItem,
        image: Base64Bytes,
        agent_work: Option<AgentWork>,
    ) -> RpcResult<ContextItem> {
        if item.kind != ot_api::domain::ContextKind::Design
            || !matches!(
                item.source,
                ot_api::domain::NewContextSource::Authored { .. }
            )
        {
            return Err(ApiError::Invalid(
                "an image is an authored design: use kind design and an authored source".to_owned(),
            )
            .into());
        }
        // Checked first, so a bad image adds nothing.
        ot_api::domain::check_context_image(&image.0)
            .map_err(|err| ApiError::Invalid(format!("image: {err}")))?;
        let created = self.project_context_create(item, agent_work).await?;
        match self.store.set_context_image(created.id, &image.0).await {
            Ok(item) => Ok(item),
            Err(err) => {
                // Best effort: do not leave a design with no image behind.
                let _ = self.store.delete_context_item(created.id).await;
                Err(store_error(err))
            }
        }
    }

    async fn project_context_update(
        &self,
        id: ContextItemId,
        patch: ContextItemPatch,
    ) -> RpcResult<ContextItem> {
        self.update_context(id, patch).await
    }

    async fn project_context_delete(&self, id: ContextItemId) -> RpcResult<()> {
        self.store
            .delete_context_item(id)
            .await
            .map_err(store_error)
    }

    async fn project_context_reorder(
        &self,
        project_id: ProjectId,
        item_ids: Vec<ContextItemId>,
    ) -> RpcResult<Vec<ContextItemSummary>> {
        self.store
            .reorder_context_items(project_id, &item_ids)
            .await
            .map(summaries)
            .map_err(store_error)
    }

    async fn project_context_set_image(
        &self,
        id: ContextItemId,
        data: Base64Bytes,
    ) -> RpcResult<ContextItem> {
        self.store
            .set_context_image(id, &data.0)
            .await
            .map_err(store_error)
    }

    async fn project_context_clear_image(&self, id: ContextItemId) -> RpcResult<ContextItem> {
        self.store
            .clear_context_image(id)
            .await
            .map_err(store_error)
    }

    async fn project_context_image(&self, id: ContextItemId) -> RpcResult<Option<ContextImage>> {
        Ok(self
            .store
            .get_context_image(id)
            .await
            .map_err(store_error)?
            .map(|image| ContextImage {
                mime: image.mime,
                data: Base64Bytes(image.bytes),
            }))
    }

    async fn project_context_refresh(&self, id: ContextItemId) -> RpcResult<ContextItem> {
        self.refresh_context(id).await
    }

    async fn project_context_cancel_refresh(&self, id: ContextItemId) -> RpcResult<ContextItem> {
        self.store
            .cancel_context_summary(id)
            .await
            .map_err(store_error)
    }

    async fn attachment_upload(
        &self,
        file_name: String,
        data: Base64Bytes,
    ) -> RpcResult<Attachment> {
        self.attachment_upload_now(&file_name, data).await
    }

    async fn attachment_upload_begin(
        &self,
        file_name: String,
        byte_size: u64,
    ) -> RpcResult<AttachmentId> {
        self.attachment_upload_begin_now(file_name, byte_size).await
    }

    async fn attachment_upload_chunk(
        &self,
        id: AttachmentId,
        offset: u64,
        data: Base64Bytes,
    ) -> RpcResult<()> {
        self.attachment_upload_chunk_now(id, offset, data).await
    }

    async fn attachment_upload_finish(&self, id: AttachmentId) -> RpcResult<Attachment> {
        self.attachment_upload_finish_now(id).await
    }

    async fn attachment_upload_cancel(&self, id: AttachmentId) -> RpcResult<()> {
        self.attachment_upload_cancel_now(id).await
    }

    async fn attachment_read(&self, id: AttachmentId, offset: u64) -> RpcResult<AttachmentData> {
        self.attachment_read_now(id, offset).await
    }

    async fn attachment_get(&self, id: AttachmentId) -> RpcResult<AttachmentData> {
        self.attachment_get_now(id).await
    }

    async fn composer_suggest(&self, turn_id: ChatTurnId) -> RpcResult<Option<String>> {
        self.composer_suggest_now(turn_id).await
    }

    async fn composer_draft_get(
        &self,
        target: ComposerDraftTarget,
    ) -> RpcResult<Option<ComposerDraft>> {
        self.composer_draft_get_now(target).await
    }

    async fn composer_draft_save(
        &self,
        target: ComposerDraftTarget,
        text: String,
        items: Vec<ComposerDraftItem>,
        worktree: Option<Vec<RepositoryId>>,
    ) -> RpcResult<()> {
        self.composer_draft_save_now(target, &text, &items, worktree.as_deref())
            .await
    }

    async fn composer_prompts_recent(&self) -> RpcResult<Vec<String>> {
        self.composer_prompts_recent_now().await
    }

    async fn composer_sent_save(
        &self,
        turn_id: ChatTurnId,
        content: ComposerStashContent,
    ) -> RpcResult<()> {
        self.composer_sent_save_now(turn_id, &content).await
    }

    async fn composer_stash_list(&self) -> RpcResult<Vec<ComposerStash>> {
        self.composer_stash_list_now().await
    }

    async fn composer_stash_add(&self, content: ComposerStashContent) -> RpcResult<()> {
        self.composer_stash_add_now(&content).await
    }

    async fn composer_stash_take(
        &self,
        id: ot_api::domain::ComposerStashId,
        replacement: Option<ComposerStashContent>,
    ) -> RpcResult<ComposerStash> {
        self.composer_stash_take_now(id, replacement.as_ref()).await
    }

    async fn composer_stash_delete(&self, id: ot_api::domain::ComposerStashId) -> RpcResult<()> {
        self.composer_stash_delete_now(id).await
    }

    async fn visual_record(&self, html: String) -> RpcResult<RecordedVisual> {
        self.visual_record_now(&html).await
    }

    async fn visual_get(&self, id: String) -> RpcResult<String> {
        self.visual_get_now(&id).await
    }

    async fn visual_for_tool_call(
        &self,
        chat_id: String,
        call_id: String,
    ) -> RpcResult<Option<RecordedVisual>> {
        Ok(Self::visual_for_tool_call(self, &chat_id, &call_id)
            .await?
            .map(|id| RecordedVisual { id }))
    }

    async fn checkout_register(&self, checkout: NewCheckout) -> RpcResult<Checkout> {
        self.store
            .register_checkout(checkout)
            .await
            .map_err(store_error)
    }

    async fn checkout_list(&self, repository_id: Option<RepositoryId>) -> RpcResult<Vec<Checkout>> {
        self.store
            .list_checkouts(repository_id)
            .await
            .map_err(store_error)
    }

    async fn checkout_resolve(&self, path: String) -> RpcResult<Option<ResolvedCheckout>> {
        self.store
            .resolve_checkout(&path)
            .await
            .map_err(store_error)
    }

    async fn checkout_deregister(&self, path: String) -> RpcResult<Checkout> {
        self.store
            .deregister_checkout(&path)
            .await
            .map_err(store_error)
    }

    async fn checkout_make_primary(&self, id: CheckoutId) -> RpcResult<Checkout> {
        self.store
            .make_primary_checkout(id)
            .await
            .map_err(store_error)
    }

    async fn checkout_list_files(&self, checkout_id: CheckoutId) -> RpcResult<CheckoutFiles> {
        Self::list_checkout_files(self, checkout_id).await
    }

    async fn ledger_record_artifact(
        &self,
        plan_id: PlanId,
        task_id: Option<TaskId>,
        kind: ArtifactKind,
        repository_id: RepositoryId,
        sha: Option<String>,
        pr_number: Option<i64>,
        path: Option<String>,
    ) -> RpcResult<WorkArtifact> {
        if kind == ArtifactKind::Screenshot {
            if sha.is_some() || pr_number.is_some() {
                return invalid("a screenshot needs a path only");
            }
            return self
                .record_screenshot(plan_id, task_id, repository_id, path)
                .await;
        }
        self.store
            .record_artifact(NewArtifact {
                plan_id,
                task_id,
                run_id: None,
                kind,
                repository_id,
                sha,
                pr_number,
                path,
            })
            .await
            .map_err(store_error)
    }

    async fn ledger_screenshot(&self, artifact_id: ArtifactId) -> RpcResult<ScreenshotData> {
        self.screenshot_now(artifact_id).await
    }

    async fn ledger_list(&self, plan_id: PlanId) -> RpcResult<Vec<WorkArtifact>> {
        self.store
            .list_artifacts(plan_id)
            .await
            .map_err(store_error)
    }

    async fn ledger_list_for_task(&self, task_id: TaskId) -> RpcResult<Vec<WorkArtifact>> {
        self.store
            .list_task_artifacts(task_id)
            .await
            .map_err(store_error)
    }

    async fn ledger_harvest(&self, repository_id: RepositoryId) -> RpcResult<JobId> {
        let job = self
            .harvests
            .enqueue(repository_id)
            .await
            .map_err(loop_error)?;
        Ok(JobId::from(job.id))
    }

    async fn activity_by_date(
        &self,
        date: Option<String>,
        days_back: Option<i64>,
        limit: Option<i64>,
        offset: Option<i64>,
    ) -> RpcResult<Activity> {
        let (start, end) = activity_window(date.as_deref(), days_back, UnixMillis::now())
            .map_err(ApiError::Invalid)?;
        self.store
            .activity_between(start, end, limit, offset)
            .await
            .map_err(store_error)
    }

    async fn activity_by_range(
        &self,
        start: UnixMillis,
        end: UnixMillis,
        limit: Option<i64>,
        offset: Option<i64>,
    ) -> RpcResult<Activity> {
        if end < start {
            return invalid("end must not be before start");
        }
        self.store
            .activity_between(start, end, limit, offset)
            .await
            .map_err(store_error)
    }

    async fn activity_last(
        &self,
        plan_id: PlanId,
        task_id: Option<TaskId>,
    ) -> RpcResult<Option<LastActivity>> {
        self.store
            .last_activity(plan_id, task_id)
            .await
            .map_err(store_error)
    }

    async fn id_resolve(&self, query: String, limit: Option<u32>) -> RpcResult<Vec<IdMatch>> {
        let Some(query) = IdQuery::parse(&query) else {
            return Ok(Vec::new());
        };
        self.store
            .resolve_ids(&query, id_resolve_limit(limit))
            .await
            .map_err(store_error)
    }

    async fn item_resolve(&self, ids: Vec<Uuid>) -> RpcResult<Vec<ResolvedItem>> {
        let ids = item_resolve_ids(ids).map_err(jsonrpsee::types::ErrorObjectOwned::from)?;
        self.store.resolve_items(&ids).await.map_err(store_error)
    }

    async fn search_query(
        &self,
        query: String,
        limit: Option<u32>,
        sources: Option<Vec<SearchSource>>,
        wait_for_model: Option<bool>,
        include_archived: Option<bool>,
    ) -> RpcResult<SearchResults> {
        if blank(&query) {
            return invalid("a search needs a query");
        }
        let limit = limit.unwrap_or(SEARCH_LIMIT).clamp(1, SEARCH_LIMIT_MAX);
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        self.search
            .query(
                query.trim(),
                limit,
                &sources.unwrap_or_default(),
                include_archived.unwrap_or(false),
                wait_for_model.unwrap_or(false),
            )
            .await
            .map_err(search_error)
    }

    async fn usage_summary(
        &self,
        range: UsageRange,
        provider: Option<String>,
    ) -> RpcResult<UsageSummary> {
        let provider = provider.filter(|provider| !blank(provider));
        self.usage_summary(range, provider)
            .await
            .map_err(store_error)
    }

    async fn usage_days(
        &self,
        since: Option<String>,
        until: Option<String>,
    ) -> RpcResult<UsageDays> {
        match ot_usage::dated_window_here(since.as_deref(), until.as_deref()) {
            Ok(dated) => self.usage_by_day(dated).await.map_err(store_error),
            Err(reason) => invalid(&reason),
        }
    }

    async fn usage_skills(
        &self,
        start: Option<UnixMillis>,
        end: Option<UnixMillis>,
        agent: Option<String>,
        days: Option<u32>,
        repository: Option<RepositoryId>,
        path: Option<SkillCallPath>,
    ) -> RpcResult<SkillUsageSummary> {
        let window = match crate::usage::skill_window(start, end, days, skill_agent(agent)) {
            Ok(window) => window,
            Err(reason) => return invalid(&reason),
        };
        let filter = SkillUsageFilter { repository, path };
        self.usage_skills(window, filter).await.map_err(store_error)
    }

    async fn usage_skill(
        &self,
        skill: String,
        start: Option<UnixMillis>,
        end: Option<UnixMillis>,
        agent: Option<String>,
        days: Option<u32>,
    ) -> RpcResult<SkillUsageDetail> {
        let skill = skill.trim().to_owned();
        if skill.is_empty() {
            return invalid("a skill needs a name");
        }
        let window = match crate::usage::skill_window(start, end, days, skill_agent(agent)) {
            Ok(window) => window,
            Err(reason) => return invalid(&reason),
        };
        let longest = i64::from(SKILL_USAGE_MAX_DAYS) * ot_api::domain::DAY_MILLIS;
        // Calendar days may be an hour over, where the clocks change.
        if days.is_none() && window.end.0.saturating_sub(window.start.0) > longest {
            return invalid(&format!(
                "the window can be at most {SKILL_USAGE_MAX_DAYS} days"
            ));
        }
        Self::usage_skill(self, skill, window)
            .await
            .map_err(store_error)
    }

    async fn usage_skill_calls(
        &self,
        skill: String,
        start: Option<UnixMillis>,
        end: Option<UnixMillis>,
        agent: Option<String>,
        after: Option<Cursor>,
        limit: Option<u32>,
        days: Option<u32>,
    ) -> RpcResult<Page<SkillCallEntry>> {
        let skill = skill.trim();
        if skill.is_empty() {
            return invalid("a skill needs a name");
        }
        let (start, end) = match days.map(|days| crate::usage::skill_days(days, start, end)) {
            Some(Ok((start, end))) => (start, end),
            Some(Err(reason)) => return invalid(&reason),
            None => (
                start.unwrap_or(UnixMillis(i64::MIN)),
                end.unwrap_or(UnixMillis(i64::MAX)),
            ),
        };
        let window = SkillUsageWindow {
            start,
            end,
            agent: skill_agent(agent),
        };
        if window.start >= window.end {
            return invalid("start must be before end");
        }
        let after = after.map(|cursor| cursor.decode::<i64>()).transpose()?;
        Self::usage_skill_calls(self, skill, &window, after, skill_calls_limit(limit))
            .await
            .map_err(store_error)
    }

    async fn usage_task_outcomes(
        &self,
        start: Option<UnixMillis>,
        end: Option<UnixMillis>,
        days: Option<u32>,
        repository: Option<RepositoryId>,
    ) -> RpcResult<TaskOutcomeSummary> {
        let window = match crate::usage::skill_window(start, end, days, None) {
            Ok(window) => window,
            Err(reason) => return invalid(&reason),
        };
        self.usage_task_outcomes(&window, repository)
            .await
            .map_err(store_error)
    }

    async fn usage_consent_get(&self) -> RpcResult<Vec<UsageConsent>> {
        if matches!(self.caller, Caller::Anonymous) {
            return Err(ApiError::Forbidden("not authenticated".to_owned()).into());
        }
        self.usage_consents().await.map_err(store_error)
    }

    async fn usage_consent_set(
        &self,
        agent: String,
        kind: UsageConsentKind,
        allowed: bool,
    ) -> RpcResult<Vec<UsageConsent>> {
        self.approver("choose which usage is read")?;
        self.usage_provider(&agent)?;
        self.set_usage_consent(&agent, kind, allowed)
            .await
            .map_err(store_error)
    }

    async fn usage_prices_list(&self) -> RpcResult<Vec<UsageModelPricing>> {
        self.usage_model_pricing().await.map_err(store_error)
    }

    async fn usage_prices_set(
        &self,
        provider: String,
        model: String,
        price: UsagePrice,
    ) -> RpcResult<Vec<UsageModelPricing>> {
        self.approver(CHANGE_PRICES)?;
        self.usage_provider(&provider)?;
        self.store
            .set_usage_model_price(&provider, &model, price, UnixMillis::now())
            .await
            .map_err(store_error)?;
        self.usage_model_pricing().await.map_err(store_error)
    }

    async fn usage_prices_remove(
        &self,
        provider: String,
        model: String,
    ) -> RpcResult<Vec<UsageModelPricing>> {
        self.approver(CHANGE_PRICES)?;
        self.store
            .remove_usage_model_price(&provider, &model)
            .await
            .map_err(store_error)?;
        self.usage_model_pricing().await.map_err(store_error)
    }

    async fn usage_mappings_set(
        &self,
        provider: String,
        model: String,
        target: String,
    ) -> RpcResult<Vec<UsageModelPricing>> {
        self.approver(CHANGE_PRICES)?;
        self.usage_provider(&provider)?;
        self.store
            .set_usage_model_mapping(&provider, &model, target.trim(), UnixMillis::now())
            .await
            .map_err(store_error)?;
        self.usage_model_pricing().await.map_err(store_error)
    }

    async fn usage_mappings_remove(
        &self,
        provider: String,
        model: String,
    ) -> RpcResult<Vec<UsageModelPricing>> {
        self.approver(CHANGE_PRICES)?;
        self.store
            .remove_usage_model_mapping(&provider, &model)
            .await
            .map_err(store_error)?;
        self.usage_model_pricing().await.map_err(store_error)
    }

    async fn usage_limits_get(&self) -> RpcResult<UsageLimits> {
        self.approver(READ_LIMITS)?;
        self.stored_usage_limits().await.map_err(store_error)
    }

    async fn usage_limits_refresh(&self, agent: Option<String>) -> RpcResult<UsageLimits> {
        self.approver(READ_LIMITS)?;
        if let Some(agent) = &agent {
            self.usage_provider(agent)?;
        }
        self.refresh_usage_limits(agent.as_deref())
            .await
            .map_err(store_error)
    }

    async fn usage_sources_list(&self) -> RpcResult<Vec<UsageSource>> {
        self.approver(USE_SOURCES)?;
        Ok(self.usage_source_list().await?)
    }

    async fn usage_sources_set(
        &self,
        id: Option<UsageSourceId>,
        draft: UsageSourceDraft,
    ) -> RpcResult<Vec<UsageSource>> {
        self.approver(USE_SOURCES)?;
        self.set_usage_source(id, draft).await?;
        Ok(self.usage_source_list().await?)
    }

    async fn usage_sources_remove(&self, id: UsageSourceId) -> RpcResult<Vec<UsageSource>> {
        self.approver(USE_SOURCES)?;
        self.remove_usage_source(id).await?;
        Ok(self.usage_source_list().await?)
    }

    async fn usage_sources_test(
        &self,
        id: Option<UsageSourceId>,
        draft: UsageSourceDraft,
    ) -> RpcResult<UsageSourceTest> {
        self.approver(USE_SOURCES)?;
        Ok(self.test_usage_source(id, draft).await?)
    }

    async fn usage_refresh(&self) -> RpcResult<bool> {
        self.usage_refresh().await.map_err(|err| {
            tracing::error!(%err, "could not queue a usage scan");
            ApiError::Internal(err.to_string()).into()
        })
    }

    async fn chat_capabilities(&self) -> RpcResult<Vec<DriverCapabilities>> {
        tokio::join!(
            self.refresh_local_models_briefly(),
            self.discover_models_briefly(ot_agents::pi::ID),
            self.discover_models_briefly(ot_agents::goose::ID)
        );
        Ok(self.drivers.capabilities())
    }

    async fn agents_list(&self) -> RpcResult<Vec<AgentStatus>> {
        Ok(self.agent_statuses(false).await)
    }

    async fn agents_update(&self, driver: String) -> RpcResult<AgentUpdateResult> {
        self.approver("update an agent")?;
        Ok(Service::agents_update(self, driver).await?)
    }

    async fn agents_refresh(&self) -> RpcResult<Vec<AgentStatus>> {
        let path = std::sync::Arc::clone(&self.path);
        // The shell can take seconds: off the async runtime.
        let _ = tokio::task::spawn_blocking(move || path.reresolve(crate::path_env::SHELL_TIMEOUT))
            .await;
        self.drivers.forget();
        Ok(self.agent_statuses(true).await)
    }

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
    ) -> RpcResult<Page<ChatListItem>> {
        let sort = sort.unwrap_or_default();
        let after = after
            .map(|cursor| match sort {
                ChatSort::Title => cursor
                    .decode_chat_title::<ChatId>()
                    .map(|(pinned, title, id)| ChatPageKey::Title(pinned, title, id)),
                ChatSort::Updated | ChatSort::Created => cursor
                    .decode_chat::<ChatId>()
                    .map(|(pinned, at, id)| ChatPageKey::At(pinned, at, id)),
            })
            .transpose()?;
        let rows = self
            .store
            .query_chats(ChatPageQuery {
                after,
                limit: chat_page_limit(limit),
                view: view.unwrap_or_default(),
                state,
                title,
                project_id,
                repository_id,
                sort,
            })
            .await
            .map_err(store_error)?;
        let items = self
            .store
            .chat_items(rows.items)
            .await
            .map_err(store_error)?;
        Ok(Page {
            items,
            next: rows.next.map(|key| match key {
                ChatPageKey::At(pinned, at, id) => Cursor::for_chat(pinned, at, id),
                ChatPageKey::Title(pinned, title, id) => Cursor::for_chat_title(pinned, &title, id),
            }),
        })
    }

    async fn chat_counts(
        &self,
        title: Option<String>,
        project_id: Option<ProjectId>,
        repository_id: Option<RepositoryId>,
    ) -> RpcResult<ChatCounts> {
        self.store
            .count_chat_states(title.as_deref(), project_id, repository_id)
            .await
            .map_err(store_error)
    }

    async fn chat_count(&self) -> RpcResult<u32> {
        self.store.count_chats().await.map_err(store_error)
    }

    async fn chat_get(&self, id: ChatId) -> RpcResult<Option<ChatListItem>> {
        self.store.get_chat_item(id).await.map_err(store_error)
    }

    async fn chat_remote_children(&self, chat_id: ChatId) -> RpcResult<Vec<ot_api::RemoteChild>> {
        self.require_chat(chat_id).await?;
        self.store
            .remote_children(chat_id)
            .await
            .map_err(store_error)
    }

    async fn chat_record_remote_child(
        &self,
        parent: ChatId,
        machine: String,
        chat_id: ChatId,
        title: String,
    ) -> RpcResult<()> {
        self.require_chat(parent).await?;
        if self
            .store
            .get_machine(&machine)
            .await
            .map_err(store_error)?
            .is_none()
        {
            return Err(ApiError::NotFound("machine".to_owned()).into());
        }
        self.store
            .record_remote_child(&ot_api::RemoteChild {
                parent_chat_id: parent,
                machine,
                chat_id,
                title,
                created_at: ot_api::domain::UnixMillis::now(),
            })
            .await
            .map_err(store_error)
    }

    async fn chat_children(&self, chat_id: ChatId) -> RpcResult<Vec<ChatChild>> {
        self.require_chat(chat_id).await?;
        self.store.child_chats(chat_id).await.map_err(store_error)
    }

    async fn chat_for_plan(&self, plan_id: PlanId) -> RpcResult<Option<ChatListItem>> {
        self.store
            .get_plan_chat_item(plan_id)
            .await
            .map_err(store_error)
    }

    async fn chat_access_defaults(&self) -> RpcResult<AccessDefaults> {
        self.store.access_defaults().await.map_err(store_error)
    }

    async fn chat_agent_defaults(&self) -> RpcResult<AgentDefaults> {
        self.store.agent_defaults().await.map_err(store_error)
    }

    async fn chat_agents_off(&self) -> RpcResult<AgentsOff> {
        self.store.agents_off().await.map_err(store_error)
    }

    async fn chat_worktree_prepare(
        &self,
        draft: String,
        worktree: Option<NewWorktree>,
    ) -> RpcResult<WorktreePrepared> {
        if draft.is_empty() || draft.len() > PREPARE_DRAFT_MAX {
            return invalid("a draft id has 1 to 200 characters");
        }
        let Some(wanted) = worktree else {
            self.prepared.discard(&draft);
            return Ok(WorktreePrepared::default());
        };
        let request = self.check_new_worktree(&wanted).await?;
        let mut repositories = vec![ot_api::domain::WorktreeRepository {
            repository_id: request.repository_id,
            base: request.base,
        }];
        for more in request.additional {
            if !repositories
                .iter()
                .any(|one| one.repository_id == more.repository_id)
            {
                repositories.push(more);
            }
        }
        let token = self
            .prepared
            .prepare(&draft, repositories)
            .await
            .map_err(store_error)?;
        Ok(WorktreePrepared { token })
    }

    async fn chat_thread_mode_defaults(&self) -> RpcResult<ThreadModeDefaults> {
        self.thread_mode_defaults_impl().await
    }

    async fn chat_create(
        &self,
        title: Option<String>,
        driver: Option<String>,
        model: Option<String>,
        effort: Option<String>,
        access: Option<ChatAccess>,
        targets: Option<Vec<CheckoutId>>,
        command_run_id: Option<AutomationRunId>,
    ) -> RpcResult<Chat> {
        let ceiling = self.script_ceiling(command_run_id).await?;
        let driver = driver.unwrap_or_else(|| DEFAULT_CHAT_DRIVER.to_owned());
        let caps = self.driver_caps(&driver).await?;
        let given = TurnSettings {
            model,
            effort,
            access,
            targets,
            worktree: None,
            subject: None,
            plan_id: None,
            browser: None,
            browser_profile_id: None,
            devices: None,
            goal: None,
            command_run_id: None,
        };
        let mut settings = self.resolve_chat_settings(&caps, given, None).await?;
        Self::hold_to_ceiling(&mut settings, &caps, access.is_some(), ceiling.as_ref())?;
        let title = title.map(|title| title.trim().to_owned());
        if title
            .as_deref()
            .is_some_and(|t| t.is_empty() || t.chars().count() > CHAT_TITLE_MAX)
        {
            return invalid("a chat title is 1 to 200 characters");
        }
        let new = NewChat {
            id: None,
            title_set_by_user: title.is_some(),
            title: title.unwrap_or_else(|| NEW_CHAT_TITLE.to_owned()),
            driver,
            model: settings.model,
            effort: settings.effort,
            access: settings.access,
            targets: settings.targets,
        };
        match command_run_id {
            Some(run) => self.store.create_command_run_chat(new, run).await,
            None => self.store.create_chat(new).await,
        }
        .map_err(store_error)
    }

    async fn chat_rename(&self, id: ChatId, title: String) -> RpcResult<Chat> {
        let title = title.trim();
        if title.is_empty() || title.chars().count() > CHAT_TITLE_MAX {
            return invalid("a chat title is 1 to 200 characters");
        }
        self.store.rename_chat(id, title).await.map_err(store_error)
    }

    async fn chat_regenerate_title(&self, id: ChatId) -> RpcResult<Chat> {
        Ok(self.regenerate_title(id).await?)
    }

    async fn chat_pin(&self, id: ChatId, pinned: bool) -> RpcResult<Chat> {
        self.store.pin_chat(id, pinned).await.map_err(store_error)
    }

    async fn chat_unlink_pull_request(&self, id: ChatId, url: String) -> RpcResult<Chat> {
        self.store
            .unlink_chat_pull_request(id, &url)
            .await
            .map_err(store_error)?;
        self.store
            .get_chat(id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound(format!("chat {id}")).into())
    }

    async fn chat_groups(&self) -> RpcResult<Vec<ChatGroup>> {
        self.store.list_chat_groups().await.map_err(store_error)
    }

    async fn chat_pin_reorder(&self, ids: Vec<ChatId>) -> RpcResult<Vec<ChatId>> {
        self.store
            .reorder_pinned_chats(&ids)
            .await
            .map_err(store_error)
    }

    async fn chat_group_create(&self, name: String) -> RpcResult<ChatGroup> {
        self.store
            .create_chat_group(&name)
            .await
            .map_err(store_error)
    }

    async fn chat_group_rename(&self, id: ChatGroupId, name: String) -> RpcResult<ChatGroup> {
        self.store
            .rename_chat_group(id, &name)
            .await
            .map_err(store_error)
    }

    async fn chat_group_delete(&self, id: ChatGroupId) -> RpcResult<()> {
        self.store.delete_chat_group(id).await.map_err(store_error)
    }

    async fn chat_group_reorder(&self, ids: Vec<ChatGroupId>) -> RpcResult<Vec<ChatGroup>> {
        self.store
            .reorder_chat_groups(&ids)
            .await
            .map_err(store_error)
    }

    async fn chat_group_pin(&self, id: ChatGroupId, pinned: bool) -> RpcResult<ChatGroup> {
        self.store
            .pin_chat_group(id, pinned)
            .await
            .map_err(store_error)
    }

    async fn chat_set_group(&self, id: ChatId, group_id: Option<ChatGroupId>) -> RpcResult<Chat> {
        self.store
            .set_chat_group(id, group_id)
            .await
            .map_err(store_error)
    }

    async fn chat_delete(&self, id: ChatId) -> RpcResult<Chat> {
        if self.store.chat_is_running(id).await.map_err(store_error)? {
            return invalid("a chat with a turn in flight cannot be deleted; cancel it first");
        }
        self.refuse_running_children(id).await?;
        let chat = self.store.delete_chat(id).await.map_err(store_error)?;
        self.discard_chat_snapshots(id).await;
        self.forget_chat_sessions(id).await;
        self.close_chat_browser_tabs(id).await;
        self.hand_back_chat_devices(id);
        self.device_tabs.changed(id);
        Ok(chat)
    }

    async fn chat_restore(&self, id: ChatId) -> RpcResult<Chat> {
        self.store.restore_chat(id).await.map_err(store_error)
    }

    async fn chat_archive(&self, id: ChatId, cancel_children: Option<bool>) -> RpcResult<Chat> {
        if cancel_children.unwrap_or(false) {
            self.require_chat(id).await?;
            self.cancel_descendants(id).await?;
        } else {
            self.refuse_running_children(id).await?;
        }
        let chat = self.store.archive_chat(id).await.map_err(store_error)?;
        self.close_chat_browser_tabs(id).await;
        self.hand_back_chat_devices(id);
        self.device_tabs.changed(id);
        Ok(chat)
    }

    async fn chat_unarchive(&self, id: ChatId) -> RpcResult<Chat> {
        self.store.unarchive_chat(id).await.map_err(store_error)
    }

    async fn chat_settle(
        &self,
        id: ChatId,
        if_not_active_since: Option<UnixMillis>,
    ) -> RpcResult<Chat> {
        if let Some(since) = if_not_active_since {
            return self.rest_chat_since(id, ChatRest::Settle, since).await;
        }
        let chat = self.require_chat(id).await?;
        if chat.archived_at.is_some() {
            return invalid("an archived chat cannot be settled; unarchive it first");
        }
        // Settling cancels nothing: a running turn or delegated chat carries on.
        self.store
            .settle_chat(id, ChatSettledBy::User)
            .await
            .map_err(store_error)
    }

    async fn chat_bulk(
        &self,
        ids: Vec<ChatId>,
        action: ChatBulkAction,
        group_id: Option<ChatGroupId>,
        until: Option<UnixMillis>,
        from_group_id: Option<ChatGroupId>,
    ) -> RpcResult<ChatBulkResult> {
        let ids = match from_group_id {
            Some(from) => {
                let known = self.store.list_chat_groups().await.map_err(store_error)?;
                if !known.iter().any(|group| group.id == from) {
                    return Err(store_error(ot_store::StoreError::NotFound("chat group")));
                }
                self.store
                    .chat_group_member_ids(from)
                    .await
                    .map_err(store_error)?
            }
            None => ids,
        };
        let mut seen = std::collections::HashSet::new();
        let mut result = ChatBulkResult::default();
        for id in ids {
            if !seen.insert(id) {
                continue;
            }
            let outcome = match action {
                ChatBulkAction::Archive => self.chat_archive(id, None).await,
                ChatBulkAction::Settle => self.chat_settle(id, None).await,
                ChatBulkAction::Unsettle => self.chat_unsettle(id, None).await,
                ChatBulkAction::Snooze => self.chat_snooze(id, until, None).await,
                ChatBulkAction::Wake => self.chat_wake(id, None).await,
                ChatBulkAction::SetGroup => self.chat_set_group(id, group_id).await,
                ChatBulkAction::MarkRead => self.chat_mark_read(id).await,
                ChatBulkAction::Delete => self.chat_delete(id).await,
            };
            match outcome {
                Ok(chat) => result.changed.push(chat),
                Err(error) => result.failed.push(ChatBulkFailure {
                    id,
                    message: error.message().to_owned(),
                }),
            }
        }
        Ok(result)
    }

    async fn chat_unsettle(
        &self,
        id: ChatId,
        if_not_active_since: Option<UnixMillis>,
    ) -> RpcResult<Chat> {
        if let Some(since) = if_not_active_since {
            return self.rest_chat_since(id, ChatRest::Unsettle, since).await;
        }
        self.store.unsettle_chat(id).await.map_err(store_error)
    }

    async fn chat_snooze(
        &self,
        id: ChatId,
        until: Option<UnixMillis>,
        if_not_active_since: Option<UnixMillis>,
    ) -> RpcResult<Chat> {
        if let Some(since) = if_not_active_since {
            return self
                .rest_chat_since(id, ChatRest::Snooze(until), since)
                .await;
        }
        let chat = self.require_chat(id).await?;
        if chat.archived_at.is_some() {
            return invalid("an archived chat cannot be snoozed; unarchive it first");
        }
        // Snoozing cancels nothing: a running turn or delegated chat carries on.
        let chat = self
            .store
            .snooze_chat(id, until)
            .await
            .map_err(store_error)?;
        self.snooze_changed.notify_one();
        Ok(chat)
    }

    async fn chat_wake(
        &self,
        id: ChatId,
        if_not_active_since: Option<UnixMillis>,
    ) -> RpcResult<Chat> {
        if let Some(since) = if_not_active_since {
            return self.rest_chat_since(id, ChatRest::Wake, since).await;
        }
        let chat = self.store.wake_chat(id).await.map_err(store_error)?;
        self.snooze_changed.notify_one();
        Ok(chat)
    }

    async fn chat_resume_at_reset(&self, id: ChatId) -> RpcResult<Chat> {
        self.resume_chat_at_reset(id).await
    }

    async fn chat_cancel_resume(&self, id: ChatId) -> RpcResult<Chat> {
        self.store.cancel_chat_resume(id).await.map_err(store_error)
    }

    async fn chat_set_auto_settle(&self, id: ChatId, auto_settle: bool) -> RpcResult<Chat> {
        self.store
            .set_chat_auto_settle(id, auto_settle)
            .await
            .map_err(store_error)
    }

    async fn chat_set_wake_on_pr(&self, id: ChatId, wake_on_pr: bool) -> RpcResult<bool> {
        self.store
            .set_chat_wake_on_pr(id, wake_on_pr)
            .await
            .map_err(store_error)?;
        Ok(wake_on_pr)
    }

    async fn chat_wake_on_pr(&self, id: ChatId) -> RpcResult<bool> {
        self.store.chat_wake_on_pr(id).await.map_err(store_error)
    }

    async fn chat_set_browser(&self, id: ChatId, browser: bool) -> RpcResult<Chat> {
        self.store
            .set_chat_browser(id, browser)
            .await
            .map_err(store_error)
    }

    async fn chat_set_devices(&self, id: ChatId, devices: bool) -> RpcResult<Chat> {
        self.store
            .set_chat_devices(id, devices)
            .await
            .map_err(store_error)
    }

    async fn chat_set_browser_profile(
        &self,
        id: ChatId,
        profile_id: Option<BrowserProfileId>,
    ) -> RpcResult<Chat> {
        self.store
            .set_chat_browser_profile(id, profile_id)
            .await
            .map_err(store_error)
    }

    async fn chat_mark_read(&self, id: ChatId) -> RpcResult<Chat> {
        self.store
            .set_chat_unread(id, false)
            .await
            .map_err(store_error)
    }

    async fn chat_mark_unread(&self, id: ChatId) -> RpcResult<Chat> {
        self.store
            .set_chat_unread(id, true)
            .await
            .map_err(store_error)
    }

    async fn chat_fork(&self, chat_id: ChatId) -> RpcResult<Chat> {
        let source = self.require_chat(chat_id).await?;
        refuse_native(&source)?;
        let caps = self.chat_driver_caps(&source).await?;
        // The agent's own fork keeps the whole context. It needs a driver that forks (on a CLI
        // that can) and a session to fork; any other thread with turns forks through the handoff
        // history, which the fork's first divider says.
        // A session with a turn in flight holds that turn, which the fork leaves out.
        let native = caps.fork
            && source.resume_session_id.is_some()
            && !self
                .store
                .chat_has_open_turn(chat_id)
                .await
                .map_err(store_error)?
            && self.drivers.fork_refusal(&source.driver).await.is_none();
        let fork = if native {
            self.store.fork_chat(chat_id).await
        } else {
            self.store.fork_chat_with_history(chat_id).await
        };
        fork.map_err(store_error)
    }

    async fn chat_continue_on(
        &self,
        chat_id: ChatId,
        machine: String,
    ) -> RpcResult<ContinueResult> {
        self.chat_continue_on_now(chat_id, machine).await
    }

    async fn chat_continue_targets(&self, chat_id: ChatId) -> RpcResult<Vec<ContinueTarget>> {
        self.chat_continue_targets_now(chat_id).await
    }

    async fn chat_receive_check(
        &self,
        driver: String,
        remote_url: Option<String>,
    ) -> RpcResult<Option<String>> {
        self.chat_receive_check_now(driver, remote_url).await
    }

    async fn chat_continuation(&self, chat_id: ChatId) -> RpcResult<Option<ChatContinuation>> {
        self.chat_continuation_now(chat_id).await
    }

    async fn chat_receive_begin(&self, manifest: ContinueManifest) -> RpcResult<String> {
        self.chat_receive_begin_now(manifest).await
    }

    async fn chat_receive_chunk(
        &self,
        transfer: String,
        offset: u64,
        data: Base64Bytes,
    ) -> RpcResult<()> {
        self.chat_receive_chunk_now(transfer, offset, data).await
    }

    async fn chat_receive_finish(&self, transfer: String) -> RpcResult<ReceivedChat> {
        self.chat_receive_finish_now(transfer).await
    }

    async fn chat_receive_cancel(&self, transfer: String) -> RpcResult<()> {
        self.chat_receive_cancel_now(transfer).await
    }

    async fn chat_clear(&self, chat_id: ChatId) -> RpcResult<AgentSessionChange> {
        refuse_native(&self.require_chat(chat_id).await?)?;
        let (ended, started) = self
            .store
            .begin_agent_session(chat_id, AgentSessionEnd::Cleared, false, None)
            .await
            .map_err(store_error)?;
        Ok(AgentSessionChange { ended, started })
    }

    async fn chat_compact(&self, chat_id: ChatId) -> RpcResult<ChatTurn> {
        self.start_compaction(chat_id).await
    }

    async fn chat_restart(&self, chat_id: ChatId) -> RpcResult<AgentSessionChange> {
        let chat = self.require_chat(chat_id).await?;
        refuse_native(&chat)?;
        if chat.resume_session_id.is_none() {
            return invalid("the chat has no agent session to restart yet; send a prompt first");
        }
        let (ended, started) = self
            .store
            .begin_agent_session(chat_id, AgentSessionEnd::Restarted, true, None)
            .await
            .map_err(store_error)?;
        Ok(AgentSessionChange { ended, started })
    }

    async fn chat_turns(
        &self,
        chat_id: ChatId,
        before: Option<i64>,
        limit: Option<u32>,
    ) -> RpcResult<ChatTurnsPage> {
        self.require_chat(chat_id).await?;
        // Read before the turns: a client that subscribes from here repeats at worst.
        let last_event_id = self
            .store
            .latest_chat_event_id(chat_id)
            .await
            .map_err(store_error)?;
        let rows = self
            .store
            .page_chat_turns(chat_id, before, chat_turns_limit(limit))
            .await
            .map_err(store_error)?;
        let agent_sessions = self
            .store
            .agent_sessions(chat_id)
            .await
            .map_err(store_error)?;
        let undo_edit = self
            .store
            .undoable_edit(chat_id)
            .await
            .map_err(store_error)?;
        let goal = self.store.chat_goal(chat_id).await.map_err(store_error)?;
        Ok(ChatTurnsPage {
            goal,
            undo_edit,
            turns: rows
                .turns
                .into_iter()
                .map(|(turn, events)| ChatTurnEvents { turn, events })
                .collect(),
            earlier: rows.earlier,
            last_event_id,
            agent_sessions,
        })
    }

    async fn chat_find(&self, chat_id: ChatId, query: String) -> RpcResult<ChatFindResult> {
        self.require_chat(chat_id).await?;
        let mut result = ChatFindResult::default();
        if query.is_empty() {
            return Ok(result);
        }
        // Newest page first, a batch at a time, so a long thread is never held whole.
        let mut before = None;
        loop {
            let page = self
                .store
                .page_chat_turns(chat_id, before, FIND_BATCH_TURNS)
                .await
                .map_err(store_error)?;
            let mut found: Vec<ChatFindTurn> = page
                .turns
                .iter()
                .filter_map(|(turn, events)| {
                    let matches = ot_api::domain::count_turn_matches(&turn.prompt, events, &query);
                    (matches > 0).then(|| ChatFindTurn {
                        seq: turn.seq,
                        matches: u32::try_from(matches).unwrap_or(u32::MAX),
                    })
                })
                .collect();
            found.extend(std::mem::take(&mut result.turns));
            result.turns = found;
            match page.earlier {
                Some(earlier) => before = Some(earlier),
                None => break,
            }
        }
        result.total = result
            .turns
            .iter()
            .fold(0_u32, |sum, turn| sum.saturating_add(turn.matches));
        Ok(result)
    }

    async fn chat_send(
        &self,
        chat_id: Option<ChatId>,
        prompt: String,
        driver: Option<String>,
        settings: Option<TurnSettings>,
        attachments: Option<Vec<AttachmentId>>,
    ) -> RpcResult<ChatSent> {
        self.send_chat(chat_id, prompt, driver, settings, attachments, Vec::new())
            .await
    }

    async fn chat_start_with_secrets(
        &self,
        prompt: String,
        driver: Option<String>,
        settings: Option<TurnSettings>,
        attachments: Option<Vec<AttachmentId>>,
        secrets: Vec<NewChatSecret>,
    ) -> RpcResult<ChatSent> {
        let secrets = self.read_given(secrets).await?;
        self.send_chat(None, prompt, driver, settings, attachments, secrets)
            .await
    }

    async fn chat_secrets_add(
        &self,
        chat_id: ChatId,
        secrets: Vec<NewChatSecret>,
    ) -> RpcResult<Vec<ChatSecretFile>> {
        let secrets = self.read_given(secrets).await?;
        self.add_secret_files(chat_id, &secrets).await
    }

    async fn chat_delegate(
        &self,
        parent_chat_id: ChatId,
        prompt: String,
        driver: Option<String>,
        settings: Option<TurnSettings>,
        target: Option<DelegateTarget>,
        task_id: Option<TaskId>,
        toolsets: Option<String>,
    ) -> RpcResult<ChatSent> {
        if task_id.is_none() && derive_title(&prompt).is_empty() {
            return invalid("a prompt needs words");
        }
        // The child's ot-mcp serves the core tools plus what the caller names (plan 01a28f12).
        let toolsets = match toolsets.as_deref() {
            Some(text) => McpToolsets::none()
                .apply(text)
                .map_err(|err| ApiError::Invalid(format!("toolsets: {err}")))?,
            None => McpToolsets::none(),
        };
        let TurnSettings {
            model,
            effort,
            access,
            targets,
            worktree,
            subject,
            plan_id: _,
            // A delegated chat starts without the browser and devices, whatever the caller named.
            browser: _,
            browser_profile_id: _,
            devices: _,
            goal: _,
            command_run_id: _,
        } = settings.unwrap_or_default();
        // A child bound to an OT task is about that task, and named after it (plan 01a25266,
        // decision 7).
        let task = match task_id {
            Some(task_id) => Some(
                self.store
                    .get_task(task_id)
                    .await
                    .map_err(store_error)?
                    .ok_or_else(|| ApiError::NotFound("task".to_owned()))?,
            ),
            None => None,
        };
        let subject = match (&task, subject) {
            (Some(task), Some(given))
                if given.plan_id != task.plan_id
                    || given.task_id.is_some_and(|id| id != task.id) =>
            {
                return invalid("`subject` names another task than `taskId`");
            }
            (Some(task), _) => Some(ChatSubject {
                plan_id: task.plan_id,
                task_id: Some(task.id),
            }),
            (None, subject) => subject,
        };
        // A task-bound child is briefed with the task itself; the caller's prompt only adds to it.
        let prompt = match &task {
            Some(task) => {
                let plan = self
                    .store
                    .get_plan(task.plan_id)
                    .await
                    .map_err(store_error)?
                    .ok_or_else(|| ApiError::NotFound("plan".to_owned()))?;
                ot_chat::task_brief(&plan.title, task, &prompt)
            }
            None => prompt,
        };
        let title = match &task {
            Some(task) => derive_title(&task.title),
            None => derive_title(&prompt),
        };
        let title = if title.is_empty() {
            derive_title(&prompt)
        } else {
            title
        };
        if let Some(subject) = subject {
            self.ensure_plan(subject.plan_id).await?;
        }
        if targets.is_some() || worktree.is_some() {
            return invalid(
                "a delegated chat's checkout is its `target`, not `targets` or `worktree`",
            );
        }
        let parent = self.require_chat(parent_chat_id).await?;
        refuse_native(&parent)?;
        if parent.deleted_at.is_some() {
            return invalid("the parent chat is deleted; restore it first");
        }
        // Like its access, a child's toolsets never exceed its parent's.
        let parent_toolsets = self
            .store
            .chat_mcp_toolsets(&parent)
            .await
            .map_err(store_error)?;
        let beyond: Vec<&str> = toolsets
            .on()
            .filter(|set| !parent_toolsets.has(*set))
            .map(|set| set.name())
            .collect();
        if !beyond.is_empty() {
            return Err(ApiError::Invalid(format!(
                "toolsets: the parent chat does not have {} itself, so it cannot give it",
                beyond.join(", ")
            ))
            .into());
        }
        let driver = driver.unwrap_or_else(|| parent.driver.clone());
        let caps = self.driver_caps(&driver).await?;
        // The same driver carries the parent's model and effort; another starts from its own.
        let same_driver = driver == parent.driver;
        let target = target.unwrap_or_default();
        let (targets, worktree) = match &target {
            DelegateTarget::SameCheckout => (parent.targets.clone(), None),
            DelegateTarget::NewWorktree { base, branch } => {
                let Some(first) = parent.targets.first() else {
                    return invalid(
                        "the parent chat has no working directory to take a worktree of",
                    );
                };
                let checkout = self
                    .store
                    .get_checkout(*first)
                    .await
                    .map_err(store_error)?
                    .ok_or_else(|| {
                        ApiError::Invalid(format!("the parent's checkout {first} is gone"))
                    })?;
                let wanted = NewWorktree {
                    repository_id: checkout.repository_id,
                    base: base.clone(),
                    branch: branch.clone(),
                    additional_repositories: Vec::new(),
                    prepared: None,
                };
                (Vec::new(), Some(wanted))
            }
            DelegateTarget::Machine { .. } => {
                // The daemons do not talk to each other: the delegate_chat tool reaches a linked
                // machine itself, with this machine's paired credentials for it.
                return invalid(
                    "otd delegates on this machine only; the delegate_chat tool reaches a linked \
                     machine with its paired credentials",
                );
            }
        };
        let pending = match &worktree {
            Some(wanted) => Some(self.check_new_worktree(wanted).await?),
            None => None,
        };
        // A child never allows more than its parent, nor than the parent's own ceiling.
        let ceiling = AccessCeiling::lower(
            Some(AccessCeiling {
                access: parent.access,
                automation: None,
            }),
            self.access_ceiling(parent.id).await?,
        );
        let explicit_access = access.is_some();
        let access = Self::under_ceiling(
            access.unwrap_or(parent.access),
            explicit_access,
            ceiling.as_ref(),
        )?;
        // A child that inherits its parent's mode on a driver without it takes the highest offered
        // below it, never a higher one (OT plan 01a29438, P1).
        let access = if explicit_access {
            access
        } else {
            match caps.access_for(access) {
                Some(access) => access,
                None => {
                    return invalid(&format!(
                        "{} does not offer {} access or any mode below it",
                        caps.name,
                        access.as_str()
                    ));
                }
            }
        };
        let given = TurnSettings {
            model: model.or_else(|| parent.model.clone().filter(|_| same_driver)),
            effort: effort.or_else(|| parent.effort.clone().filter(|_| same_driver)),
            access: Some(access),
            targets: Some(targets),
            worktree,
            subject,
            plan_id: None,
            browser: None,
            browser_profile_id: None,
            devices: None,
            goal: None,
            command_run_id: None,
        };
        let settings = self.resolve_chat_settings(&caps, given, None).await?;
        let mut repositories = self.repositories_of(&settings.targets).await?;
        repositories.extend(pending.iter().flat_map(PendingWorktree::repositories));
        self.refuse_agent_off(&driver, &repositories).await?;

        let child = self
            .store
            .create_child_chat(
                NewChat {
                    id: None,
                    title: title.clone(),
                    title_set_by_user: false,
                    driver: driver.clone(),
                    model: settings.model.clone(),
                    effort: settings.effort.clone(),
                    access: settings.access,
                    targets: settings.targets.clone(),
                },
                parent.id,
            )
            .await
            .map_err(store_error)?;
        // Bound before its turn can start, so a fast clean finish still completes the task, and
        // its toolsets set before that turn prepares its MCP servers.
        {
            let bound = async {
                if toolsets != McpToolsets::none() {
                    self.store.set_chat_mcp_toolsets(child.id, toolsets).await?;
                }
                let Some(task) = &task else {
                    return Ok(());
                };
                self.store.bind_chat_task(child.id, task.id).await?;
                if task.status != WorkStatus::InProgress {
                    let patch = TaskPatch {
                        status: Some(WorkStatus::InProgress),
                        ..TaskPatch::default()
                    };
                    self.store.update_task(task.id, patch).await?;
                }
                Ok::<_, StoreError>(())
            };
            if let Err(err) = bound.await {
                match self.store.delete_chat(child.id).await {
                    Ok(_) => self.discard_chat_snapshots(child.id).await,
                    Err(err) => {
                        tracing::warn!(%err, "could not drop the child of a failed delegation");
                    }
                }
                return Err(store_error(err));
            }
        }
        let new_turn = NewChatTurn {
            chat_id: child.id,
            prompt,
            model: settings.model.clone(),
            effort: settings.effort,
            access: settings.access,
            targets: settings.targets,
            enqueue: false,
            subject,
            attachments: Vec::new(),
        };
        let sent = match pending {
            Some(pending) => {
                let request = pending.for_chat(child.id);
                self.store
                    .send_app_chat_turn_in_worktree(new_turn, &request)
                    .await
            }
            None => self.store.send_app_chat_turn(new_turn).await,
        };
        let turn = match sent {
            Ok(turn) => turn,
            Err(err) => {
                match self.store.delete_chat(child.id).await {
                    Ok(_) => self.discard_chat_snapshots(child.id).await,
                    Err(err) => {
                        tracing::warn!(%err, "could not drop the child of a failed delegation");
                    }
                }
                return Err(store_error(err));
            }
        };

        // The parent's transcript shows the child as a card, under the turn that delegated it.
        let parent_turn = self
            .store
            .active_chat_turn(parent.id)
            .await
            .map_err(store_error)?
            .map(|turn| turn.id);
        let started = ChildStarted {
            child_chat_id: child.id,
            title,
            driver,
            model: settings.model,
            target,
        };
        let payload =
            serde_json::to_value(&started).map_err(|err| ApiError::Internal(err.to_string()))?;
        if let Err(err) = self
            .store
            .append_chat_event(parent.id, parent_turn, CHILD_STARTED_EVENT, &payload)
            .await
        {
            tracing::warn!(%err, "could not record a delegated child on its parent");
        }
        let chat = self.require_chat(child.id).await?;
        Ok(ChatSent {
            queued: turn.job_id.is_none(),
            chat,
            turn,
        })
    }

    async fn chat_session(&self, chat_id: ChatId) -> RpcResult<ChatSession> {
        let chat = self.require_chat(chat_id).await?;
        self.build_chat_session(&chat).await
    }

    async fn chat_cancel(&self, chat_id: ChatId) -> RpcResult<Option<ChatTurn>> {
        self.require_chat(chat_id).await?;
        // Stopping a parent stops what it delegated, nearest first.
        self.cancel_descendants(chat_id).await?;
        let Some(turn) = self
            .store
            .request_chat_cancel(chat_id)
            .await
            .map_err(store_error)?
        else {
            return Ok(None);
        };
        Ok(Some(turn))
    }

    async fn chat_permission_respond(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
        decision: PermissionChoice,
        message: Option<String>,
        rule: Option<RuleSpec>,
    ) -> RpcResult<()> {
        let chat = self.require_chat(chat_id).await?;
        let turn = self
            .store
            .get_chat_turn(turn_id)
            .await
            .map_err(store_error)?
            .filter(|turn| turn.chat_id == chat_id)
            .ok_or_else(|| ApiError::NotFound("turn".to_owned()))?;
        // As below, for the repository's rule: formed from the stored request, and saved only
        // once the prompt is answered.
        let repository_rule = if decision == PermissionChoice::AlwaysAllowInRepository {
            let found = self
                .repository_scopes(&turn, &request_id)
                .await?
                .ok_or_else(|| {
                    ApiError::Invalid(
                        "no safe rule can be formed for this request in one repository; \
                         allow it once"
                            .to_owned(),
                    )
                })?;
            let spec = match &rule {
                Some(picked) if found.scopes.contains(picked) => picked.clone(),
                Some(_) => return invalid("that rule is not one this request offers"),
                None => found.scopes[found.default_scope].clone(),
            };
            Some((found.repository_id, spec))
        } else {
            None
        };
        // "Always allow" forms its rule from the request the daemon stored, never from anything the
        // client sent, and only for a pending prompt: a refusal here answers nothing.
        let saves_rule = matches!(
            decision,
            PermissionChoice::AlwaysAllow | PermissionChoice::AllowOnAutomation
        );
        let rule = if saves_rule {
            let request = self
                .store
                .get_permission_request(turn.id, &request_id)
                .await
                .map_err(store_error)?
                .ok_or_else(|| ApiError::NotFound("permission request".to_owned()))?;
            // The picked scope counts only when it is one this request offers.
            let scopes = if !request.is_tool_prompt() {
                Vec::new()
            } else {
                RuleSpec::scopes_for_request(
                    &request.tool,
                    &request.input,
                    request.blocked_path.as_deref(),
                )
            };
            if scopes.is_empty() {
                return invalid("no safe rule can be formed for this request; allow it once");
            }
            let spec = match rule {
                Some(picked) if scopes.contains(&picked) => picked,
                Some(_) => return invalid("that rule is not one this request offers"),
                None => RuleSpec::for_request(
                    &request.tool,
                    &request.input,
                    request.blocked_path.as_deref(),
                )
                .unwrap_or_else(|| scopes[0].clone()),
            };
            if decision == PermissionChoice::AllowOnAutomation {
                self.allow_on_automation(&chat, &turn, &request, &spec)
                    .await?;
            }
            Some(spec)
        } else {
            None
        };
        // The store records the answer and appends and publishes the `permissionResolved` event in
        // one transaction; the runner, which polls the table, picks the answer up from there.
        self.store
            .answer_permission_request(
                turn.id,
                &request_id,
                PermissionAnswer::from_choice(decision, message),
                PermissionResolvedBy::User,
            )
            .await
            .map_err(store_error)?;
        if let Some(spec) = rule {
            self.store
                .add_chat_rule(chat_id, &spec)
                .await
                .map_err(store_error)?;
        }
        if let Some((repository_id, spec)) = repository_rule {
            self.store
                .add_repository_rule(repository_id, &spec)
                .await
                .map_err(store_error)?;
        }
        Ok(())
    }

    async fn chat_permission_push_hooks(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
    ) -> RpcResult<Vec<PushConfirmation>> {
        let turn = self
            .store
            .get_chat_turn(turn_id)
            .await
            .map_err(store_error)?
            .filter(|turn| turn.chat_id == chat_id)
            .ok_or_else(|| ApiError::NotFound("turn".to_owned()))?;
        self.push_hooks_of(&turn, &request_id).await
    }

    async fn chat_permission_repository_offer(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
    ) -> RpcResult<Option<RepositoryGrantOffer>> {
        let turn = self
            .store
            .get_chat_turn(turn_id)
            .await
            .map_err(store_error)?
            .filter(|turn| turn.chat_id == chat_id)
            .ok_or_else(|| ApiError::NotFound("turn".to_owned()))?;
        let Some(found) = self.repository_scopes(&turn, &request_id).await? else {
            return Ok(None);
        };
        let Some(repository) = self
            .store
            .get_repository(found.repository_id)
            .await
            .map_err(store_error)?
        else {
            return Ok(None);
        };
        Ok(Some(RepositoryGrantOffer {
            repository_id: repository.id,
            repository_name: repository.name,
            default_scope: u32::try_from(found.default_scope).unwrap_or_default(),
            scopes: found.scopes,
        }))
    }

    async fn chat_permission_automation_offer(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
    ) -> RpcResult<Option<AutomationGrantOffer>> {
        let chat = self.require_chat(chat_id).await?;
        if chat.automation_id.is_none() {
            return Ok(None);
        }
        let Some(turn) = self
            .store
            .get_chat_turn(turn_id)
            .await
            .map_err(store_error)?
            .filter(|turn| turn.chat_id == chat_id)
        else {
            return Err(ApiError::NotFound("turn".to_owned()).into());
        };
        // Only a turn the automation started: the user's own follow-up has no run row (Q7).
        let Some(run) = self
            .store
            .automation_run_for_turn(turn.id)
            .await
            .map_err(store_error)?
        else {
            return Ok(None);
        };
        let request = self
            .store
            .get_permission_request(turn.id, &request_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("permission request".to_owned()))?;
        if !request.is_tool_prompt() || request.tool != "Bash" {
            return Ok(None);
        }
        let Some(automation) = self
            .store
            .get_automation(run.automation_id)
            .await
            .map_err(store_error)?
            .filter(|automation| automation.deleted_at.is_none())
        else {
            return Ok(None);
        };
        Ok(Some(self.automation_grant_offer(&automation, &request)))
    }

    async fn chat_rules_list(&self, chat_id: ChatId) -> RpcResult<Vec<ChatRule>> {
        self.require_chat(chat_id).await?;
        self.store
            .list_chat_rules(chat_id)
            .await
            .map_err(store_error)
    }

    async fn chat_rules_revoke(&self, chat_id: ChatId, rule_id: ChatRuleId) -> RpcResult<()> {
        self.require_chat(chat_id).await?;
        self.store
            .revoke_chat_rule(chat_id, rule_id)
            .await
            .map_err(store_error)?;
        Ok(())
    }

    async fn repository_rules_list(
        &self,
        repository_id: RepositoryId,
    ) -> RpcResult<Vec<RepositoryRule>> {
        self.store
            .list_repository_rules(repository_id)
            .await
            .map_err(store_error)
    }

    async fn repository_rules_revoke(
        &self,
        repository_id: RepositoryId,
        rule_id: RepositoryRuleId,
    ) -> RpcResult<()> {
        self.store
            .revoke_repository_rule(repository_id, rule_id)
            .await
            .map_err(store_error)
    }

    async fn chat_question_answer(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
        answers: Option<QuestionAnswers>,
        attachments: Option<QuestionAttachments>,
    ) -> RpcResult<()> {
        self.require_chat(chat_id).await?;
        let turn = self
            .store
            .get_chat_turn(turn_id)
            .await
            .map_err(store_error)?
            .filter(|turn| turn.chat_id == chat_id)
            .ok_or_else(|| ApiError::NotFound("turn".to_owned()))?;
        // As with a permission answer, the store records it and publishes `questionAnswered`; the
        // runner picks the answers up from the table and hands them to the agent.
        self.store
            .answer_question_with_files(
                turn.id,
                &request_id,
                answers,
                attachments.unwrap_or_default(),
            )
            .await
            .map_err(store_error)?;
        Ok(())
    }
    async fn chat_app_resolve(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        call_id: String,
    ) -> RpcResult<Option<ChatAppResource>> {
        let call = self.app_call(chat_id, turn_id, &call_id).await?;
        let spec = match &call.spec {
            Ok(spec) => spec,
            // The lookup is speculative: with no server to ask, nothing says the tool has an app.
            // Not even a `ui://` hint, which may be any text the result carried.
            Err(err @ AppError::UnknownServer(_)) => {
                tracing::debug!(%chat_id, call_id, "no app for a tool call: {err}");
                return Ok(None);
            }
            Err(err) => return Err(app_error(&call.server, err)),
        };
        self.config
            .mcp_apps
            .resolve(
                spec,
                &call.cwd,
                &call.server,
                &call.tool,
                call.hint.as_deref(),
            )
            .await
            .map_err(|err| app_error(&call.server, &err))
    }

    async fn chat_app_resolve_many(
        &self,
        chat_id: ChatId,
        calls: Vec<ChatAppCall>,
    ) -> RpcResult<Vec<ChatAppResolution>> {
        if calls.len() > APP_RESOLVE_MAX {
            return invalid(&format!("at most {APP_RESOLVE_MAX} calls at once"));
        }
        // An unknown chat fails the whole ask; anything else fails only its call.
        self.require_chat(chat_id).await?;
        // Each call may start a server and read a resource: side by side, as separate asks were.
        let mut tasks = tokio::task::JoinSet::new();
        for (index, ChatAppCall { turn_id, call_id }) in calls.into_iter().enumerate() {
            let service = self.clone();
            tasks.spawn(async move {
                let answer = service
                    .chat_app_resolve(chat_id, turn_id, call_id.clone())
                    .await;
                let (app, error) = match answer {
                    Ok(app) => (app, None),
                    Err(err) => (None, Some(err.message().to_owned())),
                };
                (
                    index,
                    ChatAppResolution {
                        call_id,
                        app,
                        error,
                    },
                )
            });
        }
        let mut answers: Vec<(usize, ChatAppResolution)> = tasks.join_all().await;
        answers.sort_by_key(|(index, _)| *index);
        Ok(answers.into_iter().map(|(_, answer)| answer).collect())
    }

    async fn chat_app_call_tool(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        call_id: String,
        tool: String,
        arguments: Option<serde_json::Map<String, serde_json::Value>>,
    ) -> RpcResult<serde_json::Value> {
        if blank(&tool) {
            return invalid("an app names the tool it calls");
        }
        let call = self.app_call(chat_id, turn_id, &call_id).await?;
        let spec = call
            .spec
            .as_ref()
            .map_err(|err| app_error(&call.server, err))?;
        self.config
            .mcp_apps
            .call_tool(spec, &call.cwd, &tool, arguments.unwrap_or_default())
            .await
            .map_err(|err| app_error(&call.server, &err))
    }

    async fn chat_queue_edit(&self, turn_id: ChatTurnId, edit: TurnEdit) -> RpcResult<ChatTurn> {
        let turn = self.editable_turn(turn_id, "edited").await?;
        if edit.prompt.as_deref().is_some_and(blank) {
            return invalid("a prompt needs words");
        }
        if let Some(reason) = edit
            .prompt
            .as_deref()
            .and_then(|prompt| prompt_length_refusal(prompt.chars().count()))
        {
            return invalid(&reason);
        }
        let chat = self.require_chat(turn.chat_id).await?;
        let caps = self.chat_driver_caps(&chat).await?;
        // Check the turn as it will be, so a partial edit cannot leave it invalid.
        let merged = ChatSettings {
            replaced_model: None,
            model: edit.model.clone().unwrap_or_else(|| turn.model.clone()),
            effort: edit.effort.clone().unwrap_or_else(|| turn.effort.clone()),
            access: edit.access.unwrap_or(turn.access),
            targets: edit.targets.clone().unwrap_or_else(|| turn.targets.clone()),
            new_worktree: false,
            own_folder: chat.own_folder().is_some(),
        };
        self.check_chat_settings(&caps, &merged).await?;
        if let Some(access) = edit.access {
            let ceiling = self.access_ceiling(chat.id).await?;
            Self::under_ceiling(access, true, ceiling.as_ref())?;
        }
        let edited = self
            .store
            .edit_queued_turn(turn_id, edit)
            .await
            .map_err(store_error)?;
        Ok(edited)
    }

    async fn chat_queue_remove(&self, turn_id: ChatTurnId) -> RpcResult<()> {
        self.editable_turn(turn_id, "removed").await?;
        self.store
            .remove_queued_turn(turn_id)
            .await
            .map_err(store_error)?;
        Ok(())
    }

    async fn chat_link_issue(
        &self,
        chat_id: ChatId,
        reference: String,
    ) -> RpcResult<Vec<ChatIssueLink>> {
        Self::chat_link_issue(self, chat_id, &reference).await
    }

    async fn chat_unlink_issue(
        &self,
        chat_id: ChatId,
        repository_id: RepositoryId,
        key: String,
    ) -> RpcResult<Vec<ChatIssueLink>> {
        Self::chat_unlink_issue(self, chat_id, repository_id, &key).await
    }

    async fn chat_removed_captures(&self, chat_id: ChatId) -> RpcResult<Vec<String>> {
        self.store
            .removed_captures(chat_id)
            .await
            .map_err(store_error)
    }

    async fn chat_secrets_remove(&self, id: ChatSecretId) -> RpcResult<ChatSecretFile> {
        self.remove_secret_file(id).await
    }

    async fn chat_secrets_request(
        &self,
        request: ot_api::SecretRequest,
    ) -> RpcResult<ot_api::SecretRequestState> {
        self.request_secret(request).await
    }

    async fn chat_secrets_answer(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        request_id: String,
        answer: ot_api::SecretAnswer,
    ) -> RpcResult<()> {
        self.answer_secret(chat_id, turn_id, &request_id, answer)
            .await
    }

    async fn chat_issue_links(&self, chat_id: ChatId) -> RpcResult<Vec<ChatIssueLink>> {
        Self::chat_issue_links(self, chat_id).await
    }

    async fn chat_changes(
        &self,
        chat_id: ChatId,
        base: Option<ot_api::ChangesBase>,
        ignore_whitespace: Option<bool>,
    ) -> RpcResult<ot_api::ChatChanges> {
        Self::chat_changes_ws(self, chat_id, base, ignore_whitespace.unwrap_or(false)).await
    }

    async fn chat_commits(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        limit: Option<u32>,
    ) -> RpcResult<ot_api::ChatCommits> {
        Self::chat_commits(self, chat_id, checkout_id, limit).await
    }

    async fn chat_commit_changes(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        sha: String,
        ignore_whitespace: Option<bool>,
    ) -> RpcResult<ot_api::RepoDiff> {
        Self::chat_commit_changes(
            self,
            chat_id,
            checkout_id,
            &sha,
            ignore_whitespace.unwrap_or(false),
        )
        .await
    }

    async fn chat_files_list(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        dir: Option<String>,
        show_ignored: bool,
    ) -> RpcResult<ot_api::ChatFileList> {
        self.chat_files_list_now(chat_id, checkout_id, dir, show_ignored)
            .await
    }

    async fn chat_files_read(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
    ) -> RpcResult<ot_api::ChatFileContent> {
        self.chat_files_read_now(chat_id, checkout_id, path).await
    }

    async fn chat_files_write(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
        text: String,
        fingerprint: String,
        overwrite: Option<bool>,
    ) -> RpcResult<ot_api::ChatFileWritten> {
        self.chat_files_write_now(
            chat_id,
            checkout_id,
            path,
            text,
            fingerprint,
            overwrite.unwrap_or(false),
        )
        .await
    }

    async fn chat_files_bytes(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
        offset: u64,
    ) -> RpcResult<ot_api::ChatFileChunk> {
        self.chat_files_bytes_now(chat_id, checkout_id, path, offset)
            .await
    }

    async fn chat_changes_mark(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
        fingerprint: String,
    ) -> RpcResult<()> {
        Self::chat_changes_mark(self, chat_id, checkout_id, &path, &fingerprint).await
    }

    async fn chat_changes_unmark(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
    ) -> RpcResult<()> {
        Self::chat_changes_unmark(self, chat_id, checkout_id, &path).await
    }

    async fn chat_commit(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        message: Option<String>,
        all: Option<bool>,
    ) -> RpcResult<ot_api::RepoActionResult> {
        Self::chat_commit(self, chat_id, checkout_id, message, all).await
    }

    async fn chat_rewind_preview(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
    ) -> RpcResult<ot_api::RewindPreview> {
        Self::chat_rewind_preview(self, chat_id, turn_id).await
    }

    async fn chat_rewind(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        confirm: ot_api::RewindConfirm,
    ) -> RpcResult<ot_api::RewindResult> {
        Self::chat_rewind(self, chat_id, turn_id, confirm).await
    }

    async fn chat_edit_from(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        stash: Option<ComposerStashContent>,
        restore: Option<ot_api::RewindConfirm>,
    ) -> RpcResult<ot_api::EditFromResult> {
        self.chat_edit_from_now(chat_id, turn_id, stash, restore)
            .await
    }

    async fn chat_undo_edit(&self, chat_id: ChatId) -> RpcResult<()> {
        self.chat_undo_edit_now(chat_id).await
    }

    async fn chat_add_repositories(
        &self,
        chat_id: ChatId,
        repository_ids: Vec<RepositoryId>,
        base: Option<String>,
    ) -> RpcResult<Chat> {
        Self::chat_add_repositories(self, chat_id, repository_ids, base).await
    }

    async fn chat_remove_pending_repository(
        &self,
        chat_id: ChatId,
        repository_id: RepositoryId,
    ) -> RpcResult<Chat> {
        self.store
            .remove_chat_pending_repository(chat_id, repository_id)
            .await
            .map_err(store_error)
    }

    async fn chat_push(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        confirm_hooks: Option<bool>,
    ) -> RpcResult<ot_api::RepoActionResult> {
        Self::chat_push(self, chat_id, checkout_id, confirm_hooks).await
    }

    async fn chat_open_pull_request(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        title: Option<String>,
        body: Option<String>,
        draft: Option<bool>,
        confirm_hooks: Option<bool>,
    ) -> RpcResult<ot_api::RepoActionResult> {
        Self::chat_open_pull_request(
            self,
            chat_id,
            checkout_id,
            title,
            body,
            draft,
            confirm_hooks,
        )
        .await
    }

    async fn chat_ship_all(
        &self,
        chat_id: ChatId,
        messages: Option<ot_api::ShipMessages>,
        draft: Option<bool>,
        confirm_hooks: Option<bool>,
    ) -> RpcResult<Vec<ot_api::RepoActionResult>> {
        Self::chat_ship_all(self, chat_id, messages, draft, confirm_hooks).await
    }

    async fn chat_queue_send_now(&self, turn_id: ChatTurnId) -> RpcResult<ChatTurn> {
        let turn = self.editable_turn(turn_id, "sent now").await?;
        // Before anything is stopped for it.
        let driver = self.require_chat(turn.chat_id).await?.driver;
        let off = self.store.turn_agent_off(&turn, &driver).await;
        if let Some(off) = off.map_err(store_error)? {
            return invalid(&off.refusal(&self.drivers.name_of(&driver)));
        }
        // Stop what is in flight, then give this turn its job: it is the chat's next turn. The
        // runner runs one turn per chat at a time, so it waits for the stopped one to settle.
        self.store
            .request_chat_cancel(turn.chat_id)
            .await
            .map_err(store_error)?;
        let queued = self
            .store
            .enqueue_turn_job(turn_id)
            .await
            .map_err(store_error)?;
        Ok(queued)
    }

    async fn chat_goal_control(
        &self,
        chat_id: ChatId,
        action: GoalAction,
    ) -> RpcResult<Option<ChatGoal>> {
        let chat = self.require_chat(chat_id).await?;
        refuse_native(&chat)?;
        self.store
            .control_goal(chat_id, action)
            .await
            .map_err(store_error)
    }

    async fn chat_steer(&self, turn_id: ChatTurnId) -> RpcResult<ChatTurn> {
        Self::chat_steer(self, turn_id).await
    }

    async fn chat_subscribe(
        &self,
        pending: PendingSubscriptionSink,
        chat_id: ChatId,
        since: Option<i64>,
    ) -> SubscriptionResult {
        // Refuse with the typed error before accepting: `?` here would reach the client as an
        // anonymous internal error.
        if let Err(err) = self.require_chat(chat_id).await {
            pending.reject(err).await;
            return Ok(());
        }
        // Join before reading the table, so an event committed in between arrives on `rx`.
        let mut join = self.store.join_chat(chat_id).await;
        let sink = pending.accept().await?;
        let mut cursor = since.unwrap_or(join.published_up_to);
        // The session as this subscriber last knew it; a change is sent only when it differs.
        let mut session = self.session_for(chat_id).await;
        loop {
            // Replay what the table holds up to the published mark (the buffered text is
            // consistent with exactly those events), then the text so far. Events committed
            // after the mark reach `rx` once published; ids at or below the cursor are dropped.
            'replay: loop {
                let page = self
                    .store
                    .chat_events_after(chat_id, cursor, REPLAY_PAGE)
                    .await
                    .map_err(|err| err.to_string())?;
                let full = page.len() as i64 >= REPLAY_PAGE;
                for event in page {
                    if event.id > join.published_up_to {
                        break 'replay;
                    }
                    cursor = event.id;
                    sink.send(serde_json::value::to_raw_value(&ChatStreamEvent::Event {
                        event,
                    })?)
                    .await?;
                }
                if !full {
                    break;
                }
            }
            if let Some(buffered) = join.buffered.take() {
                let snapshot = ChatStreamEvent::Snapshot {
                    chat_id,
                    turn_id: buffered.turn_id,
                    text: buffered.text,
                };
                sink.send(serde_json::value::to_raw_value(&snapshot)?)
                    .await?;
            }
            for live in std::mem::take(&mut join.outputs) {
                let output = tool_output(live);
                sink.send(serde_json::value::to_raw_value(&output)?).await?;
            }
            loop {
                tokio::select! {
                    item = join.rx.recv() => match item {
                        Ok(ChatStreamItem::Event(event)) if event.chat_id == chat_id => {
                            if event.id > cursor {
                                cursor = event.id;
                                let changes_session = SESSION_EVENT_KINDS.contains(&event.kind.as_str());
                                sink.send(serde_json::value::to_raw_value(
                                    &ChatStreamEvent::Event { event },
                                )?)
                                .await?;
                                if changes_session {
                                    self.send_session(&sink, chat_id, &mut session).await?;
                                }
                            }
                        }
                        // The sidebar row moves with the chat's settings and targets.
                        Ok(ChatStreamItem::ListChanged(item)) if item.chat.id == chat_id => {
                            self.send_session(&sink, chat_id, &mut session).await?;
                        }
                        Ok(ChatStreamItem::TextDelta { chat_id: id, turn_id, text })
                            if id == chat_id =>
                        {
                            let delta = ChatStreamEvent::Delta { chat_id, turn_id, text };
                            sink.send(serde_json::value::to_raw_value(&delta)?).await?;
                        }
                        Ok(ChatStreamItem::ToolOutput(live)) if live.chat_id == chat_id => {
                            let output = tool_output(live);
                            sink.send(serde_json::value::to_raw_value(&output)?).await?;
                        }
                        Ok(_) => {}
                        Err(RecvError::Lagged(missed)) => {
                            // Recover from the table and the buffer rather than end the stream.
                            tracing::debug!(missed, "chat subscriber lagged; re-reading events");
                            join = self.store.join_chat(chat_id).await;
                            self.send_session(&sink, chat_id, &mut session).await?;
                            break;
                        }
                        Err(RecvError::Closed) => return Ok(()),
                    },
                    () = sink.closed() => return Ok(()),
                }
            }
        }
    }

    async fn chat_subscribe_list(
        &self,
        pending: PendingSubscriptionSink,
        // Every change reaches both views: see the method's documentation.
        _view: Option<ChatListView>,
    ) -> SubscriptionResult {
        let mut rx = self.store.subscribe_chat_list();
        let sink = pending.accept().await?;
        loop {
            tokio::select! {
                item = rx.recv() => match item {
                    Ok(ChatStreamItem::ListChanged(item)) => {
                        sink.send(serde_json::value::to_raw_value(&item)?).await?;
                    }
                    Ok(_) => {}
                    // A missed change cannot be recovered from a table, so end the stream: the
                    // client lists again and resubscribes.
                    Err(RecvError::Lagged(_) | RecvError::Closed) => return Ok(()),
                },
                () = sink.closed() => return Ok(()),
            }
        }
    }

    async fn events_list(
        &self,
        since: Option<i64>,
        kinds: Option<Vec<FeedKind>>,
        chat_id: Option<ChatId>,
        plan_id: Option<PlanId>,
        limit: Option<u32>,
    ) -> RpcResult<FeedPage> {
        let Some(since) = since else {
            let next = self.store.latest_event_id().await.map_err(store_error)?;
            return Ok(FeedPage {
                events: Vec::new(),
                next,
                more: false,
            });
        };
        let filter = FeedFilter {
            kinds: kinds.unwrap_or_default(),
            chat_id,
            plan_id,
        };
        let read = self
            .store
            .feed_after(since, &filter, i64::from(feed_page_limit(limit)))
            .await
            .map_err(store_error)?;
        Ok(FeedPage {
            events: read.events,
            next: read.next,
            more: read.more,
        })
    }

    async fn task_subscribe_status(
        &self,
        pending: PendingSubscriptionSink,
        plan_id: Option<PlanId>,
        since: Option<i64>,
    ) -> SubscriptionResult {
        // A cursor below the pruned mark has lost events: refuse it with the typed error before
        // accepting, so the client forgets its cache and subscribes from now.
        if let Some(since) = since {
            let pruned = self
                .store
                .events_pruned_through()
                .await
                .map_err(store_error)?;
            if since < pruned {
                pending
                    .reject(ApiError::EventCursorTooOld(format!(
                        "events up to {pruned} were pruned; {since} is below that"
                    )))
                    .await;
                return Ok(());
            }
        }
        // Subscribe before reading the cursor or the table, so a change committed in between
        // wakes the loop below instead of being lost.
        let mut wake = self.store.subscribe();
        let mut cursor = match since {
            Some(since) => since,
            None => self.store.latest_event_id().await.map_err(store_error)?,
        };
        let sink = pending.accept().await?;
        // The table is the record and the broadcast only says "something committed": every wake
        // (and the first pass, which is the replay) reads rows above the cursor in id order. A
        // single SQLite writer commits in id order, so no row can appear behind the cursor, and
        // nothing is sent twice.
        loop {
            loop {
                let page = self
                    .store
                    .events_after(cursor, plan_id, REPLAY_PAGE)
                    .await
                    .map_err(|err| err.to_string())?;
                let full = page.len() as i64 >= REPLAY_PAGE;
                for event in page {
                    cursor = event.event_id;
                    sink.send(serde_json::value::to_raw_value(&event)?).await?;
                }
                if !full {
                    break;
                }
            }
            tokio::select! {
                wakeup = wake.recv() => match wakeup {
                    Ok(_) => {}
                    Err(RecvError::Lagged(missed)) => {
                        // Recover from the table rather than end the stream.
                        tracing::debug!(missed, "status subscriber lagged; re-reading events");
                    }
                    Err(RecvError::Closed) => return Ok(()),
                },
                () = sink.closed() => return Ok(()),
            }
        }
    }

    async fn settings_get(&self, scope: SettingsScope, key: SettingKey) -> RpcResult<SettingEntry> {
        self.setting_entry(scope, key).await
    }

    async fn settings_set(
        &self,
        scope: SettingsScope,
        key: SettingKey,
        value: serde_json::Value,
    ) -> RpcResult<SettingEntry> {
        self.settings_writer(key, "change settings")?;
        self.store
            .set_setting(scope, key, &value)
            .await
            .map_err(store_error)?;
        self.drop_issue_candidates_for(scope, key).await;
        self.on_setting_changed(key).await;
        self.setting_entry(scope, key).await
    }

    async fn settings_clear(
        &self,
        scope: SettingsScope,
        key: SettingKey,
    ) -> RpcResult<SettingEntry> {
        self.settings_writer(key, "change settings")?;
        self.store
            .clear_setting(scope, key)
            .await
            .map_err(store_error)?;
        self.drop_issue_candidates_for(scope, key).await;
        self.on_setting_changed(key).await;
        self.setting_entry(scope, key).await
    }

    async fn forge_set_credential(
        &self,
        update: ForgeCredentialUpdate,
    ) -> RpcResult<ForgeCredentialStatus> {
        Self::forge_set_credential(self, update).await
    }

    async fn pull_requests_list(
        &self,
        repository_id: RepositoryId,
        query: Option<String>,
    ) -> RpcResult<Vec<RepositoryPullRequest>> {
        Self::pull_requests_list(self, repository_id, query).await
    }

    async fn pull_requests_search(
        &self,
        filter: Option<PullRequestFilter>,
        sort: Option<PullRequestSort>,
        order: Option<PullRequestSortOrder>,
        limit: Option<u32>,
        cursor: Option<String>,
        refresh: Option<bool>,
    ) -> RpcResult<PullRequestSearch> {
        let refresh = refresh.unwrap_or_default();
        Self::pull_requests_search(self, filter, sort, order, limit, cursor, refresh).await
    }

    async fn pull_requests_get(
        &self,
        repository_id: RepositoryId,
        number: u64,
        files: Option<bool>,
    ) -> RpcResult<PullRequestDetail> {
        if files == Some(false) {
            Self::pull_requests_get(self, repository_id, number).await
        } else {
            self.pull_request_in_full(repository_id, number).await
        }
    }

    async fn pull_requests_files(
        &self,
        repository_id: RepositoryId,
        number: u64,
        cursor: Option<String>,
    ) -> RpcResult<PullRequestFilesPage> {
        Self::pull_requests_files(self, repository_id, number, cursor).await
    }

    async fn pull_requests_capabilities(
        &self,
        repository_id: RepositoryId,
    ) -> RpcResult<PullRequestCapabilities> {
        Self::pull_requests_capabilities(self, repository_id).await
    }

    async fn pull_requests_access(
        &self,
        repository_id: RepositoryId,
    ) -> RpcResult<ot_api::domain::ForgeAccess> {
        Self::pull_requests_access(self, repository_id).await
    }

    async fn pull_requests_revert(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<ot_api::domain::RevertedPullRequest> {
        Self::pull_requests_revert(self, repository_id, number).await
    }

    async fn pull_requests_ci(
        &self,
        repository_id: RepositoryId,
        number: u64,
        action: ot_api::domain::CiAction,
    ) -> RpcResult<ot_api::domain::CiOutcome> {
        Self::pull_requests_ci(self, repository_id, number, action).await
    }

    async fn pull_requests_write(
        &self,
        repository_id: RepositoryId,
        number: u64,
        write: PullRequestWrite,
    ) -> RpcResult<()> {
        Self::pull_requests_write(self, repository_id, number, write).await
    }

    async fn pull_requests_agent_write(
        &self,
        chat_id: Option<ChatId>,
        repository_id: RepositoryId,
        number: u64,
        write: PullRequestWrite,
    ) -> RpcResult<ot_api::AgentPullRequestWrite> {
        Self::pull_requests_agent_write(self, chat_id, repository_id, number, write).await
    }

    async fn pull_requests_stack(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<Option<PullRequestStack>> {
        Self::pull_requests_stack(self, repository_id, number).await
    }

    async fn pull_requests_merge_stack(
        &self,
        repository_id: RepositoryId,
        number: u64,
        method: Option<MergeMethod>,
        strip_credits: Option<bool>,
    ) -> RpcResult<StackActionResult> {
        Self::pull_requests_merge_stack(
            self,
            repository_id,
            number,
            method,
            strip_credits.unwrap_or(true),
        )
        .await
    }

    async fn pull_requests_rebase_stack(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<StackActionResult> {
        Self::pull_requests_rebase_stack(self, repository_id, number).await
    }

    async fn pull_requests_submit_review(
        &self,
        repository_id: RepositoryId,
        number: u64,
        verdict: ReviewVerdict,
        body: Option<String>,
    ) -> RpcResult<()> {
        Self::pull_requests_submit_review(self, repository_id, number, verdict, body).await
    }

    async fn pull_requests_views(&self) -> RpcResult<Vec<SavedPullRequestView>> {
        Self::pull_requests_views(self).await
    }

    async fn pull_requests_save_view(
        &self,
        id: Option<PullRequestViewId>,
        name: String,
        filter: PullRequestFilter,
        sort: Option<PullRequestSort>,
        order: Option<PullRequestSortOrder>,
    ) -> RpcResult<SavedPullRequestView> {
        Self::pull_requests_save_view(self, id, name, filter, sort, order).await
    }

    async fn pull_requests_delete_view(&self, id: PullRequestViewId) -> RpcResult<()> {
        Self::pull_requests_delete_view(self, id).await
    }

    async fn pull_requests_reorder_views(
        &self,
        ids: Vec<PullRequestViewId>,
    ) -> RpcResult<Vec<SavedPullRequestView>> {
        Self::pull_requests_reorder_views(self, ids).await
    }

    async fn pull_requests_drafts(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<Vec<DraftReviewComment>> {
        Self::pull_requests_drafts(self, repository_id, number).await
    }

    async fn pull_requests_add_draft(
        &self,
        draft: NewDraftReviewComment,
    ) -> RpcResult<DraftReviewComment> {
        Self::pull_requests_add_draft(self, draft).await
    }

    async fn pull_requests_edit_draft(
        &self,
        id: DraftReviewCommentId,
        body: String,
    ) -> RpcResult<()> {
        Self::pull_requests_edit_draft(self, id, body).await
    }

    async fn pull_requests_delete_draft(&self, id: DraftReviewCommentId) -> RpcResult<()> {
        Self::pull_requests_delete_draft(self, id).await
    }

    async fn pull_requests_guide(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<Option<ReviewGuide>> {
        Self::pull_requests_guide(self, repository_id, number).await
    }

    async fn pull_requests_generate_guide(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<ReviewGuide> {
        Self::pull_requests_generate_guide(self, repository_id, number).await
    }

    async fn pull_requests_viewed(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<Vec<ViewedFile>> {
        Self::pull_requests_viewed(self, repository_id, number).await
    }

    async fn pull_requests_mark_viewed(
        &self,
        repository_id: RepositoryId,
        number: u64,
        path: String,
        hash: String,
    ) -> RpcResult<ViewedFile> {
        Self::pull_requests_mark_viewed(self, repository_id, number, path, hash).await
    }

    async fn pull_requests_unmark_viewed(
        &self,
        repository_id: RepositoryId,
        number: u64,
        path: String,
    ) -> RpcResult<bool> {
        Self::pull_requests_unmark_viewed(self, repository_id, number, path).await
    }

    async fn issues_list(
        &self,
        repository_id: RepositoryId,
        filter: Option<IssueFilter>,
    ) -> RpcResult<IssueList> {
        Self::issues_list(self, repository_id, filter).await
    }

    async fn issues_get(&self, repository_id: RepositoryId, key: String) -> RpcResult<Issue> {
        Self::issues_get(self, repository_id, &key).await
    }

    async fn issues_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        body: String,
    ) -> RpcResult<IssueComment> {
        Self::issues_comment(self, repository_id, &key, &body).await
    }

    async fn issues_transitions(
        &self,
        repository_id: RepositoryId,
        key: String,
    ) -> RpcResult<Vec<IssueTransition>> {
        Self::issues_transitions(self, repository_id, &key).await
    }

    async fn issues_transition(
        &self,
        repository_id: RepositoryId,
        key: String,
        transition: String,
        reason: Option<IssueStateReason>,
        duplicate_of: Option<String>,
    ) -> RpcResult<IssueSummary> {
        Self::issues_transition(
            self,
            repository_id,
            &key,
            &transition,
            reason,
            duplicate_of.as_deref(),
        )
        .await
    }

    async fn issues_labels(
        &self,
        repository_id: RepositoryId,
        refresh: Option<bool>,
    ) -> RpcResult<Vec<IssueLabel>> {
        Self::issues_labels(self, repository_id, refresh).await
    }

    async fn issues_assignable_users(
        &self,
        repository_id: RepositoryId,
        refresh: Option<bool>,
    ) -> RpcResult<Vec<IssueUser>> {
        Self::issues_assignable_users(self, repository_id, refresh).await
    }

    async fn issues_milestones(
        &self,
        repository_id: RepositoryId,
        refresh: Option<bool>,
    ) -> RpcResult<Vec<IssueMilestone>> {
        Self::issues_milestones(self, repository_id, refresh).await
    }

    async fn issues_types(
        &self,
        repository_id: RepositoryId,
        refresh: Option<bool>,
    ) -> RpcResult<Vec<IssueType>> {
        Self::issues_types(self, repository_id, refresh).await
    }

    async fn issues_update(
        &self,
        repository_id: RepositoryId,
        key: String,
        title: Option<String>,
        body: Option<String>,
    ) -> RpcResult<Issue> {
        Self::issues_update(self, repository_id, &key, title.as_deref(), body.as_deref()).await
    }

    async fn issues_update_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        comment_id: String,
        body: String,
    ) -> RpcResult<IssueComment> {
        Self::issues_update_comment(self, repository_id, &key, &comment_id, &body).await
    }

    async fn issues_delete_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        comment_id: String,
    ) -> RpcResult<()> {
        Self::issues_delete_comment(self, repository_id, &key, &comment_id).await
    }

    async fn issues_hide_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        comment_id: String,
        reason: HideReason,
    ) -> RpcResult<IssueComment> {
        Self::issues_hide_comment(self, repository_id, &key, &comment_id, reason).await
    }

    async fn issues_unhide_comment(
        &self,
        repository_id: RepositoryId,
        key: String,
        comment_id: String,
    ) -> RpcResult<IssueComment> {
        Self::issues_unhide_comment(self, repository_id, &key, &comment_id).await
    }

    async fn issues_pin(&self, repository_id: RepositoryId, key: String) -> RpcResult<Issue> {
        Self::issues_pin(self, repository_id, &key).await
    }

    async fn issues_unpin(&self, repository_id: RepositoryId, key: String) -> RpcResult<Issue> {
        Self::issues_unpin(self, repository_id, &key).await
    }

    async fn issues_delete(&self, repository_id: RepositoryId, key: String) -> RpcResult<()> {
        Self::issues_delete(self, repository_id, &key).await
    }

    async fn issues_set_assignees(
        &self,
        repository_id: RepositoryId,
        key: String,
        assignees: Vec<String>,
    ) -> RpcResult<Issue> {
        Self::issues_set_assignees(self, repository_id, &key, &assignees).await
    }

    async fn issues_set_labels(
        &self,
        repository_id: RepositoryId,
        key: String,
        labels: Vec<String>,
    ) -> RpcResult<Issue> {
        Self::issues_set_labels(self, repository_id, &key, &labels).await
    }

    async fn issues_set_type(
        &self,
        repository_id: RepositoryId,
        key: String,
        type_id: Option<String>,
    ) -> RpcResult<Issue> {
        Self::issues_set_type(self, repository_id, &key, type_id.as_deref()).await
    }

    async fn issues_set_milestone(
        &self,
        repository_id: RepositoryId,
        key: String,
        milestone_id: Option<String>,
    ) -> RpcResult<Issue> {
        Self::issues_set_milestone(self, repository_id, &key, milestone_id.as_deref()).await
    }

    async fn issues_priorities(
        &self,
        repository_id: RepositoryId,
        refresh: Option<bool>,
    ) -> RpcResult<Vec<IssuePriority>> {
        Self::issues_priorities(self, repository_id, refresh).await
    }

    async fn issues_set_priority(
        &self,
        repository_id: RepositoryId,
        key: String,
        priority_id: Option<String>,
    ) -> RpcResult<Issue> {
        Self::issues_set_priority(self, repository_id, &key, priority_id.as_deref()).await
    }

    async fn issues_counts(&self, repository_id: RepositoryId) -> RpcResult<IssueCounts> {
        Self::issues_counts(self, repository_id).await
    }

    async fn issues_linked_work(
        &self,
        repository_id: RepositoryId,
        keys: Vec<String>,
    ) -> RpcResult<Vec<LinkedWork>> {
        Self::issues_linked_work(self, repository_id, keys).await
    }

    async fn issues_create(
        &self,
        repository_id: RepositoryId,
        issue: NewIssue,
        chat_id: Option<ChatId>,
    ) -> RpcResult<IssueSummary> {
        Self::issues_create(self, repository_id, &issue, chat_id).await
    }

    async fn agent_feedback_submit(
        &self,
        report: ot_api::domain::NewAgentFeedback,
    ) -> RpcResult<ot_api::domain::AgentFeedback> {
        self.submit_agent_feedback(report).await
    }

    async fn agent_feedback_list(&self) -> RpcResult<Vec<ot_api::domain::AgentFeedback>> {
        self.list_agent_feedback().await
    }

    async fn agent_feedback_approve(
        &self,
        id: ot_api::domain::AgentFeedbackId,
    ) -> RpcResult<ot_api::domain::AgentFeedback> {
        self.approve_agent_feedback(id).await
    }

    async fn agent_feedback_decline(
        &self,
        id: ot_api::domain::AgentFeedbackId,
    ) -> RpcResult<ot_api::domain::AgentFeedback> {
        self.decline_agent_feedback(id).await
    }

    async fn feedback_file(&self, feedback: NewFeedback) -> RpcResult<FiledFeedback> {
        Self::feedback_file(self, feedback).await
    }

    async fn triage_prepare(
        &self,
        title: Option<String>,
        body: Option<String>,
        driver: Option<String>,
    ) -> RpcResult<TriagePrepared> {
        self.triage_prepare_now(title, body, driver).await
    }

    async fn issues_status(
        &self,
        repository_id: Option<RepositoryId>,
        project_id: Option<ProjectId>,
    ) -> RpcResult<IssuesStatus> {
        let scope = self.settings_scope(repository_id, project_id).await?;
        Self::issues_status(self, scope).await
    }

    async fn issues_set_credential(
        &self,
        update: IssueCredentialUpdate,
    ) -> RpcResult<IssueCredentialStatus> {
        Self::issues_set_credential(self, update).await
    }

    async fn issues_clear_credential(
        &self,
        kind: IssueTrackerKind,
        site: Option<String>,
        repository_id: Option<RepositoryId>,
    ) -> RpcResult<IssueCredentialStatus> {
        Self::issues_clear_credential(self, kind, site, repository_id).await
    }

    async fn issues_jira_projects(
        &self,
        repository_id: Option<RepositoryId>,
        project_id: Option<ProjectId>,
    ) -> RpcResult<Vec<JiraProject>> {
        let scope = self.settings_scope(repository_id, project_id).await?;
        Self::issues_jira_projects(self, scope).await
    }

    async fn issues_linear_teams(
        &self,
        repository_id: Option<RepositoryId>,
    ) -> RpcResult<Vec<LinearTeam>> {
        Self::issues_linear_teams(self, repository_id).await
    }

    async fn forge_clear_credential(
        &self,
        kind: ForgeKind,
        host: String,
        repository_id: Option<RepositoryId>,
    ) -> RpcResult<ForgeCredentialStatus> {
        Self::forge_clear_credential(self, kind, host, repository_id).await
    }

    async fn fs_list_directories(&self, path: Option<String>) -> RpcResult<DirectoryListing> {
        crate::host_fs::list_directories(&self.store, path.as_deref()).await
    }

    async fn files_search(&self, params: FileSearchParams) -> RpcResult<FileSearchResult> {
        Self::search_files(self, params).await
    }

    async fn source_control_status(
        &self,
        repository_id: Option<RepositoryId>,
        project_id: Option<ProjectId>,
        refresh: Option<bool>,
    ) -> RpcResult<SourceControlStatus> {
        let scope = self.settings_scope(repository_id, project_id).await?;
        Self::source_control_status(self, scope, refresh.unwrap_or(false)).await
    }

    async fn source_control_list_remote_repositories(
        &self,
        kind: ForgeKind,
        host: Option<String>,
        owner: Option<String>,
        query: Option<String>,
    ) -> RpcResult<Vec<RemoteRepository>> {
        Self::list_remote_repositories(
            self,
            kind,
            host.as_deref(),
            owner.as_deref(),
            query.as_deref(),
        )
        .await
    }

    async fn source_control_list_owners(
        &self,
        kind: ForgeKind,
        host: Option<String>,
    ) -> RpcResult<Vec<RemoteOwner>> {
        Self::list_remote_owners(self, kind, host.as_deref()).await
    }

    async fn settings_overrides(&self) -> RpcResult<SettingsOverrides> {
        self.store.settings_overrides().await.map_err(store_error)
    }

    async fn settings_resolve(
        &self,
        key: SettingKey,
        repository_id: Option<RepositoryId>,
        project_id: Option<ProjectId>,
    ) -> RpcResult<ResolvedSetting> {
        let scope = self.settings_scope(repository_id, project_id).await?;
        self.store
            .resolve_setting_at(scope, key)
            .await
            .map_err(store_error)
    }

    async fn settings_inspect(
        &self,
        setting: ScopedSetting,
        scope: SettingsScope,
    ) -> RpcResult<SettingInspection> {
        let inspection = self
            .store
            .inspect_setting(scope, setting, &self.worktree_defaults())
            .await
            .map_err(store_error)?;
        Ok(match scope {
            SettingsScope::Repository(id) => {
                inspection.with_file(&self.read_project_config(id).await?)
            }
            SettingsScope::Global | SettingsScope::Project(_) => inspection,
        })
    }

    async fn settings_clear_overrides(&self, setting: ScopedSetting) -> RpcResult<u32> {
        self.local_only("reset a setting everywhere")?;
        let key = match &setting {
            ScopedSetting::Key(key) => Some(*key),
            ScopedSetting::Agent(_) => Some(SettingKey::AgentsEnabled),
            ScopedSetting::Worktree(_) => None,
        };
        let cleared = self
            .store
            .clear_setting_overrides(setting)
            .await
            .map_err(store_error)?;
        if let Some(key) = key {
            for scope in &cleared {
                self.drop_issue_candidates_for(*scope, key).await;
            }
            self.on_setting_changed(key).await;
        }
        Ok(u32::try_from(cleared.len()).unwrap_or(u32::MAX))
    }

    async fn settings_worktrees_get(
        &self,
        scope: SettingsScope,
    ) -> RpcResult<WorktreeSettingsState> {
        self.worktree_settings_state(scope).await
    }

    async fn settings_worktrees_set(
        &self,
        scope: SettingsScope,
        patch: WorktreeSettingsPatch,
    ) -> RpcResult<WorktreeSettingsState> {
        self.store
            .set_worktree_settings(scope, patch)
            .await
            .map_err(store_error)?;
        self.worktree_settings_state(scope).await
    }

    async fn settings_worktrees_reset(
        &self,
        scope: SettingsScope,
    ) -> RpcResult<WorktreeSettingsState> {
        self.store
            .reset_worktree_settings(scope)
            .await
            .map_err(store_error)?;
        self.worktree_settings_state(scope).await
    }

    async fn worktree_commands(&self, repository_id: RepositoryId) -> RpcResult<WorktreeCommands> {
        self.worktree_commands_impl(repository_id).await
    }

    async fn worktree_approve_command(
        &self,
        repository_id: RepositoryId,
        kind: WorktreeCommandKind,
        hash: String,
    ) -> RpcResult<WorktreeCommands> {
        self.worktree_approve_command_impl(repository_id, kind, hash)
            .await
    }

    async fn worktree_revoke_command(
        &self,
        repository_id: RepositoryId,
        kind: WorktreeCommandKind,
    ) -> RpcResult<WorktreeCommands> {
        self.worktree_revoke_command_impl(repository_id, kind).await
    }

    async fn browser_sites(&self, repository_id: RepositoryId) -> RpcResult<BrowserSites> {
        self.browser_sites_impl(repository_id).await
    }

    async fn browser_approve_sites(
        &self,
        repository_id: RepositoryId,
        hash: String,
    ) -> RpcResult<BrowserSites> {
        self.browser_approve_sites_impl(repository_id, hash).await
    }

    async fn browser_revoke_sites(&self, repository_id: RepositoryId) -> RpcResult<BrowserSites> {
        self.browser_revoke_sites_impl(repository_id).await
    }

    async fn loop_commands_get(&self, repository_id: RepositoryId) -> RpcResult<LoopCommands> {
        self.loop_commands_get_impl(repository_id).await
    }

    async fn loop_commands_resolve(
        &self,
        plan_id: PlanId,
        worktree_path: Option<String>,
    ) -> RpcResult<ResolvedLoopCommands> {
        self.loop_commands_resolve_impl(plan_id, worktree_path)
            .await
    }

    async fn loop_commands_set(
        &self,
        repository_id: RepositoryId,
        setting: LoopCommandsSetting,
    ) -> RpcResult<LoopCommands> {
        self.loop_commands_set_impl(repository_id, setting).await
    }

    async fn loop_commands_approve(
        &self,
        repository_id: RepositoryId,
        list: LoopListKind,
        hash: String,
    ) -> RpcResult<LoopCommands> {
        self.loop_commands_approve_impl(repository_id, list, hash)
            .await
    }

    async fn loop_commands_withdraw(
        &self,
        repository_id: RepositoryId,
        list: LoopListKind,
    ) -> RpcResult<LoopCommands> {
        self.loop_commands_withdraw_impl(repository_id, list).await
    }

    async fn loop_commands_approve_verify(
        &self,
        repository_id: RepositoryId,
        hash: String,
    ) -> RpcResult<LoopCommands> {
        self.loop_commands_approve_verify_impl(repository_id, hash)
            .await
    }

    async fn loop_commands_withdraw_verify(
        &self,
        repository_id: RepositoryId,
    ) -> RpcResult<LoopCommands> {
        self.loop_commands_withdraw_verify_impl(repository_id).await
    }

    async fn worktrees_cleanup_preview(
        &self,
        scope: SettingsScope,
    ) -> RpcResult<Vec<WorktreeCleanupEntry>> {
        self.worktree_cleanup(scope, ReapMode::Preview).await
    }

    async fn worktrees_cleanup_now(
        &self,
        scope: SettingsScope,
    ) -> RpcResult<Vec<WorktreeCleanupEntry>> {
        self.worktree_cleanup(scope, ReapMode::Apply).await
    }

    async fn worktrees_cleanup_log(
        &self,
        scope: SettingsScope,
        after: Option<Cursor>,
        limit: Option<u32>,
    ) -> RpcResult<Page<WorktreeCleanupEvent>> {
        self.ensure_settings_scope(scope).await?;
        let repositories = match scope {
            SettingsScope::Global => None,
            SettingsScope::Project(id) => Some(
                self.store
                    .repositories_following(id)
                    .await
                    .map_err(store_error)?,
            ),
            SettingsScope::Repository(id) => Some(vec![id]),
        };
        let before = after
            .map(|cursor| cursor.decode::<i64>().map(|(_, id)| id))
            .transpose()?;
        let limit = cleanup_log_limit(limit) as usize;
        let mut items = self
            .store
            .worktree_decisions(
                repositories.as_deref(),
                before,
                i64::try_from(limit + 1).unwrap_or(i64::MAX),
            )
            .await
            .map_err(store_error)?;
        let next = if items.len() > limit {
            items.truncate(limit);
            items.last().map(|last| Cursor::new(last.at, last.event_id))
        } else {
            None
        };
        Ok(Page { items, next })
    }

    async fn mcp_catalog(&self) -> RpcResult<Vec<McpCatalogEntry>> {
        Ok(Self::mcp_catalog_entries())
    }

    async fn mcp_list(&self) -> RpcResult<Vec<McpInstanceState>> {
        self.mcp_states().await
    }

    async fn mcp_add(&self, instance: NewMcpInstance) -> RpcResult<McpInstanceState> {
        Self::mcp_add(self, instance).await
    }

    async fn mcp_update(
        &self,
        instance: McpInstanceRef,
        patch: McpInstancePatch,
    ) -> RpcResult<McpInstanceState> {
        Self::mcp_update(self, instance, patch).await
    }

    async fn mcp_set_secret(
        &self,
        instance: McpInstanceRef,
        field: McpField,
        value: String,
    ) -> RpcResult<McpSecretSaved> {
        Self::mcp_set_secret(self, instance, field, value).await
    }

    async fn mcp_remove(&self, instance: McpInstanceRef) -> RpcResult<()> {
        Self::mcp_remove(self, instance).await
    }

    async fn mcp_set_enabled(
        &self,
        instance: McpInstanceRef,
        scope: McpScope,
        enabled: Option<bool>,
    ) -> RpcResult<McpInstanceState> {
        Self::mcp_set_enabled(self, instance, scope, enabled).await
    }

    async fn mcp_oauth_start(&self, instance: McpInstanceRef) -> RpcResult<McpOAuthStarted> {
        Self::mcp_oauth_start(self, instance).await
    }

    async fn mcp_set_repository_transport(
        &self,
        instance: McpInstanceRef,
        repository_id: RepositoryId,
        transport: Option<McpTransport>,
    ) -> RpcResult<McpInstanceState> {
        Self::mcp_set_repository_transport(self, instance, repository_id, transport).await
    }

    async fn skills_available(
        &self,
        checkout_ids: Vec<CheckoutId>,
        driver: String,
    ) -> RpcResult<Vec<ot_api::SkillEntry>> {
        Self::available_skills(self, checkout_ids, driver).await
    }

    async fn commands_available(
        &self,
        checkout_ids: Vec<CheckoutId>,
        driver: String,
    ) -> RpcResult<Vec<ot_api::domain::AgentCommand>> {
        let Some(checkout_id) = checkout_ids.first() else {
            return Ok(Vec::new());
        };
        Ok(self
            .store
            .agent_commands(&driver, *checkout_id)
            .await
            .map_err(store_error)?)
    }

    async fn skills_read(
        &self,
        checkout_ids: Vec<CheckoutId>,
        driver: String,
        slug: String,
    ) -> RpcResult<String> {
        Self::available_skill_body(self, checkout_ids, driver, slug).await
    }

    async fn skills_catalog(&self) -> RpcResult<SkillCatalog> {
        Self::skill_catalog(self).await
    }

    async fn skills_compare_copies(
        &self,
        name: String,
        from: String,
        to: String,
        file: Option<String>,
    ) -> RpcResult<SkillFileComparison> {
        Self::compare_skill_copies(self, name, from, to, file).await
    }

    async fn skills_list(&self) -> RpcResult<Vec<SkillVisibility>> {
        self.store
            .list_skill_visibility()
            .await
            .map_err(store_error)
    }

    async fn skills_set_hidden(
        &self,
        name: SkillName,
        scope: SkillScope,
        hidden: Option<bool>,
    ) -> RpcResult<Vec<SkillVisibility>> {
        self.local_only("hide or show a skill")?;
        self.store
            .set_skill_hidden(&name, scope, hidden)
            .await
            .map_err(store_error)
    }

    async fn mcp_oauth_client(
        &self,
        instance: McpInstanceRef,
        client_id: Option<String>,
        client_secret: Option<String>,
    ) -> RpcResult<McpInstanceState> {
        Self::mcp_oauth_client(self, instance, client_id, client_secret).await
    }

    async fn mcp_oauth_sign_out(&self, instance: McpInstanceRef) -> RpcResult<McpInstanceState> {
        Self::mcp_oauth_sign_out(self, instance).await
    }

    async fn mcp_resolve(
        &self,
        path: Option<String>,
        repository_id: Option<RepositoryId>,
    ) -> RpcResult<McpResolved> {
        Self::mcp_resolve(self, path, repository_id).await
    }

    async fn mcp_import_scan(&self, repository_id: RepositoryId) -> RpcResult<McpImportScan> {
        Self::mcp_import_scan(self, repository_id).await
    }

    async fn mcp_import(
        &self,
        repository_id: RepositoryId,
        picks: Vec<McpImportPick>,
    ) -> RpcResult<Vec<McpImported>> {
        Self::mcp_import(self, repository_id, picks).await
    }

    async fn mcp_find_duplicates(&self) -> RpcResult<McpDuplicates> {
        Self::mcp_find_duplicates(self).await
    }

    async fn mcp_merge_duplicates(&self) -> RpcResult<McpDuplicates> {
        Self::mcp_merge_duplicates(self).await
    }

    async fn run_mcp_servers(&self, id: RunId) -> RpcResult<Vec<RunMcpServer>> {
        if self.store.get_run(id).await.map_err(store_error)?.is_none() {
            return Err(ApiError::NotFound("run".to_owned()).into());
        }
        self.store.run_mcp_servers(id).await.map_err(store_error)
    }

    async fn entity_subscribe_changes(
        &self,
        pending: PendingSubscriptionSink,
        since: Option<i64>,
    ) -> SubscriptionResult {
        // As `task_subscribe_status`: subscribe first, then replay from the durable table, and
        // treat every wake as "read the rows above the cursor".
        let mut wake = self.store.subscribe_changes();
        let mut cursor = match since {
            Some(since) => since,
            None => self.store.latest_event_id().await.map_err(store_error)?,
        };
        let sink = pending.accept().await?;
        loop {
            loop {
                let page = self
                    .store
                    .changes_after(cursor, REPLAY_PAGE)
                    .await
                    .map_err(|err| err.to_string())?;
                let full = page.len() as i64 >= REPLAY_PAGE;
                for event in page {
                    cursor = event.event_id;
                    sink.send(serde_json::value::to_raw_value(&event)?).await?;
                }
                if !full {
                    break;
                }
            }
            tokio::select! {
                wakeup = wake.recv() => match wakeup {
                    Ok(_) => {}
                    Err(RecvError::Lagged(missed)) => {
                        tracing::debug!(missed, "change subscriber lagged; re-reading events");
                    }
                    Err(RecvError::Closed) => return Ok(()),
                },
                () = sink.closed() => return Ok(()),
            }
        }
    }

    async fn automation_list(&self) -> RpcResult<Vec<AutomationListItem>> {
        let automations = self.store.list_automations().await.map_err(store_error)?;
        let mut items = Vec::with_capacity(automations.len());
        for automation in automations {
            items.push(self.automation_item(automation).await?);
        }
        Ok(items)
    }

    async fn automation_get(&self, id: AutomationId) -> RpcResult<Option<AutomationListItem>> {
        match self.store.get_automation(id).await.map_err(store_error)? {
            Some(automation) => Ok(Some(self.automation_item(automation).await?)),
            None => Ok(None),
        }
    }

    async fn automation_create(&self, automation: NewAutomation) -> RpcResult<AutomationListItem> {
        if automation.draft.spec == AutomationSpec::Webhook {
            // An agent may never make one (W8); a person makes one with its endpoint.
            return Err(webhook_spec_refusal(self.caller.is_agent(), "create"));
        }
        self.may_change_automation(&[&automation.draft], "create")?;
        let now = self.now();
        self.validate_automation(&automation.draft, now).await?;
        let created = if self.caller.is_agent() {
            self.store.create_automation_as_agent(automation, now).await
        } else {
            self.store.create_automation(automation, now).await
        }
        .map_err(store_error)?;
        self.automation_changed.notify_one();
        self.automation_item(created).await
    }

    async fn automation_update(
        &self,
        id: AutomationId,
        automation: AutomationDraft,
    ) -> RpcResult<AutomationListItem> {
        let current = require_automation(&self.store, id).await?;
        if automation.spec == AutomationSpec::Webhook
            || current.draft.spec == AutomationSpec::Webhook
        {
            return Err(webhook_spec_refusal(self.caller.is_agent(), "change"));
        }
        self.may_change_automation(&[&current.draft, &automation], "change")?;
        let now = self.now();
        self.validate_automation(&automation, now).await?;
        let updated = if self.caller.is_agent() {
            self.store
                .update_automation_as_agent(id, automation, now)
                .await
        } else {
            self.store.update_automation(id, automation, now).await
        }
        .map_err(store_error)?;
        self.automation_changed.notify_one();
        self.automation_item(updated).await
    }

    async fn automation_create_webhook(
        &self,
        automation: NewAutomation,
        webhook: WebhookConfig,
    ) -> RpcResult<WebhookCreated> {
        self.local_only("create a webhook automation")?;
        self.create_webhook_automation(automation, webhook).await
    }

    async fn automation_update_webhook(
        &self,
        id: AutomationId,
        automation: AutomationDraft,
        webhook: WebhookConfig,
    ) -> RpcResult<AutomationListItem> {
        self.local_only("change a webhook automation")?;
        self.update_webhook_automation(id, automation, webhook)
            .await
    }

    async fn automation_webhook(&self, id: AutomationId) -> RpcResult<Option<WebhookInfo>> {
        self.local_only("read a webhook automation")?;
        self.webhook_info(id).await
    }

    async fn automation_rotate_webhook_token(&self, id: AutomationId) -> RpcResult<WebhookRotated> {
        self.local_only("rotate a webhook's URL")?;
        self.rotate_webhook(id, true).await
    }

    async fn automation_rotate_webhook_secret(
        &self,
        id: AutomationId,
    ) -> RpcResult<WebhookRotated> {
        self.local_only("rotate a webhook's secret")?;
        self.rotate_webhook(id, false).await
    }

    async fn automation_deliveries(
        &self,
        automation_id: AutomationId,
        after: Option<Cursor>,
        limit: Option<u32>,
    ) -> RpcResult<Page<WebhookDelivery>> {
        self.local_only("read a webhook's deliveries")?;
        self.webhook_deliveries_page(automation_id, after, limit)
            .await
    }

    async fn automation_test_delivery(
        &self,
        automation_id: AutomationId,
        headers: Vec<(String, String)>,
        payload: String,
    ) -> RpcResult<WebhookTestResult> {
        self.local_only("test a webhook")?;
        self.webhook_test(automation_id, headers, &payload).await
    }

    async fn automation_test_item(
        &self,
        id: AutomationId,
        item: String,
    ) -> RpcResult<ItemTestResult> {
        self.local_only("test an automation on an item")?;
        self.test_item(id, &item).await
    }

    async fn automation_item_source(
        &self,
        repository_id: RepositoryId,
        trigger: AutomationRunTrigger,
    ) -> RpcResult<ItemSourceInfo> {
        self.local_only("read what an automation would watch")?;
        self.item_source_info(repository_id, trigger).await
    }

    async fn automation_fire_webhook(
        &self,
        id: AutomationId,
        payload: Option<String>,
    ) -> RpcResult<AutomationRunStarted> {
        // Firing a webhook automation by hand is the person's: an agent could otherwise start one
        // with a payload of its own choosing.
        if matches!(self.caller, Caller::Agent { .. } | Caller::Anonymous) {
            return Err(ApiError::Forbidden(
                "only a person may fire a webhook automation".to_owned(),
            )
            .into());
        }
        self.fire_webhook_locally(id, payload).await
    }

    async fn command_runs_start_step(&self, step: CommandStepCall) -> RpcResult<CommandStepStart> {
        self.local_only("run a step of a command")?;
        Ok(self.start_step(&step).await.map_err(store_error)?)
    }

    async fn command_runs_end_step(
        &self,
        step: CommandStepCall,
        end: CommandStepEnd,
    ) -> RpcResult<()> {
        self.local_only("end a step of a command")?;
        Ok(self.end_step(step, end).await.map_err(store_error)?)
    }

    async fn command_runs_ask(&self, ask: CommandAsk) -> RpcResult<CommandAskState> {
        self.local_only("ask a command's question")?;
        Ok(self.ask(&ask).await.map_err(store_error)?)
    }

    async fn command_runs_set_subject(
        &self,
        run_id: AutomationRunId,
        subject: RunSubjectName,
    ) -> RpcResult<AutomationRun> {
        self.local_only("set a run's subject")?;
        self.set_run_subject(run_id, &subject).await
    }

    async fn command_runs_tag(
        &self,
        run_id: AutomationRunId,
        tags: Vec<String>,
        remove: bool,
    ) -> RpcResult<AutomationRun> {
        self.local_only("tag a run")?;
        self.commands.running(run_id).map_err(ApiError::Invalid)?;
        Ok(self
            .store
            .tag_command_run(run_id, &tags, remove, self.now())
            .await
            .map_err(store_error)?)
    }

    async fn automation_state_get(
        &self,
        of: AutomationStateOf,
        key: String,
    ) -> RpcResult<Option<SavedValue>> {
        self.state_get(of, &key).await
    }

    async fn automation_state_list(
        &self,
        of: AutomationStateOf,
    ) -> RpcResult<Vec<AutomationStateEntry>> {
        self.state_list(of).await
    }

    async fn automation_state_set(
        &self,
        of: AutomationStateOf,
        key: String,
        value: SavedValue,
    ) -> RpcResult<()> {
        self.state_set(of, &key, &value).await
    }

    async fn automation_state_delete(&self, of: AutomationStateOf, key: String) -> RpcResult<()> {
        self.state_delete(of, &key).await
    }

    async fn automation_state_clear(&self, id: AutomationId) -> RpcResult<()> {
        self.state_clear(id).await
    }

    async fn command_runs_chats(&self, run_id: AutomationRunId) -> RpcResult<Vec<ChatListItem>> {
        self.command_chats(run_id).await
    }

    async fn command_runs_get(&self, run_id: AutomationRunId) -> RpcResult<CommandRunDetail> {
        self.command_detail(run_id).await
    }

    async fn command_runs_step_output(
        &self,
        run_id: AutomationRunId,
        name: String,
    ) -> RpcResult<CommandStepOutput> {
        self.command_step_output(run_id, &name).await
    }

    async fn command_runs_event(&self, run_id: AutomationRunId) -> RpcResult<CommandRunEvent> {
        self.command_event_text(run_id).await
    }

    async fn command_runs_log(
        &self,
        run_id: AutomationRunId,
        before: Option<u64>,
        limit: Option<u32>,
    ) -> RpcResult<CommandLogPage> {
        self.command_log_page(run_id, before, limit).await
    }

    async fn command_runs_subscribe_log(
        &self,
        pending: PendingSubscriptionSink,
        run_id: AutomationRunId,
        from: Option<u64>,
    ) -> SubscriptionResult {
        self.follow_command_log(pending, run_id, from).await
    }

    async fn command_runs_open_questions(&self) -> RpcResult<Vec<OpenCommandQuestion>> {
        Ok(self
            .store
            .open_command_questions(None, self.now())
            .await
            .map_err(store_error)?)
    }

    async fn command_runs_answer(
        &self,
        run_id: AutomationRunId,
        name: String,
        choice: String,
        note: Option<String>,
        answered_by: Option<AnsweredBy>,
    ) -> RpcResult<CommandQuestion> {
        let by = match (&self.caller, answered_by) {
            (Caller::Local, Some(AnsweredBy::Cli)) => AnsweredBy::Cli,
            (Caller::Local, _) => AnsweredBy::App,
            (Caller::Device(_), _) => AnsweredBy::Phone,
            (Caller::Anonymous | Caller::Agent { .. }, _) => {
                return Err(ApiError::Forbidden(
                    "only a person may answer a command's question".to_owned(),
                )
                .into());
            }
        };
        Ok(self
            .answer_question(run_id, &name, choice, note, by)
            .await
            .map_err(store_error)?)
    }

    async fn automation_subscribe_deliveries(
        &self,
        pending: PendingSubscriptionSink,
        automation_id: AutomationId,
        since: Option<i64>,
    ) -> SubscriptionResult {
        self.local_only("follow a webhook's deliveries")?;
        let mut wake = self.store.subscribe_changes();
        let mut cursor = match since {
            Some(since) => since,
            None => self.store.latest_event_id().await.map_err(store_error)?,
        };
        let sink = pending.accept().await?;
        loop {
            loop {
                let page = self
                    .store
                    .changes_after(cursor, REPLAY_PAGE)
                    .await
                    .map_err(|err| err.to_string())?;
                let full = page.len() as i64 >= REPLAY_PAGE;
                let mut last = None;
                for event in page {
                    cursor = event.event_id;
                    if let Change::AutomationRunChanged(id) = event.change
                        && id == automation_id
                    {
                        last = Some(event.event_id);
                    }
                }
                if let Some(event_id) = last {
                    let changed = WebhookDeliveriesChanged {
                        event_id,
                        automation_id,
                    };
                    sink.send(serde_json::value::to_raw_value(&changed)?)
                        .await?;
                }
                if !full {
                    break;
                }
            }
            tokio::select! {
                wakeup = wake.recv() => match wakeup {
                    Ok(_) => {}
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => return Ok(()),
                },
                () = sink.closed() => return Ok(()),
            }
        }
    }

    async fn automation_add_allowed_command(
        &self,
        id: AutomationId,
        command: String,
    ) -> RpcResult<AutomationListItem> {
        // The grant is the person's answer on a permission card: an agent widening what its own
        // automation may run would skip the approval that guards it. Not in the agent's method set
        // either; this is the second lock.
        if matches!(self.caller, Caller::Agent { .. } | Caller::Anonymous) {
            return Err(ApiError::Forbidden(
                "only a person may add an allowed command to an automation".to_owned(),
            )
            .into());
        }
        let current = require_automation(&self.store, id).await?;
        self.may_change_automation(&[&current.draft], "change")?;
        let updated = self
            .store
            .add_automation_allowed_command(id, &command, self.now(), |driver| {
                self.check_driver_allows(driver, &command)
            })
            .await
            .map_err(store_error)?;
        self.automation_changed.notify_one();
        self.automation_item(updated).await
    }

    async fn automation_duplicate(&self, id: AutomationId) -> RpcResult<AutomationListItem> {
        let source = require_automation(&self.store, id).await?;
        self.may_change_automation(&[&source.draft], "duplicate")?;
        if source.draft.spec == AutomationSpec::Webhook {
            return Err(ApiError::Field(FieldError::new(
                AutomationField::Spec,
                "a copy would share no URL or secret: make a new webhook automation instead",
            ))
            .into());
        }
        let copy = self
            .store
            .duplicate_automation(id, self.now())
            .await
            .map_err(store_error)?;
        self.automation_changed.notify_one();
        self.automation_item(copy).await
    }

    async fn automation_set_enabled(
        &self,
        id: AutomationId,
        enabled: bool,
    ) -> RpcResult<AutomationListItem> {
        let now = self.now();
        if enabled {
            // A checkout, branch or driver may have changed since it was saved.
            let current = require_automation(&self.store, id).await?;
            // Turning one off only stops it, as cancelling a run does.
            self.may_change_automation(&[&current.draft], "turn on")?;
            self.validate_automation(&current.draft, now).await?;
            self.issue_imported_webhook(id, &current.draft.spec).await?;
        }
        let updated = self
            .store
            .set_automation_enabled(id, enabled, now)
            .await
            .map_err(store_error)?;
        self.automation_changed.notify_one();
        self.automation_item(updated).await
    }

    async fn automation_approve(&self, id: AutomationId) -> RpcResult<AutomationListItem> {
        // Approval is a person's decision, on the Mac or a paired phone: `automation.approve` is
        // not in the agent's method set, and this refuses an agent again should that change.
        if matches!(self.caller, Caller::Agent { .. } | Caller::Anonymous) {
            return Err(
                ApiError::Forbidden("only a person may approve an automation".to_owned()).into(),
            );
        }
        let now = self.now();
        let current = require_automation(&self.store, id).await?;
        self.may_change_automation(&[&current.draft], "approve")?;
        self.validate_automation(&current.draft, now).await?;
        let approved = self
            .store
            .approve_automation(id, now)
            .await
            .map_err(store_error)?;
        self.automation_changed.notify_one();
        self.automation_item(approved).await
    }

    async fn automation_delete(&self, id: AutomationId) -> RpcResult<AutomationListItem> {
        let current = require_automation(&self.store, id).await?;
        self.may_change_automation(&[&current.draft], "delete")?;
        let deleted = if self.caller.is_agent() {
            self.store.delete_automation_as_agent(id, self.now()).await
        } else {
            self.store.delete_automation(id, self.now()).await
        }
        .map_err(store_error)?;
        // What its runs left goes with it. The scheduler's sweep does it later if this fails, and
        // for a run that is still going.
        if current.draft.command().is_some()
            && let Err(err) = self.clean_command_runs(self.now()).await
        {
            tracing::warn!(%err, automation = %id, "could not delete what an automation's runs left");
        }
        self.automation_changed.notify_one();
        self.automation_item(deleted).await
    }

    async fn automation_run_now(
        &self,
        id: AutomationId,
        item: Option<String>,
    ) -> RpcResult<AutomationRunStarted> {
        let automation = require_automation(&self.store, id).await?;
        self.refuse_agent_off(
            &automation.draft.driver,
            &automation_repositories(&automation.draft),
        )
        .await?;
        if automation.draft.spec == AutomationSpec::Webhook {
            // Its prompt is a template: only a delivery (or `ot automation fire`) fills it in.
            return Err(ApiError::Field(FieldError::new(
                AutomationField::Spec,
                "a webhook automation starts from a delivery: use `ot automation fire` to start it here",
            ))
            .into());
        }
        // An agent runs only an approved automation an agent made, never the user's own.
        let as_agent = self.caller.is_agent();
        let item = match (automation.draft.spec.outside_trigger(), item) {
            (None, None) => None,
            (None, Some(_)) => {
                return Err(ApiError::Invalid(
                    "only an automation that issues or pull requests start runs on one".to_owned(),
                )
                .into());
            }
            (Some(_), _) if as_agent => {
                return Err(ApiError::Invalid(
                    "only the user runs an automation that issues or pull requests start"
                        .to_owned(),
                )
                .into());
            }
            (Some(_), None) => {
                // Its prompt is a template too, and nothing says which item to fill it in with.
                return Err(ApiError::Field(FieldError::new(
                    AutomationField::Spec,
                    "the automation starts from an issue or a pull request: name the one to run it on",
                ))
                .into());
            }
            (Some(kind), Some(key)) => Some(self.named_item(&automation, kind, &key).await?),
        };
        let now = self.now();
        let trigger = AutomationRunTrigger::RunNow;
        let starting = self.start_lock().await;
        let wait = self.wait_by_hand(&automation).await?;
        let fired = match (&item, wait) {
            (Some(item), wait) => {
                self.fire_item(&automation, trigger, item, None, wait.as_deref(), now)
                    .await
            }
            (None, Some(why)) => {
                self.fire_later(&automation, trigger, now, now, as_agent, &why)
                    .await
            }
            (None, None) => self.fire(&automation, trigger, now, now, as_agent).await,
        }
        .map_err(store_error)?;
        drop(starting);
        let (run, chat, turn, waits) = match fired {
            Fired::Prompt(fired) => (fired.run, Some(fired.chat), Some(fired.turn), false),
            Fired::Command(run) => (*run, None, None, false),
            Fired::Waiting(run) => (*run, None, None, true),
        };
        let run = self
            .store
            .get_automation_run(run.id)
            .await
            .map_err(store_error)?
            .unwrap_or(run);
        self.automation_changed.notify_one();
        Ok(AutomationRunStarted {
            queued: waits || turn.as_ref().is_some_and(|turn| turn.job_id.is_none()),
            run,
            chat,
            turn,
        })
    }

    async fn automation_cancel_run(&self, run_id: AutomationRunId) -> RpcResult<AutomationRun> {
        // One that waits its turn has nothing to stop. It may start until this line, not after.
        let waited = self
            .store
            .settle_waiting_run(run_id, AutomationRunStatus::Cancelled, None, self.now())
            .await
            .map_err(store_error)?;
        if waited {
            self.automation_changed.notify_one();
        }
        let run = self
            .store
            .get_automation_run(run_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("automation run".to_owned()))?;
        if run.status.is_open() && run.command.is_some() {
            self.stop_command(run_id, Stop::Cancelled)
                .await
                .map_err(store_error)?;
        } else if run.status.is_open()
            && let (Some(turn_id), Some(chat_id)) = (run.turn_id, run.chat_id)
            && let Some(turn) = self
                .store
                .get_chat_turn(turn_id)
                .await
                .map_err(store_error)?
        {
            if turn.status == TurnStatus::Queued && turn.job_id.is_none() {
                // Waiting behind another turn with no job yet: take it off the queue, which
                // settles the run in the same transaction.
                self.store
                    .remove_queued_turn(turn_id)
                    .await
                    .map_err(store_error)?;
            } else {
                self.store
                    .request_chat_cancel(chat_id)
                    .await
                    .map_err(store_error)?;
            }
            self.automation_changed.notify_one();
        }
        self.store
            .get_automation_run(run_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("automation run".to_owned()).into())
    }

    async fn automation_resume_run(&self, run_id: AutomationRunId) -> RpcResult<AutomationRun> {
        self.approver("resume a run")?;
        Ok(self.resume_command(run_id).await.map_err(store_error)?)
    }

    async fn automation_start_run_over(&self, run_id: AutomationRunId) -> RpcResult<AutomationRun> {
        self.approver("start a run over")?;
        Ok(self.start_command_over(run_id).await.map_err(store_error)?)
    }

    async fn automation_runs(
        &self,
        automation_id: Option<AutomationId>,
        after: Option<Cursor>,
        limit: Option<u32>,
        subject: Option<RunSubjectName>,
        tag: Option<String>,
    ) -> RpcResult<Page<AutomationRun>> {
        if let Some(id) = automation_id {
            require_automation(&self.store, id).await?;
        }
        let subjects = match &subject {
            Some(name) => Some(self.subject_references(name).await?),
            None => None,
        };
        let which = RunsWhere {
            automation: automation_id,
            subjects: subjects.as_deref(),
            tag: tag.as_deref(),
        };
        let after = after
            .map(|cursor| cursor.decode::<AutomationRunId>())
            .transpose()?;
        let page = self
            .store
            .page_runs(&which, after, automation_runs_limit(limit))
            .await
            .map_err(store_error)?;
        Ok(Page {
            items: page.items,
            next: page.next.map(|(at, id)| Cursor::new(at, id)),
        })
    }

    async fn automation_run_tags(&self) -> RpcResult<Vec<String>> {
        Ok(self
            .store
            .automation_run_tags()
            .await
            .map_err(store_error)?)
    }

    async fn automation_worktrees(
        &self,
        automation_id: Option<AutomationId>,
    ) -> RpcResult<Vec<AutomationWorktree>> {
        ot_chat::automation_worktrees::list(&self.store, &Git::new("git"), automation_id)
            .await
            .map_err(store_error)
    }

    async fn automation_worktree_sizes(
        &self,
        checkout_ids: Vec<CheckoutId>,
    ) -> RpcResult<Vec<AutomationWorktreeSize>> {
        ot_chat::automation_worktrees::sizes(&self.store, &checkout_ids)
            .await
            .map_err(store_error)
    }

    async fn automation_remove_worktrees(
        &self,
        checkout_ids: Vec<CheckoutId>,
        force: bool,
    ) -> RpcResult<WorktreeRemoval> {
        ot_chat::automation_worktrees::remove(&self.store, &Git::new("git"), &checkout_ids, force)
            .await
            .map_err(store_error)
    }

    async fn automation_remove_clean_worktrees(
        &self,
        automation_id: Option<AutomationId>,
    ) -> RpcResult<WorktreeRemoval> {
        ot_chat::automation_worktrees::remove_clean(&self.store, &Git::new("git"), automation_id)
            .await
            .map_err(store_error)
    }

    async fn automation_prune_branches(&self) -> RpcResult<Vec<PrunedBranch>> {
        ot_chat::automation_worktrees::prune_branches(&self.store, &Git::new("git"))
            .await
            .map_err(store_error)
    }

    async fn automation_allowed_command_forms(
        &self,
        driver: String,
        commands: Vec<String>,
    ) -> RpcResult<Vec<AllowedCommandGrant>> {
        Ok(commands
            .into_iter()
            .map(|command| self.allowed_command_grant(&driver, command))
            .collect())
    }

    async fn automation_preview(
        &self,
        spec: AutomationSpec,
        timezone: String,
    ) -> RpcResult<AutomationPreview> {
        const PREVIEW_FIRES: usize = 5;
        let now = self.now();
        ot_automation::validate(&spec, &timezone, now).map_err(crate::automations::rejected)?;
        let mut next_fires = Vec::with_capacity(PREVIEW_FIRES);
        let mut after = now;
        while next_fires.len() < PREVIEW_FIRES {
            // An interval counts from now, as an automation saved this moment would.
            let Some(at) = ot_automation::next_fire(&spec, &timezone, now, after)
                .map_err(crate::automations::rejected)?
            else {
                break;
            };
            next_fires.push(at);
            after = at;
        }
        Ok(AutomationPreview {
            next_fires,
            description: describe_in_zone(&spec, &timezone),
        })
    }

    async fn actions_list(&self, repository_id: RepositoryId) -> RpcResult<Vec<ProjectAction>> {
        self.actions_list_impl(repository_id).await
    }

    async fn actions_suggest(
        &self,
        repository_id: RepositoryId,
    ) -> RpcResult<Vec<ot_api::domain::ActionSuggestion>> {
        self.actions_suggest_impl(repository_id).await
    }

    async fn actions_get(&self, id: ProjectActionId) -> RpcResult<ProjectAction> {
        self.actions_get_impl(id).await
    }

    async fn actions_create(&self, action: NewProjectAction) -> RpcResult<ProjectAction> {
        self.actions_create_impl(action).await
    }

    async fn actions_update(
        &self,
        id: ProjectActionId,
        patch: ProjectActionPatch,
    ) -> RpcResult<ProjectAction> {
        self.actions_update_impl(id, patch).await
    }

    async fn actions_delete(&self, id: ProjectActionId) -> RpcResult<()> {
        self.actions_delete_impl(id).await
    }

    async fn actions_reorder(
        &self,
        repository_id: RepositoryId,
        ids: Vec<ProjectActionId>,
    ) -> RpcResult<Vec<ProjectAction>> {
        self.actions_reorder_impl(repository_id, ids).await
    }

    async fn actions_run(
        &self,
        action_id: ProjectActionId,
        checkout_id: CheckoutId,
        chat_id: Option<ChatId>,
    ) -> RpcResult<TerminalSummary> {
        self.actions_run_impl(action_id, checkout_id, chat_id).await
    }

    async fn project_config_get(&self, repository_id: RepositoryId) -> RpcResult<ProjectConfig> {
        self.project_config_get_impl(repository_id).await
    }

    async fn actions_approve_shared(
        &self,
        repository_id: RepositoryId,
        name: String,
        hash: String,
    ) -> RpcResult<Vec<ProjectAction>> {
        self.actions_approve_shared_impl(repository_id, name, hash)
            .await
    }

    async fn actions_revoke_shared(
        &self,
        repository_id: RepositoryId,
        name: String,
    ) -> RpcResult<Vec<ProjectAction>> {
        self.actions_revoke_shared_impl(repository_id, name).await
    }

    async fn actions_set_shared_hidden(
        &self,
        repository_id: RepositoryId,
        name: String,
        hidden: bool,
    ) -> RpcResult<Vec<ProjectAction>> {
        self.actions_set_shared_hidden_impl(repository_id, name, hidden)
            .await
    }

    async fn actions_set_shared_shortcut(
        &self,
        repository_id: RepositoryId,
        name: String,
        shortcut: Option<ActionShortcut>,
    ) -> RpcResult<Vec<ProjectAction>> {
        self.actions_set_shared_shortcut_impl(repository_id, name, shortcut)
            .await
    }

    async fn terminals_open(
        &self,
        checkout_id: Option<CheckoutId>,
        chat_id: Option<ChatId>,
    ) -> RpcResult<TerminalSummary> {
        self.terminals_open_impl(checkout_id, chat_id).await
    }

    async fn terminals_open_url(
        &self,
        terminal_id: TerminalId,
        url: String,
    ) -> RpcResult<TerminalUrlTarget> {
        self.terminals_open_url_impl(terminal_id, &url).await
    }

    async fn terminals_list(&self) -> RpcResult<Vec<TerminalSummary>> {
        Ok(self.terminals_list_impl())
    }

    async fn terminals_restart(&self, terminal_id: TerminalId) -> RpcResult<TerminalSummary> {
        self.terminals_restart_impl(terminal_id).await
    }

    async fn terminals_subscribe_output(
        &self,
        pending: PendingSubscriptionSink,
        terminal_id: TerminalId,
        from: Option<u64>,
    ) -> SubscriptionResult {
        self.terminals_subscribe_output_impl(pending, terminal_id, from)
            .await
    }

    async fn terminals_input(&self, terminal_id: TerminalId, data: Base64Bytes) -> RpcResult<()> {
        self.terminals_input_impl(terminal_id, data).await
    }

    async fn terminals_clear(&self, terminal_id: TerminalId) -> RpcResult<()> {
        self.terminals_clear_impl(terminal_id).await
    }

    async fn terminals_search(
        &self,
        terminal_id: TerminalId,
        query: String,
        case_sensitive: bool,
        max_matches: Option<u32>,
    ) -> RpcResult<TerminalSearchResult> {
        self.terminals_search_impl(terminal_id, query, case_sensitive, max_matches)
            .await
    }

    async fn terminals_read_screen(
        &self,
        terminal_id: TerminalId,
        scrollback_lines: Option<u32>,
    ) -> RpcResult<TerminalScreenText> {
        self.terminals_read_screen_impl(terminal_id, scrollback_lines)
            .await
    }

    async fn terminals_resize(
        &self,
        terminal_id: TerminalId,
        rows: u16,
        cols: u16,
    ) -> RpcResult<()> {
        self.terminals_resize_impl(terminal_id, rows, cols).await
    }

    async fn terminals_stop(&self, terminal_id: TerminalId) -> RpcResult<TerminalSummary> {
        self.terminals_stop_impl(terminal_id).await
    }

    async fn terminals_foreground(&self, terminal_id: TerminalId) -> RpcResult<TerminalForeground> {
        self.terminals_foreground_impl(terminal_id).await
    }

    async fn terminals_dismiss(&self, terminal_id: TerminalId) -> RpcResult<()> {
        self.terminals_dismiss_impl(terminal_id).await
    }

    async fn terminals_subscribe(&self, pending: PendingSubscriptionSink) -> SubscriptionResult {
        self.terminals_subscribe_impl(pending).await
    }

    async fn automation_subscribe_list(
        &self,
        pending: PendingSubscriptionSink,
        since: Option<i64>,
    ) -> SubscriptionResult {
        // As `entity_subscribe_changes`: subscribe first, replay from the durable table, and treat
        // every wake as "read the rows above the cursor". Each batch sends an automation once, as it
        // is after the whole batch.
        let mut wake = self.store.subscribe_changes();
        let mut cursor = match since {
            Some(since) => since,
            None => self.store.latest_event_id().await.map_err(store_error)?,
        };
        let sink = pending.accept().await?;
        loop {
            loop {
                let page = self
                    .store
                    .changes_after(cursor, REPLAY_PAGE)
                    .await
                    .map_err(|err| err.to_string())?;
                let full = page.len() as i64 >= REPLAY_PAGE;
                let mut touched: Vec<(AutomationId, i64)> = Vec::new();
                for event in page {
                    cursor = event.event_id;
                    if let Change::AutomationChanged(id)
                    | Change::AutomationDeleted(id)
                    | Change::AutomationRunChanged(id) = event.change
                    {
                        touched.retain(|(seen, _)| *seen != id);
                        touched.push((id, event.event_id));
                    }
                }
                for (id, event_id) in touched {
                    let Some(automation) = self
                        .store
                        .get_automation(id)
                        .await
                        .map_err(|err| err.to_string())?
                    else {
                        continue;
                    };
                    let item = self
                        .automation_item(automation)
                        .await
                        .map_err(|err| err.message().to_owned())?;
                    let changed = AutomationListChanged { event_id, item };
                    sink.send(serde_json::value::to_raw_value(&changed)?)
                        .await?;
                }
                if !full {
                    break;
                }
            }
            tokio::select! {
                wakeup = wake.recv() => match wakeup {
                    Ok(_) => {}
                    Err(RecvError::Lagged(missed)) => {
                        tracing::debug!(missed, "automation list subscriber lagged; re-reading events");
                    }
                    Err(RecvError::Closed) => return Ok(()),
                },
                () = sink.closed() => return Ok(()),
            }
        }
    }
}

/// Why the generic automation methods refuse a webhook timing: it needs its own endpoint (the URL
/// and secret), which only a person makes.
fn webhook_spec_refusal(agent: bool, verb: &str) -> jsonrpsee::types::ErrorObjectOwned {
    if agent {
        ApiError::Forbidden(format!("an agent may not {verb} a webhook automation")).into()
    } else {
        ApiError::Field(FieldError::new(
            AutomationField::Spec,
            format!("{verb} a webhook automation with automation.createWebhook or automation.updateWebhook"),
        ))
        .into()
    }
}

/// An automation that is not soft-deleted, or `NOT_FOUND`.
async fn require_automation(
    store: &ot_store::Store,
    id: AutomationId,
) -> RpcResult<ot_api::domain::Automation> {
    store
        .get_automation(id)
        .await
        .map_err(store_error)?
        .filter(|automation| automation.deleted_at.is_none())
        .ok_or_else(|| ApiError::NotFound("automation".to_owned()).into())
}

/// The attachments one `chat.send` may carry: at most [`MAX_TURN_ATTACHMENTS`], each once. Whether
/// each exists and is unsent is checked as the turn is written.
fn check_turn_attachments(ids: &[AttachmentId]) -> RpcResult<()> {
    if ids.len() > MAX_TURN_ATTACHMENTS {
        return invalid(&format!(
            "a turn can send at most {MAX_TURN_ATTACHMENTS} attachments"
        ));
    }
    let mut seen = std::collections::HashSet::with_capacity(ids.len());
    if !ids.iter().all(|id| seen.insert(*id)) {
        return invalid("a file is attached twice");
    }
    Ok(())
}

/// The chat as the settings of a switch to `caps` start from: what the new agent cannot carry is
/// left out (a model it lacks, an effort level it has no name for), and access is the most it
/// offers that does not exceed the thread's, or its parent's ceiling when that is lower. Access
/// never goes up by itself (P7): when the new agent offers nothing at or below, the caller must
/// name a mode (`given.access`), and is told what the agent offers when it did not.
/// Returns the base and what the switch lost, as the warnings the first turn carries.
fn switch_base(
    chat: &Chat,
    caps: &DriverCapabilities,
    given: &TurnSettings,
    ceiling: Option<ChatAccess>,
) -> RpcResult<(Chat, Vec<String>)> {
    let mut base = chat.clone();
    let mut lost = Vec::new();
    base.model = None;
    if given.model.is_none() {
        lost.push(format!(
            "Switched to {}: this thread runs on its default model.",
            caps.name
        ));
    }
    if let Some(effort) = chat.effort.as_ref().filter(|e| !caps.efforts.contains(e)) {
        base.effort = None;
        if given.effort.is_none() {
            lost.push(format!(
                "{} has no effort level {effort:?}, so it uses its own default.",
                caps.name
            ));
        }
    }
    let limit = ceiling.map_or(chat.access, |ceiling| chat.access.capped_at(ceiling));
    match caps.most_access_within(limit) {
        Some(access) => {
            if access != chat.access && given.access.is_none() {
                lost.push(format!(
                    "{} offers no {} mode, so this thread runs in {}.",
                    caps.name,
                    chat.access.as_str(),
                    access.as_str()
                ));
            }
            base.access = access;
        }
        None if given.access.is_some() => {}
        None => {
            let offered = caps
                .access_modes
                .iter()
                .map(|mode| mode.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return invalid(&match ceiling {
                Some(ceiling) => format!(
                    "{} offers only {offered}, all above its parent's {}, so a delegated chat \
                     cannot move to it",
                    caps.name,
                    ceiling.as_str()
                ),
                None => format!(
                    "{} offers only {offered}, all above this thread's {}: pick one of them to \
                     switch (it gives the agent more access than the thread has now)",
                    caps.name,
                    chat.access.as_str()
                ),
            });
        }
    }
    Ok((base, lost))
}

/// What an agent may do with `chat.send` (plan 01a23a7f): message a chat that exists, choosing at
/// most its model and effort. Access, targets, a worktree, a plan or a subject stay the user's:
/// an agent could otherwise raise a chat above the access the user gave it, or point it at
/// another checkout. A new chat is `chat.delegate`'s job, which caps the child's access.
fn agent_send_allowed(
    chat_id: Option<ChatId>,
    driver: Option<&str>,
    settings: Option<&TurnSettings>,
) -> RpcResult<()> {
    if chat_id.is_none() {
        return invalid("an agent sends to an existing chat; delegate to start a new one");
    }
    if driver.is_some() {
        return invalid("an agent cannot change a chat's driver");
    }
    if let Some(given) = settings
        && (given.access.is_some()
            || given.targets.is_some()
            || given.worktree.is_some()
            || given.plan_id.is_some()
            || given.subject.is_some()
            || given.browser.is_some()
            || given.browser_profile_id.is_some()
            || given.devices.is_some()
            || given.goal.is_some()
            || given.command_run_id.is_some())
    {
        return invalid(
            "an agent may set only the model and effort of a message; access, targets, \
             worktree, plan and subject stay as the user set them",
        );
    }
    Ok(())
}

/// The host's own name, or `This computer` when it cannot be read.
fn host_name() -> String {
    nix::unistd::gethostname()
        .ok()
        .and_then(|name| name.into_string().ok())
        .map(|name| name.trim().trim_end_matches(".local").to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "This computer".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_sends_only_to_a_chat_and_only_model_and_effort() {
        let chat = Some(ChatId::new_v7());
        let model_only = TurnSettings {
            model: Some("opus".to_owned()),
            effort: Some("high".to_owned()),
            ..TurnSettings::default()
        };
        assert!(agent_send_allowed(chat, None, None).is_ok());
        assert!(agent_send_allowed(chat, None, Some(&model_only)).is_ok());
        assert!(agent_send_allowed(None, None, None).is_err());
        let goal = TurnSettings {
            goal: Some(ot_api::domain::GoalRequest::default()),
            ..TurnSettings::default()
        };
        assert!(agent_send_allowed(chat, None, Some(&goal)).is_err());
        assert!(agent_send_allowed(chat, Some("codex"), None).is_err());
        let browser = TurnSettings {
            browser: Some(true),
            browser_profile_id: None,
            ..TurnSettings::default()
        };
        assert!(
            agent_send_allowed(chat, None, Some(&browser)).is_err(),
            "only the user turns the browser on"
        );
        let devices = TurnSettings {
            devices: Some(true),
            ..TurnSettings::default()
        };
        assert!(
            agent_send_allowed(chat, None, Some(&devices)).is_err(),
            "only the user lets an agent use devices"
        );
        let raised = TurnSettings {
            access: Some(ChatAccess::FullAccess),
            ..TurnSettings::default()
        };
        assert!(agent_send_allowed(chat, None, Some(&raised)).is_err());
        let retargeted = TurnSettings {
            targets: Some(Vec::new()),
            ..TurnSettings::default()
        };
        assert!(agent_send_allowed(chat, None, Some(&retargeted)).is_err());
    }

    fn caps_offering(modes: &[ChatAccess]) -> DriverCapabilities {
        DriverCapabilities {
            id: "goose".to_owned(),
            name: "Goose".to_owned(),
            models: Vec::new(),
            efforts: Vec::new(),
            default_effort: String::new(),
            access_modes: modes.to_vec(),
            max_targets: 1,
            target_required: false,
            fork: false,
            permission_prompts: false,
            steer: false,
            native_compact: false,
            allowed_commands: false,
            hide_skills: false,
            no_tools: false,
            mcp: false,
            images: false,
            native_subagents: false,
        }
    }

    fn chat_with(access: ChatAccess) -> Chat {
        let created = UnixMillis(0);
        serde_json::from_value(serde_json::json!({
            "id": ChatId::new_v7(), "title": "t", "titleSetByUser": false, "pinned": false,
            "driver": "claude", "model": null, "effort": "max", "access": access,
            "targets": [], "browser": false, "unread": false,
            "createdAt": created, "updatedAt": created,
        }))
        .expect("a chat")
    }

    #[test]
    fn a_switch_never_raises_access_unless_the_user_names_a_mode() {
        let full_only = caps_offering(&[ChatAccess::FullAccess]);
        let chat = chat_with(ChatAccess::Supervised);
        let none = TurnSettings::default();
        assert!(switch_base(&chat, &full_only, &none, None).is_err());
        let picked = TurnSettings {
            access: Some(ChatAccess::FullAccess),
            ..TurnSettings::default()
        };
        assert!(switch_base(&chat, &full_only, &picked, None).is_ok());

        // Otherwise the most it offers within what the thread had.
        let two = caps_offering(&[ChatAccess::Supervised, ChatAccess::FullAccess]);
        let loose = chat_with(ChatAccess::AutoAcceptEdits);
        let (base, lost) = switch_base(&loose, &two, &none, None).expect("switches");
        assert_eq!(base.access, ChatAccess::Supervised);
        assert!(lost.iter().any(|note| note.contains("supervised")));
        // The effort level this agent lacks is dropped, and said.
        assert_eq!(base.effort, None);
        assert!(lost.iter().any(|note| note.contains("effort")));
    }

    #[test]
    fn a_delegated_chat_cannot_move_to_an_agent_above_its_parents_access() {
        let full_only = caps_offering(&[ChatAccess::FullAccess]);
        let chat = chat_with(ChatAccess::FullAccess);
        let none = TurnSettings::default();
        let refused = switch_base(&chat, &full_only, &none, Some(ChatAccess::Supervised));
        assert!(refused.is_err());
        assert!(switch_base(&chat, &full_only, &none, None).is_ok());
    }
}
