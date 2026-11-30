//! Activity across plans: the legs of `activity.byRange` and the pieces of `activity.last`.
//!
//! Each kind is its own query, newest first and capped at the depth the page needs. The legs are
//! then merged by time and cut to the page, so a row on the page is always among the newest
//! `offset + limit` rows of its own kind and capping a leg never drops one the page needs.

use ot_api::domain::{
    ACTIVITY_PAGE_MAX, Activity, ActivityCommit, ActivityOutput, ActivityPlan, ActivityRun,
    ActivitySession, ActivityTask, LastActivity, LastActivityKind, LastCommit, LastOutputChunk,
    LastTaskUpdate, PlanId, TaskId, UnixMillis,
};

use crate::{Store, StoreError};

/// The most rows read from any one leg, whatever the offset, so a huge offset cannot become an
/// unbounded scan. `total_count` stays exact past it; only the rows stop.
const FETCH_DEPTH_CAP: i64 = 2000;

/// A summary quotes at most this many characters of plan output.
const SUMMARY_PREVIEW: usize = 120;

/// `owner/repo` from a registered remote such as `https://github.com/owner/repo`, else the
/// repository's name.
fn repo_label(name: String, remote_url: Option<&str>) -> String {
    let slug = remote_url.and_then(|url| {
        let url = url.trim_end_matches('/');
        let url = url.strip_suffix(".git").unwrap_or(url);
        let mut parts = url.rsplit('/');
        let repo = parts.next().filter(|part| !part.is_empty())?;
        let owner = parts.next().filter(|part| !part.is_empty())?;
        Some(format!("{owner}/{repo}"))
    });
    slug.unwrap_or(name)
}

/// One row of any kind, for the merge.
enum Item {
    Commit(ActivityCommit),
    Output(ActivityOutput),
    Task(ActivityTask),
    Plan(ActivityPlan),
    Session(ActivitySession),
    Run(ActivityRun),
}

impl Item {
    fn at(&self) -> i64 {
        match self {
            Self::Commit(row) => row.created_at.0,
            Self::Output(row) => row.created_at.0,
            Self::Task(row) => row.updated_at.0,
            Self::Plan(row) => row.updated_at.0,
            Self::Session(row) => row.at().0,
            Self::Run(row) => row.at().0,
        }
    }
}

struct CommitRow {
    id: String,
    created_at: i64,
    sha: String,
    repository_id: String,
    repo_name: String,
    remote_url: Option<String>,
    plan_id: String,
    plan_title: String,
    task_id: Option<String>,
    task_title: Option<String>,
}

struct OutputRow {
    id: i64,
    created_at: i64,
    plan_id: String,
    plan_title: String,
    task_id: Option<String>,
    iteration: Option<i64>,
    content: String,
}

struct TaskRow {
    id: String,
    plan_id: String,
    plan_title: String,
    title: String,
    status: String,
    updated_at: i64,
}

struct PlanRow {
    id: String,
    title: String,
    status: String,
    updated_at: i64,
}

struct SessionRow {
    id: String,
    plan_id: String,
    plan_title: String,
    task_id: String,
    task_title: String,
    model: Option<String>,
    started_at: i64,
    ended_at: Option<i64>,
}

struct RunRow {
    id: String,
    plan_id: String,
    plan_title: String,
    driver: String,
    model: Option<String>,
    branch: Option<String>,
    status: String,
    created_at: i64,
    settled_at: Option<i64>,
}

