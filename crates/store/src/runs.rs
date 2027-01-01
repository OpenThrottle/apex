//! The `plan_runs` table.

use ot_api::domain::normalize_path;
use ot_api::domain::{
    GateRecord, HiddenSkill, JobId, LoopId, NEEDS_REVIEW_TAG, PlanId, PlanRun, RepositoryId, RunId,
    RunSkill, RunStatus, TagDimension, TagSource, UnixMillis,
};
use sqlx::SqliteConnection;

use crate::agent_accounts::latest_session_account_in;
use crate::events::{Change, record_change};
use crate::ledger::record_run_artifacts_in;
use crate::repositories::resolve_checkout_in;
use crate::{Store, StoreError};

/// A `plan_runs` row as SQLite returns it, before the domain types check it.
struct RunRow {
    id: String,
    plan_id: String,
    driver: String,
    model: Option<String>,
    branch: Option<String>,
    checkout: Option<String>,
    checkout_id: Option<String>,
    status: String,
    attempts: i64,
    cancel_requested_at: Option<i64>,
    last_heartbeat_at: Option<i64>,
    created_at: i64,
    updated_at: i64,
    settled_at: Option<i64>,
    head_sha: Option<String>,
    pr_number: Option<i64>,
    settled_reason: Option<String>,
    job_id: Option<String>,
    pr_url: Option<String>,
    pr_merged_at: Option<i64>,
    base_branch: Option<String>,
    base_sha: Option<String>,
    recovered_at: Option<i64>,
    loop_id: Option<String>,
    gate: Option<String>,
}

impl TryFrom<RunRow> for PlanRun {
    type Error = StoreError;

    fn try_from(row: RunRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: row.id.parse().map_err(StoreError::corrupt)?,
            plan_id: row.plan_id.parse().map_err(StoreError::corrupt)?,
            driver: row.driver,
            model: row.model,
            branch: row.branch,
            checkout: row.checkout,
            checkout_id: row
                .checkout_id
                .map(|id| id.parse().map_err(StoreError::corrupt))
                .transpose()?,
            status: row.status.parse().map_err(StoreError::corrupt)?,
            attempts: row.attempts,
            cancel_requested_at: row.cancel_requested_at.map(UnixMillis),
            last_heartbeat_at: row.last_heartbeat_at.map(UnixMillis),
            created_at: UnixMillis(row.created_at),
            updated_at: UnixMillis(row.updated_at),
            settled_at: row.settled_at.map(UnixMillis),
            head_sha: row.head_sha,
            pr_number: row.pr_number,
            pr_url: row.pr_url,
            pr_merged_at: row.pr_merged_at.map(UnixMillis),
            base_branch: row.base_branch,
            base_sha: row.base_sha,
            recovered_at: row.recovered_at.map(UnixMillis),
            loop_id: row
                .loop_id
                .map(|id| id.parse().map_err(StoreError::corrupt))
                .transpose()?,
            settled_reason: row.settled_reason,
            job_id: row
                .job_id
                .map(|id| id.parse::<JobId>().map_err(StoreError::corrupt))
                .transpose()?,
            gate: row
                .gate
                .map(|json| serde_json::from_str::<GateRecord>(&json).map_err(StoreError::corrupt))
                .transpose()?,
            // Filled in by `with_sessions`.
            agent_account: None,
            session_models: Vec::new(),
        })
    }
}

/// What [`Store::settle_run_reporting`] did: the run as it now is, and whether the call changed it
/// (`false` for a run that was already settled and not recovered).
#[derive(Clone, Debug)]
pub struct RunSettle {
    pub run: PlanRun,
    pub changed: bool,
}

/// A run to insert. The caller picks the id so it can put it in the job's payload first.
#[derive(Clone, Debug)]
pub struct NewRun {
    pub id: RunId,
    pub plan_id: PlanId,
    pub driver: String,
    pub model: Option<String>,
    pub branch: Option<String>,
    /// `Queued` for a run a worker will pick up, `InProgress` for one that is already under way.
    pub status: RunStatus,
    pub job_id: Option<JobId>,
    /// The loop the run is an attempt of, written with the row so no reader ever sees an
    /// attempt without its loop. The loop must exist.
    pub loop_id: Option<LoopId>,
}

/// The models recorded by the task sessions of `plan_id` that began in `[from, until]` (`until`
/// open while the run is), each once, in order of first use.
async fn session_models_in(
    conn: &mut SqliteConnection,
    plan_id: &str,
    from: i64,
    until: Option<i64>,
) -> Result<Vec<String>, StoreError> {
    let rows = sqlx::query_scalar!(
        r#"SELECT model AS "model!"
           FROM work_sessions
           WHERE plan_id = ?1 AND started_at >= ?2 AND (?3 IS NULL OR started_at <= ?3)
             AND model IS NOT NULL AND trim(model) <> ''
           ORDER BY started_at, id"#,
        plan_id,
        from,
        until,
    )
    .fetch_all(conn)
    .await?;
    let mut models: Vec<String> = Vec::new();
    for model in rows {
        if !models.contains(&model) {
            models.push(model);
        }
    }
    Ok(models)
}

