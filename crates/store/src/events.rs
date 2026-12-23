//! The durable `events` table: replay for subscribers that were away, and pruning.

use ot_api::domain::{
    ChainId, ChatId, LoopId, PlanId, ProjectId, RepositoryId, ScheduleId, SettingsScope, TaskId,
    UnixMillis,
};
pub(crate) use ot_api::{Change, EntityChanged};
use ot_api::{FeedEvent, FeedItem, FeedKind, TaskStatusChanged};
use sqlx::SqliteConnection;

use crate::tasks::STATUS_CHANGED;
use crate::{Store, StoreError};

/// How long events are kept; `prune_events` drops older ones.
pub const EVENT_RETENTION_DAYS: u32 = 30;

const DAY_MILLIS: i64 = 24 * 60 * 60 * 1000;

const PROJECT_CHANGED: &str = "project.changed";
const PROJECT_DELETED: &str = "project.deleted";
const PROJECT_AVATAR_CHANGED: &str = "project.avatarChanged";
const PROJECT_CONTEXT_CHANGED: &str = "project.contextChanged";
const REPOSITORY_CHANGED: &str = "repository.changed";
const REPOSITORY_DELETED: &str = "repository.deleted";
const WORKTREE_SETTINGS_CHANGED: &str = "settings.worktreesChanged";
/// The `entity_id` of a change to the global scope's settings.
const GLOBAL_SCOPE: &str = "global";
const SCHEDULE_CHANGED: &str = "schedule.changed";
const SCHEDULE_DELETED: &str = "schedule.deleted";
const SCHEDULE_RUN_CHANGED: &str = "schedule.runChanged";
const MCP_SERVERS_CHANGED: &str = "mcp.serversChanged";
/// The `entity_id` of a change to the MCP servers, which names no one entity.
const MCP_ENTITY: &str = "mcp";
const PROJECT_ACTIONS_CHANGED: &str = "repository.actionsChanged";
const PLAN_RUNS_CHANGED: &str = "plan.runsChanged";
const PLAN_CONTEXT_CHANGED: &str = "plan.contextChanged";
const PLAN_STATUS_CHANGED: &str = "plan.statusChanged";
const SKILLS_CHANGED: &str = "skills.changed";
const LOOP_CHANGED: &str = "loop.changed";
const CHAIN_CHANGED: &str = "chain.changed";
const TASK_REVIEW_CHANGED: &str = "task.reviewChanged";
/// The `entity_id` of a change to skill visibility, which names no one entity.
const SKILLS_ENTITY: &str = "skills";
/// Under `settings.`, which `changes_after` replays.
const ENVIRONMENT_CHANGED: &str = "settings.environmentChanged";
/// The `entity_id` of a change to the environment's name.
const ENVIRONMENT_ENTITY: &str = "environment";

fn change_parts(change: Change) -> (&'static str, String) {
    match change {
        Change::ProjectChanged(id) => (PROJECT_CHANGED, id.to_string()),
        Change::ProjectDeleted(id) => (PROJECT_DELETED, id.to_string()),
        Change::ProjectAvatarChanged(id) => (PROJECT_AVATAR_CHANGED, id.to_string()),
        Change::ProjectContextChanged(id) => (PROJECT_CONTEXT_CHANGED, id.to_string()),
        Change::RepositoryChanged(id) => (REPOSITORY_CHANGED, id.to_string()),
        Change::RepositoryDeleted(id) => (REPOSITORY_DELETED, id.to_string()),
        Change::WorktreeSettingsChanged(SettingsScope::Global) => {
            (WORKTREE_SETTINGS_CHANGED, GLOBAL_SCOPE.to_owned())
        }
        Change::WorktreeSettingsChanged(SettingsScope::Repository(id)) => {
            (WORKTREE_SETTINGS_CHANGED, id.to_string())
        }
        Change::ScheduleChanged(id) => (SCHEDULE_CHANGED, id.to_string()),
        Change::ScheduleDeleted(id) => (SCHEDULE_DELETED, id.to_string()),
        Change::ScheduleRunChanged(id) => (SCHEDULE_RUN_CHANGED, id.to_string()),
        Change::McpServersChanged => (MCP_SERVERS_CHANGED, MCP_ENTITY.to_owned()),
        Change::SkillsChanged => (SKILLS_CHANGED, SKILLS_ENTITY.to_owned()),
        Change::ProjectActionsChanged(id) => (PROJECT_ACTIONS_CHANGED, id.to_string()),
        Change::PlanRunsChanged(id) => (PLAN_RUNS_CHANGED, id.to_string()),
        Change::PlanContextChanged(id) => (PLAN_CONTEXT_CHANGED, id.to_string()),
        Change::PlanStatusChanged(id) => (PLAN_STATUS_CHANGED, id.to_string()),
        Change::LoopChanged(id) => (LOOP_CHANGED, id.to_string()),
        Change::ChainChanged(id) => (CHAIN_CHANGED, id.to_string()),
        Change::TaskReviewChanged(id) => (TASK_REVIEW_CHANGED, id.to_string()),
        Change::EnvironmentChanged => (ENVIRONMENT_CHANGED, ENVIRONMENT_ENTITY.to_owned()),
    }
}

