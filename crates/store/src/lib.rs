//! SQLite persistence through compile-checked sqlx queries.
//!
//! [`Store`] owns the connection pool and the in-process event channel that replaces Redis
//! pub/sub: every write that changes a task's status records a [`TaskStatusChanged`] in the durable
//! `events` table, in the same transaction, and then publishes it. The broadcast is only the live
//! wake-up; a subscriber that was away or lagged replays from the table (`events_after`).

mod activity;
mod agent_accounts;
mod agent_clients;
mod agent_commands;
mod agent_feedback;
mod agent_sessions;
mod attachments;
mod browser_profiles;
mod chains;
mod chat_browser_tabs;
mod chat_continue;
mod chat_device_tabs;
mod chat_edit;
pub use chat_continue::NewContinuedChat;
pub use chat_edit::EditedFrom;
mod chat_file_marks;
mod chat_find;
mod chat_goals;
pub use chat_goals::TurnReport;
mod chat_groups;
mod chat_hub;
mod chat_issue_links;
mod chat_mcp_toolsets;
mod chat_pending_repositories;
mod chat_permissions;
mod chat_pull_requests;
mod chat_resume;
mod chat_rules;
mod chat_secrets;
mod chat_snapshots;
mod chat_steer;
mod chat_tasks;
mod chat_user_edits;
mod pr_watch_events;
mod repository_rules;
pub use chat_pending_repositories::PendingRepository;
pub use chat_permissions::DECLINED as QUESTION_DECLINED;
pub use chat_pull_requests::{ChatBranch, UnmergedChatPullRequest};
pub use chat_snapshots::TurnSnapshot;
pub use pr_watch_events::BASELINE_KEY as PR_WATCH_BASELINE_KEY;
mod chat_session;
mod chat_settle_actions;
mod chats;
mod command_cleanup;
mod command_resume;
mod command_runs;
mod composer_drafts;
mod db;
mod device_sources;
mod devices;
mod error;
mod events;
mod ids;
mod imported_access;
mod issue_people;
mod ledger;
mod live_secrets;
mod loop_commands;
mod machines;
pub use device_sources::DeviceSourceRow;
pub use machines::MachineRecord;
pub use usage_sources::UsageSourceRow;
mod automation_check_out;
mod automation_items;
mod automation_own_work;
mod automation_queue;
mod automation_run_labels;
mod automation_runs;
mod automation_state;
mod automations;
mod loops;
mod mcp;
mod messages;
mod native_subagents;
mod notes;
mod oauth_clients;
mod output;
mod plan_issue_links;
mod plans;
mod prepared_worktrees;
mod project_actions;
mod project_context;
mod project_folders;
mod projects;
mod pull_request_pages;
mod removed_captures;
mod repositories;
mod repository_pulls;
mod run_target;
mod runs;
mod scrub;
mod search;
mod sessions;
mod setting_inspection;
mod settings;
mod shared_actions;
mod skill_usage;
mod skills;
mod storage;
mod task_reviews;
mod task_time;
mod task_usage;
mod tasks;
mod usage;
mod usage_limits;
mod usage_prices;
mod usage_sources;
mod visuals;
mod webhook_relay;
mod webhooks;
pub use visuals::VisualCall;
mod worktree_commands;
mod worktree_reap;
mod worktree_settings;

use std::path::Path;
use std::sync::Arc;

use ot_api::TaskStatusChanged;
use sqlx::SqlitePool;
use tokio::sync::{Notify, broadcast, watch};

pub use agent_clients::NewAgentClient;
pub use attachments::StoredAttachment;
pub use automation_check_out::PullHead;
pub use automation_items::{
    AutomationItem, ItemFire, ItemWatch, SeenItem, WatchFailure, WatchProgress,
};
pub use automation_own_work::{ItemTrace, WorkedIn};
pub use automation_queue::{AutomationLoad, GoingRun, QueuedResume, WaitingFire};
pub use automation_runs::{
    AutomationRunPageKey, AutomationRunsPage, FiredRun, LimitResolution, RunsWhere,
};
pub use automations::AGENT_AUTOMATION_CAP;
pub use chains::{ChainEntryBegin, ChainEntryStart, NewChain};
pub use chat_hub::{
    BufferedText, ChatJoin, ChatStreamItem, KIND_AGENT_SESSION_STARTED, KIND_TEXT, KIND_TURN_ADDED,
    KIND_TURN_REMOVED, KIND_TURN_UPDATED, LiveOutput, TOOL_OUTPUT_EVERY,
};
pub use chat_session::{ChatSessionRows, ChatToolCallRow, ChatUsageRow};
pub use chat_settle_actions::{ChatSettle, SETTLE_SCRIPT_JOB, SettleScript, SettleScriptPayload};
pub use chats::{
    AccessCeiling, CHAT_TURN_JOB, ChatPageKey, ChatPageQuery, ChatPageRows, ChatRest,
    ChatSettingsUpdate, ChatThread, ChatTurnsPageRows, ThreadWorktreeSet,
};
pub use command_resume::ResumedBy;
pub use command_runs::{CommandEnd, FiredCommand};
pub use db::open_pool;
pub use error::{AutomationGuard, ProjectActionRefusal, Refusal, StoreError};
pub use events::{EVENT_RETENTION_DAYS, FeedFilter, FeedRead};
pub use issue_people::IssuePeople;
pub use live_secrets::LiveSecrets;
pub use loops::{INTERRUPTED_REASON, LoopChildren, NewLoop};
pub use mcp::{
    McpEnablements, McpImportRecord, McpImportRow, McpLookup, McpMerge, McpRowPatch, NewMcpRow,
};
pub use oauth_clients::OauthClient;
pub use ot_api::domain;
pub use ot_api::{
    Change, CleanupAction, CleanupPolicy, EntityChanged, FreedFolder, ProjectSummary, RunTarget,
    RunTargetSource, WorktreeCleanupEntry, WorktreeCleanupEvent,
};
pub use plans::{PlanKey, PlanPageQuery, PlanPageRows};
pub use prepared_worktrees::PreparedWorktreeRow;
pub use project_context::{CONTEXT_SUMMARY_JOB, ContextImage, TranscriptTurn};
pub use projects::ProjectAvatar;
pub use repositories::RemoteSet;
pub use repository_pulls::RepositoryPull;
pub use runs::{NewRun, RunSettle, StackedRunPullRequest, UnmergedRunPullRequest};
pub use scrub::Scrubber;
pub use search::{DirtyEntity, SearchText};
pub use shared_actions::SharedActionState;
pub use skill_usage::{SkillCallPageKey, SkillCallsPage, SkillEventsAdded, SkillUsageOf};
pub use storage::RECLAIM_BUSY;
pub use task_reviews::RecordedCommit;
pub use task_time::{DEFAULT_TASK_MS, MAX_TASK_TIME_RUNS, MIN_TASK_TIME_RUNS};
pub use usage::PriceAtList;
pub use webhook_relay::{InboxDelivery, NewInboxDelivery, WebhookRelayAccount};
pub use webhooks::{NewWebhookEndpoint, WebhookRevocation};
pub use worktree_reap::{CheckoutSlotState, CheckoutUsage};