/// `run` with what its task sessions say about it: the account they billed and the models they
/// ran. Sessions carry both; a run row does not.
async fn with_sessions(
    conn: &mut SqliteConnection,
    mut run: PlanRun,
) -> Result<PlanRun, StoreError> {
    let plan_id = run.plan_id.to_string();
    let (from, until) = (run.created_at.0, run.settled_at.map(|at| at.0));
    run.agent_account = latest_session_account_in(conn, &plan_id, from, until).await?;
    run.session_models = session_models_in(conn, &plan_id, from, until).await?;
    Ok(run)
}

async fn get_run_in(conn: &mut SqliteConnection, id: &str) -> Result<Option<PlanRun>, StoreError> {
    let row = sqlx::query_as!(
        RunRow,
        "SELECT id, plan_id, driver, model, branch, checkout, checkout_id, status, attempts,
                cancel_requested_at, last_heartbeat_at, created_at, updated_at, settled_at,
                head_sha, pr_number, settled_reason, job_id, pr_url, pr_merged_at,
                base_branch, base_sha, recovered_at, loop_id, gate
         FROM plan_runs WHERE id = ?1",
        id,
    )
    .fetch_optional(&mut *conn)
    .await?;
    match row {
        Some(row) => Ok(Some(with_sessions(conn, PlanRun::try_from(row)?).await?)),
        None => Ok(None),
    }
}

async fn run_skills_in(
    conn: &mut SqliteConnection,
    id: RunId,
) -> Result<Vec<RunSkill>, StoreError> {
    let id_text = id.to_string();
    Ok(sqlx::query!(
        "SELECT skill_slug, source, skip_reason FROM run_skills WHERE run_id = ?1
         ORDER BY skill_slug",
        id_text,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| RunSkill {
        run_id: id,
        skill_slug: row.skill_slug,
        source: row.source,
        skip_reason: row.skip_reason,
    })
    .collect())
}

