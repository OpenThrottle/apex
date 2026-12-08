//! Lease semantics against a real SQLite file.

use std::sync::Arc;
use std::time::Duration;

use ot_jobs::{Handler, HandlerError, Job, JobStatus, Jobs, Worker, WorkerConfig};
use serde_json::json;
use tokio_util::sync::CancellationToken;

async fn jobs(lease: Duration) -> anyhow::Result<(tempfile::TempDir, Jobs)> {
    let dir = tempfile::tempdir()?;
    let pool = ot_store::open_pool(&dir.path().join("otd.db")).await?;
    Ok((dir, Jobs::new(pool, lease)))
}

#[tokio::test]
async fn a_job_is_claimed_once() -> anyhow::Result<()> {
    let (_dir, jobs) = jobs(Duration::from_secs(60)).await?;
    let job = jobs.enqueue("stub", &json!({"n": 1})).await?;

    let lease = jobs
        .claim("a")
        .await?
        .ok_or_else(|| anyhow::anyhow!("nothing claimed"))?;
    assert_eq!((lease.job.id, lease.job.attempts), (job.id, 1));
    assert!(
        jobs.claim("b").await?.is_none(),
        "a live lease is exclusive"
    );

    assert!(jobs.complete(&lease).await?);
    assert_eq!(
        jobs.get(job.id).await?.map(|j| j.status),
        Some(JobStatus::Completed)
    );
    Ok(())
}

#[tokio::test]
async fn a_poll_with_nothing_due_touches_no_row() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let pool = ot_store::open_pool(&dir.path().join("otd.db")).await?;
    let jobs = Jobs::new(pool.clone(), Duration::from_secs(60));
    // A job of each kind a poll must leave alone: held under a live lease, finished, and due later.
    jobs.enqueue("held", &json!({})).await?;
    let held = jobs
        .claim("a")
        .await?
        .ok_or_else(|| anyhow::anyhow!("nothing claimed"))?;
    jobs.enqueue("done", &json!({})).await?;
    let done = jobs
        .claim("a")
        .await?
        .ok_or_else(|| anyhow::anyhow!("nothing claimed"))?;
    assert!(jobs.complete(&done).await?);
    let later = jobs.enqueue("later", &json!({})).await?;
    sqlx::query("UPDATE jobs SET run_after = run_after + 3600000 WHERE id = ?1")
        .bind(later.id.to_string())
        .execute(&pool)
        .await?;

    let snapshot = || {
        sqlx::query_as::<_, (String, String, i64, Option<String>, Option<i64>, i64)>(
            "SELECT id, status, attempts, lease_owner, lease_expires_at, updated_at
             FROM jobs ORDER BY id",
        )
        .fetch_all(&pool)
    };
    let before = snapshot().await?;
    // So a write would stamp a different `updated_at`.
    tokio::time::sleep(Duration::from_millis(5)).await;

    assert!(jobs.claim("b").await?.is_none(), "nothing is due");
    assert_eq!(snapshot().await?, before, "the empty poll wrote nothing");
    assert!(jobs.complete(&held).await?, "the live lease is still held");
    Ok(())
}

#[tokio::test]
async fn an_expired_lease_is_reclaimed_and_the_old_holder_is_locked_out() -> anyhow::Result<()> {
    let (_dir, jobs) = jobs(Duration::from_millis(50)).await?;
    jobs.enqueue("stub", &json!({})).await?;
    let crashed = jobs
        .claim("crashed")
        .await?
        .ok_or_else(|| anyhow::anyhow!("no claim"))?;

    tokio::time::sleep(Duration::from_millis(80)).await;
    let next = jobs
        .claim("next")
        .await?
        .ok_or_else(|| anyhow::anyhow!("not reclaimed"))?;
    assert_eq!(next.job.attempts, 2);

    assert!(!jobs.heartbeat(&crashed).await?, "the old lease is gone");
    assert!(!jobs.complete(&crashed).await?, "and cannot settle the job");
    assert!(jobs.complete(&next).await?);
    Ok(())
}

