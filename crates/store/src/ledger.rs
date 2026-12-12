//! The work ledger: `work_artifacts`, `work_artifact_subjects` and the harvest cursors.

use ot_api::domain::{
    ArtifactId, ArtifactKind, NewArtifact, PlanId, PlanRun, RepositoryId, RunId, TaskId,
    UnixMillis, WorkArtifact, normalize_path,
};
use sqlx::SqliteConnection;

use crate::repositories::resolve_checkout_in;
use crate::{Store, StoreError};

/// One artifact-and-subject row as SQLite returns it, before the domain types check it.
struct ArtifactRow {
    id: String,
    kind: String,
    repository_id: String,
    external_key: String,
    sha: Option<String>,
    pr_number: Option<i64>,
    path: Option<String>,
    plan_id: String,
    task_id: Option<String>,
    run_id: Option<String>,
    created_at: i64,
}

impl TryFrom<ArtifactRow> for WorkArtifact {
    type Error = StoreError;

    fn try_from(row: ArtifactRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            kind: row.kind.parse().map_err(StoreError::corrupt)?,
            repository_id: row.repository_id.parse().map_err(StoreError::corrupt)?,
            external_key: row.external_key,
            sha: row.sha,
            pr_number: row.pr_number,
            path: row.path,
            plan_id: row.plan_id.parse().map_err(StoreError::corrupt)?,
            task_id: row
                .task_id
                .map(|id| id.parse().map_err(StoreError::corrupt))
                .transpose()?,
            run_id: row
                .run_id
                .map(|id| id.parse().map_err(StoreError::corrupt))
                .transpose()?,
            created_at: UnixMillis(row.created_at),
        })
    }
}