impl Store {
    /// Everything that happened in `[start, end)`, newest first, one page of it. `limit` defaults
    /// to and is at most [`ACTIVITY_PAGE_MAX`]; `offset` defaults to 0.
    pub async fn activity_between(
        &self,
        start: UnixMillis,
        end: UnixMillis,
        limit: Option<i64>,
        offset: Option<i64>,
    ) -> Result<Activity, StoreError> {
        let limit = limit.map_or(ACTIVITY_PAGE_MAX, |limit| limit.clamp(1, ACTIVITY_PAGE_MAX));
        let offset = offset.unwrap_or(0).max(0);
        let depth = offset.saturating_add(limit).min(FETCH_DEPTH_CAP);
        let (start, end) = (start.0, end.0);

        let mut items: Vec<Item> = Vec::new();
        for row in self.commit_leg(start, end, depth).await? {
            items.push(Item::Commit(row.try_into()?));
        }
        for row in self.output_leg(start, end, depth).await? {
            items.push(Item::Output(row.try_into()?));
        }
        for row in self.task_leg(start, end, depth).await? {
            items.push(Item::Task(row.try_into()?));
        }
        for row in self.plan_leg(start, end, depth).await? {
            items.push(Item::Plan(row.try_into()?));
        }
        for row in self.session_leg(start, end, depth).await? {
            items.push(Item::Session(row.try_into()?));
        }
        for row in self.run_leg(start, end, depth).await? {
            items.push(Item::Run(row.try_into()?));
        }
        // Stable, so rows with the same time keep their leg order.
        items.sort_by_key(|item| std::cmp::Reverse(item.at()));

        let total_count = self.activity_count(start, end).await?;
        let skip = usize::try_from(offset).unwrap_or(usize::MAX);
        let take = usize::try_from(limit).unwrap_or(usize::MAX);
        let mut activity = Activity::default();
        let mut returned: i64 = 0;
        for item in items.into_iter().skip(skip).take(take) {
            returned += 1;
            match item {
                Item::Commit(row) => activity.commits.push(row),
                Item::Output(row) => activity.output_chunks.push(row),
                Item::Task(row) => activity.tasks_updated.push(row),
                Item::Plan(row) => activity.plans_updated.push(row),
                Item::Session(row) => activity.sessions.push(row),
                Item::Run(row) => activity.runs.push(row),
            }
        }
        activity.total_count = total_count;
        activity.has_next = offset.saturating_add(returned) < total_count;
        Ok(activity)
    }

    async fn commit_leg(
        &self,
        start: i64,
        end: i64,
        depth: i64,
    ) -> Result<Vec<CommitRow>, StoreError> {
        // One row per commit artifact, attributed to its most specific subject: a task one if
        // there is one, else the plan.
        Ok(sqlx::query_as!(
            CommitRow,
            r#"SELECT a.id AS "id!", a.created_at AS "created_at!", a.sha AS "sha!",
                      a.repository_id AS "repository_id!", r.name AS "repo_name!",
                      r.remote_url AS "remote_url?", s.plan_id AS "plan_id!",
                      p.title AS "plan_title!", s.task_id AS "task_id?", t.title AS "task_title?"
               FROM work_artifacts a
               JOIN work_artifact_subjects s ON s.rowid = (
                        SELECT s2.rowid FROM work_artifact_subjects s2
                        WHERE s2.artifact_id = a.id
                        ORDER BY s2.task_id IS NULL, s2.attached_at, s2.rowid
                        LIMIT 1)
               JOIN plans p ON p.id = s.plan_id
               JOIN repositories r ON r.id = a.repository_id
               LEFT JOIN tasks t ON t.id = s.task_id
               WHERE a.kind = 'git_commit' AND a.created_at >= ?1 AND a.created_at < ?2
               ORDER BY a.created_at DESC, a.id DESC
               LIMIT ?3"#,
            start,
            end,
            depth,
        )
        .fetch_all(&self.pool)
        .await?)
    }

    async fn output_leg(
        &self,
        start: i64,
        end: i64,
        depth: i64,
    ) -> Result<Vec<OutputRow>, StoreError> {
        Ok(sqlx::query_as!(
            OutputRow,
            r#"SELECT o.id AS "id!", o.created_at AS "created_at!", o.plan_id AS "plan_id!",
                      p.title AS "plan_title!", o.task_id AS "task_id?", o.iteration AS "iteration?",
                      o.content AS "content!"
               FROM plan_output o JOIN plans p ON p.id = o.plan_id
               WHERE o.created_at >= ?1 AND o.created_at < ?2
               ORDER BY o.created_at DESC, o.id DESC
               LIMIT ?3"#,
            start,
            end,
            depth,
        )
        .fetch_all(&self.pool)
        .await?)
    }