#[tokio::test]
async fn a_retryable_failure_requeues_and_a_fatal_one_does_not() -> anyhow::Result<()> {
    let (_dir, jobs) = jobs(Duration::from_secs(60)).await?;
    let job = jobs.enqueue("stub", &json!({})).await?;

    let lease = jobs
        .claim("w")
        .await?
        .ok_or_else(|| anyhow::anyhow!("no claim"))?;
    assert!(jobs.fail(&lease, "flaky", Some(Duration::ZERO)).await?);
    let again = jobs
        .claim("w")
        .await?
        .ok_or_else(|| anyhow::anyhow!("not requeued"))?;
    assert_eq!(again.job.last_error.as_deref(), Some("flaky"));

    assert!(jobs.fail(&again, "broken", None).await?);
    assert_eq!(
        jobs.get(job.id).await?.map(|j| j.status),
        Some(JobStatus::Failed)
    );
    assert!(jobs.claim("w").await?.is_none());
    Ok(())
}

/// Claim a job and let its lease run out, five times: every attempt crashed.
async fn crash_every_attempt(jobs: &Jobs) -> anyhow::Result<Job> {
    let job = jobs.enqueue("stub", &json!({})).await?;
    for _ in 0..5 {
        assert!(jobs.claim("w").await?.is_some());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(job)
}

#[tokio::test]
async fn a_job_that_crashes_every_attempt_is_never_claimed_again() -> anyhow::Result<()> {
    let (_dir, jobs) = jobs(Duration::from_millis(10)).await?;
    let job = crash_every_attempt(&jobs).await?;

    // With no sweep run, the claim alone keeps it from a sixth attempt.
    assert!(jobs.claim("w").await?.is_none());
    let job = jobs
        .get(job.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?;
    assert_eq!(job.attempts, 5);
    Ok(())
}

#[tokio::test]
async fn the_sweep_fails_a_job_out_of_attempts() -> anyhow::Result<()> {
    let (_dir, jobs) = jobs(Duration::from_millis(10)).await?;
    let job = crash_every_attempt(&jobs).await?;

    assert_eq!(jobs.fail_exhausted_leases().await?, 1);
    let job = jobs
        .get(job.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?;
    assert_eq!((job.status, job.attempts), (JobStatus::Failed, 5));
    assert_eq!(
        job.last_error.as_deref(),
        Some("lease expired on the last attempt")
    );
    assert_eq!(jobs.fail_exhausted_leases().await?, 0, "only once");
    Ok(())
}

#[tokio::test]
async fn an_idle_poll_and_sweep_do_not_wait_for_the_write_lock() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let pool = ot_store::open_pool(&dir.path().join("otd.db")).await?;
    let jobs = Jobs::new(pool.clone(), Duration::from_secs(60));
    jobs.enqueue("held", &json!({})).await?;
    let held = jobs
        .claim("a")
        .await?
        .ok_or_else(|| anyhow::anyhow!("nothing claimed"))?;

    // Another connection holds the writer, as a long transaction would. A write would wait for
    // it up to the 5 s busy timeout; the reads that find nothing to do must not.
    let mut writer = pool.acquire().await?;
    sqlx::query("BEGIN IMMEDIATE").execute(&mut *writer).await?;
    let idle = tokio::time::timeout(Duration::from_secs(1), async {
        anyhow::Ok((
            jobs.claim("b").await?.is_none(),
            jobs.fail_exhausted_leases().await?,
        ))
    })
    .await;
    sqlx::query("ROLLBACK").execute(&mut *writer).await?;

    assert_eq!(idle.ok().transpose()?, Some((true, 0)), "returned at once");
    assert!(jobs.complete(&held).await?);
    Ok(())
}

struct WaitForCancel(tokio::sync::mpsc::UnboundedSender<()>);

impl Handler for WaitForCancel {
    async fn handle(&self, _job: Job, cancel: CancellationToken) -> Result<(), HandlerError> {
        cancel.cancelled().await;
        let _ = self.0.send(());
        Ok(())
    }
}

#[tokio::test]
async fn a_handler_is_cancelled_when_its_lease_is_stolen() -> anyhow::Result<()> {
    let (_dir, jobs) = jobs(Duration::from_millis(90)).await?;
    let job = jobs.enqueue("stub", &json!({})).await?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    // Once the stolen 90 ms lease runs out, a worker poll could take the job back from the thief.
    // It never polls again here: shutdown wakes it at once.
    let config = WorkerConfig {
        idle_poll: Duration::from_secs(60),
        ..WorkerConfig::default()
    };
    let worker = Worker::new(jobs.clone(), Arc::new(WaitForCancel(tx)), config);
    let (shutdown_tx, shutdown) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(worker.run(shutdown));

    // Wait until the worker holds it, then steal it: expire the lease and claim as another worker.
    while jobs.get(job.id).await?.map(|j| j.status) != Some(JobStatus::Running) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // The worker's heartbeat can renew the lease between the expiry and the claim, so expire it
    // again until the claim wins. A claim that finds nothing counts no attempt.
    let mut stolen = None;
    for _ in 0..100 {
        assert_eq!(jobs.release_orphans("thief").await?, 1);
        stolen = jobs.claim("thief").await?;
        if stolen.is_some() {
            break;
        }
    }
    let stolen = stolen.ok_or_else(|| anyhow::anyhow!("not stolen"))?;
    assert_eq!(stolen.job.attempts, 2, "the crash still counts");

    tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await?
        .ok_or_else(|| anyhow::anyhow!("handler never cancelled"))?;
    let _ = shutdown_tx.send(true);
    task.await?;
    assert!(jobs.complete(&stolen).await?, "the thief still owns it");
    Ok(())
}

#[tokio::test]
async fn a_worker_claims_only_the_kinds_it_admits() -> anyhow::Result<()> {
    use ot_jobs::KindFilter;

    let (_dir, jobs) = jobs(Duration::from_secs(60)).await?;
    let long = jobs.enqueue("plan_run", &json!({})).await?;
    let short = jobs.enqueue("search_index", &json!({})).await?;
    assert!(jobs.has_queued("search_index").await?);
    assert!(!jobs.has_queued("nothing").await?);

    // The long job is older, but a lane for the short kind skips it.
    let only = KindFilter::Only(vec!["search_index".to_owned()]);
    let lease = jobs
        .claim_kinds("fast", &only)
        .await?
        .ok_or_else(|| anyhow::anyhow!("nothing claimed"))?;
    assert_eq!(lease.job.id, short.id);
    assert!(jobs.claim_kinds("fast", &only).await?.is_none());
    assert!(
        !jobs.has_queued("search_index").await?,
        "claimed, no longer waiting"
    );

    let except = KindFilter::Except(vec!["plan_run".to_owned()]);
    assert!(jobs.claim_kinds("other", &except).await?.is_none());
    let lease = jobs
        .claim_kinds("slow", &KindFilter::Except(vec!["search_index".to_owned()]))
        .await?
        .ok_or_else(|| anyhow::anyhow!("nothing claimed"))?;
    assert_eq!(lease.job.id, long.id);
    Ok(())
}

struct Done(tokio::sync::mpsc::UnboundedSender<uuid::Uuid>);

impl Handler for Done {
    async fn handle(&self, job: Job, _cancel: CancellationToken) -> Result<(), HandlerError> {
        let _ = self.0.send(job.id);
        Ok(())
    }
}

#[tokio::test]
async fn an_idle_worker_wakes_for_an_enqueue_and_for_the_due_watch() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let pool = ot_store::open_pool(&dir.path().join("otd.db")).await?;
    let jobs = Jobs::new(pool.clone(), Duration::from_secs(60));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    // It would not look again on its own for a minute.
    let config = WorkerConfig {
        idle_poll: Duration::from_secs(60),
        ..WorkerConfig::default()
    };
    let worker = Worker::new(jobs.clone(), Arc::new(Done(tx)), config);
    let (shutdown_tx, shutdown) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(worker.run(shutdown));
    tokio::time::sleep(Duration::from_millis(50)).await;

    // An enqueue wakes it.
    let job = jobs.enqueue("stub", &json!({})).await?;
    let ran = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await?;
    assert_eq!(ran, Some(job.id));

    // A job inserted in another crate's transaction announces nothing: the due watch finds it.
    let mut tx = pool.begin().await?;
    let quiet = jobs.enqueue_in(&mut tx, "stub", &json!({})).await?;
    tx.commit().await?;
    let watch = tokio::spawn({
        let jobs = jobs.clone();
        let shutdown = shutdown_tx.subscribe();
        async move { jobs.watch_due(Duration::from_millis(20), shutdown).await }
    });
    let ran = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await?;
    assert_eq!(ran, Some(quiet.id));

    let _ = shutdown_tx.send(true);
    task.await?;
    watch.await?;
    Ok(())
}

#[tokio::test]
async fn a_lower_priority_number_is_claimed_first_then_the_oldest() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let pool = ot_store::open_pool(&dir.path().join("otd.db")).await?;
    let jobs = Jobs::new(pool.clone(), Duration::from_secs(60));
    // An agent's run (1) queued first, then two user runs (0): the user runs go first, oldest
    // first, and the agent's waits for a free slot.
    let mut conn = pool.acquire().await?;
    let agent = jobs
        .enqueue_ranked_in(&mut conn, "plan_run", &json!({"n": 1}), 1)
        .await?;
    tokio::time::sleep(Duration::from_millis(2)).await;
    let first = jobs
        .enqueue_ranked_in(&mut conn, "plan_run", &json!({"n": 2}), 0)
        .await?;
    tokio::time::sleep(Duration::from_millis(2)).await;
    let second = jobs
        .enqueue_in(&mut conn, "plan_run", &json!({"n": 3}))
        .await?;
    drop(conn);

    let mut order = Vec::new();
    while let Some(lease) = jobs.claim("slot").await? {
        order.push(lease.job.id);
    }
    assert_eq!(order, vec![first.id, second.id, agent.id]);
    Ok(())
}

