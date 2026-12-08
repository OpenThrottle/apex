//! The `jobs` table.

use std::sync::Arc;
use std::time::Duration;

use ot_api::domain::UnixMillis;
use serde_json::Value;
use sqlx::{SqliteConnection, SqlitePool};
use tokio::sync::watch;
use uuid::Uuid;

/// What a jobs call can fail with.
#[derive(Debug, thiserror::Error)]
pub enum JobsError {
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
    #[error("payload: {0}")]
    Payload(#[from] serde_json::Error),
    #[error("corrupt job row: {0}")]
    Corrupt(String),
}

/// Where a job is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobStatus {
    Queued,
    Running,
    Completed,
    Failed,
}

impl JobStatus {
    fn parse(s: &str) -> Result<Self, JobsError> {
        match s {
            "QUEUED" => Ok(Self::Queued),
            "RUNNING" => Ok(Self::Running),
            "COMPLETED" => Ok(Self::Completed),
            "FAILED" => Ok(Self::Failed),
            other => Err(JobsError::Corrupt(format!("status {other:?}"))),
        }
    }
}

/// A job as stored.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub id: Uuid,
    pub kind: String,
    pub payload: Value,
    pub status: JobStatus,
    pub attempts: i64,
    pub max_attempts: i64,
    pub last_error: Option<String>,
    pub created_at: UnixMillis,
    pub updated_at: UnixMillis,
}

/// Which job kinds a worker claims. Lets a lane for short jobs run beside one for long ones, so a
/// plan run that takes hours cannot starve indexing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum KindFilter {
    /// Every kind.
    #[default]
    Any,
    /// Only these kinds.
    Only(Vec<String>),
    /// Every kind but these.
    Except(Vec<String>),
}

impl KindFilter {
    /// `(only, except)` as JSON arrays for the claim query; None where it does not apply.
    fn as_json(&self) -> (Option<String>, Option<String>) {
        let json = |kinds: &[String]| serde_json::to_string(kinds).ok();
        match self {
            Self::Any => (None, None),
            Self::Only(kinds) => (json(kinds), None),
            Self::Except(kinds) => (None, json(kinds)),
        }
    }
}

/// A claimed job and the lease that proves this worker holds it.
#[derive(Clone, Debug)]
pub struct Lease {
    pub job: Job,
    pub owner: String,
}

struct JobRow {
    id: String,
    kind: String,
    payload: String,
    status: String,
    attempts: i64,
    max_attempts: i64,
    last_error: Option<String>,
    created_at: i64,
    updated_at: i64,
}

impl TryFrom<JobRow> for Job {
    type Error = JobsError;

    fn try_from(row: JobRow) -> Result<Self, JobsError> {
        Ok(Self {
            id: Uuid::parse_str(&row.id).map_err(|err| JobsError::Corrupt(err.to_string()))?,
            kind: row.kind,
            payload: serde_json::from_str(&row.payload)?,
            status: JobStatus::parse(&row.status)?,
            attempts: row.attempts,
            max_attempts: row.max_attempts,
            last_error: row.last_error,
            created_at: UnixMillis(row.created_at),
            updated_at: UnixMillis(row.updated_at),
        })
    }
}

/// The queue, over the daemon's pool. Cheap to clone.
#[derive(Clone, Debug)]
pub struct Jobs {
    pool: SqlitePool,
    lease_millis: i64,
    /// Bumped when a job may have become claimable; idle workers wait on it ([`Jobs::due`]).
    due: Arc<watch::Sender<u64>>,
}

impl Jobs {
    /// A queue whose leases last `lease` unless renewed.
    #[must_use]
    pub fn new(pool: SqlitePool, lease: Duration) -> Self {
        let lease_millis = i64::try_from(lease.as_millis()).unwrap_or(i64::MAX);
        Self {
            pool,
            lease_millis,
            due: Arc::new(watch::channel(0).0),
        }
    }

    /// Share `due` as the wake signal, so whoever else holds it (the store, which queues chat
    /// turns in its own transactions) wakes this queue's workers too.
    #[must_use]
    pub fn with_wake(mut self, due: Arc<watch::Sender<u64>>) -> Self {
        self.due = due;
        self
    }