fn parse_change(kind: &str, id: &str) -> Result<Change, StoreError> {
    let project = || id.parse::<ProjectId>().map_err(StoreError::corrupt);
    let repository = || id.parse::<RepositoryId>().map_err(StoreError::corrupt);
    let schedule = || id.parse::<ScheduleId>().map_err(StoreError::corrupt);
    Ok(match kind {
        PROJECT_CHANGED => Change::ProjectChanged(project()?),
        PROJECT_DELETED => Change::ProjectDeleted(project()?),
        PROJECT_AVATAR_CHANGED => Change::ProjectAvatarChanged(project()?),
        PROJECT_CONTEXT_CHANGED => Change::ProjectContextChanged(project()?),
        REPOSITORY_CHANGED => Change::RepositoryChanged(repository()?),
        REPOSITORY_DELETED => Change::RepositoryDeleted(repository()?),
        WORKTREE_SETTINGS_CHANGED if id == GLOBAL_SCOPE => {
            Change::WorktreeSettingsChanged(SettingsScope::Global)
        }
        WORKTREE_SETTINGS_CHANGED => {
            Change::WorktreeSettingsChanged(SettingsScope::Repository(repository()?))
        }
        SCHEDULE_CHANGED => Change::ScheduleChanged(schedule()?),
        SCHEDULE_DELETED => Change::ScheduleDeleted(schedule()?),
        SCHEDULE_RUN_CHANGED => Change::ScheduleRunChanged(schedule()?),
        MCP_SERVERS_CHANGED => Change::McpServersChanged,
        SKILLS_CHANGED => Change::SkillsChanged,
        PROJECT_ACTIONS_CHANGED => Change::ProjectActionsChanged(repository()?),
        PLAN_RUNS_CHANGED => {
            Change::PlanRunsChanged(id.parse::<PlanId>().map_err(StoreError::corrupt)?)
        }
        PLAN_CONTEXT_CHANGED => {
            Change::PlanContextChanged(id.parse::<PlanId>().map_err(StoreError::corrupt)?)
        }
        PLAN_STATUS_CHANGED => {
            Change::PlanStatusChanged(id.parse::<PlanId>().map_err(StoreError::corrupt)?)
        }
        LOOP_CHANGED => Change::LoopChanged(id.parse::<LoopId>().map_err(StoreError::corrupt)?),
        CHAIN_CHANGED => Change::ChainChanged(id.parse::<ChainId>().map_err(StoreError::corrupt)?),
        TASK_REVIEW_CHANGED => {
            Change::TaskReviewChanged(id.parse::<TaskId>().map_err(StoreError::corrupt)?)
        }
        ENVIRONMENT_CHANGED => Change::EnvironmentChanged,
        other => return Err(StoreError::corrupt(format!("unknown event kind {other}"))),
    })
}

/// Record `change` on `conn`, inside the caller's transaction. The row carries the entity's id in
/// `entity_id` and no `plan_id`, so a replay by plan never sees it.
pub(crate) async fn record_change(
    conn: &mut SqliteConnection,
    change: Change,
    at: UnixMillis,
) -> Result<EntityChanged, StoreError> {
    let (kind, id) = change_parts(change);
    let at_millis = at.0;
    let event_id = sqlx::query_scalar!(
        r#"INSERT INTO events (kind, entity_id, payload, at)
           VALUES (?1, ?2, '{}', ?3)
           RETURNING id AS "id!""#,
        kind,
        id,
        at_millis,
    )
    .fetch_one(conn)
    .await?;
    Ok(EntityChanged {
        event_id,
        change,
        at,
    })
}