    async fn task_leg(&self, start: i64, end: i64, depth: i64) -> Result<Vec<TaskRow>, StoreError> {
        Ok(sqlx::query_as!(
            TaskRow,
            r#"SELECT t.id AS "id!", t.plan_id AS "plan_id!", p.title AS "plan_title!",
                      t.title AS "title!", t.status AS "status!", t.updated_at AS "updated_at!"
               FROM tasks t JOIN plans p ON p.id = t.plan_id
               WHERE t.updated_at >= ?1 AND t.updated_at < ?2
               ORDER BY t.updated_at DESC, t.id DESC
               LIMIT ?3"#,
            start,
            end,
            depth,
        )
        .fetch_all(&self.pool)
        .await?)
    }

    async fn plan_leg(&self, start: i64, end: i64, depth: i64) -> Result<Vec<PlanRow>, StoreError> {
        Ok(sqlx::query_as!(
            PlanRow,
            r#"SELECT id AS "id!", title AS "title!", status AS "status!",
                      updated_at AS "updated_at!"
               FROM plans
               WHERE updated_at >= ?1 AND updated_at < ?2
               ORDER BY updated_at DESC, id DESC
               LIMIT ?3"#,
            start,
            end,
            depth,
        )
        .fetch_all(&self.pool)
        .await?)
    }

    async fn session_leg(
        &self,
        start: i64,
        end: i64,
        depth: i64,
    ) -> Result<Vec<SessionRow>, StoreError> {
        // A session counts at its end, or its start while it is open.
        Ok(sqlx::query_as!(
            SessionRow,
            r#"SELECT w.id AS "id!", w.plan_id AS "plan_id!", p.title AS "plan_title!",
                      w.task_id AS "task_id!", t.title AS "task_title!", w.model AS "model?",
                      w.started_at AS "started_at!", w.ended_at AS "ended_at?"
               FROM work_sessions w
               JOIN plans p ON p.id = w.plan_id
               JOIN tasks t ON t.id = w.task_id
               WHERE coalesce(w.ended_at, w.started_at) >= ?1
                 AND coalesce(w.ended_at, w.started_at) < ?2
               ORDER BY coalesce(w.ended_at, w.started_at) DESC, w.id DESC
               LIMIT ?3"#,
            start,
            end,
            depth,
        )
        .fetch_all(&self.pool)
        .await?)
    }

