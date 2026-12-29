//! Deleting what finished command runs left (plan 735b50a9, C13). The files are `otd`'s: it
//! deletes the logs no run here claims any more.

use std::collections::HashSet;

use ot_api::domain::{ScheduleRunId, UnixMillis};

use crate::events::record_change;
use crate::{Change, Store, StoreError};

impl Store {
    /// Delete the steps and questions of every command run that ended at or before `ended_by`, or
    /// whose schedule was deleted, and let go of its log. An open run is left alone, however old.
    /// Returns the runs it cleaned; each is cleaned once and cannot be resumed after.
    pub async fn clean_command_runs(
        &self,
        ended_by: UnixMillis,
        now: UnixMillis,
    ) -> Result<Vec<ScheduleRunId>, StoreError> {
        let mut tx = self.begin().await?;
        let cleaned = sqlx::query!(
            r#"UPDATE schedule_runs SET cleaned_at = ?2, log_path = NULL
               WHERE command IS NOT NULL AND cleaned_at IS NULL
                 AND status NOT IN ('QUEUED', 'RUNNING', 'WAITING')
                 AND (finished_at <= ?1
                      OR schedule_id IN (SELECT id FROM schedules WHERE deleted_at IS NOT NULL))
               RETURNING id AS "id!", schedule_id AS "schedule_id!""#,
            ended_by.0,
            now.0,
        )
        .fetch_all(&mut *tx)
        .await?;
        if cleaned.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<&str> = cleaned.iter().map(|run| run.id.as_str()).collect();
        let runs = serde_json::to_string(&ids).map_err(StoreError::corrupt)?;
        sqlx::query!(
            "DELETE FROM schedule_run_steps WHERE run_id IN (SELECT value FROM json_each(?1))",
            runs,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "DELETE FROM schedule_run_step_failures
             WHERE run_id IN (SELECT value FROM json_each(?1))",
            runs,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "DELETE FROM schedule_run_open_steps WHERE run_id IN (SELECT value FROM json_each(?1))",
            runs,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "DELETE FROM schedule_run_questions WHERE run_id IN (SELECT value FROM json_each(?1))",
            runs,
        )
        .execute(&mut *tx)
        .await?;
        let schedules: HashSet<&str> = cleaned.iter().map(|r| r.schedule_id.as_str()).collect();
        let mut changes = Vec::with_capacity(schedules.len());
        for schedule in schedules {
            let schedule = schedule.parse().map_err(StoreError::corrupt)?;
            changes.push(record_change(&mut tx, Change::ScheduleRunChanged(schedule), now).await?);
        }
        tx.commit().await?;
        self.publish_changes(changes);
        cleaned
            .iter()
            .map(|run| run.id.parse().map_err(StoreError::corrupt))
            .collect()
    }

    /// The runs whose log is still wanted.
    pub async fn command_runs_with_logs(&self) -> Result<HashSet<ScheduleRunId>, StoreError> {
        sqlx::query_scalar!(r#"SELECT id AS "id!" FROM schedule_runs WHERE log_path IS NOT NULL"#)
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(|id| id.parse().map_err(StoreError::corrupt))
            .collect()
    }
}