/// Record `new` on a connection: the artifact (a no-op when the same commit or pull request is
/// already recorded in that repository, except that it learns its run if it had none) and its
/// subject (likewise). Returns the artifact as seen from that subject.
async fn record_artifact_in(
    conn: &mut SqliteConnection,
    new: &NewArtifact,
) -> Result<WorkArtifact, StoreError> {
    let key = new.external_key().map_err(StoreError::Invalid)?;
    let plan_id = new.plan_id.to_string();
    let task_id = new.task_id.map(|id| id.to_string());
    let repository_id = new.repository_id.to_string();
    let run_id = new.run_id.map(|id| id.to_string());
    let kind = new.kind.as_str();

    if sqlx::query!("SELECT id FROM plans WHERE id = ?1", plan_id)
        .fetch_optional(&mut *conn)
        .await?
        .is_none()
    {
        return Err(StoreError::NotFound("plan"));
    }
    if let Some(task_id) = &task_id {
        let task = sqlx::query!("SELECT plan_id FROM tasks WHERE id = ?1", task_id)
            .fetch_optional(&mut *conn)
            .await?
            .ok_or(StoreError::NotFound("task"))?;
        if task.plan_id != plan_id {
            return Err(StoreError::Invalid(
                "the task belongs to another plan".to_owned(),
            ));
        }
    }
    if sqlx::query!("SELECT id FROM repositories WHERE id = ?1", repository_id)
        .fetch_optional(&mut *conn)
        .await?
        .is_none()
    {
        return Err(StoreError::NotFound("repository"));
    }
    if let Some(run_id) = &run_id {
        let run = sqlx::query!("SELECT plan_id FROM plan_runs WHERE id = ?1", run_id)
            .fetch_optional(&mut *conn)
            .await?
            .ok_or(StoreError::NotFound("run"))?;
        if run.plan_id != plan_id {
            return Err(StoreError::Invalid(
                "the run belongs to another plan".to_owned(),
            ));
        }
    }

    let id = ArtifactId::new_v7().to_string();
    let now = UnixMillis::now().0;
    sqlx::query!(
        "INSERT INTO work_artifacts
             (id, kind, repository_id, external_key, sha, pr_number, run_id, created_at, path)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT (kind, repository_id, external_key)
         DO UPDATE SET run_id = coalesce(run_id, excluded.run_id)",
        id,
        kind,
        repository_id,
        key,
        new.sha.as_deref().map(str::to_ascii_lowercase),
        new.pr_number,
        run_id,
        now,
        new.path,
    )
    .execute(&mut *conn)
    .await?;
    let artifact = sqlx::query!(
        "SELECT id FROM work_artifacts WHERE kind = ?1 AND repository_id = ?2 AND external_key = ?3",
        kind,
        repository_id,
        key,
    )
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query!(
        "INSERT OR IGNORE INTO work_artifact_subjects (artifact_id, plan_id, task_id, attached_at)
         VALUES (?1, ?2, ?3, ?4)",
        artifact.id,
        plan_id,
        task_id,
        now,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query_as!(
        ArtifactRow,
        r#"SELECT a.id AS "id!", a.kind AS "kind!", a.repository_id AS "repository_id!",
                  a.external_key AS "external_key!", a.sha AS "sha?", a.pr_number AS "pr_number?",
                  a.path AS "path?", s.plan_id AS "plan_id!", s.task_id AS "task_id?",
                  a.run_id AS "run_id?", a.created_at AS "created_at!"
           FROM work_artifacts a JOIN work_artifact_subjects s ON s.artifact_id = a.id
           WHERE a.id = ?1 AND s.plan_id = ?2 AND ifnull(s.task_id, '') = ifnull(?3, '')"#,
        artifact.id,
        plan_id,
        task_id,
    )
    .fetch_one(&mut *conn)
    .await?
    .try_into()
}

/// What a settled run shipped: its head commit and pull request, attached to its plan and to the
/// run. The repository is the one the run's checkout belongs to; without one nothing is recorded.
pub(crate) async fn record_run_artifacts_in(
    conn: &mut SqliteConnection,
    run: &PlanRun,
) -> Result<(), StoreError> {
    if run.head_sha.is_none() && run.pr_number.is_none() {
        return Ok(());
    }
    let mut repository_id = None;
    if let Some(checkout_id) = run.checkout_id {
        let id = checkout_id.to_string();
        repository_id = sqlx::query!(
            "SELECT repository_id FROM repository_checkouts WHERE id = ?1",
            id
        )
        .fetch_optional(&mut *conn)
        .await?
        .map(|row| row.repository_id);
    }
    if repository_id.is_none()
        && let Some(path) = run.checkout.as_deref().and_then(|p| normalize_path(p).ok())
    {
        repository_id = resolve_checkout_in(conn, &path)
            .await?
            .map(|found| found.repository_id.to_string());
    }
    let Some(repository_id) = repository_id else {
        tracing::warn!(
            run_id = %run.id,
            "run settled without a registered repository; no artifacts recorded"
        );
        return Ok(());
    };
    let repository_id: RepositoryId = repository_id.parse().map_err(StoreError::corrupt)?;
    let base = NewArtifact {
        plan_id: run.plan_id,
        task_id: None,
        run_id: Some(run.id),
        kind: ArtifactKind::GitCommit,
        repository_id,
        sha: None,
        pr_number: None,
        path: None,
    };
    if let Some(sha) = &run.head_sha {
        let commit = NewArtifact {
            sha: Some(sha.clone()),
            ..base.clone()
        };
        // A head that is not a full sha (a branch name, an abbreviation) is not recorded.
        match record_artifact_in(conn, &commit).await {
            Ok(_) => {}
            Err(StoreError::Invalid(why)) => {
                tracing::warn!(run_id = %run.id, %why, "run head is not recordable");
            }
            Err(err) => return Err(err),
        }
    }
    if let Some(number) = run.pr_number {
        let pr = NewArtifact {
            kind: ArtifactKind::PullRequest,
            pr_number: Some(number),
            ..base
        };
        record_artifact_in(conn, &pr).await?;
    }
    Ok(())
}

impl Store {
    /// Record an artifact against a plan (and optionally one of its tasks, and a run of the
    /// plan). Idempotent on (kind, repository, sha, pull request number or screenshot path): recording it again
    /// adds nothing, except a run to an artifact that had none, and a new subject if the plan or
    /// task is a different one. Returns the artifact as seen from this subject.
    pub async fn record_artifact(&self, new: NewArtifact) -> Result<WorkArtifact, StoreError> {
        let mut tx = self.begin().await?;
        let artifact = record_artifact_in(&mut tx, &new).await?;
        tx.commit().await?;
        Ok(artifact)
    }

    /// A plan's artifacts, oldest first; one entry per (artifact, subject).
    pub async fn list_artifacts(&self, plan_id: PlanId) -> Result<Vec<WorkArtifact>, StoreError> {
        let plan_id = plan_id.to_string();
        sqlx::query_as!(
            ArtifactRow,
            r#"SELECT a.id AS "id!", a.kind AS "kind!", a.repository_id AS "repository_id!",
                      a.external_key AS "external_key!", a.sha AS "sha?",
                      a.pr_number AS "pr_number?", a.path AS "path?", s.plan_id AS "plan_id!",
                      s.task_id AS "task_id?", a.run_id AS "run_id?", a.created_at AS "created_at!"
               FROM work_artifacts a JOIN work_artifact_subjects s ON s.artifact_id = a.id
               WHERE s.plan_id = ?1
               ORDER BY a.created_at, a.id, s.task_id"#,
            plan_id,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(WorkArtifact::try_from)
        .collect()
    }

    /// A task's artifacts, oldest first.
    pub async fn list_task_artifacts(
        &self,
        task_id: TaskId,
    ) -> Result<Vec<WorkArtifact>, StoreError> {
        let task_id = task_id.to_string();
        sqlx::query_as!(
            ArtifactRow,
            r#"SELECT a.id AS "id!", a.kind AS "kind!", a.repository_id AS "repository_id!",
                      a.external_key AS "external_key!", a.sha AS "sha?",
                      a.pr_number AS "pr_number?", a.path AS "path?", s.plan_id AS "plan_id!",
                      s.task_id AS "task_id?", a.run_id AS "run_id?", a.created_at AS "created_at!"
               FROM work_artifacts a JOIN work_artifact_subjects s ON s.artifact_id = a.id
               WHERE s.task_id = ?1
               ORDER BY a.created_at, a.id"#,
            task_id,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(WorkArtifact::try_from)
        .collect()
    }

    /// A `screenshot` artifact, as seen from its first subject (its task), if it exists.
    pub async fn screenshot_artifact(
        &self,
        id: ArtifactId,
    ) -> Result<Option<WorkArtifact>, StoreError> {
        let id = id.to_string();
        sqlx::query_as!(
            ArtifactRow,
            r#"SELECT a.id AS "id!", a.kind AS "kind!", a.repository_id AS "repository_id!",
                      a.external_key AS "external_key!", a.sha AS "sha?",
                      a.pr_number AS "pr_number?", a.path AS "path?", s.plan_id AS "plan_id!",
                      s.task_id AS "task_id?", a.run_id AS "run_id?", a.created_at AS "created_at!"
               FROM work_artifacts a JOIN work_artifact_subjects s ON s.artifact_id = a.id
               WHERE a.id = ?1 AND a.kind = 'screenshot'
               ORDER BY s.attached_at
               LIMIT 1"#,
            id,
        )
        .fetch_optional(&self.pool)
        .await?
        .map(WorkArtifact::try_from)
        .transpose()
    }

    /// The settled run of `plan_id` that recorded pull request `number` in the repository, if any:
    /// the run a squash commit titled `(#number)` came from.
    pub async fn pull_request_run(
        &self,
        repository_id: RepositoryId,
        number: i64,
        plan_id: PlanId,
    ) -> Result<Option<RunId>, StoreError> {
        let repository_id = repository_id.to_string();
        let plan_id = plan_id.to_string();
        sqlx::query!(
            r#"SELECT a.run_id AS "run_id!"
               FROM work_artifacts a JOIN plan_runs r ON r.id = a.run_id
               WHERE a.kind = 'pull_request' AND a.repository_id = ?1 AND a.pr_number = ?2
                 AND r.plan_id = ?3 AND r.settled_at IS NOT NULL
               ORDER BY r.settled_at DESC
               LIMIT 1"#,
            repository_id,
            number,
            plan_id,
        )
        .fetch_optional(&self.pool)
        .await?
        .map(|row| row.run_id.parse().map_err(StoreError::corrupt))
        .transpose()
    }

    /// The last commit the footer harvest read in a repository, if it has run.
    pub async fn harvest_cursor(
        &self,
        repository_id: RepositoryId,
    ) -> Result<Option<String>, StoreError> {
        let repository_id = repository_id.to_string();
        Ok(sqlx::query!(
            "SELECT last_sha FROM ledger_harvest_cursors WHERE repository_id = ?1",
            repository_id,
        )
        .fetch_optional(&self.pool)
        .await?
        .map(|row| row.last_sha))
    }

    /// Move a repository's harvest cursor to `sha`.
    pub async fn set_harvest_cursor(
        &self,
        repository_id: RepositoryId,
        sha: &str,
    ) -> Result<(), StoreError> {
        let repository_id = repository_id.to_string();
        let now = UnixMillis::now().0;
        sqlx::query!(
            "INSERT INTO ledger_harvest_cursors (repository_id, last_sha, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT (repository_id) DO UPDATE SET
                 last_sha = excluded.last_sha, updated_at = excluded.updated_at",
            repository_id,
            sha,
            now,
        )
        .execute(&self.pool)
        .await
        .map_err(|err| StoreError::or_missing(err, "repository"))?;
        Ok(())
    }
}