    async fn run_leg(&self, start: i64, end: i64, depth: i64) -> Result<Vec<RunRow>, StoreError> {
        // A run counts at its settling, or its creation while it is open.
        Ok(sqlx::query_as!(
            RunRow,
            r#"SELECT r.id AS "id!", r.plan_id AS "plan_id!", p.title AS "plan_title!",
                      r.driver AS "driver!", r.model AS "model?", r.branch AS "branch?",
                      r.status AS "status!", r.created_at AS "created_at!",
                      r.settled_at AS "settled_at?"
               FROM plan_runs r JOIN plans p ON p.id = r.plan_id
               WHERE coalesce(r.settled_at, r.created_at) >= ?1
                 AND coalesce(r.settled_at, r.created_at) < ?2
               ORDER BY coalesce(r.settled_at, r.created_at) DESC, r.id DESC
               LIMIT ?3"#,
            start,
            end,
            depth,
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// How many rows of every kind fall in the window, the same rows the legs read.
    async fn activity_count(&self, start: i64, end: i64) -> Result<i64, StoreError> {
        let row = sqlx::query!(
            r#"SELECT
                 (SELECT count(*) FROM work_artifacts a
                   WHERE a.kind = 'git_commit' AND a.created_at >= ?1 AND a.created_at < ?2
                     AND EXISTS (SELECT 1 FROM work_artifact_subjects s WHERE s.artifact_id = a.id))
               + (SELECT count(*) FROM plan_output WHERE created_at >= ?1 AND created_at < ?2)
               + (SELECT count(*) FROM tasks WHERE updated_at >= ?1 AND updated_at < ?2)
               + (SELECT count(*) FROM plans WHERE updated_at >= ?1 AND updated_at < ?2)
               + (SELECT count(*) FROM work_sessions
                   WHERE coalesce(ended_at, started_at) >= ?1 AND coalesce(ended_at, started_at) < ?2)
               + (SELECT count(*) FROM plan_runs
                   WHERE coalesce(settled_at, created_at) >= ?1
                     AND coalesce(settled_at, created_at) < ?2)
               AS "total!: i64""#,
            start,
            end,
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(row.total)
    }

    /// The most recent commit, plan output chunk or task update of a plan, or, with `task_id`, of
    /// that task of the plan. A tie goes to the task update, then the output, then the commit
    /// (as in v1). `None` when the plan or task has no activity, or does not exist.
    pub async fn last_activity(
        &self,
        plan_id: PlanId,
        task_id: Option<TaskId>,
    ) -> Result<Option<LastActivity>, StoreError> {
        let plan = plan_id.to_string();
        let task = task_id.map(|id| id.to_string());
        let mut best: Option<LastActivity> = None;
        let mut offer = |candidate: LastActivity| {
            if best
                .as_ref()
                .is_none_or(|current| candidate.at >= current.at)
            {
                best = Some(candidate);
            }
        };

        let commit = sqlx::query!(
            r#"SELECT a.created_at AS "created_at!", a.sha AS "sha!", r.name AS "repo_name!",
                      r.remote_url AS "remote_url?"
               FROM work_artifacts a
               JOIN work_artifact_subjects s ON s.artifact_id = a.id
               JOIN repositories r ON r.id = a.repository_id
               WHERE a.kind = 'git_commit' AND s.plan_id = ?1 AND (?2 IS NULL OR s.task_id = ?2)
               ORDER BY a.created_at DESC, a.id DESC
               LIMIT 1"#,
            plan,
            task,
        )
        .fetch_optional(&self.pool)
        .await?;
        if let Some(row) = commit {
            let repo = repo_label(row.repo_name, row.remote_url.as_deref());
            let short = row.sha.get(..7).unwrap_or(&row.sha);
            offer(LastActivity {
                at: UnixMillis(row.created_at),
                kind: LastActivityKind::Commit,
                plan_id,
                task_id,
                summary: format!("Commit: {} ({repo}@{short})", row.sha),
                commit: Some(LastCommit {
                    message: None,
                    repo,
                    sha: row.sha,
                }),
                output_chunk: None,
                task_update: None,
            });
        }

        let output = sqlx::query!(
            r#"SELECT created_at AS "created_at!", content AS "content!", iteration,
                      task_id AS "task_id?"
               FROM plan_output
               WHERE plan_id = ?1 AND (?2 IS NULL OR task_id = ?2)
               ORDER BY created_at DESC, id DESC
               LIMIT 1"#,
            plan,
            task,
        )
        .fetch_optional(&self.pool)
        .await?;
        if let Some(row) = output {
            let mut preview: String = row.content.chars().take(SUMMARY_PREVIEW).collect();
            if row.content.chars().count() > SUMMARY_PREVIEW {
                preview.push('…');
            }
            offer(LastActivity {
                at: UnixMillis(row.created_at),
                kind: LastActivityKind::OutputChunk,
                plan_id,
                task_id,
                summary: format!("Plan output: {preview}"),
                commit: None,
                output_chunk: Some(LastOutputChunk {
                    content: row.content,
                    iteration: row.iteration,
                    task_id: row
                        .task_id
                        .map(|id| id.parse().map_err(StoreError::corrupt))
                        .transpose()?,
                }),
                task_update: None,
            });
        }

        let update = sqlx::query!(
            r#"SELECT id AS "id!", title AS "title!", status AS "status!",
                      updated_at AS "updated_at!"
               FROM tasks
               WHERE plan_id = ?1 AND (?2 IS NULL OR id = ?2)
               ORDER BY updated_at DESC, id DESC
               LIMIT 1"#,
            plan,
            task,
        )
        .fetch_optional(&self.pool)
        .await?;
        if let Some(row) = update {
            let status = row.status.parse().map_err(StoreError::corrupt)?;
            offer(LastActivity {
                at: UnixMillis(row.updated_at),
                kind: LastActivityKind::TaskUpdate,
                plan_id,
                task_id,
                summary: format!("Task \"{}\" updated to status {}", row.title, row.status),
                commit: None,
                output_chunk: None,
                task_update: Some(LastTaskUpdate {
                    status,
                    task_id: row.id.parse().map_err(StoreError::corrupt)?,
                    task_title: row.title,
                }),
            });
        }
        Ok(best)
    }
}

impl TryFrom<CommitRow> for ActivityCommit {
    type Error = StoreError;

    fn try_from(row: CommitRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            created_at: UnixMillis(row.created_at),
            plan_id: row.plan_id.parse().map_err(StoreError::corrupt)?,
            plan_title: row.plan_title,
            task_id: row
                .task_id
                .map(|id| id.parse().map_err(StoreError::corrupt))
                .transpose()?,
            task_title: row.task_title,
            repository_id: row.repository_id.parse().map_err(StoreError::corrupt)?,
            repo: repo_label(row.repo_name, row.remote_url.as_deref()),
            sha: row.sha,
            message: None,
        })
    }
}

impl TryFrom<OutputRow> for ActivityOutput {
    type Error = StoreError;

    fn try_from(row: OutputRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id,
            created_at: UnixMillis(row.created_at),
            plan_id: row.plan_id.parse().map_err(StoreError::corrupt)?,
            plan_title: row.plan_title,
            task_id: row
                .task_id
                .map(|id| id.parse().map_err(StoreError::corrupt))
                .transpose()?,
            iteration: row.iteration,
            content: row.content,
        })
    }
}

