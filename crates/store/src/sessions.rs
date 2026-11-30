//! The `work_sessions` table.

use ot_api::domain::{PlanId, SessionId, TaskId, UnixMillis, WorkSession};
use sqlx::SqliteConnection;

use crate::tasks::ensure_task_in_plan;
use crate::{Store, StoreError};

/// A `work_sessions` row as SQLite returns it, before the domain types check it.
struct SessionRow {
    id: String,
    plan_id: String,
    task_id: String,
    model: Option<String>,
    started_at: i64,
    ended_at: Option<i64>,
}

impl TryFrom<SessionRow> for WorkSession {
    type Error = StoreError;

    fn try_from(row: SessionRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            plan_id: row.plan_id.parse().map_err(StoreError::corrupt)?,
            task_id: row.task_id.parse().map_err(StoreError::corrupt)?,
            model: row.model,
            started_at: UnixMillis(row.started_at),
            ended_at: row.ended_at.map(UnixMillis),
        })
    }
}

async fn get_session_in(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<Option<WorkSession>, StoreError> {
    sqlx::query_as!(
        SessionRow,
        "SELECT id, plan_id, task_id, model, started_at, ended_at
         FROM work_sessions WHERE id = ?1",
        id,
    )
    .fetch_optional(conn)
    .await?
    .map(WorkSession::try_from)
    .transpose()
}

impl Store {
    /// Begin work on a task: end the plan's open session, if any, and open a new one, in one
    /// transaction. The task must belong to the plan.
    pub async fn begin_task_session(
        &self,
        plan_id: PlanId,
        task_id: TaskId,
        model: Option<&str>,
    ) -> Result<WorkSession, StoreError> {
        let id = SessionId::new_v7().to_string();
        let (plan_id, task_id) = (plan_id.to_string(), task_id.to_string());
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        ensure_task_in_plan(&mut tx, &plan_id, &task_id).await?;
        sqlx::query!(
            "UPDATE work_sessions SET ended_at = ?2 WHERE plan_id = ?1 AND ended_at IS NULL",
            plan_id,
            now,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "INSERT INTO work_sessions (id, plan_id, task_id, model, started_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            id,
            plan_id,
            task_id,
            model,
            now,
        )
        .execute(&mut *tx)
        .await?;
        let session = get_session_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("session"))?;
        tx.commit().await?;
        Ok(session)
    }

    /// End a session. One that already ended keeps its end time.
    pub async fn end_session(&self, id: SessionId) -> Result<WorkSession, StoreError> {
        let id = id.to_string();
        let now = UnixMillis::now().0;
        sqlx::query!(
            "UPDATE work_sessions SET ended_at = ?2 WHERE id = ?1 AND ended_at IS NULL",
            id,
            now,
        )
        .execute(&self.pool)
        .await?;
        let mut conn = self.pool.acquire().await?;
        get_session_in(&mut conn, &id)
            .await?
            .ok_or(StoreError::NotFound("session"))
    }

    /// A plan's sessions, oldest first.
    pub async fn list_sessions(&self, plan_id: PlanId) -> Result<Vec<WorkSession>, StoreError> {
        let plan_id = plan_id.to_string();
        sqlx::query_as!(
            SessionRow,
            "SELECT id, plan_id, task_id, model, started_at, ended_at
             FROM work_sessions WHERE plan_id = ?1 ORDER BY started_at, id",
            plan_id,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(WorkSession::try_from)
        .collect()
    }
}
