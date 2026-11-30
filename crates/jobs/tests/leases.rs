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

#[tokio::test]
async fn a_job_that_crashes_every_attempt_ends_failed() -> anyhow::Result<()> {
    let (_dir, jobs) = jobs(Duration::from_millis(10)).await?;
    let job = jobs.enqueue("stub", &json!({})).await?;
    for _ in 0..5 {
        assert!(jobs.claim("w").await?.is_some());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(jobs.claim("w").await?.is_none());
    let job = jobs
        .get(job.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?;
    assert_eq!((job.status, job.attempts), (JobStatus::Failed, 5));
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
    let worker = Worker::new(
        jobs.clone(),
        Arc::new(WaitForCancel(tx)),
        WorkerConfig::default(),
    );
    let (shutdown_tx, shutdown) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(worker.run(shutdown));

    // Wait until the worker holds it, then steal it: expire the lease and claim as another worker.
    while jobs.get(job.id).await?.map(|j| j.status) != Some(JobStatus::Running) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(jobs.release_orphans("thief").await?, 1);
    let stolen = jobs
        .claim("thief")
        .await?
        .ok_or_else(|| anyhow::anyhow!("not stolen"))?;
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