/// Record `item` on `conn`, inside the caller's transaction (plan 01a23a7f). A chat's event names
/// the chat in `entity_id` and its plan, when it has one, in `plan_id`; a run's names its plan and
/// the run. The whole item is the payload.
pub(crate) async fn record_feed(
    conn: &mut SqliteConnection,
    item: &FeedItem,
    at: UnixMillis,
) -> Result<i64, StoreError> {
    let kind = item.kind().stored();
    let payload = serde_json::to_string(item).map_err(StoreError::corrupt)?;
    let at_millis = at.0;
    let (entity_id, plan_id) = match item {
        FeedItem::RunSettled {
            plan_id, run_id, ..
        }
        | FeedItem::NeedsReview {
            plan_id, run_id, ..
        } => (run_id.to_string(), Some(plan_id.to_string())),
        _ => {
            let chat = item
                .chat_id()
                .map(|id| id.to_string())
                .ok_or_else(|| StoreError::corrupt("a chat event names no chat"))?;
            let plan = sqlx::query_scalar!("SELECT plan_id FROM chats WHERE id = ?1", chat)
                .fetch_optional(&mut *conn)
                .await?
                .flatten();
            (chat, plan)
        }
    };
    Ok(sqlx::query_scalar!(
        r#"INSERT INTO events (kind, plan_id, entity_id, payload, at)
           VALUES (?1, ?2, ?3, ?4, ?5)
           RETURNING id AS "id!""#,
        kind,
        plan_id,
        entity_id,
        payload,
        at_millis,
    )
    .fetch_one(conn)
    .await?)
}

/// What `feed_after` returns: which kinds (empty is every kind), and one chat's or one plan's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FeedFilter {
    pub kinds: Vec<FeedKind>,
    pub chat_id: Option<ChatId>,
    pub plan_id: Option<PlanId>,
}

/// One read of the feed: the matching events, and how far the read got.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedRead {
    pub events: Vec<FeedEvent>,
    /// Past every row the read covered, matching or not: the next `after`.
    pub next: i64,
    /// The read stopped at `limit`; more may match past `next`.
    pub more: bool,
}

/// An `events` row as SQLite returns it.
struct EventRow {
    id: i64,
    plan_id: Option<String>,
    task_id: Option<String>,
    payload: String,
    at: i64,
}

impl TryFrom<EventRow> for TaskStatusChanged {
    type Error = StoreError;

    fn try_from(row: EventRow) -> Result<Self, StoreError> {
        let payload: serde_json::Value =
            serde_json::from_str(&row.payload).map_err(StoreError::corrupt)?;
        let status = payload
            .get("status")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| StoreError::corrupt("event payload has no status"))?;
        Ok(Self {
            event_id: row.id,
            task_id: row
                .task_id
                .ok_or_else(|| StoreError::corrupt("status event has no task"))?
                .parse()
                .map_err(StoreError::corrupt)?,
            plan_id: row
                .plan_id
                .ok_or_else(|| StoreError::corrupt("status event has no plan"))?
                .parse()
                .map_err(StoreError::corrupt)?,
            status: status.parse().map_err(StoreError::corrupt)?,
            at: UnixMillis(row.at),
        })
    }
}