/// How many unread events a slow subscriber may fall behind by before it misses some.
const EVENT_BUFFER: usize = 1024;

/// The daemon's handle on its SQLite file. Cheap to clone.
#[derive(Clone, Debug)]
pub struct Store {
    pool: SqlitePool,
    events: broadcast::Sender<TaskStatusChanged>,
    /// The chat live channel and its delta buffers (ADR-24).
    chat_hub: Arc<chat_hub::ChatHub>,
    /// The live wake-up for project and repository changes; the `events` table is the record.
    changes: broadcast::Sender<EntityChanged>,
    /// Woken after a write that changed indexed text; see [`Store::search_wake`].
    search_wake: Arc<Notify>,
    /// Woken after every chat write; see [`Store::settle_wake`].
    settle_wake: Arc<Notify>,
    /// Woken after a chat write while there are live secrets; see [`Store::secrets_wake`].
    secrets_wake: Arc<Notify>,
    /// The values kept out of everything written and published here (plan 01a2c5bb).
    secrets: LiveSecrets,
    /// Bumped after a commit that queued a job; see [`Store::job_wake`].
    job_wake: Arc<watch::Sender<u64>>,
}

impl Store {
    /// Open (creating if needed) and migrate the database at `path`.
    pub async fn open(path: &Path) -> Result<Self, StoreError> {
        Ok(Self::from_pool(open_pool(path).await?))
    }

    /// Wrap a pool that is already open and migrated.
    #[must_use]
    pub fn from_pool(pool: SqlitePool) -> Self {
        let (events, _) = broadcast::channel(EVENT_BUFFER);
        let (changes, _) = broadcast::channel(EVENT_BUFFER);
        Self {
            pool,
            events,
            chat_hub: Arc::new(chat_hub::ChatHub::new()),
            changes,
            search_wake: Arc::new(Notify::new()),
            settle_wake: Arc::new(Notify::new()),
            secrets_wake: Arc::new(Notify::new()),
            secrets: LiveSecrets::default(),
            job_wake: Arc::new(watch::channel(0).0),
        }
    }

    /// The latest applied migration's version, or `None` when none is applied (`ot doctor`).
    pub async fn schema_version(&self) -> Result<Option<i64>, StoreError> {
        // A runtime query: sqlx's own bookkeeping table is not part of the checked schema.
        let version = sqlx::query_scalar::<_, Option<i64>>(
            "SELECT MAX(version) FROM _sqlx_migrations WHERE success = 1",
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(version)
    }

    /// The pool, for crates that keep their own tables in the same file (`ot-jobs`).
    #[must_use]
    pub const fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// A wake-up for each task status change committed from now on. It can lag and lose events;
    /// the `events` table (see `events_after`) is the record.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<TaskStatusChanged> {
        self.events.subscribe()
    }

    /// A wake-up for each project or repository change committed from now on. It can lag and lose
    /// events; `changes_after` replays from the durable table.
    #[must_use]
    pub fn subscribe_changes(&self) -> broadcast::Receiver<EntityChanged> {
        self.changes.subscribe()
    }

    /// Begin a write transaction that takes the write lock now (`BEGIN IMMEDIATE`), so a
    /// read-then-write sequence cannot be overtaken by another writer between its steps.
    pub async fn begin(&self) -> Result<sqlx::Transaction<'static, sqlx::Sqlite>, StoreError> {
        Ok(self.pool.begin_with("BEGIN IMMEDIATE").await?)
    }

    /// The signal bumped after each commit that queued a `chat_turn` job, so the job queue's
    /// idle workers wake at once (`ot_jobs::Jobs::with_wake`) instead of on their next poll.
    #[must_use]
    pub fn job_wake(&self) -> Arc<watch::Sender<u64>> {
        Arc::clone(&self.job_wake)
    }

    /// A job was queued in a transaction that has now committed.
    fn wake_jobs(&self) {
        self.job_wake.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Publish changes that were recorded in a transaction that has now committed.
    fn publish_changes(&self, changes: impl IntoIterator<Item = EntityChanged>) {
        for change in changes {
            let _ = self.changes.send(change);
        }
    }

    fn publish(&self, event: TaskStatusChanged) {
        // No subscribers is not an error.
        let _ = self.events.send(event);
    }
}
