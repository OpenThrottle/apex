//! The durable `events` table: replay for subscribers that were away, and pruning.

use ot_api::TaskStatusChanged;
use ot_api::domain::{PlanId, UnixMillis};

use crate::tasks::STATUS_CHANGED;
use crate::{Store, StoreError};

/// How long events are kept; `prune_events` drops older ones.
pub const EVENT_RETENTION_DAYS: u32 = 30;

const DAY_MILLIS: i64 = 24 * 60 * 60 * 1000;

/// An `events` row as SQLite returns it.
struct EventRow {
    id: i64,
    plan_id: String,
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
            plan_id: row.plan_id.parse().map_err(StoreError::corrupt)?,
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
            r#"SELECT id AS "id!", plan_id AS "plan_id!", task_id, payload AS "payload!",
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

    /// Delete events recorded before `cutoff`; returns how many went.
    pub async fn prune_events_before(&self, cutoff: UnixMillis) -> Result<u64, StoreError> {
        let cutoff = cutoff.0;
        Ok(sqlx::query!("DELETE FROM events WHERE at < ?1", cutoff)
            .execute(&self.pool)
            .await?
            .rows_affected())
    }
}