impl Store {
    /// Insert a run. Takes a connection so the caller can do it in the same transaction as the
    /// job that executes it.
    pub async fn create_run_in(
        &self,
        conn: &mut SqliteConnection,
        new: NewRun,
    ) -> Result<PlanRun, StoreError> {
        if new.status.is_settled() {
            return Err(StoreError::Invalid(
                "a run is created open; settle it afterwards".to_owned(),
            ));
        }
        let id = new.id.to_string();
        let plan_id = new.plan_id.to_string();
        let status = new.status.as_str();
        let job_id = new.job_id.map(|id| id.to_string());
        let loop_id = new.loop_id.map(|id| id.to_string());
        let now = UnixMillis::now().0;
        // An interactive run starts alive; a queued one has not been seen by anyone yet.
        let heartbeat = (new.status == RunStatus::InProgress).then_some(now);
        let attempts = i64::from(new.status == RunStatus::InProgress);
        sqlx::query!(
            "INSERT INTO plan_runs (id, plan_id, driver, model, branch, status, attempts,
                                    last_heartbeat_at, created_at, updated_at, job_id, loop_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, ?10, ?11)",
            id,
            plan_id,
            new.driver,
            new.model,
            new.branch,
            status,
            attempts,
            heartbeat,
            now,
            job_id,
            loop_id,
        )
        .execute(&mut *conn)
        .await
        .map_err(|err| StoreError::or_missing(err, "plan"))?;
        get_run_in(conn, &id)
            .await?
            .ok_or(StoreError::NotFound("run"))
    }

    /// Register a run an agent session drives itself: `IN_PROGRESS`, alive now, no job. A model or
    /// branch the agent cannot name stays unset.
    pub async fn register_run(
        &self,
        plan_id: PlanId,
        driver: String,
        model: impl Into<Option<String>>,
        branch: impl Into<Option<String>>,
    ) -> Result<PlanRun, StoreError> {
        let mut conn = self.pool.acquire().await?;
        self.create_run_in(
            &mut conn,
            NewRun {
                id: RunId::new_v7(),
                plan_id,
                driver,
                model: model.into(),
                branch: branch.into(),
                status: RunStatus::InProgress,
                job_id: None,
                loop_id: None,
            },
        )
        .await
    }

    /// How many job-backed runs are working right now: `IN_PROGRESS` with a job. A `QUEUED` run
    /// waiting for a slot does not count, and neither does an interactive run (it has no job).
    pub async fn running_job_runs(&self) -> Result<usize, StoreError> {
        let count = sqlx::query_scalar!(
            r#"SELECT COUNT(*) AS "count!: i64"
               FROM plan_runs WHERE status = 'IN_PROGRESS' AND job_id IS NOT NULL"#,
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    pub async fn get_run(&self, id: RunId) -> Result<Option<PlanRun>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        get_run_in(&mut conn, &id.to_string()).await
    }

    async fn require_run(&self, id: RunId) -> Result<PlanRun, StoreError> {
        self.get_run(id).await?.ok_or(StoreError::NotFound("run"))
    }

    /// A plan's runs, newest first.
    pub async fn list_runs(&self, plan_id: PlanId) -> Result<Vec<PlanRun>, StoreError> {
        let plan_id = plan_id.to_string();
        let rows = sqlx::query_as!(
            RunRow,
            "SELECT id, plan_id, driver, model, branch, checkout, checkout_id, status, attempts,
                    cancel_requested_at, last_heartbeat_at, created_at, updated_at, settled_at,
                    head_sha, pr_number, settled_reason, job_id, pr_url, pr_merged_at,
                base_branch, base_sha, recovered_at, loop_id, gate
             FROM plan_runs WHERE plan_id = ?1 ORDER BY created_at DESC, id DESC",
            plan_id,
        )
        .fetch_all(&self.pool)
        .await?;
        let mut conn = self.pool.acquire().await?;
        let mut runs = Vec::with_capacity(rows.len());
        for row in rows {
            runs.push(with_sessions(&mut conn, PlanRun::try_from(row)?).await?);
        }
        Ok(runs)
    }

    /// Record the folder the run works in. When the path is inside a registered checkout the run
    /// is linked to it (the longest match wins); otherwise any earlier link is cleared. The path
    /// is kept as given, but for its spelling on Windows, where reads compare it to a checkout's.
    pub async fn set_run_checkout(&self, id: RunId, checkout: &str) -> Result<PlanRun, StoreError> {
        let id_text = id.to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let path = normalize_path(checkout).ok();
        let linked = match &path {
            Some(path) => resolve_checkout_in(&mut tx, path)
                .await?
                .map(|found| found.id.to_string()),
            None => None,
        };
        let checkout = path
            .as_deref()
            .filter(|_| cfg!(windows))
            .unwrap_or(checkout);
        sqlx::query!(
            "UPDATE plan_runs SET checkout = ?2, checkout_id = ?3, updated_at = ?4 WHERE id = ?1",
            id_text,
            checkout,
            linked,
            now,
        )
        .execute(&mut *tx)
        .await?;
        let run = get_run_in(&mut tx, &id_text)
            .await?
            .ok_or(StoreError::NotFound("run"))?;
        tx.commit().await?;
        Ok(run)
    }

    /// Record the branch the run works on, when it was derived rather than named at start.
    pub async fn set_run_branch(&self, id: RunId, branch: &str) -> Result<PlanRun, StoreError> {
        let id_text = id.to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        sqlx::query!(
            "UPDATE plan_runs SET branch = ?2, updated_at = ?3 WHERE id = ?1",
            id_text,
            branch,
            now,
        )
        .execute(&mut *tx)
        .await?;
        let run = get_run_in(&mut tx, &id_text)
            .await?
            .ok_or(StoreError::NotFound("run"))?;
        tx.commit().await?;
        Ok(run)
    }

    /// Record the skills the run injects and where they came from, then return all of the run's
    /// skills. A skill already recorded keeps one row: its source is replaced.
    pub async fn record_run_skills(
        &self,
        id: RunId,
        slugs: &[String],
        source: &str,
    ) -> Result<Vec<RunSkill>, StoreError> {
        let id_text = id.to_string();
        let mut tx = self.begin().await?;
        for slug in slugs {
            sqlx::query!(
                "INSERT INTO run_skills (run_id, skill_slug, source) VALUES (?1, ?2, ?3)
                 ON CONFLICT (run_id, skill_slug)
                 DO UPDATE SET source = excluded.source, skip_reason = NULL",
                id_text,
                slug,
                source,
            )
            .execute(&mut *tx)
            .await
            .map_err(|err| StoreError::or_missing(err, "run"))?;
        }
        if slugs.is_empty() && get_run_in(&mut tx, &id_text).await?.is_none() {
            return Err(StoreError::NotFound("run"));
        }
        let skills = run_skills_in(&mut tx, id).await?;
        tx.commit().await?;
        Ok(skills)
    }

    /// Record that the run's agent started (or resumed) `session_id`, the agent CLI's own id, so
    /// what its transcript says leads back to the run. Recording it again keeps the first time.
    pub async fn record_run_agent_session(
        &self,
        id: RunId,
        session_id: &str,
    ) -> Result<(), StoreError> {
        let id = id.to_string();
        let now = UnixMillis::now().0;
        sqlx::query!(
            "INSERT INTO run_agent_sessions (run_id, session_id, started_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (run_id, session_id) DO NOTHING",
            id,
            session_id,
            now,
        )
        .execute(&self.pool)
        .await
        .map_err(|err| StoreError::or_missing(err, "run"))?;
        Ok(())
    }

    /// Record the skills a run left out (hidden ones, OT plan 01a23a7f): each with where it was
    /// hidden as its source and why as its skip reason. A skill already recorded keeps one row.
    pub async fn record_run_hidden_skills(
        &self,
        id: RunId,
        hidden: &[HiddenSkill],
    ) -> Result<(), StoreError> {
        let id_text = id.to_string();
        let mut tx = self.begin().await?;
        for skill in hidden {
            let slug = skill.name.as_str();
            let source = skill.source();
            let reason = skill.skip_reason();
            sqlx::query!(
                "INSERT INTO run_skills (run_id, skill_slug, source, skip_reason)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (run_id, skill_slug)
                 DO UPDATE SET source = excluded.source, skip_reason = excluded.skip_reason",
                id_text,
                slug,
                source,
                reason,
            )
            .execute(&mut *tx)
            .await
            .map_err(|err| StoreError::or_missing(err, "run"))?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// The skills a run injects, and the ones it left out, by slug.
    pub async fn run_skills(&self, id: RunId) -> Result<Vec<RunSkill>, StoreError> {
        let mut conn = self.pool.acquire().await?;
        if get_run_in(&mut conn, &id.to_string()).await?.is_none() {
            return Err(StoreError::NotFound("run"));
        }
        run_skills_in(&mut conn, id).await
    }

    /// Stamp an open run as alive. A settled run is left as it is.
    pub async fn heartbeat_run(&self, id: RunId) -> Result<PlanRun, StoreError> {
        let id_text = id.to_string();
        let now = UnixMillis::now().0;
        sqlx::query!(
            "UPDATE plan_runs SET last_heartbeat_at = ?2, updated_at = ?2
             WHERE id = ?1 AND status IN ('QUEUED', 'IN_PROGRESS')",
            id_text,
            now,
        )
        .execute(&self.pool)
        .await?;
        self.require_run(id).await
    }

    /// Ask an open run to stop. The first request's time is kept. A settled run is left as it is.
    ///
    /// A job-backed run that is still `QUEUED` has no executor to notice the request, so it
    /// settles `CANCELLED` here, at once, and its job (if nobody claimed it yet) is completed so
    /// it leaves the queue. A job a worker already claimed finds the run settled and does
    /// nothing. The plan's status is not touched: the run never worked it.
    pub async fn request_run_cancel(&self, id: RunId) -> Result<PlanRun, StoreError> {
        let id_text = id.to_string();
        let now = UnixMillis::now().0;
        sqlx::query!(
            "UPDATE plan_runs
             SET cancel_requested_at = coalesce(cancel_requested_at, ?2), updated_at = ?2
             WHERE id = ?1 AND status IN ('QUEUED', 'IN_PROGRESS')",
            id_text,
            now,
        )
        .execute(&self.pool)
        .await?;
        let run = self.require_run(id).await?;
        let Some(job_id) = run.job_id.filter(|_| run.status == RunStatus::Queued) else {
            return Ok(run);
        };
        let settled = self
            .settle_run_reporting(
                id,
                RunStatus::Cancelled,
                None,
                None,
                None,
                Some("cancelled before it started"),
            )
            .await?;
        if settled.changed {
            let job_text = job_id.to_string();
            sqlx::query!(
                "UPDATE jobs SET status = 'COMPLETED', last_error = NULL, updated_at = ?2
                 WHERE id = ?1 AND status = 'QUEUED'",
                job_text,
                now,
            )
            .execute(&self.pool)
            .await?;
        }
        Ok(settled.run)
    }

    /// End an open run. One statement, so of two racing settles exactly one wins and the other
    /// finds the run settled: it changes nothing and gets the run back as it is (unless it
    /// recovers a failed run; see [`Self::settle_run_reporting`], which also says whether
    /// anything changed).
    ///
    /// `pr_url` is the address the forge gave for the pull request the run opened, stored beside
    /// its number so clients can link a draft PR before it merges. `None` when the run opened no
    /// pull request or the forge gave no address; the PR watch fills it in on merge.
    pub async fn settle_run(
        &self,
        id: RunId,
        status: RunStatus,
        head_sha: Option<&str>,
        pr_number: Option<i64>,
        pr_url: Option<&str>,
        reason: Option<&str>,
    ) -> Result<PlanRun, StoreError> {
        Ok(self
            .settle_run_reporting(id, status, head_sha, pr_number, pr_url, reason)
            .await?
            .run)
    }

    /// End an open run as `status`, optionally with the commit and pull request it produced and
    /// why, and say whether that changed anything. A `COMPLETED` settle, or a `FAILED` one with
    /// a pull request, records the run's commit and pull request on the work ledger.
    ///
    /// A settled run stays as it is, with one exception: a `FAILED` run settled `COMPLETED` with
    /// both `head_sha` and `pr_number` is recovered (its work was shipped by hand). It records the
    /// commit and pull request and the work-ledger artifacts a normal completed settle does, keeps
    /// its failure in `settled_reason`, stamps `recovered_at`, and marks the chain entry that ran
    /// it `DONE` with its pull request, and its loop `DONE` when it was the loop's latest
    /// attempt. Anything else on a settled run changes nothing, and [`RunSettle::changed`] says
    /// so.
    pub async fn settle_run_reporting(
        &self,
        id: RunId,
        status: RunStatus,
        head_sha: Option<&str>,
        pr_number: Option<i64>,
        pr_url: Option<&str>,
        reason: Option<&str>,
    ) -> Result<RunSettle, StoreError> {
        if !status.is_settled() {
            return Err(StoreError::Invalid(format!(
                "a run settles as COMPLETED, FAILED, CANCELLED or STALE, not {status}"
            )));
        }
        let id_text = id.to_string();
        let completed = status == RunStatus::Completed;
        let status_text = status.as_str();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let done = sqlx::query!(
            "UPDATE plan_runs
             SET status = ?2, settled_at = ?3, updated_at = ?3, head_sha = ?4, pr_number = ?5,
                 pr_url = ?6, settled_reason = ?7
             WHERE id = ?1 AND status IN ('QUEUED', 'IN_PROGRESS')",
            id_text,
            status_text,
            now,
            head_sha,
            pr_number,
            pr_url,
            reason,
        )
        .execute(&mut *tx)
        .await?;
        if done.rows_affected() == 0 {
            let run = get_run_in(&mut tx, &id_text)
                .await?
                .ok_or(StoreError::NotFound("run"))?;
            return match (run.status, status, head_sha, pr_number) {
                (RunStatus::Failed, RunStatus::Completed, Some(sha), Some(number)) => {
                    self.recover_run_in(tx, run, sha, number, pr_url, now).await
                }
                _ => Ok(RunSettle {
                    run,
                    changed: false,
                }),
            };
        }
        let run = get_run_in(&mut tx, &id_text)
            .await?
            .ok_or(StoreError::NotFound("run"))?;
        record_run_settled_in(&mut tx, &run).await?;
        // What a run shipped goes on the work ledger in the same transaction, so a crash cannot
        // settle it without: a completed run, or a failed one that opened a pull request,
        // whatever it failed on. In the OT Loop that is only a reported block shipping the
        // earlier tasks' commits; a run settled `FAILED` by hand with its PR shipped it too, and
        // the harvest attributes the PR's squash to the run through it (`pull_request_run`).
        // A failed run with no pull request shipped nothing. Only the settle that won writes;
        // recording is idempotent anyway. A ledger failure must not keep a run from settling.
        let shipped = completed || (status == RunStatus::Failed && pr_number.is_some());
        if shipped && let Err(err) = record_run_artifacts_in(&mut tx, &run).await {
            tracing::error!(run_id = %run.id, %err, "could not record a settled run's artifacts");
        }
        tx.commit().await?;
        Ok(RunSettle { run, changed: true })
    }

    /// Recover the `FAILED` run `run` as `COMPLETED` with `head_sha` and pull request `pr_number`,
    /// on `tx`, which this commits. See [`Self::settle_run_reporting`].
    async fn recover_run_in(
        &self,
        mut tx: sqlx::Transaction<'static, sqlx::Sqlite>,
        run: PlanRun,
        head_sha: &str,
        pr_number: i64,
        pr_url: Option<&str>,
        now: i64,
    ) -> Result<RunSettle, StoreError> {
        if pr_number < 1 {
            return Err(StoreError::Invalid(
                "a pull request number starts at 1".to_owned(),
            ));
        }
        let id_text = run.id.to_string();
        sqlx::query!(
            "UPDATE plan_runs
             SET status = 'COMPLETED', head_sha = ?2, pr_number = ?3,
                 pr_url = coalesce(?4, pr_url), recovered_at = ?5, updated_at = ?5
             WHERE id = ?1 AND status = 'FAILED'",
            id_text,
            head_sha,
            pr_number,
            pr_url,
            now,
        )
        .execute(&mut *tx)
        .await?;
        let recovered = get_run_in(&mut tx, &id_text)
            .await?
            .ok_or(StoreError::NotFound("run"))?;
        record_run_settled_in(&mut tx, &recovered).await?;
        if let Err(err) = record_run_artifacts_in(&mut tx, &recovered).await {
            tracing::error!(run_id = %recovered.id, %err, "could not record a recovered run's artifacts");
        }
        let changes = crate::chains::recover_attempt_in(&mut tx, &recovered, now).await?;
        self.commit_changes(tx, &changes, now).await?;
        tracing::info!(run_id = %recovered.id, pr_number, "a failed run was recovered by hand");
        Ok(RunSettle {
            run: recovered,
            changed: true,
        })
    }

    /// Record the base the run's branch started from: the ref (`origin/main`, or a stacked-on
    /// loop's branch) and the commit it pointed at. Set once, when the worktree is first
    /// prepared; [`Self::retarget_run`] moves it.
    pub async fn set_run_base(
        &self,
        id: RunId,
        base_branch: &str,
        base_sha: &str,
    ) -> Result<PlanRun, StoreError> {
        let id_text = id.to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        sqlx::query!(
            "UPDATE plan_runs SET base_branch = ?2, base_sha = ?3, updated_at = ?4 WHERE id = ?1",
            id_text,
            base_branch,
            base_sha,
            now,
        )
        .execute(&mut *tx)
        .await?;
        let run = get_run_in(&mut tx, &id_text)
            .await?
            .ok_or(StoreError::NotFound("run"))?;
        tx.commit().await?;
        Ok(run)
    }

    /// The runner moved the run off a stacked-on branch (its pull request merged or the branch
    /// was deleted) onto `base_branch` at `base_sha`: the run records the new base, and the
    /// chain entry that runs it, if any, records `entry_base` (the branch's name without its
    /// remote) as its `base_branch`, keeping `base_plan_id` for the lineage.
    pub async fn retarget_run(
        &self,
        id: RunId,
        base_branch: &str,
        base_sha: &str,
        entry_base: &str,
    ) -> Result<PlanRun, StoreError> {
        let id_text = id.to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        sqlx::query!(
            "UPDATE plan_runs SET base_branch = ?2, base_sha = ?3, updated_at = ?4 WHERE id = ?1",
            id_text,
            base_branch,
            base_sha,
            now,
        )
        .execute(&mut *tx)
        .await?;
        let run = get_run_in(&mut tx, &id_text)
            .await?
            .ok_or(StoreError::NotFound("run"))?;
        let changes = crate::chains::retarget_entry_in(&mut tx, run.id, entry_base, now).await?;
        self.commit_changes(tx, &changes, now).await?;
        Ok(run)
    }

    /// An executor is starting the run (or starting it again after a crash): `IN_PROGRESS`, one
    /// more attempt, alive now. A settled run is left as it is; check the returned status.
    pub async fn start_run(&self, id: RunId) -> Result<PlanRun, StoreError> {
        let id_text = id.to_string();
        let now = UnixMillis::now().0;
        sqlx::query!(
            "UPDATE plan_runs
             SET status = 'IN_PROGRESS', attempts = attempts + 1, last_heartbeat_at = ?2,
                 updated_at = ?2
             WHERE id = ?1 AND status IN ('QUEUED', 'IN_PROGRESS')",
            id_text,
            now,
        )
        .execute(&self.pool)
        .await?;
        self.require_run(id).await
    }

    /// The run has no task left to work and is about to squash and push: stamp it, so a task's
    /// review is not sent behind the push ([`Store::send_task_review`]). `false`, with nothing
    /// written, while a task of its plan is open: the caller works that first.
    pub async fn begin_run_finishing(&self, id: RunId) -> Result<bool, StoreError> {
        let id = id.to_string();
        let now = UnixMillis::now().0;
        let stamped = sqlx::query!(
            "UPDATE plan_runs SET finishing_at = ?2, updated_at = ?2
             WHERE id = ?1 AND NOT EXISTS (
                 SELECT 1 FROM tasks t
                 WHERE t.plan_id = plan_runs.plan_id
                   AND t.status IN ('IN_PROGRESS', 'PENDING', 'QUEUED'))",
            id,
            now,
        )
        .execute(&self.pool)
        .await?;
        Ok(stamped.rows_affected() > 0)
    }

    /// Settle `STALE` the open runs nothing is going to finish, and return them.
    ///
    /// Two cases, one `UPDATE` each, so each is atomic against a racing settle:
    /// - a job-backed run whose job is `FAILED` or `COMPLETED` (the jobs layer failed it, for
    ///   example on its last lease expiry, without calling the handler, or the handler returned
    ///   without settling). A job still `QUEUED`, or `RUNNING` (live or merely expired, which the
    ///   queue reclaims itself), is left alone;
    /// - an interactive run (no job) whose last heartbeat, or creation when it never had one, is
    ///   older than `heartbeat_timeout`.
    pub async fn sweep_stale_runs(
        &self,
        heartbeat_timeout: std::time::Duration,
    ) -> Result<Vec<PlanRun>, StoreError> {
        let now = UnixMillis::now().0;
        let timeout = i64::try_from(heartbeat_timeout.as_millis()).unwrap_or(i64::MAX);
        let cutoff = now.saturating_sub(timeout);
        let mut tx = self.begin().await?;
        let mut rows = sqlx::query_as!(
            RunRow,
            r#"UPDATE plan_runs
               SET status = 'STALE', settled_at = ?1, updated_at = ?1,
                   settled_reason = 'its job ' || (SELECT lower(j.status) FROM jobs j
                                                   WHERE j.id = plan_runs.job_id)
                                    || ' while the run was still open'
               WHERE status IN ('QUEUED', 'IN_PROGRESS')
                 AND job_id IN (SELECT id FROM jobs WHERE status IN ('FAILED', 'COMPLETED'))
               RETURNING id AS "id!", plan_id AS "plan_id!", driver AS "driver!", model AS "model?", branch AS "branch?",
                         checkout AS "checkout?", checkout_id AS "checkout_id?", status AS "status!", attempts AS "attempts!",
                         cancel_requested_at AS "cancel_requested_at?",
                         last_heartbeat_at AS "last_heartbeat_at?", created_at AS "created_at!",
                         updated_at AS "updated_at!", settled_at AS "settled_at?", head_sha AS "head_sha?",
                         pr_number AS "pr_number?",
                         settled_reason AS "settled_reason?", job_id AS "job_id?",
                         pr_url AS "pr_url?", pr_merged_at AS "pr_merged_at?",
                         base_branch AS "base_branch?", base_sha AS "base_sha?",
                         recovered_at AS "recovered_at?", loop_id AS "loop_id?", gate AS "gate?""#,
            now,
        )
        .fetch_all(&mut *tx)
        .await?;
        rows.extend(
            sqlx::query_as!(
                RunRow,
                r#"UPDATE plan_runs
                   SET status = 'STALE', settled_at = ?1, updated_at = ?1,
                       settled_reason = 'no heartbeat for ' || (?2 / 1000) || 's'
                   WHERE status IN ('QUEUED', 'IN_PROGRESS') AND job_id IS NULL
                     AND coalesce(last_heartbeat_at, created_at) < ?3
                   RETURNING id AS "id!", plan_id AS "plan_id!", driver AS "driver!", model AS "model?", branch AS "branch?",
                             checkout AS "checkout?", checkout_id AS "checkout_id?", status AS "status!", attempts AS "attempts!",
                             cancel_requested_at AS "cancel_requested_at?",
                         last_heartbeat_at AS "last_heartbeat_at?", created_at AS "created_at!",
                             updated_at AS "updated_at!", settled_at AS "settled_at?", head_sha AS "head_sha?",
                         pr_number AS "pr_number?",
                             settled_reason AS "settled_reason?", job_id AS "job_id?",
                         pr_url AS "pr_url?", pr_merged_at AS "pr_merged_at?",
                         base_branch AS "base_branch?", base_sha AS "base_sha?",
                         recovered_at AS "recovered_at?", loop_id AS "loop_id?", gate AS "gate?""#,
                now,
                timeout,
                cutoff,
            )
            .fetch_all(&mut *tx)
            .await?,
        );
        let runs = rows
            .into_iter()
            .map(PlanRun::try_from)
            .collect::<Result<Vec<_>, _>>()?;
        for run in &runs {
            record_run_settled_in(&mut tx, run).await?;
        }
        tx.commit().await?;
        Ok(runs)
    }
}

/// Record that `run` settled, as a `runSettled` feed event (plan 01a23a7f), on the caller's
/// transaction.
async fn record_run_settled_in(
    conn: &mut SqliteConnection,
    run: &PlanRun,
) -> Result<(), StoreError> {
    crate::events::record_feed(
        conn,
        &ot_api::FeedItem::RunSettled {
            plan_id: run.plan_id,
            run_id: run.id,
            status: run.status,
            pr_number: run.pr_number,
        },
        run.settled_at.unwrap_or_else(UnixMillis::now),
    )
    .await?;
    Ok(())
}

impl Store {
    /// A run made trust calls (decisions its agents marked `[trust]`, OT plan 01a26736): tag its
    /// plan [`NEEDS_REVIEW_TAG`] and record a `needsReview` feed event naming the plan and each of
    /// `items`, in one transaction. The tag is kept once however many runs flag the plan. Nothing
    /// to do when `items` is empty.
    pub async fn flag_needs_review(
        &self,
        plan_id: PlanId,
        run_id: RunId,
        items: &[String],
    ) -> Result<(), StoreError> {
        if items.is_empty() {
            return Ok(());
        }
        let plan = plan_id.to_string();
        let now = UnixMillis::now();
        let source = TagSource::Agent.as_str();
        let dimension = TagDimension::default().as_str();
        let mut tx = self.begin().await?;
        let plan_title = sqlx::query_scalar!("SELECT title FROM plans WHERE id = ?1", plan)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(StoreError::NotFound("plan"))?;
        sqlx::query!(
            "INSERT INTO plan_tags (plan_id, tag, dimension, source, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (plan_id, tag) DO NOTHING",
            plan,
            NEEDS_REVIEW_TAG,
            dimension,
            source,
            now.0,
        )
        .execute(&mut *tx)
        .await?;
        crate::events::record_feed(
            &mut tx,
            &ot_api::FeedItem::NeedsReview {
                plan_id,
                run_id,
                plan_title,
                items: items.to_vec(),
            },
            now,
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

/// A settled run's pull request the forge has not yet been seen to merge: what the `pr_watch` job
/// (OT plan 700f39eb) needs to ask the forge about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnmergedRunPullRequest {
    pub run_id: RunId,
    pub plan_id: PlanId,
    pub pr_number: i64,
    /// The repository to ask: the run's checkout's, else its plan's. None when neither resolves.
    pub repository_id: Option<RepositoryId>,
}

/// An open pull request of a run that was stacked on another branch (OT plan 01a27fb1): what the
/// restack needs to move it onto the default branch once the pull request under it merged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackedRunPullRequest {
    pub run_id: RunId,
    pub plan_id: PlanId,
    pub pr_number: i64,
    pub repository_id: Option<RepositoryId>,
    /// The run's branch, the pull request's head.
    pub branch: String,
    /// The ref the pull request targets, as recorded (a branch, or `<remote>/<branch>`).
    pub base_branch: String,
    /// The commit that base was at when the run recorded it: the parent's tip the run's own
    /// commits sit on.
    pub base_sha: Option<String>,
    /// The commit the run ended on.
    pub head_sha: Option<String>,
    /// The folder the run worked in.
    pub checkout: Option<String>,
}

impl Store {
    /// Settled runs with a branch, a pull request and a recorded base branch, whose pull request
    /// has not been seen merged, oldest first. The caller keeps the ones whose base names the
    /// branch that merged.
    pub async fn open_stacked_run_pull_requests(
        &self,
    ) -> Result<Vec<StackedRunPullRequest>, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT plan_runs.id AS "id!", plan_runs.plan_id AS "plan_id!",
                      plan_runs.pr_number AS "pr_number!", plan_runs.branch AS "branch!",
                      plan_runs.base_branch AS "base_branch!", plan_runs.base_sha,
                      plan_runs.head_sha, plan_runs.checkout,
                      coalesce(repository_checkouts.repository_id, plans.repository_id) AS "repository_id?: String"
               FROM plan_runs
               JOIN plans ON plans.id = plan_runs.plan_id
               LEFT JOIN repository_checkouts ON repository_checkouts.id = plan_runs.checkout_id
               WHERE plan_runs.settled_at IS NOT NULL
                 AND plan_runs.pr_number IS NOT NULL AND plan_runs.pr_merged_at IS NULL
                 AND plan_runs.branch IS NOT NULL AND plan_runs.base_branch IS NOT NULL
               ORDER BY plan_runs.settled_at, plan_runs.id"#,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(StackedRunPullRequest {
                    run_id: row.id.parse().map_err(StoreError::corrupt)?,
                    plan_id: row.plan_id.parse().map_err(StoreError::corrupt)?,
                    pr_number: row.pr_number,
                    repository_id: row
                        .repository_id
                        .map(|id| id.parse().map_err(StoreError::corrupt))
                        .transpose()?,
                    branch: row.branch,
                    base_branch: row.base_branch,
                    base_sha: row.base_sha,
                    head_sha: row.head_sha,
                    checkout: row.checkout,
                })
            })
            .collect()
    }

    /// Settled runs with a pull request number and no recorded merge that settled at or after
    /// `since`, oldest first.
    pub async fn unmerged_run_pull_requests(
        &self,
        since: UnixMillis,
    ) -> Result<Vec<UnmergedRunPullRequest>, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT plan_runs.id AS "id!", plan_runs.plan_id AS "plan_id!",
                      plan_runs.pr_number AS "pr_number!",
                      coalesce(repository_checkouts.repository_id, plans.repository_id) AS "repository_id?: String"
               FROM plan_runs
               JOIN plans ON plans.id = plan_runs.plan_id
               LEFT JOIN repository_checkouts ON repository_checkouts.id = plan_runs.checkout_id
               WHERE plan_runs.settled_at IS NOT NULL AND plan_runs.settled_at >= ?1
                 AND plan_runs.pr_number IS NOT NULL AND plan_runs.pr_merged_at IS NULL
               ORDER BY plan_runs.settled_at, plan_runs.id"#,
            since.0,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(UnmergedRunPullRequest {
                    run_id: row.id.parse().map_err(StoreError::corrupt)?,
                    plan_id: row.plan_id.parse().map_err(StoreError::corrupt)?,
                    pr_number: row.pr_number,
                    repository_id: row
                        .repository_id
                        .map(|id| id.parse().map_err(StoreError::corrupt))
                        .transpose()?,
                })
            })
            .collect()
    }

    /// Record what the run's checks found (OT plan 01a26736), replacing what was recorded. Only
    /// an open run takes it: the loop runner saves it as the run goes and once more just before
    /// it settles, so a settled run's record never changes.
    pub async fn set_run_gate(&self, id: RunId, gate: &GateRecord) -> Result<(), StoreError> {
        let id_text = id.to_string();
        let json = serde_json::to_string(gate).map_err(StoreError::corrupt)?;
        let now = UnixMillis::now().0;
        let done = sqlx::query!(
            "UPDATE plan_runs SET gate = ?2, updated_at = ?3
             WHERE id = ?1 AND status IN ('QUEUED', 'IN_PROGRESS')",
            id_text,
            json,
            now,
        )
        .execute(&self.pool)
        .await?;
        if done.rows_affected() == 0 && self.get_run(id).await?.is_none() {
            return Err(StoreError::NotFound("run"));
        }
        Ok(())
    }

    /// Record the git tree the run's final validation passed on. Only an open run takes it, and
    /// a later call replaces an earlier one (a fix turn can change the head).
    pub async fn set_run_validated_tree(&self, id: RunId, tree: &str) -> Result<(), StoreError> {
        let id_text = id.to_string();
        let now = UnixMillis::now().0;
        let done = sqlx::query!(
            "UPDATE plan_runs SET validated_tree = ?2, updated_at = ?3
             WHERE id = ?1 AND status IN ('QUEUED', 'IN_PROGRESS')",
            id_text,
            tree,
            now,
        )
        .execute(&self.pool)
        .await?;
        if done.rows_affected() == 0 && self.get_run(id).await?.is_none() {
            return Err(StoreError::NotFound("run"));
        }
        Ok(())
    }

    /// Record the tree a settled run's pass now stands on, after a restack moved its branch (OT
    /// plan 01a27fb1): the pass carried forward, or the final validation run again on the new
    /// head. Unlike `set_run_validated_tree` it takes a settled run.
    pub async fn carry_run_validated_tree(&self, id: RunId, tree: &str) -> Result<(), StoreError> {
        let id_text = id.to_string();
        let now = UnixMillis::now().0;
        let done = sqlx::query!(
            "UPDATE plan_runs SET validated_tree = ?2, updated_at = ?3 WHERE id = ?1",
            id_text,
            tree,
            now,
        )
        .execute(&self.pool)
        .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound("run"));
        }
        Ok(())
    }

    /// The tree the run's final validation passed on, `None` when it recorded none.
    pub async fn run_validated_tree(&self, id: RunId) -> Result<Option<String>, StoreError> {
        let id_text = id.to_string();
        let row = sqlx::query!(
            r#"SELECT validated_tree AS "validated_tree?" FROM plan_runs WHERE id = ?1"#,
            id_text,
        )
        .fetch_optional(&self.pool)
        .await?;
        match row {
            Some(row) => Ok(row.validated_tree),
            None => Err(StoreError::NotFound("run")),
        }
    }

    /// Whether `tree` is the tree the run's final validation passed on.
    pub async fn tree_passed_for_run(&self, id: RunId, tree: &str) -> Result<bool, StoreError> {
        Ok(self.run_validated_tree(id).await?.as_deref() == Some(tree))
    }

    /// Record that the run's pull request merged at `at`, with its web address, and a
    /// `PlanRunsChanged` event for its plan in the same transaction. Once only: a run whose merge
    /// is already recorded, or that has no pull request, is left alone and nothing is recorded.
    /// Returns the run when this call recorded the merge, `None` when it changed nothing.
    pub async fn set_run_pr_merged(
        &self,
        id: RunId,
        url: &str,
        at: UnixMillis,
    ) -> Result<Option<PlanRun>, StoreError> {
        let id_text = id.to_string();
        let mut tx = self.begin().await?;
        let done = sqlx::query!(
            "UPDATE plan_runs SET pr_url = ?2, pr_merged_at = ?3
             WHERE id = ?1 AND pr_number IS NOT NULL AND pr_merged_at IS NULL",
            id_text,
            url,
            at.0,
        )
        .execute(&mut *tx)
        .await?;
        if done.rows_affected() == 0 {
            if get_run_in(&mut tx, &id_text).await?.is_none() {
                return Err(StoreError::NotFound("run"));
            }
            return Ok(None);
        }
        let run = get_run_in(&mut tx, &id_text)
            .await?
            .ok_or(StoreError::NotFound("run"))?;
        let change = record_change(&mut tx, Change::PlanRunsChanged(run.plan_id), at).await?;
        tx.commit().await?;
        self.publish_changes([change]);
        Ok(Some(run))
    }
}
