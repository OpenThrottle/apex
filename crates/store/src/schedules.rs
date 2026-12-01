//! Schedules (plan 9be2c046): the `schedules` table, its lifecycle and the queries the scheduler
//! needs. A schedule's runs, and firing one, are in `schedule_runs`.
//!
//! Every write that changes a schedule records a `schedule.changed` (or `.deleted`) entity event in
//! the same transaction and publishes it after the commit. The caller passes `now`, so the next
//! fire is computed against the clock the scheduler is using and tests need no real time.

use ot_api::domain::{
    ChatId, NewSchedule, Schedule, ScheduleDraft, ScheduleId, ScheduleSpec, UnixMillis, Workspace,
};
use ot_schedule::{ScheduleError, next_fire, validate, validate_draft};
use sqlx::SqliteConnection;

use crate::events::record_change;
use crate::{Change, Store, StoreError};

struct ScheduleRow {
    id: String,
    name: String,
    prompt: String,
    driver: String,
    model: Option<String>,
    effort: Option<String>,
    access: String,
    destination: String,
    chat_id: Option<String>,
    repository_id: String,
    checkout_id: Option<String>,
    new_worktree: bool,
    base_branch: Option<String>,
    spec: String,
    timezone: String,
    anchor_at: i64,
    misfire: String,
    timeout_minutes: i64,
    enabled: bool,
    next_fire_at: Option<i64>,
    last_fired_at: Option<i64>,
    imported_cron: Option<String>,
    deleted_at: Option<i64>,
    created_at: i64,
    updated_at: i64,
}

impl TryFrom<ScheduleRow> for Schedule {
    type Error = StoreError;

    fn try_from(row: ScheduleRow) -> Result<Self, StoreError> {
        let repository_id = row.repository_id.parse().map_err(StoreError::corrupt)?;
        let workspace = match (row.new_worktree, row.checkout_id) {
            (true, _) => Workspace::NewWorktree {
                repository_id,
                base_branch: row.base_branch,
            },
            (false, Some(checkout_id)) => Workspace::Checkout {
                repository_id,
                checkout_id: checkout_id.parse().map_err(StoreError::corrupt)?,
            },
            (false, None) => return Err(StoreError::corrupt("schedule has no workspace")),
        };
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            draft: ScheduleDraft {
                name: row.name,
                prompt: row.prompt,
                driver: row.driver,
                model: row.model,
                effort: row.effort,
                access: row.access.parse().map_err(StoreError::corrupt)?,
                destination: row.destination.parse().map_err(StoreError::corrupt)?,
                workspace,
                spec: serde_json::from_str(&row.spec).map_err(StoreError::corrupt)?,
                timezone: row.timezone,
                misfire: row.misfire.parse().map_err(StoreError::corrupt)?,
                timeout_minutes: u32::try_from(row.timeout_minutes).map_err(StoreError::corrupt)?,
            },
            chat_id: row
                .chat_id
                .map(|id| id.parse())
                .transpose()
                .map_err(StoreError::corrupt)?,
            anchor_at: UnixMillis(row.anchor_at),
            enabled: row.enabled,
            next_fire_at: row.next_fire_at.map(UnixMillis),
            last_fired_at: row.last_fired_at.map(UnixMillis),
            imported_cron: row.imported_cron,
            deleted_at: row.deleted_at.map(UnixMillis),
            created_at: UnixMillis(row.created_at),
            updated_at: UnixMillis(row.updated_at),
        })
    }
}

