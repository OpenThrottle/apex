//! The `tasks` table.

use ot_api::domain::{
    NewTask, OpenTaskReview, PlanId, Task, TaskCaveats, TaskDraft, TaskId, TaskPatch, UnixMillis,
    WorkStatus,
};
use ot_api::{NextTask, TaskStatusChanged};
use sqlx::SqliteConnection;

use crate::task_reviews::close_review_in;
use crate::{Store, StoreError};

/// The gap v1 leaves between appended tasks, so one can be slotted between two without renumbering.
const SORT_GAP: i64 = 1000;

/// The `kind` of the event row a task status change writes.
pub(crate) const STATUS_CHANGED: &str = "task.statusChanged";

/// A `tasks` row as SQLite returns it, before the domain types check it.
struct TaskRow {
    id: String,
    plan_id: String,
    title: String,
    description: Option<String>,
    category: Option<String>,
    status: String,
    summary: Option<String>,
    sort_order: i64,
    created_at: i64,
    updated_at: i64,
    completed_at: Option<i64>,
    assignee: Option<String>,
    requirements: String,
    wave: Option<i64>,
    parent_task_id: Option<String>,
    skill_slug: Option<String>,
    review_id: Option<String>,
    review_state: Option<String>,
    caveats: Option<String>,
}

impl TryFrom<TaskRow> for Task {
    type Error = StoreError;

    fn try_from(row: TaskRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            plan_id: row.plan_id.parse().map_err(StoreError::corrupt)?,
            title: row.title,
            description: row.description,
            category: row.category,
            status: row.status.parse().map_err(StoreError::corrupt)?,
            summary: row.summary,
            sort_order: row.sort_order,
            created_at: UnixMillis(row.created_at),
            updated_at: UnixMillis(row.updated_at),
            completed_at: row.completed_at.map(UnixMillis),
            assignee: row.assignee,
            requirements: serde_json::from_str(&row.requirements).map_err(StoreError::corrupt)?,
            wave: row.wave,
            parent_task_id: row
                .parent_task_id
                .map(|id| id.parse().map_err(StoreError::corrupt))
                .transpose()?,
            skill_slug: row.skill_slug,
            review: match (row.review_id, row.review_state) {
                (Some(id), Some(state)) => Some(OpenTaskReview {
                    state: state.parse().map_err(StoreError::corrupt)?,
                    round_id: id.parse().map_err(StoreError::corrupt)?,
                }),
                _ => None,
            },
            caveats: row
                .caveats
                .map(|json| serde_json::from_str(&json).map_err(StoreError::corrupt))
                .transpose()?,
        })
    }
}

/// A task's parent must be another task of the same plan, and no chain of parents may loop
/// back to the task. A task being created has no children, so it cannot close a loop.
async fn check_parent(
    conn: &mut SqliteConnection,
    plan_id: &str,
    task_id: Option<&str>,
    parent_id: &str,
) -> Result<(), StoreError> {
    if task_id == Some(parent_id) {
        return Err(StoreError::Invalid(
            "a task cannot be its own parent".to_owned(),
        ));
    }
    let parent_plan = sqlx::query_scalar!("SELECT plan_id FROM tasks WHERE id = ?1", parent_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(StoreError::NotFound("parent task"))?;
    if parent_plan != plan_id {
        return Err(StoreError::Invalid(
            "a task's parent must be in the same plan".to_owned(),
        ));
    }
    // Walk up from the new parent. `UNION` (not `UNION ALL`) drops repeats, so the walk ends
    // even if the data already holds a cycle. Reaching the task itself means it would close one.
    if let Some(task_id) = task_id {
        let cycle = sqlx::query_scalar!(
            r#"WITH RECURSIVE ancestors(id) AS (
                   SELECT ?1
                   UNION
                   SELECT t.parent_task_id FROM tasks t JOIN ancestors a ON t.id = a.id
                   WHERE t.parent_task_id IS NOT NULL)
               SELECT count(*) AS "n!: i64" FROM ancestors WHERE id = ?2"#,
            parent_id,
            task_id,
        )
        .fetch_one(&mut *conn)
        .await?;
        if cycle > 0 {
            return Err(StoreError::Invalid(
                "a task cannot be the parent of one of its own ancestors".to_owned(),
            ));
        }
    }
    Ok(())
}

