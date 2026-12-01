//! Domain types: plans, tasks, runs, sessions, notes, repositories, the ledger, usage. No I/O.
//!
//! Every type here is plain data shared by the daemon and every client, so the wire shape and the
//! storage shape come from one Rust definition (ADR-09: types are the contract).

mod activity;
mod agent;
mod chat;
mod device;
mod id_query;
mod ids;
mod ledger;
mod message;
mod note;
mod output;
mod patch;
mod plan;
mod project;
mod repository;
mod run;
mod schedule;
mod search;
mod session;
mod status;
mod task;
mod time;
mod usage;
mod worktree_settings;

pub use activity::{
    ACTIVITY_PAGE_MAX, Activity, ActivityCommit, ActivityOutput, ActivityPlan, ActivityRun,
    ActivitySession, ActivityTask, LastActivity, LastActivityKind, LastCommit, LastOutputChunk,
    LastTaskUpdate, activity_window,
};
pub use agent::{
    API_KEY_ACCOUNT_ID, AgentAccount, AgentAccountIdentity, AgentAccountRecord, AgentStatus,
    CredentialKind, LoginStatus, UnattributedReason,
};
pub use chat::{
    Chat, ChatAccess, ChatAgentEvent, ChatEvent, ChatListItem, ChatParseError, ChatRunOutcome,
    ChatTurn, DERIVED_TITLE_MAX, DriverCapabilities, ModelOption, NewChat, NewChatTurn,
    PermissionAnswer, PermissionChoice, PermissionRequest, PermissionResolvedBy, TokenUsage,
    TurnEdit, TurnStatus, derive_title,
};
pub use device::Device;
pub use id_query::{ID_FRAGMENT_MIN, IdQuery, IdRange, fragment_range};
pub use ids::{
    AgentAccountId, ArtifactId, ChatId, ChatTurnId, CheckoutId, DeviceId, IdParseError, JobId,
    MessageId, NoteId, PlanId, ProjectId, RepositoryId, RunId, ScheduleId, ScheduleRunId,
    SessionId, TaskId,
};
pub use ledger::{
    ArtifactKind, CommitFooters, NewArtifact, WorkArtifact, is_commit_sha, parse_commit_footers,
    squash_pr_number,
};
pub use message::{MessageKind, MessageStatus, PlanMessage};
pub use note::{NewNote, Note, NotePatch};
pub use output::OutputChunk;
pub use patch::Patch;
pub use plan::{
    NewPlan, NewPlanTag, Plan, PlanDraft, PlanListItem, PlanPatch, PlanTag, TagDimension, TagError,
    TagSource, check_tag,
};
pub use project::{
    Abbreviation, AvatarMime, MAX_AVATAR_BYTES, NewProject, Project, ProjectColor, ProjectPatch,
    ProjectValueError, derive_abbreviation, project_color_for, project_palette,
};
pub use repository::{
    Checkout, CheckoutKind, NewCheckout, NewRepository, PathError, Repository, RepositoryPatch,
    ResolvedCheckout, normalize_path, normalize_remote_url,
};
pub use run::{PlanRun, RunSkill, RunStatus};
pub use schedule::{
    Destination, IntervalUnit, MisfirePolicy, NewSchedule, Schedule, ScheduleDraft,
    ScheduleParseError, ScheduleRun, ScheduleRunStatus, ScheduleRunTrigger, ScheduleSpec, Weekday,
    Workspace, WorktreeRequest, describe, describe_in_zone,
};
pub use search::{SearchHit, SearchMode, SearchResults, SearchSource, SearchSourceParseError};
pub use session::WorkSession;
pub use status::{StatusParseError, WorkStatus};
pub use task::{NewTask, Requirement, Task, TaskDraft, TaskPatch, requirement_text};
pub use time::UnixMillis;
pub use usage::{
    DAY_MILLIS, HOUR_MILLIS, UsageAggregate, UsageBucket, UsageBucketUnit, UsageCursor, UsageEntry,
    UsageGroup, UsageRange, UsageTotals, UsageWindow,
};
pub use worktree_settings::{
    BranchNaming, DEFAULT_BRANCH_PREFIX, DEFAULT_WORKTREE_ROOT, InactiveDays,
    ResolvedWorktreeSettings, SettingSource, SettingsScope, Submodules, WorktreeOverrides,
    WorktreeSettingSources, WorktreeSettings, WorktreeSettingsError, WorktreeSettingsPatch,
    check_branch_prefix, check_location, normalize_branch_prefix, resolve_worktree_settings,
};
