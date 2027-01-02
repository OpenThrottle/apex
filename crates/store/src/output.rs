//! The `plan_output` table.

use ot_api::domain::{OutputChunk, PlanId, TaskId, UnixMillis};

use crate::tasks::ensure_task_in_plan;
use crate::{Store, StoreError};

/// A `plan_output` row as SQLite returns it, before the domain types check it.
struct ChunkRow {
    id: i64,
    plan_id: String,
    task_id: Option<String>,
    iteration: Option<i64>,
    content: String,
    created_at: i64,
}

impl TryFrom<ChunkRow> for OutputChunk {
    type Error = StoreError;

    fn try_from(row: ChunkRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id,
            plan_id: row.plan_id.parse().map_err(StoreError::corrupt)?,
            task_id: row
                .task_id
                .map(|id| id.parse().map_err(StoreError::corrupt))
                .transpose()?,
            iteration: row.iteration,
            content: row.content,
            created_at: UnixMillis(row.created_at),
        })
    }
}

impl Store {
    /// Append a chunk to a plan's output, without the secrets that threads have now. A task, when
    /// given, must belong to the plan.
    pub async fn append_output(
        &self,
        plan_id: PlanId,
        task_id: Option<TaskId>,
        iteration: Option<i64>,
        content: &str,
    ) -> Result<OutputChunk, StoreError> {
        let plan_id = plan_id.to_string();
        let task_id = task_id.map(|id| id.to_string());
        let now = UnixMillis::now().0;
        let content = self.secrets.text_of_any(content);
        let mut conn = self.pool.acquire().await?;
        if let Some(task_id) = &task_id {
            ensure_task_in_plan(&mut conn, &plan_id, task_id).await?;
        }
        let row = sqlx::query_as!(
            ChunkRow,
            r#"INSERT INTO plan_output (plan_id, task_id, iteration, content, created_at)
               VALUES (?1, ?2, ?3, ?4, ?5)
               RETURNING id AS "id!", plan_id AS "plan_id!", task_id, iteration,
                         content AS "content!", created_at AS "created_at!""#,
            plan_id,
            task_id,
            iteration,
            content,
            now,
        )
        .fetch_one(&mut *conn)
        .await
        .map_err(|err| StoreError::or_missing(err, "plan"))?;
        row.try_into()
    }

    /// Up to `limit` chunks with an id above `after`, oldest first, for the whole plan or one task.
    pub async fn list_output(
        &self,
        plan_id: PlanId,
        after: i64,
        task_id: Option<TaskId>,
        limit: i64,
    ) -> Result<Vec<OutputChunk>, StoreError> {
        let plan_id = plan_id.to_string();
        let task_id = task_id.map(|id| id.to_string());
        sqlx::query_as!(
            ChunkRow,
            "SELECT id, plan_id, task_id, iteration, content, created_at
             FROM plan_output
             WHERE plan_id = ?1 AND id > ?2 AND (?3 IS NULL OR task_id = ?3)
             ORDER BY id
             LIMIT ?4",
            plan_id,
            after,
            task_id,
            limit,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(OutputChunk::try_from)
        .collect()
    }

    /// Delete a plan's chunks: one by id, a task's, or (with neither filter) all of them. Filters
    /// combine with AND. Returns how many went.
    pub async fn delete_output(
        &self,
        plan_id: PlanId,
        chunk_id: Option<i64>,
        task_id: Option<TaskId>,
    ) -> Result<u64, StoreError> {
        let plan_id = plan_id.to_string();
        let task_id = task_id.map(|id| id.to_string());
        Ok(sqlx::query!(
            "DELETE FROM plan_output
             WHERE plan_id = ?1 AND (?2 IS NULL OR id = ?2) AND (?3 IS NULL OR task_id = ?3)",
            plan_id,
            chunk_id,
            task_id,
        )
        .execute(&self.pool)
        .await?
        .rows_affected())
    }
}
