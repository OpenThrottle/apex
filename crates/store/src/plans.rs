//! The `plans` table.

use ot_api::domain::{NewPlan, Plan, PlanId, PlanPatch, UnixMillis, WorkStatus};
use serde_json::Value;

use crate::{Store, StoreError};

/// A `plans` row as SQLite returns it, before the domain types check it.
struct PlanRow {
    id: String,
    title: String,
    description: Option<String>,
    status: String,
    author: String,
    category: String,
    summary: Option<String>,
    created_at: i64,
    updated_at: i64,
    completed_at: Option<i64>,
    assignee: Option<String>,
    run_config_json: Option<String>,
    job_run_hooks_json: Option<String>,
    repository_id: Option<String>,
}

fn parse_json(text: Option<String>) -> Result<Option<Value>, StoreError> {
    text.map(|text| serde_json::from_str(&text).map_err(StoreError::corrupt))
        .transpose()
}

impl TryFrom<PlanRow> for Plan {
    type Error = StoreError;

    fn try_from(row: PlanRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            title: row.title,
            description: row.description,
            status: row.status.parse().map_err(StoreError::corrupt)?,
            author: row.author,
            category: row.category,
            summary: row.summary,
            created_at: UnixMillis(row.created_at),
            updated_at: UnixMillis(row.updated_at),
            completed_at: row.completed_at.map(UnixMillis),
            assignee: row.assignee,
            run_config: parse_json(row.run_config_json)?,
            job_run_hooks: parse_json(row.job_run_hooks_json)?,
            repository_id: row.repository_id,
        })
    }
}

