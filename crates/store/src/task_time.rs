//! The inputs to a chain entry's length estimate (OT plan 01a2678b, decision 1): how long a task
//! takes in a repository, and how many tasks of a plan are still unresolved.

use std::collections::HashMap;

use ot_api::domain::{PlanId, RepositoryId};

use crate::{Store, StoreError};

/// Fewer completed runs than this and there is no median: the caller uses [`DEFAULT_TASK_MS`].
pub const MIN_TASK_TIME_RUNS: usize = 3;
/// Only this many of a repository's most recent completed runs count, so the median follows how
/// fast agents work now.
pub const MAX_TASK_TIME_RUNS: i64 = 50;
/// Wall time per task when a repository has too little history: 10 minutes.
pub const DEFAULT_TASK_MS: u64 = 10 * 60 * 1000;

impl Store {
    /// The median wall time per completed task over the repository's most recent
    /// [`MAX_TASK_TIME_RUNS`] `COMPLETED` runs that completed at least one task (run duration ÷
    /// tasks it completed). `None` below [`MIN_TASK_TIME_RUNS`] such runs.
    ///
    /// A run records no start of its own, so its duration is `created_at` to `settled_at` (time
    /// spent waiting for a slot counts). The tasks a run completed are the distinct tasks it made
    /// a commit for (`task_commits.run_id`); a task finished without a commit is not counted.
    pub async fn median_task_ms(
        &self,
        repository_id: RepositoryId,
    ) -> Result<Option<u64>, StoreError> {
        let repository_id = repository_id.to_string();
        let rows = sqlx::query!(
            r#"SELECT (r.settled_at - r.created_at) AS "ms!: i64",
                      count(DISTINCT c.task_id) AS "tasks!: i64"
               FROM plan_runs r
               JOIN plans p ON p.id = r.plan_id
               JOIN task_commits c ON c.run_id = r.id
               WHERE p.repository_id = ?1 AND r.status = 'COMPLETED'
               GROUP BY r.id
               ORDER BY r.settled_at DESC, r.id DESC
               LIMIT ?2"#,
            repository_id,
            MAX_TASK_TIME_RUNS,
        )
        .fetch_all(&self.pool)
        .await?;
        let mut per_task: Vec<f64> = rows
            .iter()
            .filter(|row| row.tasks > 0)
            .map(|row| row.ms.max(0) as f64 / row.tasks as f64)
            .collect();
        if per_task.len() < MIN_TASK_TIME_RUNS {
            return Ok(None);
        }
        per_task.sort_by(f64::total_cmp);
        let mid = per_task.len() / 2;
        let median = if per_task.len() % 2 == 1 {
            per_task[mid]
        } else {
            (per_task[mid - 1] + per_task[mid]) / 2.0
        };
        Ok(Some(median.round() as u64))
    }

    /// For each plan, how many tasks are not `COMPLETED`, `CANCELED`, `SKIPPED` or `PROMOTED`.
    /// Every requested plan has an entry, 0 included.
    pub async fn unresolved_task_counts(
        &self,
        plan_ids: &[PlanId],
    ) -> Result<HashMap<PlanId, u32>, StoreError> {
        let mut counts: HashMap<PlanId, u32> = plan_ids.iter().map(|id| (*id, 0)).collect();
        if plan_ids.is_empty() {
            return Ok(counts);
        }
        let ids: Vec<String> = plan_ids.iter().map(ToString::to_string).collect();
        let ids = serde_json::to_string(&ids)
            .map_err(|err| StoreError::Invalid(format!("plan ids: {err}")))?;
        let rows = sqlx::query!(
            r#"SELECT plan_id AS "plan_id!", count(*) AS "n!: i64"
               FROM tasks
               WHERE plan_id IN (SELECT value FROM json_each(?1))
                 AND status NOT IN ('COMPLETED', 'CANCELED', 'SKIPPED', 'PROMOTED')
               GROUP BY plan_id"#,
            ids,
        )
        .fetch_all(&self.pool)
        .await?;
        for row in rows {
            let id = row
                .plan_id
                .parse::<PlanId>()
                .map_err(|err| StoreError::Invalid(format!("plan id {}: {err}", row.plan_id)))?;
            counts.insert(id, u32::try_from(row.n).unwrap_or(u32::MAX));
        }
        Ok(counts)
    }
}
