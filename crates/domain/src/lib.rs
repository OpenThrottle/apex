//! Domain types: plans, tasks, runs, sessions, notes, repositories, the ledger, usage. No I/O.
//!
//! Every type here is plain data shared by the daemon and every client, so the wire shape and the
//! storage shape come from one Rust definition (ADR-09: types are the contract).

mod activity;
mod agent;
mod agent_client;
mod agent_command;
mod agent_feedback;
mod agent_models;
mod agent_switches;
mod attachment;
mod automation;
mod browser_pages;
mod browser_sites;
mod chain;
mod chat;
mod chat_find;
mod chat_rule;
mod chat_secret;
mod clone;
mod cron;
mod data_dir;
mod default_agent;
mod device;
mod feedback;
mod forge;
pub mod former_names;
mod goal;
mod id_query;
mod ids;
mod issue;
mod item_prompt;
mod jsonc;
mod ledger;
mod loop_commands;
mod loop_prompt;
mod loops;
mod mcp;
mod mcp_import;
mod mcp_toolsets;
mod merge_message;
mod message;
mod note;
mod output;
mod output_tail;
mod page_annotate;
mod page_content;
mod page_pick;
mod patch;
mod plan;
mod power_profile;
mod pr_url;
mod project;
mod project_action;
mod project_config;
mod project_context;
mod project_folder;
mod prompt;
pub mod public_scrub;
mod pull_request;
mod pull_request_ci;
mod pull_request_page;
mod pull_request_stack;
mod pull_request_write;
mod push_command;
mod remote_repository;
mod reply;
mod repositories_layout;
mod repository;
mod repository_rule;
mod run;
mod search;
pub mod secret_reference;
mod secret_request;
pub mod secret_shape;
mod session;
mod setting_inspection;
mod settings;
mod skill;
mod skill_usage;
mod status;
mod task;
mod task_review;
mod task_usage;
mod thread_find;
mod time;
mod usage;
mod usage_limits;
mod usage_source;
mod visual;
mod worktree_command;
mod worktree_settings;