/// Whether `task_id` is a task of `plan_id`; the check the tables that mention both rely on.
pub(crate) async fn ensure_task_in_plan(
    conn: &mut SqliteConnection,
    plan_id: &str,
    task_id: &str,
) -> Result<(), StoreError> {
    let found = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!: i64" FROM tasks WHERE id = ?1 AND plan_id = ?2"#,
        task_id,
        plan_id,
    )
    .fetch_one(&mut *conn)
    .await?;
    if found == 0 {
        return Err(StoreError::NotFound("task"));
    }
    Ok(())
}

pub(crate) async fn task_in(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<Option<Task>, StoreError> {
    sqlx::query_as!(
        TaskRow,
        r#"SELECT t.id AS "id!", t.plan_id AS "plan_id!", t.title AS "title!", t.description,
                  t.category, t.status AS "status!", t.summary, t.sort_order AS "sort_order!",
                  t.created_at AS "created_at!", t.updated_at AS "updated_at!", t.completed_at,
                  t.assignee, t.requirements AS "requirements!", t.wave, t.parent_task_id,
                  t.skill_slug, r.id AS "review_id?", r.state AS "review_state?", t.caveats
           FROM tasks t
           LEFT JOIN task_reviews r ON r.task_id = t.id
                AND r.state IN ('AWAITING', 'CHANGES_REQUESTED')
           WHERE t.id = ?1"#,
        id,
    )
    .fetch_optional(conn)
    .await?
    .map(Task::try_from)
    .transpose()
}

/// Write the `task.statusChanged` event row for the status `task` now has. The caller publishes it
/// once the transaction has committed.
async fn status_event(
    conn: &mut SqliteConnection,
    task: &Task,
) -> Result<TaskStatusChanged, StoreError> {
    let payload = serde_json::json!({ "status": task.status }).to_string();
    let task_id = task.id.to_string();
    let plan_id = task.plan_id.to_string();
    let kind = STATUS_CHANGED;
    let event_id = sqlx::query_scalar!(
        r#"INSERT INTO events (kind, plan_id, task_id, payload, at)
           VALUES (?1, ?2, ?3, ?4, ?5)
           RETURNING id AS "id!""#,
        kind,
        plan_id,
        task_id,
        payload,
        task.updated_at.0,
    )
    .fetch_one(conn)
    .await?;
    Ok(TaskStatusChanged {
        event_id,
        task_id: task.id,
        plan_id: task.plan_id,
        status: task.status,
        at: task.updated_at,
    })
}

/// Move a task to `status`, with `summary` as its summary when given, as part of a larger
/// transaction. The event is `None` when the task was already there.
pub(crate) async fn move_task_in(
    conn: &mut SqliteConnection,
    id: &str,
    status: WorkStatus,
    summary: Option<&str>,
    now: i64,
) -> Result<(Task, Option<TaskStatusChanged>), StoreError> {
    let before = task_in(conn, id)
        .await?
        .ok_or(StoreError::NotFound("task"))?;
    let to = status.as_str();
    sqlx::query!(
        "UPDATE tasks SET
             status = ?2, summary = coalesce(?3, summary), updated_at = ?4,
             completed_at = CASE WHEN ?2 = 'COMPLETED' THEN coalesce(completed_at, ?4) END
         WHERE id = ?1",
        id,
        to,
        summary,
        now,
    )
    .execute(&mut *conn)
    .await?;
    let task = task_in(conn, id)
        .await?
        .ok_or(StoreError::NotFound("task"))?;
    let event = if before.status == status {
        None
    } else {
        Some(status_event(conn, &task).await?)
    };
    Ok((task, event))
}

async fn list_tasks_in(
    conn: &mut SqliteConnection,
    plan_id: &str,
) -> Result<Vec<Task>, StoreError> {
    sqlx::query_as!(
        TaskRow,
        r#"SELECT t.id AS "id!", t.plan_id AS "plan_id!", t.title AS "title!", t.description,
                  t.category, t.status AS "status!", t.summary, t.sort_order AS "sort_order!",
                  t.created_at AS "created_at!", t.updated_at AS "updated_at!", t.completed_at,
                  t.assignee, t.requirements AS "requirements!", t.wave, t.parent_task_id,
                  t.skill_slug, r.id AS "review_id?", r.state AS "review_state?", t.caveats
           FROM tasks t
           LEFT JOIN task_reviews r ON r.task_id = t.id
                AND r.state IN ('AWAITING', 'CHANGES_REQUESTED')
           WHERE t.plan_id = ?1 ORDER BY t.sort_order, t.created_at, t.id"#,
        plan_id,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(Task::try_from)
    .collect()
}

/// Insert one task row on `conn`, and the `task.statusChanged` event row a start status other
/// than `PENDING` writes (as a create followed by an update would). The caller owns the
/// transaction, and publishes the returned event once it has committed.
async fn insert_task(
    conn: &mut SqliteConnection,
    draft: TaskDraft,
    now: i64,
) -> Result<(Task, Option<TaskStatusChanged>), StoreError> {
    let new = draft.task;
    let id = new.id.unwrap_or_else(TaskId::new_v7).to_string();
    let plan_id = new.plan_id.to_string();
    let parent = new.parent_task_id.map(|id| id.to_string());
    let requirements = serde_json::to_string(&new.requirements).map_err(StoreError::corrupt)?;
    let status = draft.status.unwrap_or(WorkStatus::Pending);
    let completed_at = (status == WorkStatus::Completed).then_some(now);
    let status = status.as_str();
    if let Some(parent) = &parent {
        check_parent(conn, &plan_id, None, parent).await?;
    }
    let row = sqlx::query_as!(
        TaskRow,
        r#"INSERT INTO tasks (id, plan_id, title, description, category, status, summary,
                              sort_order, created_at, updated_at, completed_at, assignee,
                              requirements, wave, parent_task_id, skill_slug)
           VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7,
                   coalesce(?8, (SELECT coalesce(max(sort_order), 0) + ?9
                                 FROM tasks WHERE plan_id = ?2)),
                   ?10, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
           RETURNING id AS "id!", plan_id AS "plan_id!", title AS "title!", description,
                     category, status AS "status!", summary, sort_order AS "sort_order!",
                     created_at AS "created_at!", updated_at AS "updated_at!", completed_at,
                     assignee AS "assignee?", requirements AS "requirements!", wave AS "wave?",
                     parent_task_id AS "parent_task_id?", skill_slug AS "skill_slug?",
                     NULL AS "review_id?: String", NULL AS "review_state?: String",
                     caveats AS "caveats?""#,
        id,
        plan_id,
        new.title,
        new.description,
        new.category,
        status,
        draft.summary,
        new.sort_order,
        SORT_GAP,
        now,
        completed_at,
        new.assignee,
        requirements,
        new.wave,
        parent,
        new.skill_slug,
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(|err| StoreError::or_missing(err, "plan"))?;
    let task = Task::try_from(row)?;
    let event = if task.status == WorkStatus::Pending {
        None
    } else {
        Some(status_event(conn, &task).await?)
    };
    Ok((task, event))
}

impl Store {
    /// Create a task. Without a `sort_order` it goes after the plan's last task.
    pub async fn create_task(&self, new: NewTask) -> Result<Task, StoreError> {
        let draft = TaskDraft {
            task: new,
            status: None,
            summary: None,
        };
        let mut tx = self.begin().await?;
        let (task, _) = insert_task(&mut tx, draft, UnixMillis::now().0).await?;
        tx.commit().await?;
        self.wake_search();
        Ok(task)
    }

    /// Create tasks in one transaction, in order: if any fails, none is created. A task without a
    /// `sort_order` goes after the last task of its plan, including the ones earlier in the batch.
    /// Each starts at its draft's status and summary, as a create followed by an update would
    /// leave it, with the same status event.
    pub async fn create_tasks(&self, drafts: Vec<TaskDraft>) -> Result<Vec<Task>, StoreError> {
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let mut tasks = Vec::with_capacity(drafts.len());
        let mut events = Vec::new();
        for draft in drafts {
            let (task, event) = insert_task(&mut tx, draft, now).await?;
            tasks.push(task);
            events.extend(event);
        }
        tx.commit().await?;
        // After the commit, so a woken subscriber that re-reads the table finds the rows.
        for event in events {
            self.publish(event);
        }
        self.wake_search();
        Ok(tasks)
    }

    pub async fn get_task(&self, id: TaskId) -> Result<Option<Task>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        task_in(&mut conn, &id.to_string()).await
    }

    /// A plan's tasks in run order.
    pub async fn list_tasks(&self, plan_id: PlanId) -> Result<Vec<Task>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        list_tasks_in(&mut conn, &plan_id.to_string()).await
    }

    /// Tasks whose category is `category`, ignoring ASCII case and the argument's surrounding
    /// whitespace, optionally only those of `plan_id` or in `status`: newest plan first, each
    /// plan's in run order, at most `limit`.
    pub async fn list_tasks_by_category(
        &self,
        category: &str,
        plan_id: Option<PlanId>,
        status: Option<WorkStatus>,
        limit: u32,
    ) -> Result<Vec<Task>, StoreError> {
        let category = category.trim();
        let plan_id = plan_id.map(|id| id.to_string());
        let status = status.map(WorkStatus::as_str);
        let mut conn = self.pool.acquire().await?;
        sqlx::query_as!(
            TaskRow,
            r#"SELECT t.id AS "id!", t.plan_id AS "plan_id!", t.title AS "title!", t.description,
                      t.category, t.status AS "status!", t.summary, t.sort_order AS "sort_order!",
                      t.created_at AS "created_at!", t.updated_at AS "updated_at!", t.completed_at,
                      t.assignee, t.requirements AS "requirements!", t.wave, t.parent_task_id,
                      t.skill_slug, r.id AS "review_id?", r.state AS "review_state?", t.caveats
               FROM tasks t
               JOIN plans p ON p.id = t.plan_id
               LEFT JOIN task_reviews r ON r.task_id = t.id
                    AND r.state IN ('AWAITING', 'CHANGES_REQUESTED')
               WHERE t.category = ?1 COLLATE NOCASE
                 AND (?2 IS NULL OR t.plan_id = ?2)
                 AND (?3 IS NULL OR t.status = ?3)
               ORDER BY p.created_at DESC, p.id DESC, t.sort_order ASC, t.created_at ASC, t.id
               LIMIT ?4"#,
            category,
            plan_id,
            status,
            limit,
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(Task::try_from)
        .collect()
    }

    /// The task a plan loop works on next, and the plan's count of open tasks (`PENDING`,
    /// `QUEUED`, `IN_PROGRESS`), both read on one connection in one transaction. An `IN_PROGRESS`
    /// task comes first, then the lowest `sort_order`, ties by creation and id (the order of
    /// [`Store::list_tasks`]). `BLOCKED`, `BACKLOG` and resolved tasks are never returned.
    pub async fn next_task(&self, plan_id: PlanId) -> Result<NextTask, StoreError> {
        let plan_id = plan_id.to_string();
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query_as!(
            TaskRow,
            r#"SELECT t.id AS "id!", t.plan_id AS "plan_id!", t.title AS "title!", t.description,
                      t.category, t.status AS "status!", t.summary, t.sort_order AS "sort_order!",
                      t.created_at AS "created_at!", t.updated_at AS "updated_at!", t.completed_at,
                      t.assignee, t.requirements AS "requirements!", t.wave, t.parent_task_id,
                      t.skill_slug, r.id AS "review_id?", r.state AS "review_state?", t.caveats
               FROM tasks t
               LEFT JOIN task_reviews r ON r.task_id = t.id
                    AND r.state IN ('AWAITING', 'CHANGES_REQUESTED')
               WHERE t.plan_id = ?1 AND t.status IN ('IN_PROGRESS', 'PENDING', 'QUEUED')
               ORDER BY t.status <> 'IN_PROGRESS', t.sort_order, t.created_at, t.id
               LIMIT 1"#,
            plan_id,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let open = sqlx::query_scalar!(
            "SELECT count(*) FROM tasks
             WHERE plan_id = ?1 AND status IN ('IN_PROGRESS', 'PENDING', 'QUEUED')",
            plan_id,
        )
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(NextTask {
            task: row.map(Task::try_from).transpose()?,
            open_count: u32::try_from(open).map_err(StoreError::corrupt)?,
        })
    }

    /// Apply a patch. A status in the patch also writes a [`TaskStatusChanged`] event row in the
    /// same transaction, and publishes it to live subscribers once it has committed. A status that
    /// ends the task ends its review too: one at the gate is approved, and sent comments count as
    /// addressed.
    pub async fn update_task(&self, id: TaskId, patch: TaskPatch) -> Result<Task, StoreError> {
        let id = id.to_string();
        let now = UnixMillis::now().0;
        let status = patch.status.map(WorkStatus::as_str);
        let text_changed =
            patch.title.is_some() || !patch.description.is_keep() || !patch.summary.is_keep();
        let (set_description, description) = patch.description.into_parts();
        let (set_summary, summary) = patch.summary.into_parts();
        let (set_assignee, assignee) = patch.assignee.into_parts();
        let (set_wave, wave) = patch.wave.into_parts();
        let (set_parent, parent) = patch.parent_task_id.into_parts();
        let parent = parent.map(|id| id.to_string());
        let (set_skill, skill) = patch.skill_slug.into_parts();
        let (set_category, category) = patch.category.into_parts();
        let (set_caveats, caveats) = patch.caveats.into_parts();
        let caveats = caveats
            .map(|caveats| serde_json::to_string(&caveats))
            .transpose()
            .map_err(StoreError::corrupt)?;
        let requirements = patch
            .requirements
            .map(|list| serde_json::to_string(&list))
            .transpose()
            .map_err(StoreError::corrupt)?;
        let mut tx = self.begin().await?;
        if let Some(parent) = &parent {
            let plan_id = sqlx::query_scalar!("SELECT plan_id FROM tasks WHERE id = ?1", id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(StoreError::NotFound("task"))?;
            check_parent(&mut tx, &plan_id, Some(&id), parent).await?;
        }
        let updated = sqlx::query!(
            r#"UPDATE tasks SET
                   title = coalesce(?2, title),
                   description = CASE WHEN ?3 THEN ?4 ELSE description END,
                   status = coalesce(?5, status),
                   summary = CASE WHEN ?6 THEN ?7 ELSE summary END,
                   sort_order = coalesce(?8, sort_order),
                   assignee = CASE WHEN ?10 THEN ?11 ELSE assignee END,
                   requirements = coalesce(?12, requirements),
                   wave = CASE WHEN ?13 THEN ?14 ELSE wave END,
                   parent_task_id = CASE WHEN ?15 THEN ?16 ELSE parent_task_id END,
                   skill_slug = CASE WHEN ?17 THEN ?18 ELSE skill_slug END,
                   category = CASE WHEN ?19 THEN ?20 ELSE category END,
                   caveats = CASE WHEN ?21 THEN ?22 ELSE caveats END,
                   updated_at = ?9,
                   completed_at = CASE
                       WHEN ?5 = 'COMPLETED' THEN coalesce(completed_at, ?9)
                       WHEN ?5 IS NOT NULL THEN NULL
                       ELSE completed_at END
               WHERE id = ?1"#,
            id,
            patch.title,
            set_description,
            description,
            status,
            set_summary,
            summary,
            patch.sort_order,
            now,
            set_assignee,
            assignee,
            requirements,
            set_wave,
            wave,
            set_parent,
            parent,
            set_skill,
            skill,
            set_category,
            category,
            set_caveats,
            caveats,
        )
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() == 0 {
            return Err(StoreError::NotFound("task"));
        }
        let review = match patch.status {
            Some(status) if status.is_resolved() => close_review_in(&mut tx, &id, now).await?,
            _ => None,
        };
        let task = task_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("task"))?;
        let event = if patch.status.is_some() {
            Some(status_event(&mut tx, &task).await?)
        } else {
            None
        };
        tx.commit().await?;
        // After the commit, so a woken subscriber that re-reads the table finds the row.
        if let Some(event) = event {
            self.publish(event);
        }
        self.publish_changes(review);
        if text_changed {
            self.wake_search();
        }
        Ok(task)
    }

    /// Record what the task's final loop reply reported under its caveat headings, or clear it
    /// with `None`. No event: the status change that follows carries the task to subscribers.
    pub async fn set_task_caveats(
        &self,
        id: TaskId,
        caveats: Option<&TaskCaveats>,
    ) -> Result<(), StoreError> {
        let id = id.to_string();
        let caveats = caveats
            .map(serde_json::to_string)
            .transpose()
            .map_err(StoreError::corrupt)?;
        let updated = sqlx::query!("UPDATE tasks SET caveats = ?2 WHERE id = ?1", id, caveats)
            .execute(&self.pool)
            .await?;
        if updated.rows_affected() == 0 {
            return Err(StoreError::NotFound("task"));
        }
        Ok(())
    }

    /// Delete a task. Its children are orphaned, not deleted; its work sessions go with it and
    /// its output stays with the plan.
    pub async fn delete_task(&self, id: TaskId) -> Result<(), StoreError> {
        let id = id.to_string();
        let done = sqlx::query!("DELETE FROM tasks WHERE id = ?1", id)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound("task"));
        }
        self.wake_search();
        Ok(())
    }

    /// Put a plan's tasks in `order`, rewriting `sort_order` 1000 apart (1000, 2000, ...) in one
    /// transaction, and return them in the new order. `order` must name every task of the plan
    /// exactly once, or nothing changes.
    pub async fn reorder_tasks(
        &self,
        plan_id: PlanId,
        order: &[TaskId],
    ) -> Result<Vec<Task>, StoreError> {
        let plan_id = plan_id.to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let plan_exists = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!: i64" FROM plans WHERE id = ?1"#,
            plan_id
        )
        .fetch_one(&mut *tx)
        .await?;
        if plan_exists == 0 {
            return Err(StoreError::NotFound("plan"));
        }
        let mut existing: Vec<String> = sqlx::query_scalar!(
            r#"SELECT id AS "id!" FROM tasks WHERE plan_id = ?1"#,
            plan_id
        )
        .fetch_all(&mut *tx)
        .await?;
        let mut wanted: Vec<String> = order.iter().map(ToString::to_string).collect();
        existing.sort();
        wanted.sort();
        if wanted.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(StoreError::Invalid(
                "a task is listed more than once".to_owned(),
            ));
        }
        if wanted != existing {
            return Err(StoreError::Invalid(
                "the order must list every task of the plan, and only those".to_owned(),
            ));
        }
        let mut sort_order = 0;
        for id in order {
            sort_order += SORT_GAP;
            let id = id.to_string();
            sqlx::query!(
                "UPDATE tasks SET sort_order = ?3, updated_at = ?4 WHERE id = ?1 AND plan_id = ?2",
                id,
                plan_id,
                sort_order,
                now,
            )
            .execute(&mut *tx)
            .await?;
        }
        let tasks = list_tasks_in(&mut tx, &plan_id).await?;
        tx.commit().await?;
        Ok(tasks)
    }
}
