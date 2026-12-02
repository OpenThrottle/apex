//! The `work_sessions` table.

use ot_api::domain::{AgentAccountIdentity, PlanId, SessionId, TaskId, UnixMillis, WorkSession};
use sqlx::SqliteConnection;

use crate::agent_accounts::{AccountCache, upsert_agent_account_in};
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
    agent_account_id: Option<String>,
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
            // Filled in by `sessions_in`, which looks the account up.
            agent_account: None,
        })
    }
}

/// Session rows as sessions, each with its billed account looked up (once per account).
async fn sessions_in(
    conn: &mut SqliteConnection,
    rows: Vec<SessionRow>,
) -> Result<Vec<WorkSession>, StoreError> {
    let mut accounts = AccountCache::default();
    let mut sessions = Vec::with_capacity(rows.len());
    for row in rows {
        let account_id = row.agent_account_id.clone();
        let mut session = WorkSession::try_from(row)?;
        if let Some(id) = account_id {
            session.agent_account = accounts.get(conn, &id).await?;
        }
        sessions.push(session);
    }
    Ok(sessions)
}

async fn get_session_in(
    conn: &mut SqliteConnection,
    id: &str,
) -> Result<Option<WorkSession>, StoreError> {
    let rows = sqlx::query_as!(
        SessionRow,
        "SELECT id, plan_id, task_id, model, started_at, ended_at, agent_account_id
         FROM work_sessions WHERE id = ?1",
        id,
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(sessions_in(conn, rows).await?.pop())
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
        self.begin_task_session_with_account(plan_id, task_id, model, None)
            .await
    }

    /// [`Store::begin_task_session`], stamping the session with the account it bills: `account` is
    /// upserted into `agent_accounts` in the same transaction. `None` leaves it unattributed.
    pub async fn begin_task_session_with_account(
        &self,
        plan_id: PlanId,
        task_id: TaskId,
        model: Option<&str>,
        account: Option<&AgentAccountIdentity>,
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
        let account_id = match account {
            Some(identity) => Some(
                upsert_agent_account_in(&mut tx, identity)
                    .await?
                    .id
                    .to_string(),
            ),
            None => None,
        };
        sqlx::query!(
            "INSERT INTO work_sessions (id, plan_id, task_id, model, started_at, agent_account_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            id,
            plan_id,
            task_id,
            model,
            now,
            account_id,
        )
        .execute(&mut *tx)
        .await?;
        let session = get_session_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("session"))?;
        tx.commit().await?;
        Ok(session)
    }

    /// Stamp a session that began unattributed with the account it bills, once the probe answers:
    /// `account` is upserted into `agent_accounts` and the session points at it, in one
    /// transaction. An ended session is stamped too; one that already has an account keeps it.
    pub async fn attach_session_account(
        &self,
        id: SessionId,
        account: &AgentAccountIdentity,
    ) -> Result<WorkSession, StoreError> {
        let id = id.to_string();
        let mut tx = self.begin().await?;
        let session = get_session_in(&mut tx, &id)
            .await?
            .ok_or(StoreError::NotFound("session"))?;
        if session.agent_account.is_some() {
            return Ok(session);
        }
        let account_id = upsert_agent_account_in(&mut tx, account)
            .await?
            .id
            .to_string();
        sqlx::query!(
            "UPDATE work_sessions SET agent_account_id = ?2
             WHERE id = ?1 AND agent_account_id IS NULL",
            id,
            account_id,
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

    /// Record the model a session ran on, when none was declared as it began. One that has a
    /// model keeps it.
    pub async fn set_session_model(&self, id: SessionId, model: &str) -> Result<(), StoreError> {
        let id = id.to_string();
        sqlx::query!(
            "UPDATE work_sessions SET model = ?2 WHERE id = ?1 AND model IS NULL",
            id,
            model,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// A plan's sessions, oldest first.
    pub async fn list_sessions(&self, plan_id: PlanId) -> Result<Vec<WorkSession>, StoreError> {
        let plan_id = plan_id.to_string();
        let rows = sqlx::query_as!(
            SessionRow,
            "SELECT id, plan_id, task_id, model, started_at, ended_at, agent_account_id
             FROM work_sessions WHERE plan_id = ?1 ORDER BY started_at, id",
            plan_id,
        )
        .fetch_all(&self.pool)
        .await?;
        let mut conn = self.pool.acquire().await?;
        sessions_in(&mut conn, rows).await
    }
}