/// The schedules matching the filters, newest first. `id` picks one (soft-deleted or not);
/// without it, soft-deleted schedules are left out. `due_at` keeps the enabled ones whose next
/// fire is at or before it.
async fn schedules_in(
    conn: &mut SqliteConnection,
    id: Option<&str>,
    due_at: Option<i64>,
) -> Result<Vec<Schedule>, StoreError> {
    sqlx::query_as!(
        ScheduleRow,
        r#"SELECT id AS "id!", name AS "name!", prompt AS "prompt!", driver AS "driver!", model,
                  effort, access AS "access!", destination AS "destination!", chat_id,
                  repository_id AS "repository_id!", checkout_id,
                  new_worktree AS "new_worktree!: bool", base_branch, spec AS "spec!",
                  timezone AS "timezone!", anchor_at AS "anchor_at!", misfire AS "misfire!",
                  timeout_minutes AS "timeout_minutes!", enabled AS "enabled!: bool",
                  next_fire_at, last_fired_at, imported_cron, deleted_at,
                  created_at AS "created_at!", updated_at AS "updated_at!"
           FROM schedules
           WHERE ((?1 IS NULL AND deleted_at IS NULL) OR id = ?1)
             AND (?2 IS NULL OR (enabled = 1 AND next_fire_at <= ?2))
           ORDER BY created_at DESC, id DESC"#,
        id,
        due_at,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(Schedule::try_from)
    .collect()
}

pub(crate) async fn get_schedule_in(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<Option<Schedule>, StoreError> {
    Ok(schedules_in(conn, Some(id), None).await?.into_iter().next())
}

/// A live (not soft-deleted) schedule, or `NotFound`.
pub(crate) async fn live_schedule_in(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<Schedule, StoreError> {
    get_schedule_in(conn, id)
        .await?
        .filter(|schedule| schedule.deleted_at.is_none())
        .ok_or(StoreError::NotFound("schedule"))
}

/// A workspace as the columns store it: `(repository_id, checkout_id, new_worktree, base_branch)`.
fn workspace_columns(workspace: &Workspace) -> (String, Option<String>, bool, Option<&str>) {
    match workspace {
        Workspace::Checkout {
            repository_id,
            checkout_id,
        } => (
            repository_id.to_string(),
            Some(checkout_id.to_string()),
            false,
            None,
        ),
        Workspace::NewWorktree {
            repository_id,
            base_branch,
        } => (
            repository_id.to_string(),
            None,
            true,
            base_branch.as_deref(),
        ),
    }
}

/// The repository and checkout a workspace names must be registered, and the checkout must be one
/// of that repository's; an archived repository takes no new schedule.
async fn check_workspace_in(
    conn: &mut SqliteConnection,
    workspace: &Workspace,
) -> Result<(), StoreError> {
    let repository_id = workspace.repository_id();
    let id = repository_id.to_string();
    let archived = sqlx::query_scalar!(
        r#"SELECT archived_at IS NOT NULL AS "archived!: bool" FROM repositories WHERE id = ?1"#,
        id,
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(ScheduleError::UnknownRepository(repository_id))?;
    if archived {
        return Err(ScheduleError::ArchivedRepository(repository_id).into());
    }
    if let Some(checkout_id) = workspace.checkout_id() {
        let id = checkout_id.to_string();
        let owner = sqlx::query_scalar!(
            r#"SELECT repository_id AS "repository_id!" FROM repository_checkouts WHERE id = ?1"#,
            id,
        )
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(ScheduleError::UnknownCheckout(checkout_id))?;
        if owner != repository_id.to_string() {
            return Err(ScheduleError::CheckoutNotInRepository {
                repository_id,
                checkout_id,
            }
            .into());
        }
    }
    Ok(())
}

/// The next fire for a schedule that is enabled as of `now`: counted from `anchor`, strictly
/// after `after`.
pub(crate) fn next_fire_for(
    spec: &ScheduleSpec,
    timezone: &str,
    anchor: UnixMillis,
    after: UnixMillis,
) -> Result<Option<UnixMillis>, StoreError> {
    Ok(next_fire(spec, timezone, anchor, after)?)
}

fn spec_json(spec: &ScheduleSpec) -> Result<String, StoreError> {
    serde_json::to_string(spec).map_err(StoreError::corrupt)
}

impl Store {
    /// Create a schedule, after checking it whole (`validate_draft`, then that its repository and
    /// checkout exist). Enabled, it gets its anchor (`now`) and first `next_fire_at`.
    pub async fn create_schedule(
        &self,
        new: NewSchedule,
        now: UnixMillis,
    ) -> Result<Schedule, StoreError> {
        validate_draft(&new.draft, now)?;
        let draft = &new.draft;
        let id = new.id.unwrap_or_else(ScheduleId::new_v7).to_string();
        let next = if new.enabled {
            next_fire_for(&draft.spec, &draft.timezone, now, now)?
        } else {
            None
        };
        let (repository_id, checkout_id, new_worktree, base_branch) =
            workspace_columns(&draft.workspace);
        let access = draft.access.as_str();
        let destination = draft.destination.as_str();
        let misfire = draft.misfire.as_str();
        let spec = spec_json(&draft.spec)?;
        let (next, now_millis) = (next.map(|at| at.0), now.0);
        let mut tx = self.begin().await?;
        check_workspace_in(&mut tx, &draft.workspace).await?;
        sqlx::query!(
            "INSERT INTO schedules (id, name, prompt, driver, model, effort, access, destination,
                                    repository_id, checkout_id, new_worktree, base_branch, spec,
                                    timezone, anchor_at, misfire, timeout_minutes, enabled,
                                    next_fire_at, imported_cron, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                     ?18, ?19, ?20, ?15, ?15)",
            id,
            draft.name,
            draft.prompt,
            draft.driver,
            draft.model,
            draft.effort,
            access,
            destination,
            repository_id,
            checkout_id,
            new_worktree,
            base_branch,
            spec,
            draft.timezone,
            now_millis,
            misfire,
            draft.timeout_minutes,
            new.enabled,
            next,
            new.imported_cron,
        )
        .execute(&mut *tx)
        .await?;
        let schedule = live_schedule_in(&mut tx, &id).await?;
        let change = record_change(&mut tx, Change::ScheduleChanged(schedule.id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(schedule)
    }

    /// Replace a schedule's editable fields. It is re-checked as on create, its anchor moves to
    /// `now` and, when enabled, its next fire is recomputed from `now` (D12). Its own chat and
    /// its history stay.
    pub async fn update_schedule(
        &self,
        id: ScheduleId,
        draft: ScheduleDraft,
        now: UnixMillis,
    ) -> Result<Schedule, StoreError> {
        validate_draft(&draft, now)?;
        let id = id.to_string();
        let (repository_id, checkout_id, new_worktree, base_branch) =
            workspace_columns(&draft.workspace);
        let access = draft.access.as_str();
        let destination = draft.destination.as_str();
        let misfire = draft.misfire.as_str();
        let spec = spec_json(&draft.spec)?;
        let now_millis = now.0;
        let mut tx = self.begin().await?;
        let current = live_schedule_in(&mut tx, &id).await?;
        check_workspace_in(&mut tx, &draft.workspace).await?;
        let next = if current.enabled {
            next_fire_for(&draft.spec, &draft.timezone, now, now)?.map(|at| at.0)
        } else {
            None
        };
        sqlx::query!(
            "UPDATE schedules
             SET name = ?2, prompt = ?3, driver = ?4, model = ?5, effort = ?6, access = ?7,
                 destination = ?8, repository_id = ?9, checkout_id = ?10, new_worktree = ?11,
                 base_branch = ?12, spec = ?13, timezone = ?14, misfire = ?15,
                 timeout_minutes = ?16, anchor_at = ?17, next_fire_at = ?18, updated_at = ?17
             WHERE id = ?1",
            id,
            draft.name,
            draft.prompt,
            draft.driver,
            draft.model,
            draft.effort,
            access,
            destination,
            repository_id,
            checkout_id,
            new_worktree,
            base_branch,
            spec,
            draft.timezone,
            misfire,
            draft.timeout_minutes,
            now_millis,
            next,
        )
        .execute(&mut *tx)
        .await?;
        let schedule = live_schedule_in(&mut tx, &id).await?;
        let change = record_change(&mut tx, Change::ScheduleChanged(schedule.id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(schedule)
    }

    /// Enable or disable a schedule. Enabling resets the anchor and computes the next fire from
    /// `now`, and is refused for a spec that can no longer fire (a `once` that has passed).
    /// Disabling clears `next_fire_at`.
    pub async fn set_schedule_enabled(
        &self,
        id: ScheduleId,
        enabled: bool,
        now: UnixMillis,
    ) -> Result<Schedule, StoreError> {
        let id = id.to_string();
        let now_millis = now.0;
        let mut tx = self.begin().await?;
        let current = live_schedule_in(&mut tx, &id).await?;
        let draft = &current.draft;
        let next = if enabled {
            validate(&draft.spec, &draft.timezone, now)?;
            next_fire_for(&draft.spec, &draft.timezone, now, now)?.map(|at| at.0)
        } else {
            None
        };
        sqlx::query!(
            "UPDATE schedules
             SET enabled = ?2, next_fire_at = ?3, anchor_at = CASE WHEN ?2 THEN ?4 ELSE anchor_at END,
                 updated_at = ?4
             WHERE id = ?1",
            id,
            enabled,
            next,
            now_millis,
        )
        .execute(&mut *tx)
        .await?;
        let schedule = live_schedule_in(&mut tx, &id).await?;
        let change = record_change(&mut tx, Change::ScheduleChanged(schedule.id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(schedule)
    }

    /// Copy a schedule as a new, **disabled** one named `<name> (copy)`. It has no chat of its own
    /// yet and no history.
    pub async fn duplicate_schedule(
        &self,
        id: ScheduleId,
        now: UnixMillis,
    ) -> Result<Schedule, StoreError> {
        let source = id.to_string();
        let new_id = ScheduleId::new_v7().to_string();
        let now_millis = now.0;
        let mut tx = self.begin().await?;
        live_schedule_in(&mut tx, &source).await?;
        // Copied in SQL, so a column added later is not forgotten here.
        sqlx::query!(
            "INSERT INTO schedules (id, name, prompt, driver, model, effort, access, destination,
                                    repository_id, checkout_id, new_worktree, base_branch, spec,
                                    timezone, anchor_at, misfire, timeout_minutes, enabled,
                                    imported_cron, created_at, updated_at)
             SELECT ?2, name || ' (copy)', prompt, driver, model, effort, access, destination,
                    repository_id, checkout_id, new_worktree, base_branch, spec, timezone, ?3,
                    misfire, timeout_minutes, 0, imported_cron, ?3, ?3
             FROM schedules WHERE id = ?1",
            source,
            new_id,
            now_millis,
        )
        .execute(&mut *tx)
        .await?;
        let schedule = live_schedule_in(&mut tx, &new_id).await?;
        let change = record_change(&mut tx, Change::ScheduleChanged(schedule.id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(schedule)
    }

    /// Soft-delete a schedule: it stops firing and leaves the list; its runs and chats stay.
    pub async fn delete_schedule(
        &self,
        id: ScheduleId,
        now: UnixMillis,
    ) -> Result<Schedule, StoreError> {
        let id = id.to_string();
        let now_millis = now.0;
        let mut tx = self.begin().await?;
        live_schedule_in(&mut tx, &id).await?;
        sqlx::query!(
            "UPDATE schedules SET deleted_at = ?2, enabled = 0, next_fire_at = NULL, updated_at = ?2
             WHERE id = ?1",
            id,
            now_millis,
        )
        .execute(&mut *tx)
        .await?;
        let schedule = get_schedule_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("schedule"))?;
        let change = record_change(&mut tx, Change::ScheduleDeleted(schedule.id), now).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(schedule)
    }

    /// A schedule by id, soft-deleted or not.
    pub async fn get_schedule(&self, id: ScheduleId) -> Result<Option<Schedule>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        get_schedule_in(&mut conn, &id.to_string()).await
    }

    /// Every schedule that is not soft-deleted, newest first.
    pub async fn list_schedules(&self) -> Result<Vec<Schedule>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        schedules_in(&mut conn, None, None).await
    }

    /// The enabled schedules whose next fire is at or before `now`, earliest first.
    pub async fn due_schedules(&self, now: UnixMillis) -> Result<Vec<Schedule>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        let mut due = schedules_in(&mut conn, None, Some(now.0)).await?;
        due.sort_by_key(|schedule| (schedule.next_fire_at, schedule.id));
        Ok(due)
    }

    /// The earliest `next_fire_at` of any enabled schedule: when the scheduler should wake next.
    pub async fn earliest_next_fire(&self) -> Result<Option<UnixMillis>, StoreError> {
        Ok(sqlx::query_scalar!(
            r#"SELECT MIN(next_fire_at) AS "at: i64" FROM schedules
               WHERE enabled = 1 AND deleted_at IS NULL AND next_fire_at IS NOT NULL"#,
        )
        .fetch_one(&self.pool)
        .await?
        .map(UnixMillis))
    }
}

/// Point a `chat` schedule at its own chat, the one its first fire made.
pub(crate) async fn set_schedule_chat_in(
    conn: &mut SqliteConnection,
    id: &str,
    chat_id: ChatId,
) -> Result<(), StoreError> {
    let chat_id = chat_id.to_string();
    sqlx::query!(
        "UPDATE schedules SET chat_id = ?2 WHERE id = ?1",
        id,
        chat_id
    )
    .execute(conn)
    .await?;
    Ok(())
}