    /// Tell idle workers a job may be claimable: one was enqueued in a transaction that has now
    /// committed, or became due. [`Jobs::enqueue`] does this itself.
    pub fn wake(&self) {
        self.due.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// A signal that changes on each [`Jobs::wake`]. A worker waits on it between claims rather
    /// than polling the table, so an idle daemon does not query once per worker per tick.
    #[must_use]
    pub fn due(&self) -> watch::Receiver<u64> {
        self.due.subscribe()
    }

    /// Look for a claimable job of any kind every `every` and wake the workers when there is one,
    /// until `shutdown`. One query a tick for the whole daemon, however many workers wait. It
    /// catches what no enqueue announces: a job inserted inside another crate's transaction, a
    /// retry or delayed job coming due, and a lease that expired.
    pub async fn watch_due(&self, every: Duration, mut shutdown: watch::Receiver<bool>) {
        while !*shutdown.borrow() {
            match self.any_due(&KindFilter::Any).await {
                Ok(true) => self.wake(),
                Ok(false) => {}
                Err(err) => tracing::error!(%err, "looking for due jobs failed"),
            }
            tokio::select! {
                () = tokio::time::sleep(every) => {}
                _ = shutdown.changed() => {}
            }
        }
    }

    /// How long a lease lasts without a heartbeat.
    #[must_use]
    pub fn lease(&self) -> Duration {
        Duration::from_millis(u64::try_from(self.lease_millis).unwrap_or(0))
    }

    /// Add a job, claimable now.
    pub async fn enqueue(&self, kind: &str, payload: &Value) -> Result<Job, JobsError> {
        let mut conn = self.pool.acquire().await?;
        let job = self.enqueue_in(&mut conn, kind, payload).await?;
        // No surrounding transaction: it is claimable now.
        self.wake();
        Ok(job)
    }

    /// Add a job on `conn`, so a caller can insert it in the same transaction as the row that
    /// refers to it. The job is claimable once that transaction commits; call [`Jobs::wake`]
    /// then, or a worker finds it only at the next [`Jobs::watch_due`] tick.
    pub async fn enqueue_in(
        &self,
        conn: &mut SqliteConnection,
        kind: &str,
        payload: &Value,
    ) -> Result<Job, JobsError> {
        self.enqueue_ranked_in(conn, kind, payload, 0).await
    }

    /// [`Jobs::enqueue_in`] with a claim `priority`: among due jobs a worker admits, a lower
    /// priority is claimed first, then the earlier due, then the oldest. Plain enqueues are 0.
    pub async fn enqueue_ranked_in(
        &self,
        conn: &mut SqliteConnection,
        kind: &str,
        payload: &Value,
        priority: i64,
    ) -> Result<Job, JobsError> {
        let id = Uuid::now_v7().to_string();
        let payload = serde_json::to_string(payload)?;
        let now = UnixMillis::now().0;
        sqlx::query_as!(
            JobRow,
            r#"INSERT INTO jobs (id, kind, payload, priority, run_after, created_at, updated_at)
               VALUES (?1, ?2, ?3, ?5, ?4, ?4, ?4)
               RETURNING id AS "id!", kind AS "kind!", payload AS "payload!", status AS "status!",
                         attempts AS "attempts!", max_attempts AS "max_attempts!", last_error,
                         created_at AS "created_at!", updated_at AS "updated_at!""#,
            id,
            kind,
            payload,
            now,
            priority,
        )
        .fetch_one(conn)
        .await?
        .try_into()
    }

    /// Whether a job of `kind` is waiting to be claimed (`QUEUED`).
    pub async fn has_queued(&self, kind: &str) -> Result<bool, JobsError> {
        Ok(sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM jobs WHERE kind = ?1 AND status = 'QUEUED') AS "queued!: bool""#,
            kind,
        )
        .fetch_one(&self.pool)
        .await?)
    }

    /// Whether a job of `kind` is queued or running, so a periodic scheduler can skip a tick
    /// rather than pile jobs up.
    pub async fn has_open(&self, kind: &str) -> Result<bool, JobsError> {
        Ok(sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM jobs
                              WHERE kind = ?1 AND status IN ('QUEUED', 'RUNNING')) AS "open!: bool""#,
            kind,
        )
        .fetch_one(&self.pool)
        .await?)
    }

    pub async fn get(&self, id: Uuid) -> Result<Option<Job>, JobsError> {
        let id = id.to_string();
        sqlx::query_as!(
            JobRow,
            "SELECT id, kind, payload, status, attempts, max_attempts, last_error, created_at, updated_at
             FROM jobs WHERE id = ?1",
            id,
        )
        .fetch_optional(&self.pool)
        .await?
        .map(Job::try_from)
        .transpose()
    }

    /// Claim the next due job (the lowest `priority` number, then the earliest due, then the
    /// oldest): a queued one, or a running one whose lease expired (its worker died). One
    /// statement, so two workers can never claim the same job.
    pub async fn claim(&self, owner: &str) -> Result<Option<Lease>, JobsError> {
        self.claim_kinds(owner, &KindFilter::Any).await
    }

    /// [`Jobs::claim`], limited to the kinds `kinds` admits.
    ///
    /// Workers poll this, so it first checks for a due job with a read and returns without
    /// writing when there is none: an idle poll never waits on, or holds, SQLite's write lock.
    pub async fn claim_kinds(
        &self,
        owner: &str,
        kinds: &KindFilter,
    ) -> Result<Option<Lease>, JobsError> {
        if !self.any_due(kinds).await? {
            return Ok(None);
        }
        let (only, except) = kinds.as_json();
        let now = UnixMillis::now();
        let (now, expires) = (now.0, now.plus_millis(self.lease_millis).0);
        let row = sqlx::query_as!(
            JobRow,
            r#"UPDATE jobs SET status = 'RUNNING', lease_owner = ?1, lease_expires_at = ?2,
                               attempts = attempts + 1, updated_at = ?3
               WHERE id = (
                   SELECT id FROM jobs
                   WHERE status IN ('QUEUED', 'RUNNING')
                     AND run_after <= ?3
                     AND attempts < max_attempts
                     AND (status = 'QUEUED' OR (status = 'RUNNING' AND lease_expires_at < ?3))
                     AND (?4 IS NULL OR kind IN (SELECT value FROM json_each(?4)))
                     AND (?5 IS NULL OR kind NOT IN (SELECT value FROM json_each(?5)))
                   ORDER BY priority, run_after, created_at
                   LIMIT 1)
               RETURNING id AS "id!", kind AS "kind!", payload AS "payload!", status AS "status!",
                         attempts AS "attempts!", max_attempts AS "max_attempts!", last_error,
                         created_at AS "created_at!", updated_at AS "updated_at!""#,
            owner,
            expires,
            now,
            only,
            except,
        )
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            Ok(Lease {
                job: row.try_into()?,
                owner: owner.to_owned(),
            })
        })
        .transpose()
    }

    /// Whether a job `kinds` admits is claimable now: the claim's own predicate, read only.
    async fn any_due(&self, kinds: &KindFilter) -> Result<bool, JobsError> {
        let (only, except) = kinds.as_json();
        let now = UnixMillis::now().0;
        // The claim's own predicate. Only a fast path: a job another worker takes in between just
        // leaves the claim finding nothing. Both statements spell out `status IN (…)`, which the
        // arms imply, because only then does the planner use the partial index `jobs_claimable`.
        Ok(sqlx::query_scalar!(
            r#"SELECT EXISTS (
                   SELECT 1 FROM jobs
                   WHERE status IN ('QUEUED', 'RUNNING')
                     AND run_after <= ?1
                     AND attempts < max_attempts
                     AND (status = 'QUEUED' OR (status = 'RUNNING' AND lease_expires_at < ?1))
                     AND (?2 IS NULL OR kind IN (SELECT value FROM json_each(?2)))
                     AND (?3 IS NULL OR kind NOT IN (SELECT value FROM json_each(?3)))
               ) AS "due!: bool""#,
            now,
            only,
            except,
        )
        .fetch_one(&self.pool)
        .await?)
    }

    /// Make every running job leased to someone other than `owner` claimable at once, instead of
    /// after its lease expires. Only sound while the caller knows no other worker is alive, which
    /// `otd` knows because it holds the data-folder lock. The next claim still counts the crash
    /// in `attempts`, and a job out of attempts is failed rather than retried. Returns how many
    /// jobs were released.
    pub async fn release_orphans(&self, owner: &str) -> Result<u64, JobsError> {
        let now = UnixMillis::now().0;
        let done = sqlx::query!(
            "UPDATE jobs SET lease_expires_at = 0, updated_at = ?2
             WHERE status = 'RUNNING' AND (lease_owner IS NULL OR lease_owner != ?1)",
            owner,
            now,
        )
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected())
    }

    /// Extend the lease. `false` means it was lost (expired and claimed by another worker), so
    /// the holder must stop.
    pub async fn heartbeat(&self, lease: &Lease) -> Result<bool, JobsError> {
        let id = lease.job.id.to_string();
        let now = UnixMillis::now();
        let (now, expires) = (now.0, now.plus_millis(self.lease_millis).0);
        let done = sqlx::query!(
            "UPDATE jobs SET lease_expires_at = ?3, updated_at = ?4
             WHERE id = ?1 AND lease_owner = ?2 AND status = 'RUNNING'",
            id,
            lease.owner,
            expires,
            now,
        )
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    /// The handler finished.
    pub async fn complete(&self, lease: &Lease) -> Result<bool, JobsError> {
        let id = lease.job.id.to_string();
        let now = UnixMillis::now().0;
        let done = sqlx::query!(
            "UPDATE jobs SET status = 'COMPLETED', lease_owner = NULL, lease_expires_at = NULL,
                             last_error = NULL, updated_at = ?3
             WHERE id = ?1 AND lease_owner = ?2 AND status = 'RUNNING'",
            id,
            lease.owner,
            now,
        )
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    /// The handler failed. With `retry_after` and attempts left, the job is queued again for then;
    /// otherwise it is failed for good.
    pub async fn fail(
        &self,
        lease: &Lease,
        error: &str,
        retry_after: Option<Duration>,
    ) -> Result<bool, JobsError> {
        let id = lease.job.id.to_string();
        let now = UnixMillis::now();
        let run_after = retry_after.map(|delay| {
            now.plus_millis(i64::try_from(delay.as_millis()).unwrap_or(i64::MAX))
                .0
        });
        let now = now.0;
        let done = sqlx::query!(
            "UPDATE jobs SET
                 status = CASE WHEN ?3 IS NOT NULL AND attempts < max_attempts
                               THEN 'QUEUED' ELSE 'FAILED' END,
                 run_after = coalesce(?3, run_after),
                 lease_owner = NULL, lease_expires_at = NULL, last_error = ?4, updated_at = ?5
             WHERE id = ?1 AND lease_owner = ?2 AND status = 'RUNNING'",
            id,
            lease.owner,
            run_after,
            error,
            now,
        )
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    /// Fail running jobs whose lease expired with no attempts left: they crashed every time.
    /// Returns how many were failed.
    ///
    /// Bookkeeping only: the claim already skips such a job, so this just settles it where
    /// readers can see it. `otd` runs it at startup and then about once a lease. It writes only
    /// when a read finds something to fail, so a run with nothing to do never takes the writer.
    pub async fn fail_exhausted_leases(&self) -> Result<u64, JobsError> {
        let now = UnixMillis::now().0;
        // `status IN (…)` repeats `status = 'RUNNING'` so the planner uses `jobs_claimable`.
        let any = sqlx::query_scalar!(
            r#"SELECT EXISTS (
                   SELECT 1 FROM jobs
                   WHERE status IN ('QUEUED', 'RUNNING') AND status = 'RUNNING'
                     AND lease_expires_at < ?1 AND attempts >= max_attempts
               ) AS "any!: bool""#,
            now,
        )
        .fetch_one(&self.pool)
        .await?;
        if !any {
            return Ok(0);
        }
        let done = sqlx::query!(
            "UPDATE jobs SET status = 'FAILED', lease_owner = NULL, lease_expires_at = NULL,
                             last_error = 'lease expired on the last attempt', updated_at = ?1
             WHERE status IN ('QUEUED', 'RUNNING') AND status = 'RUNNING'
               AND lease_expires_at < ?1 AND attempts >= max_attempts",
            now,
        )
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected())
    }
}