impl TryFrom<TaskRow> for ActivityTask {
    type Error = StoreError;

    fn try_from(row: TaskRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            plan_id: row.plan_id.parse().map_err(StoreError::corrupt)?,
            plan_title: row.plan_title,
            title: row.title,
            status: row.status.parse().map_err(StoreError::corrupt)?,
            updated_at: UnixMillis(row.updated_at),
        })
    }
}

impl TryFrom<PlanRow> for ActivityPlan {
    type Error = StoreError;

    fn try_from(row: PlanRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            title: row.title,
            status: row.status.parse().map_err(StoreError::corrupt)?,
            updated_at: UnixMillis(row.updated_at),
        })
    }
}

impl TryFrom<SessionRow> for ActivitySession {
    type Error = StoreError;

    fn try_from(row: SessionRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            plan_id: row.plan_id.parse().map_err(StoreError::corrupt)?,
            plan_title: row.plan_title,
            task_id: row.task_id.parse().map_err(StoreError::corrupt)?,
            task_title: row.task_title,
            model: row.model,
            started_at: UnixMillis(row.started_at),
            ended_at: row.ended_at.map(UnixMillis),
        })
    }
}

impl TryFrom<RunRow> for ActivityRun {
    type Error = StoreError;

    fn try_from(row: RunRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            plan_id: row.plan_id.parse().map_err(StoreError::corrupt)?,
            plan_title: row.plan_title,
            driver: row.driver,
            model: row.model,
            branch: row.branch,
            status: row.status.parse().map_err(StoreError::corrupt)?,
            created_at: UnixMillis(row.created_at),
            settled_at: row.settled_at.map(UnixMillis),
        })
    }
}
