//! The `plan_messages` table.

use ot_api::domain::{
    MessageId, MessageKind, MessageStatus, PlanId, PlanMessage, RunId, TaskId, UnixMillis,
};

use crate::tasks::ensure_task_in_plan;
use crate::{Store, StoreError};

/// A `plan_messages` row as SQLite returns it, before the domain types check it.
struct MessageRow {
    id: String,
    plan_id: String,
    kind: String,
    body: String,
    status: String,
    delivered_to_run_id: Option<String>,
    delivered_to_task_id: Option<String>,
    created_at: i64,
    delivered_at: Option<i64>,
}

impl TryFrom<MessageRow> for PlanMessage {
    type Error = StoreError;

    fn try_from(row: MessageRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            plan_id: row.plan_id.parse().map_err(StoreError::corrupt)?,
            kind: row.kind.parse().map_err(StoreError::corrupt)?,
            body: row.body,
            status: row.status.parse().map_err(StoreError::corrupt)?,
            delivered_to_run_id: row
                .delivered_to_run_id
                .map(|id| id.parse().map_err(StoreError::corrupt))
                .transpose()?,
            delivered_to_task_id: row
                .delivered_to_task_id
                .map(|id| id.parse().map_err(StoreError::corrupt))
                .transpose()?,
            created_at: UnixMillis(row.created_at),
            delivered_at: row.delivered_at.map(UnixMillis),
        })
    }
}

impl Store {
    /// Leave a pending message for the plan.
    pub async fn post_message(
        &self,
        plan_id: PlanId,
        kind: MessageKind,
        body: &str,
    ) -> Result<PlanMessage, StoreError> {
        let id = MessageId::new_v7().to_string();
        let plan_id = plan_id.to_string();
        let kind = kind.as_str();
        let now = UnixMillis::now().0;
        let row = sqlx::query_as!(
            MessageRow,
            r#"INSERT INTO plan_messages (id, plan_id, kind, body, created_at)
               VALUES (?1, ?2, ?3, ?4, ?5)
               RETURNING id AS "id!", plan_id AS "plan_id!", kind AS "kind!", body AS "body!",
                         status AS "status!", delivered_to_run_id, delivered_to_task_id,
                         created_at AS "created_at!", delivered_at"#,
            id,
            plan_id,
            kind,
            body,
            now,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(|err| StoreError::or_missing(err, "plan"))?;
        row.try_into()
    }

    /// A plan's messages, oldest first, without delivering any: all of them, or only those with
    /// `status`. A plan that does not exist has none.
    pub async fn list_messages(
        &self,
        plan_id: PlanId,
        status: Option<MessageStatus>,
    ) -> Result<Vec<PlanMessage>, StoreError> {
        let plan_id = plan_id.to_string();
        let status = status.map(MessageStatus::as_str);
        sqlx::query_as!(
            MessageRow,
            "SELECT id, plan_id, kind, body, status, delivered_to_run_id, delivered_to_task_id,
                    created_at, delivered_at
             FROM plan_messages
             WHERE plan_id = ?1 AND (?2 IS NULL OR status = ?2)
             ORDER BY created_at, rowid",
            plan_id,
            status,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(PlanMessage::try_from)
        .collect()
    }

    /// Deliver every pending message of the plan to `run_id` / `task_id` and return them, steers
    /// before queues, oldest first.
    ///
    /// The delivery is one `UPDATE ... WHERE status = 'PENDING' RETURNING`: SQLite runs writes one
    /// at a time, so a second claim, racing the first, finds nothing pending and gets nothing.
    pub async fn claim_messages(
        &self,
        plan_id: PlanId,
        run_id: Option<RunId>,
        task_id: Option<TaskId>,
    ) -> Result<Vec<PlanMessage>, StoreError> {
        let plan_id = plan_id.to_string();
        let run_id = run_id.map(|id| id.to_string());
        let task_id = task_id.map(|id| id.to_string());
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        if let Some(task_id) = &task_id {
            ensure_task_in_plan(&mut tx, &plan_id, task_id).await?;
        }
        if let Some(run_id) = &run_id {
            let found = sqlx::query_scalar!(
                r#"SELECT count(*) AS "n!: i64" FROM plan_runs WHERE id = ?1 AND plan_id = ?2"#,
                run_id,
                plan_id,
            )
            .fetch_one(&mut *tx)
            .await?;
            if found == 0 {
                return Err(StoreError::NotFound("run"));
            }
        }
        let rows = sqlx::query!(
            r#"UPDATE plan_messages
               SET status = 'DELIVERED', delivered_at = ?2, delivered_to_run_id = ?3,
                   delivered_to_task_id = ?4
               WHERE plan_id = ?1 AND status = 'PENDING'
               RETURNING id AS "id!", plan_id AS "plan_id!", kind AS "kind!", body AS "body!",
                         status AS "status!", delivered_to_run_id AS "delivered_to_run_id?",
                         delivered_to_task_id AS "delivered_to_task_id?",
                         created_at AS "created_at!", delivered_at AS "delivered_at?",
                         rowid AS "seq!: i64""#,
            plan_id,
            now,
            run_id,
            task_id,
        )
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        // RETURNING has no order; sort here. `rowid` is insertion order, the tie-break for
        // messages posted in the same millisecond.
        let mut rows: Vec<_> = rows
            .into_iter()
            .map(|row| {
                let key = (
                    i64::from(row.kind != MessageKind::Steer.as_str()),
                    row.created_at,
                    row.seq,
                );
                let message = MessageRow {
                    id: row.id,
                    plan_id: row.plan_id,
                    kind: row.kind,
                    body: row.body,
                    status: row.status,
                    delivered_to_run_id: row.delivered_to_run_id,
                    delivered_to_task_id: row.delivered_to_task_id,
                    created_at: row.created_at,
                    delivered_at: row.delivered_at,
                };
                (key, message)
            })
            .collect();
        rows.sort_by_key(|(key, _)| *key);
        rows.into_iter()
            .map(|(_, row)| PlanMessage::try_from(row))
            .collect()
    }
}