#[tokio::test]
async fn a_slotted_worker_claims_only_while_its_slot_is_open() -> anyhow::Result<()> {
    let (_dir, jobs) = jobs(Duration::from_secs(60)).await?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let config = WorkerConfig {
        idle_poll: Duration::from_millis(20),
        ..WorkerConfig::default()
    };
    // Slot 1 of a pool with one open slot: closed.
    let (open_tx, open) = tokio::sync::watch::channel(1_usize);
    let worker = Worker::new(jobs.clone(), Arc::new(Done(tx)), config).with_slot(1, open);
    let (shutdown_tx, shutdown) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(worker.run(shutdown));

    let job = jobs.enqueue("plan_run", &json!({})).await?;
    assert!(
        tokio::time::timeout(Duration::from_millis(150), rx.recv())
            .await
            .is_err(),
        "a closed slot claims nothing"
    );
    assert_eq!(
        jobs.get(job.id).await?.map(|j| j.status),
        Some(JobStatus::Queued),
        "the job waits as queued"
    );

    // A second slot opens: the worker claims at once.
    open_tx.send(2)?;
    let ran = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await?;
    assert_eq!(ran, Some(job.id));

    // Closed again: it stops claiming, and shutdown still ends it.
    open_tx.send(1)?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let later = jobs.enqueue("plan_run", &json!({})).await?;
    assert!(
        tokio::time::timeout(Duration::from_millis(150), rx.recv())
            .await
            .is_err()
    );
    assert_eq!(
        jobs.get(later.id).await?.map(|j| j.status),
        Some(JobStatus::Queued)
    );
    let _ = shutdown_tx.send(true);
    tokio::time::timeout(Duration::from_secs(2), task).await??;
    Ok(())
}
