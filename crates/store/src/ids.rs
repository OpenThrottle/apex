//! Finding plans and tasks by a full or partial id (`id.resolve`, plan e563d222).
//!
//! A full id is an exact `id = ?` lookup. A fragment is matched anywhere in the id with its dashes
//! removed, by scanning the table: fine at one user's scale, and no index can serve `instr`.

use ot_api::IdMatch;
use ot_api::domain::{IdQuery, PlanId, TaskId, WorkStatus};

use crate::{Store, StoreError};

struct PlanHit {
    id: String,
    title: String,
    status: String,
}

struct TaskHit {
    id: String,
    plan_id: String,
    plan_title: String,
    title: String,
    status: String,
}

fn parse_status(text: &str) -> Result<WorkStatus, StoreError> {
    text.parse().map_err(StoreError::corrupt)
}

impl Store {
    /// The plans, then the tasks, whose id matches `query`, each newest first by `updated_at`,
    /// at most `limit` in all. Every match says which characters of its hyphenated id matched.
    pub async fn resolve_ids(
        &self,
        query: &IdQuery,
        limit: u32,
    ) -> Result<Vec<IdMatch>, StoreError> {
        let limit = i64::from(limit);
        let plans = match query {
            IdQuery::Full(uuid) => {
                let id = uuid.hyphenated().to_string();
                sqlx::query_as!(
                    PlanHit,
                    r#"SELECT id, title, status FROM plans
                       WHERE id = ?1 ORDER BY updated_at DESC, id DESC LIMIT ?2"#,
                    id,
                    limit,
                )
                .fetch_all(&self.pool)
                .await?
            }
            IdQuery::Fragment(fragment) => {
                sqlx::query_as!(
                    PlanHit,
                    r#"SELECT id, title, status FROM plans
                       WHERE instr(replace(lower(id), '-', ''), ?1) > 0
                       ORDER BY updated_at DESC, id DESC LIMIT ?2"#,
                    fragment,
                    limit,
                )
                .fetch_all(&self.pool)
                .await?
            }
        };
        let mut matches = Vec::with_capacity(plans.len());
        for plan in plans {
            let id: PlanId = plan.id.parse().map_err(StoreError::corrupt)?;
            let Some(matched) = query.range_in(&id.as_uuid()) else {
                continue;
            };
            matches.push(IdMatch::Plan {
                id,
                title: plan.title,
                status: parse_status(&plan.status)?,
                matched,
            });
        }

        let room = limit.saturating_sub(i64::try_from(matches.len()).unwrap_or(i64::MAX));
        if room == 0 {
            return Ok(matches);
        }
        let tasks = match query {
            IdQuery::Full(uuid) => {
                let id = uuid.hyphenated().to_string();
                sqlx::query_as!(
                    TaskHit,
                    r#"SELECT t.id AS "id!", t.plan_id AS "plan_id!", p.title AS "plan_title!",
                              t.title AS "title!", t.status AS "status!"
                       FROM tasks t JOIN plans p ON p.id = t.plan_id
                       WHERE t.id = ?1 ORDER BY t.updated_at DESC, t.id DESC LIMIT ?2"#,
                    id,
                    room,
                )
                .fetch_all(&self.pool)
                .await?
            }
            IdQuery::Fragment(fragment) => {
                sqlx::query_as!(
                    TaskHit,
                    r#"SELECT t.id AS "id!", t.plan_id AS "plan_id!", p.title AS "plan_title!",
                              t.title AS "title!", t.status AS "status!"
                       FROM tasks t JOIN plans p ON p.id = t.plan_id
                       WHERE instr(replace(lower(t.id), '-', ''), ?1) > 0
                       ORDER BY t.updated_at DESC, t.id DESC LIMIT ?2"#,
                    fragment,
                    room,
                )
                .fetch_all(&self.pool)
                .await?
            }
        };
        for task in tasks {
            let id: TaskId = task.id.parse().map_err(StoreError::corrupt)?;
            let Some(matched) = query.range_in(&id.as_uuid()) else {
                continue;
            };
            matches.push(IdMatch::Task {
                id,
                plan_id: task.plan_id.parse().map_err(StoreError::corrupt)?,
                plan_title: task.plan_title,
                title: task.title,
                status: parse_status(&task.status)?,
                matched,
            });
        }
        Ok(matches)
    }
}