impl Store {
    /// Up to `limit` status events with an id above `after`, oldest first, for one plan or all.
    pub async fn events_after(
        &self,
        after: i64,
        plan_id: Option<PlanId>,
        limit: i64,
    ) -> Result<Vec<TaskStatusChanged>, StoreError> {
        let plan_id = plan_id.map(|id| id.to_string());
        let kind = STATUS_CHANGED;
        sqlx::query_as!(
            EventRow,
            r#"SELECT id AS "id!", plan_id, task_id, payload AS "payload!",
                      at AS "at!"
               FROM events
               WHERE id > ?1 AND kind = ?2 AND (?3 IS NULL OR plan_id = ?3)
               ORDER BY id
               LIMIT ?4"#,
            after,
            kind,
            plan_id,
            limit,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(TaskStatusChanged::try_from)
        .collect()
    }

    /// Up to `limit` project, repository, schedule, MCP server, skill, settings, plan-run,
    /// project-context, plan-status, task-review and loop-queue change events with an id above `after`, oldest
    /// first.
    pub async fn changes_after(
        &self,
        after: i64,
        limit: i64,
    ) -> Result<Vec<EntityChanged>, StoreError> {
        sqlx::query!(
            r#"SELECT id AS "id!", kind AS "kind!", entity_id, at AS "at!"
               FROM events
               WHERE id > ?1 AND (kind LIKE 'project.%' OR kind LIKE 'repository.%' OR kind LIKE 'schedule.%' OR kind LIKE 'settings.%' OR kind LIKE 'mcp.%' OR kind = 'skills.changed' OR kind = 'plan.runsChanged' OR kind = 'plan.contextChanged' OR kind = 'plan.statusChanged' OR kind = 'loop.changed' OR kind = 'chain.changed' OR kind = 'task.reviewChanged')
               ORDER BY id
               LIMIT ?2"#,
            after,
            limit,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|row| {
            Ok(EntityChanged {
                event_id: row.id,
                change: parse_change(
                    &row.kind,
                    row.entity_id
                        .as_deref()
                        .ok_or_else(|| StoreError::corrupt("change event has no entity"))?,
                )?,
                at: UnixMillis(row.at),
            })
        })
        .collect()
    }

    /// Up to `limit` feed events (plan 01a23a7f) with an id above `after` that match `filter`,
    /// oldest first. The read is bounded by the newest event when it starts, so `next` can move
    /// past rows that did not match without skipping one committed during the read.
    pub async fn feed_after(
        &self,
        after: i64,
        filter: &FeedFilter,
        limit: i64,
    ) -> Result<FeedRead, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let ceiling = sqlx::query_scalar!(r#"SELECT max(id) AS "id: i64" FROM events"#)
            .fetch_one(&mut *conn)
            .await?
            .unwrap_or(0);
        let kinds = if filter.kinds.is_empty() {
            FeedKind::ALL.to_vec()
        } else {
            filter.kinds.clone()
        };
        let kinds =
            serde_json::to_string(&kinds.iter().map(|kind| kind.stored()).collect::<Vec<_>>())
                .map_err(StoreError::corrupt)?;
        let chat = filter.chat_id.map(|id| id.to_string());
        let plan = filter.plan_id.map(|id| id.to_string());
        let rows = sqlx::query!(
            r#"SELECT id AS "id!", payload AS "payload!", at AS "at!"
               FROM events
               WHERE id > ?1 AND id <= ?2
                 AND kind IN (SELECT value FROM json_each(?3))
                 AND (?4 IS NULL OR entity_id = ?4)
                 AND (?5 IS NULL OR plan_id = ?5)
               ORDER BY id
               LIMIT ?6"#,
            after,
            ceiling,
            kinds,
            chat,
            plan,
            limit,
        )
        .fetch_all(&mut *conn)
        .await?;
        let more = i64::try_from(rows.len()).unwrap_or(i64::MAX) >= limit;
        let events = rows
            .into_iter()
            .map(|row| {
                Ok(FeedEvent {
                    event_id: row.id,
                    at: UnixMillis(row.at),
                    item: serde_json::from_str(&row.payload).map_err(StoreError::corrupt)?,
                })
            })
            .collect::<Result<Vec<_>, StoreError>>()?;
        let next = match events.last() {
            Some(last) if more => last.event_id,
            _ => ceiling.max(after),
        };
        Ok(FeedRead { events, next, more })
    }

    /// The id of the newest event, or 0 when there are none: the cursor of "from now on".
    pub async fn latest_event_id(&self) -> Result<i64, StoreError> {
        Ok(
            sqlx::query_scalar!(r#"SELECT max(id) AS "id: i64" FROM events"#)
                .fetch_one(&self.pool)
                .await?
                .unwrap_or(0),
        )
    }

    /// Delete events older than `days` days; returns how many went.
    pub async fn prune_events(&self, days: u32) -> Result<u64, StoreError> {
        self.prune_events_before(UnixMillis::now().plus_millis(-i64::from(days) * DAY_MILLIS))
            .await
    }

    /// Delete events recorded before `cutoff`; returns how many went. The highest id deleted
    /// raises [`events_pruned_through`](Self::events_pruned_through).
    pub async fn prune_events_before(&self, cutoff: UnixMillis) -> Result<u64, StoreError> {
        let cutoff = cutoff.0;
        let mut tx = self.pool.begin().await?;
        // Write the mark first, so the transaction holds the write lock before it reads.
        sqlx::query!(
            "INSERT INTO events_pruned (id, through)
             SELECT 1, max(id) FROM events WHERE at < ?1 HAVING max(id) IS NOT NULL
             ON CONFLICT (id) DO UPDATE SET through = max(through, excluded.through)",
            cutoff,
        )
        .execute(&mut *tx)
        .await?;
        let deleted = sqlx::query!("DELETE FROM events WHERE at < ?1", cutoff)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        tx.commit().await?;
        Ok(deleted)
    }

    /// The highest event id pruning has deleted, or 0 when nothing was pruned: a cursor below it
    /// may have missed events.
    pub async fn events_pruned_through(&self) -> Result<i64, StoreError> {
        Ok(sqlx::query_scalar!(
            r#"SELECT through AS "through: i64" FROM events_pruned WHERE id = 1"#
        )
        .fetch_optional(&self.pool)
        .await?
        .unwrap_or(0))
    }
}