pub use activity::{
    ACTIVITY_PAGE_MAX, Activity, ActivityCommit, ActivityOutput, ActivityPlan, ActivityRun,
    ActivitySession, ActivityTask, LastActivity, LastActivityKind, LastCommit, LastOutputChunk,
    LastTaskUpdate, activity_window,
};
pub use agent::{
    API_KEY_ACCOUNT_ID, AgentAccount, AgentAccountIdentity, AgentAccountRecord, AgentInstall,
    AgentInstallKind, AgentInstallMethod, AgentStatus, AgentUpdateResult, CredentialKind,
    LoginStatus, UnattributedReason,
};
pub use agent_client::{
    AGENT_CLIENT_IDLE_EXPIRY_MS, AGENT_CLIENT_NAME_MAX, AgentClient, AgentClientKind,
    AgentClientParseError, AgentTier,
};
pub use agent_command::{AgentCommand, starts_with_command, with_preamble};
pub use agent_feedback::{
    AGENT_FEEDBACK_PER_TURN, AGENT_FEEDBACK_SUBJECT_MAX, AGENT_FEEDBACK_TEXT_MAX, AgentFeedback,
    AgentFeedbackKind, AgentFeedbackMode, AgentFeedbackState, NewAgentFeedback,
};
pub use agent_models::{
    AgentModel, AgentModels, MAX_MODEL_ID, MAX_MODEL_NAME, ModelOverride, ModelOverrides,
    RemovedModel, check_model_id,
};
pub use agent_switches::{AgentOff, AgentSwitches, AgentsOff, RepositoryAgentsOff, agents_off_in};
pub use attachment::{
    ATTACHMENT_CHUNK_BYTES, ATTACHMENT_MAX_AGE_DAYS, Attachment, AttachmentMime,
    AttachmentMimeError, DEFAULT_ATTACHMENTS_ROOT, DRIVER_IMAGE_MAX_BYTES, DRIVER_IMAGE_MAX_SIDE,
    MAX_ATTACHMENT_BYTES, MAX_ATTACHMENT_NAME_CHARS, MAX_INLINE_ATTACHMENT_BYTES,
    MAX_SCREENSHOT_BYTES, MAX_TURN_ATTACHMENTS, TURN_STAGING_PREFIX, attachment_file_name,
    attachment_name,
};
pub use automation::{
    AnsweredBy, AutomationAction, COMMAND_RUN_RETENTION_MILLIS, CommandAnswer, CommandQuestion,
    CommandRun, CommandStep, CommandStepFailure, IfInterrupted, MAX_AUTO_RESUMES,
    MAX_STEP_OUTPUT_BYTES, NewCommandQuestion, Overlap,
};
pub use automation::{
    ApprovalState, Automation, AutomationCreatedVia, AutomationDraft, AutomationParseError,
    AutomationRun, AutomationRunStatus, AutomationRunTrigger, AutomationSpec,
    DEFAULT_KEEP_WORKTREES, Destination, IntervalUnit, ItemAuthors, MAX_KEEP_DAYS,
    MAX_KEEP_WORKTREES, MAX_REFUSED_COMMANDS, MAX_RUN_TAGS, MAX_STATE_KEY_CHARS, MAX_STATE_KEYS,
    MAX_STATE_VALUE_BYTES, MisfirePolicy, NewAutomation, QUIET_PREAMBLE, QUIET_TOKEN, RunSubject,
    Weekday, WhenBusy, Workspace, WorktreeRepository, WorktreeRequest, describe, describe_in_zone,
    reply_is_quiet,
};
pub use automation::{
    DeliveryOutcome, NewWebhookDelivery, WEBHOOK_BODY_RETENTION_MILLIS, WEBHOOK_DEFAULT_PER_HOUR,
    WEBHOOK_DEFAULT_PER_MINUTE, WEBHOOK_DEFAULT_TOLERANCE_SECS, WEBHOOK_MAX_CONDITIONS,
    WEBHOOK_ROW_RETENTION_MILLIS, WEBHOOK_VIEW_LIMIT, WebhookCondition, WebhookConfig,
    WebhookDelivery, WebhookEndpoint, WebhookKeyPath, WebhookOperator, WebhookPreset,
    WebhookSource,
};
pub use browser_pages::{
    CommandPageTarget, DEFAULT_PAGE_ZOOM, DEFAULT_RECORDING_FRAME_RATE, NewWindowTarget,
    OpenedLinkTarget, PAGE_ZOOM_LEVELS, PageColorScheme, RECORDING_FRAME_RATES, SEARCH_PRESETS,
    SearchEngine, SearchPreset, check_search_template, command_page_target, new_window_target,
    opened_link_target, page_color_scheme, page_zoom, recording_frame_rate, search_engine,
};
pub use browser_sites::{BROWSER_SITES_APPROVAL_KIND, BrowserSiteList, BrowserSites};
pub use chain::{
    Chain, ChainCommand, ChainEntry, ChainEntryState, ChainNode, ChainRefusal, ChainSettings,
    ChainState, DelegatedNode, DelegatedProgress, MIGRATED_QUEUE_CHAIN_NAME, OnFailure, StackSlot,
    TreeProgress, chain_progress, check_parent, check_tree, critical_path, held_entries,
    line_stack_base, plan_estimate, ranked_ready_entries, ready_entries, slot_priority, stack_base,
    tree_needs_you, tree_order, tree_progress,
};
pub use chat::{
    AccessDefaultSource, AccessDefaults, AgentSession, AgentSessionEnd, CHAT_GROUP_NAME_MAX,
    CHILD_REQUEST_EVENT, Chat, ChatAccess, ChatActivity, ChatActivityKind, ChatAgentEvent,
    ChatAttention, ChatBulkAction, ChatBulkFailure, ChatBulkResult, ChatChild, ChatCounts,
    ChatEvent, ChatGroup, ChatImport, ChatListFilter, ChatListItem, ChatListView, ChatParseError,
    ChatPlace, ChatPullRequest, ChatRowDetail, ChatRunOutcome, ChatSettledBy, ChatSort, ChatState,
    ChatSubject, ChatTurn, ChatTurnKind, ChildRequest, ChildState, DERIVED_TITLE_MAX,
    DriverCapabilities, ImportHistoryReason, MAX_RESET_AHEAD_MS, ModelOption, NewChat, NewChatTurn,
    PermissionAnswer, PermissionChoice, PermissionRequest, PermissionResolvedBy, QUESTION_TOOL,
    Question, QuestionAnswers, QuestionAttachments, QuestionFiles, QuestionOption,
    RESTART_RESUME_PROMPT, RESTART_RESUME_WINDOW_MS, RESUME_DELAY_MS, RESUME_PROMPT,
    RepositoryAccessDefault, SUBAGENT_ENDED_EVENT, SUBAGENT_STARTED_EVENT, SubagentEnded,
    SubagentStarted, TokenUsage, TurnEdit, TurnStatus, derive_title, resume_at_reset,
};
pub use chat_find::{ChatFindFields, pull_request_label};
pub use chat_rule::{ChatRule, RuleKind, RuleSpec};
pub use chat_secret::{
    ChatSecretFile, MAX_SECRET_BYTES, MAX_SECRET_NAME, MIN_SCRUBBED_CHARS, SECRET_FILE_LIFE_MS,
    corrected_secret_name, is_secret_name, secret_file_reference,
};
pub use clone::{
    CloneEvent, CloneStart, CloneState, CloneStatus, clone_owner_and_name, clone_url_host,
    https_fallback_url, is_ssh_url, normalize_clone_url, remote_project_path,
};
pub use cron::{CronError, CronFields};
pub use data_dir::{DATA_DIR_RELATIVE, data_dir};
pub use default_agent::{AgentDefaults, DefaultAgent, RepositoryAgentDefault};
pub use device::{Device, DevicePreset, DeviceScope, DeviceScopes};
pub use feedback::{FEEDBACK_REPO, FeedbackKind, FiledFeedback, NewFeedback};
pub use forge::{ForgeKind, ForgeKindParseError, forge_kind_for_host};
pub use goal::{
    ChatGoal, DEFAULT_GOAL_TURNS, GOAL_STALL_TURNS, GoalAction, GoalRequest, GoalState,
    GoalVerdict, MAX_GOAL_TURNS, goal_continuation, goal_instruction, goal_verdict,
};
pub use id_query::{ID_FRAGMENT_MIN, IdQuery, IdRange, fragment_range};
pub use ids::{
    AgentAccountId, AgentClientId, AgentFeedbackId, ArtifactId, AttachmentId, AutomationId,
    AutomationRunId, BrowserProfileId, BrowserTabId, ChainId, ChatGroupId, ChatId, ChatRuleId,
    ChatSecretId, ChatTurnId, CheckoutId, ComposerStashId, ContextItemId, DeviceId,
    DraftReviewCommentId, IdParseError, JobId, LoopId, McpInstanceId, MessageId, NoteId, PlanId,
    PreparedWorktreeId, ProjectActionId, ProjectFolderId, ProjectId, PullRequestViewId,
    RepositoryId, RepositoryRuleId, RunId, SessionId, TaskCommitId, TaskId, TaskReviewCommentId,
    TaskReviewId, UsageSourceId, WebhookDeliveryId,
};
pub use issue::{
    ChatIssueLink, HideReason, ISSUE_LIST_LIMIT_DEFAULT, ISSUE_LIST_LIMIT_MAX, Issue,
    IssueActivity, IssueCapabilities, IssueChange, IssueComment, IssueCount, IssueCounts,
    IssueCycle, IssueEstimate, IssueFilter, IssueLabel, IssueMilestone, IssueParent,
    IssuePermissions, IssuePriority, IssuePriorityRank, IssueSort, IssueState, IssueStateCategory,
    IssueStateFilter, IssueStateReason, IssueSummary, IssueTrackerKind, IssueTrackerKindParseError,
    IssueTransition, IssueType, IssueUser, JiraProject, LINKED_WORK_KEYS_MAX, LinearTeam,
    LinkedPullRequest, LinkedPullRequestState, LinkedThreadPullRequest,
    LinkedThreadPullRequestState, LinkedWork, LinkedWorkEntry, NewIssue, PlanIssueLink, issue_key,
    issue_key_from_url, jira_site_host,
};
pub use item_prompt::{
    ITEM_FIELDS, NEW_ISSUE_PROMPT, NEW_PULL_REQUEST_PROMPT, PULL_REQUEST_FIELDS, TemplatePart,
    template_parts,
};
pub use jsonc::strip_jsonc;
pub use ledger::{
    ArtifactKind, CommitFooters, NewArtifact, WorkArtifact, is_commit_sha, parse_commit_footers,
};
pub use loop_commands::{
    DEFAULT_TURN_TIMEOUT_MINUTES, LOOP_VERIFY_APPROVAL_KIND, LoopCommandList, LoopCommands,
    LoopCommandsError, LoopCommandsSetting, LoopFileList, LoopListKind, LoopListSource,
    LoopVerifyFile, MAX_TURN_TIMEOUT_MINUTES, ResolvedLoopCommands, ResolvedLoopList,
};
pub use loop_prompt::LOOP_PROMPT_OPENING;
pub use loops::{
    DEFAULT_MAX_CONCURRENT_LOOPS, Loop, LoopOrigin, LoopOverrides, LoopRefusal, LoopSettings,
    LoopState, MAX_CHILDREN_PER_LOOP, MAX_LOOP_DEPTH, MAX_LOOP_SLOTS, PlanHolder, check_delegation,
};
pub use mcp::{
    BUILTIN_MCP_NAME, MCP_NAME_MAX, McpAuth, McpAuthMethod, McpField, McpInstance, McpName,
    McpOAuth, McpOAuthSecret, McpOAuthSession, McpOAuthStatus, McpOwnClient, McpPreset,
    McpPresetOAuth, McpResolution, McpResolvedTransport, McpResolvedValue, McpRuntime, McpScope,
    McpServerSpec, McpSkipReason, McpSkipped, McpTokenAuth, McpTransport, McpValue, McpValueError,
    OAUTH_HEADER, OAUTH_REFRESH_MARGIN_MS, POSTGRES_MCP_PACKAGE, check_allowed_tools, check_auth,
    check_url, default_allowed_tools, effective_enabled, mask_secret, mcp_preset, mcp_presets,
    oauth_needs_refresh, oauth_secret_ref, resolve_instance, same_origin, secret_ref, secret_var,
};
pub use mcp_import::{
    McpImportCandidate, McpImportError, McpImportField, McpImportGroup, McpImportProblem,
    McpImportSource, McpImportValueKind, McpParsedFile, McpParsedServer, TransportText,
    classify_value, env_refs, group_mcp_servers, has_env_ref, looks_like_token,
    map_transport_texts, parse_mcp_file, rewrite_env_refs, same_server, slug_name,
    transport_env_refs, transport_required_env, unique_name,
};
pub use mcp_toolsets::{McpToolset, McpToolsets, known_mcp_toolsets};
pub use merge_message::{
    ProposedMerge, is_agent_credit, propose_merge_message, strip_agent_credits,
};
pub use message::{MessageKind, MessageStatus, PlanMessage};
pub use note::{NewNote, Note, NotePatch};
pub use output::OutputChunk;
pub use output_tail::{MAX_TAIL_BYTES, MAX_TAIL_LINES, OutputTail};
pub use page_annotate::{ANNOTATE_SCRIPT, AnnotatedRegion, annotate_expression};
pub use page_content::{
    UNTRUSTED_DEVICE_NOTE, UNTRUSTED_NOTE, UNTRUSTED_PULL_REQUEST_NOTE, UNTRUSTED_TERMINAL_NOTE,
    UNTRUSTED_WINDOW_NOTE, untrusted, untrusted_device, untrusted_from, untrusted_pull_request,
    untrusted_terminal, untrusted_window,
};
pub use page_pick::{
    MAX_SELECTOR_STEPS, PICK_SCRIPT, PickHover, PickRect, PickStep, PickedElement, css_selector,
    pick_expression,
};
pub use patch::Patch;
pub use plan::{
    NEEDS_REVIEW_TAG, NewPlan, NewPlanTag, Plan, PlanDraft, PlanLatestRun, PlanListItem, PlanPatch,
    PlanQueue, PlanQueueKind, PlanSort, PlanTag, TagDimension, TagError, TagSource, check_tag,
};
pub use power_profile::PowerProfile;
pub use pr_url::{TurnPrUrl, last_pr_url, pr_number};
pub use project::{
    Abbreviation, AvatarMime, MAX_AVATAR_BYTES, MAX_COMMIT_INSTRUCTIONS, MAX_TITLE_STYLE,
    NewProject, Project, ProjectColor, ProjectPatch, ProjectValueError, derive_abbreviation,
    file_avatar_version, project_color_for, project_palette,
};
pub use project_action::{
    ACTION_NAME_MAX, APP_SHORTCUTS, ActionFieldError, ActionShortcut, ActionSuggestion,
    ActionSuggestionSource, MAX_ACTIONS_PER_REPOSITORY, NewProjectAction, ProjectAction,
    ProjectActionPatch, RESERVED_SHORTCUTS, SharedActionApproval, SharedActionInfo, ShortcutError,
    clean_action_command, clean_action_name, clean_preview_url,
};
pub use project_config::{
    ProjectConfig, ProjectThreadMode, ProjectWorktreeDefaults, RepositoryThreadMode, SharedAction,
    ThreadMode, ThreadModeDefaults,
};
pub use project_context::{
    CONTEXT_BUDGET, CONTEXT_IMAGE_MAX_BYTES, CONTEXT_NAME_MAX, CONTEXT_SUMMARY_MAX_BYTES,
    CONTEXT_TEXT_MAX_BYTES, CONTEXT_TITLE_MAX, ContextCreator, ContextCreatorKind, ContextError,
    ContextFit, ContextItem, ContextItemPatch, ContextKind, ContextOverrideMode, ContextOwner,
    ContextParseError, ContextSource, ContextSourceKind, NewContextItem, NewContextSource,
    PlanContextOverride, check_context_body, check_context_image, check_context_path,
    check_context_snapshot, check_context_summary, check_context_title, check_context_url,
    check_context_visual_id, context_cut_marker, context_fence, context_heading, context_name,
    fit_context,
};
pub use project_folder::{
    DiscoveryReport, PROJECT_FOLDER_CAP, PROJECT_REPOSITORY_CAP, ProjectFolder, ProjectFolderKind,
    RefusedFolder, RefusedFolderReason, WorkspaceImport,
};
pub use prompt::{
    MAX_PROMPT_CHARS, PASTE_FILE_CHARS, PASTE_FILE_LINES, PROMPT_COUNT_FROM_CHARS, paste_is_long,
    prompt_length_label, prompt_length_refusal,
};
pub use pull_request::{
    MissingPullRequestPart, PULL_REQUEST_FILES_READ_MAX, PULL_REQUEST_LIST_LIMIT, PullRequestCheck,
    PullRequestCheckState, PullRequestChecksState, PullRequestComment, PullRequestCommit,
    PullRequestDetail, PullRequestFile, PullRequestFilesPage, PullRequestMergeability,
    PullRequestPart, PullRequestQuery, PullRequestRef, PullRequestReviewState,
    PullRequestReviewThread, PullRequestReviewer, PullRequestVerdict, RepositoryPullRequest,
    RepositoryPullRequestState, newest_first, pull_request_rank, pull_request_url_number,
};
pub use pull_request_ci::{CiAction, CiJob, CiJobLog, CiJobStatus, CiOutcome, CiPipeline, CiStage};
pub use pull_request_page::{
    DraftReviewComment, NewDraftReviewComment, PullRequestFailureKind, PullRequestFilter,
    PullRequestSearch, PullRequestSearchFailure, PullRequestSort, PullRequestSortOrder,
    PullRequestStateFilter, ReviewGuide, ReviewGuideStep, SavedPullRequestView, ViewedFile,
    apply_pull_request_filter, compare_pull_requests,
};
pub use pull_request_stack::{
    PullRequestStack, StackActionResult, StackLayer, StackLayerResult, StackLayerStatus,
};
pub use pull_request_write::{
    Capability, ForgeAccess, MergeMethod, MergeRequest, PullRequestCapabilities, PullRequestWrite,
    RevertedPullRequest, ReviewLineComment, ReviewLineSide, ReviewSubmission, ReviewVerdict,
    WriteKind,
};
pub use push_command::{PushCommand, git_pushes};
pub use remote_repository::{
    CreatedRepository, NewProjectRemote, NewRemoteRepository, OwnerKind, PublishStep,
    PublishedRepository, RemoteOwner, RemoteRepository,
};
pub use reply::{BLOCKED_RULE, BlockedReply, CAVEATS_RULE, blocked_reply};
pub use repositories_layout::{LayoutError, RepositoriesLayout, expand_home};
pub use repository::{
    AddedFolder, Checkout, CheckoutKind, NewCheckout, NewRepository, PathError, Repository,
    RepositoryPatch, ResolvedCheckout, is_local_path_remote, normalize_path, normalize_remote_url,
};
pub use repository_rule::{RepositoryRule, RepositoryScopes, ThreadCheckout};
pub use run::{
    CommandOutcome, FinalGate, GateCommand, GateRecord, GateScope, PlanRun, RunMcpServer, RunSkill,
    RunStatus, TaskCheck, TaskCheckOutcome,
};
pub use search::{SearchHit, SearchMode, SearchResults, SearchSource, SearchSourceParseError};
pub use secret_request::{
    MAX_SECRET_NOTE, MAX_SECRET_REASON, SECRET_TOOL, SecretAsk, SecretDestination, SecretOutcome,
};
pub use session::WorkSession;
pub use setting_inspection::{
    ScopedSetting, SettingInspection, SettingLayer, SettingOverride, WorktreeSettingField,
};
pub use settings::{
    DEFAULT_AGENT_NICENESS, DEFAULT_HOST_WEIGHT, DEFAULT_LOG_RETENTION_DAYS, DEFAULT_SHELL_ARGS,
    FORGE_KINDS, HOST_WEIGHT_SELF, HostThresholds, MAX_AGENT_NICENESS, MAX_AUTOMATION_SLOTS,
    MAX_CAPTURE_RETENTION_DAYS, MAX_HOST_WEIGHT, MAX_LOG_RETENTION_DAYS, ResolvedSetting,
    SettingError, SettingKey, SettingType, allowed_sites, automation_slots, host_mappings,
    loop_slots, normalize_site, resolve_setting, shell_args, site_allowed,
};
pub use skill::{
    HiddenSkill, SKILL_NAME_MAX, SkillName, SkillNameError, SkillRepositoryOverride, SkillScope,
    SkillVisibility, hidden_skills, unhideable_skills_warning,
};
pub use skill_usage::{
    OUTCOME_COMMAND, OUTCOME_OUTCOME_FLAG, OUTCOME_SKILL_FLAG, SkillAgentUsage, SkillCall,
    SkillCallChat, SkillCallEntry, SkillCallPath, SkillCallRepository, SkillCallRun, SkillEvent,
    SkillOutcome, SkillOutcomeCounts, SkillOutcomeReport, SkillPathCounts, SkillRepositoryUsage,
    SkillUsageDay, SkillUsageFilter, SkillUsageParseError, SkillUsageRepository, SkillUsageStats,
    SkillUsageWindow, outcome_command,
};
pub use status::{StatusParseError, WorkStatus};
pub use task::{
    Decision, NewTask, Reported, Requirement, SCREENSHOT_REQUIREMENT, Task, TaskCaveats, TaskDraft,
    TaskPatch, requirement_text,
};
pub use task_review::{
    MAX_TASK_REVIEW_COMMENT_BYTES, NewTaskReviewComment, OpenTaskReview, ReviewSide,
    TaskReviewComment, TaskReviewRound, TaskReviewState, comment_block, review_message,
};
pub use task_usage::{
    AttemptEnding, GateCounts, GateShares, NewTaskAttempt, NewTaskTurn, TaskAttempt,
    TaskAttemptFinish, TaskAttemptKind, TaskOutcomeGroup, TaskOutcomeRow, TaskOutcomeSummary,
    TaskTurn, TaskTurnKind, TurnCheck, TurnOutcome, TurnTokens,
};
pub use thread_find::{
    FIND_TOOL_TEXT_MAX, FindPiece, FindPieceKind, FindPieceMatches, count_turn_matches,
    find_in_pieces, find_in_text, turn_pieces,
};
pub use time::UnixMillis;
pub use usage::{
    DAY_MILLIS, HOUR_MILLIS, USAGE_DAYS_MAX, UsageAggregate, UsageBilling, UsageBucket,
    UsageBucketUnit, UsageConsent, UsageConsentAnswer, UsageConsentKind, UsageCursor, UsageEntry,
    UsageGroup, UsageListPrice, UsageListRates, UsageLongPrompt, UsageModel, UsageModelPricing,
    UsagePrice, UsageRange, UsageRatedTokens, UsageTokens, UsageTotals, UsageWindow, usd_at,
};
pub use usage_limits::{
    AccountLimits, LimitWindow, LimitWindowKind, LimitsGap, LimitsReading, ResetCredits,
    clamp_percent,
};
pub use usage_source::{SourceAccount, UsageSource, UsageSourceRef};
pub use visual::{
    VISUAL_HTML_MAX_BYTES, VISUAL_RECORD_PREFIX, VISUAL_TITLE_MAX, VISUAL_TOOL, Visual,
    VisualError, VisualWarning, VisualWarningKind, is_visual_record_id, is_visual_tool,
    mcp_tool_parts, ui_resource_uri, visual_record_ref,
};
pub use worktree_command::{
    WorktreeCommand, WorktreeCommandApproval, WorktreeCommandKind, WorktreeCommands,
};
pub use worktree_settings::{
    BRANCH_INSTRUCTIONS_MAX, BranchNaming, DEFAULT_BRANCH_PREFIX, DEFAULT_BROWSER_PROFILES_ROOT,
    DEFAULT_BROWSER_ROOT, DEFAULT_REPOSITORIES_ROOT, DEFAULT_THREAD_BRANCH_PREFIX,
    DEFAULT_WORKTREE_ROOT, InactiveDays, ResolvedWorktreeSettings, SEMANTIC_BRANCH_PREFIXES,
    SettingSource, SettingsScope, Submodules, WorktreeLayers, WorktreeOverrides,
    WorktreeSettingSources, WorktreeSettings, WorktreeSettingsError, WorktreeSettingsPatch,
    check_branch_prefix, check_location, check_sparse_patterns_path, normalize_branch_prefix,
    resolve_worktree_settings,
};