impl Store {
    pub async fn create_plan(&self, new: NewPlan) -> Result<Plan, StoreError> {
        let id = new.id.unwrap_or_else(PlanId::new_v7).to_string();
        let now = UnixMillis::now().0;
        let status = WorkStatus::Pending.as_str();
        let run_config = new.run_config.map(|v| v.to_string());
        let job_run_hooks = new.job_run_hooks.map(|v| v.to_string());
        let row = sqlx::query_as!(
            PlanRow,
            r#"INSERT INTO plans (id, title, description, status, author, category, created_at,
                                  updated_at, assignee, run_config_json, job_run_hooks_json,
                                  repository_id)
               VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8, ?9, ?10, ?11)
               RETURNING id AS "id!", title AS "title!", description, status AS "status!",
                         author AS "author!", category AS "category!", summary,
                         created_at AS "created_at!", updated_at AS "updated_at!", completed_at,
                         assignee, run_config_json AS "run_config_json?", job_run_hooks_json AS "job_run_hooks_json?", repository_id"#,
            id,
            new.title,
            new.description,
            status,
            new.author,
            new.category,
            now,
            new.assignee,
            run_config,
            job_run_hooks,
            new.repository_id,
        )
        .fetch_one(&self.pool)
        .await?;
        self.wake_search();
        row.try_into()
    }

    pub async fn get_plan(&self, id: PlanId) -> Result<Option<Plan>, StoreError> {
        let id = id.to_string();
        sqlx::query_as!(
            PlanRow,
            "SELECT id, title, description, status, author, category, summary,
                    created_at, updated_at, completed_at, assignee, run_config_json,
                    job_run_hooks_json, repository_id
             FROM plans WHERE id = ?1",
            id,
        )
        .fetch_optional(&self.pool)
        .await?
        .map(Plan::try_from)
        .transpose()
    }

    /// Every plan, newest first.
    pub async fn list_plans(&self) -> Result<Vec<Plan>, StoreError> {
        sqlx::query_as!(
            PlanRow,
            "SELECT id, title, description, status, author, category, summary,
                    created_at, updated_at, completed_at, assignee, run_config_json,
                    job_run_hooks_json, repository_id
             FROM plans ORDER BY created_at DESC, id DESC",
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(Plan::try_from)
        .collect()
    }

    /// Apply a patch. A plan is refused `COMPLETED` (an [`StoreError::Invalid`]) while any of its
    /// tasks is unresolved: BLOCKED, IN_PROGRESS, PENDING or QUEUED. The check and the write are
    /// one statement, so a task cannot slip in between them.
    pub async fn update_plan(&self, id: PlanId, patch: PlanPatch) -> Result<Plan, StoreError> {
        let id = id.to_string();
        let now = UnixMillis::now().0;
        let status = patch.status.map(WorkStatus::as_str);
        let text_changed =
            patch.title.is_some() || !patch.description.is_keep() || !patch.summary.is_keep();
        let (set_description, description) = patch.description.into_parts();
        let (set_summary, summary) = patch.summary.into_parts();
        let (set_assignee, assignee) = patch.assignee.into_parts();
        let (set_run_config, run_config) = patch.run_config.into_parts();
        let run_config = run_config.map(|v| v.to_string());
        let (set_hooks, hooks) = patch.job_run_hooks.into_parts();
        let hooks = hooks.map(|v| v.to_string());
        let (set_repository, repository) = patch.repository_id.into_parts();
        let row = sqlx::query_as!(
            PlanRow,
            r#"UPDATE plans SET
                   title = coalesce(?2, title),
                   description = CASE WHEN ?3 THEN ?4 ELSE description END,
                   status = coalesce(?5, status),
                   summary = CASE WHEN ?6 THEN ?7 ELSE summary END,
                   assignee = CASE WHEN ?9 THEN ?10 ELSE assignee END,
                   run_config_json = CASE WHEN ?11 THEN ?12 ELSE run_config_json END,
                   job_run_hooks_json = CASE WHEN ?13 THEN ?14 ELSE job_run_hooks_json END,
                   repository_id = CASE WHEN ?15 THEN ?16 ELSE repository_id END,
                   updated_at = ?8,
                   completed_at = CASE
                       WHEN ?5 = 'COMPLETED' THEN coalesce(completed_at, ?8)
                       WHEN ?5 IS NOT NULL THEN NULL
                       ELSE completed_at END
               WHERE id = ?1
                 AND NOT (coalesce(?5, '') = 'COMPLETED' AND EXISTS (
                     SELECT 1 FROM tasks
                     WHERE plan_id = ?1
                       AND status IN ('BLOCKED', 'IN_PROGRESS', 'PENDING', 'QUEUED')))
               RETURNING id AS "id!", title AS "title!", description, status AS "status!",
                         author AS "author!", category AS "category!", summary,
                         created_at AS "created_at!", updated_at AS "updated_at!", completed_at,
                         assignee, run_config_json AS "run_config_json?", job_run_hooks_json AS "job_run_hooks_json?", repository_id"#,
            id,
            patch.title,
            set_description,
            description,
            status,
            set_summary,
            summary,
            now,
            set_assignee,
            assignee,
            set_run_config,
            run_config,
            set_hooks,
            hooks,
            set_repository,
            repository,
        )
        .fetch_optional(&self.pool)
        .await?;
        match row {
            Some(row) => {
                if text_changed {
                    self.wake_search();
                }
                row.try_into()
            }
            None => {
                // Not updated: either there is no such plan, or the guard refused it.
                let unresolved = sqlx::query_scalar!(
                    r#"SELECT count(*) AS "n!: i64" FROM tasks
                       WHERE plan_id = ?1
                         AND status IN ('BLOCKED', 'IN_PROGRESS', 'PENDING', 'QUEUED')"#,
                    id,
                )
                .fetch_one(&self.pool)
                .await?;
                if self.get_plan_exists(&id).await? {
                    Err(StoreError::Invalid(format!(
                        "a plan cannot be COMPLETED while {unresolved} of its tasks are unresolved \
                         (BLOCKED, IN_PROGRESS, PENDING or QUEUED)"
                    )))
                } else {
                    Err(StoreError::NotFound("plan"))
                }
            }
        }
    }

    async fn get_plan_exists(&self, id: &str) -> Result<bool, StoreError> {
        Ok(sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!: i64" FROM plans WHERE id = ?1"#,
            id
        )
        .fetch_one(&self.pool)
        .await?
            > 0)
    }

    /// Delete a plan; its tasks, runs, sessions, output and messages go with it.
    pub async fn delete_plan(&self, id: PlanId) -> Result<(), StoreError> {
        let id = id.to_string();
        let done = sqlx::query!("DELETE FROM plans WHERE id = ?1", id)
            .execute(&self.pool)
            .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound("plan"));
        }
        self.wake_search();
        Ok(())
    }
}
