//! A plan run survives `kill -9` of the daemon mid-run.

mod common;

use std::time::{Duration, Instant};

use common::{Daemon, Timing, plan_with_tasks};
use ot_client::OtApiClient;
use ot_client::domain::{RunStatus, WorkStatus};

const LEASE_MS: u64 = 1_000;

/// The daemon's default lease. Recovery must not wait for it.
const DEFAULT_LEASE_MS: u64 = 30_000;

/// How soon after the restarted daemon is ready the killed run must be reclaimed. A daemon that
/// waited for the default lease would take 30 s; one that reclaims at startup takes a few
/// milliseconds plus one 25 ms poll. 5 s sits six times below the lease and orders of magnitude
/// above scheduler noise when the whole workspace runs in parallel, so the test fails only if
/// recovery really does wait for the lease.
const RECLAIM_BOUND: Duration = Duration::from_secs(5);

/// How a killed run came back.
struct Recovery {
    /// From the restarted daemon being ready to the run being claimed a second time.
    reclaimed_in: Duration,
    /// From the kill to the run completing.
    finished_in: Duration,
}

#[tokio::test]
async fn a_run_killed_mid_task_resumes_after_restart() -> anyhow::Result<()> {
    let Recovery {
        reclaimed_in,
        finished_in,
    } = kill_and_recover(LEASE_MS).await?;
    eprintln!(
        "crash recovery (lease {LEASE_MS}ms): reclaimed in {reclaimed_in:?}, finished in {finished_in:?}"
    );
    Ok(())
}

#[tokio::test]
async fn recovery_does_not_wait_for_the_default_lease() -> anyhow::Result<()> {
    let Recovery {
        reclaimed_in,
        finished_in,
    } = kill_and_recover(DEFAULT_LEASE_MS).await?;
    eprintln!(
        "crash recovery (lease {DEFAULT_LEASE_MS}ms): reclaimed in {reclaimed_in:?}, finished in {finished_in:?}"
    );
    assert!(
        reclaimed_in < RECLAIM_BOUND,
        "reclaimed at startup, not after the lease: {reclaimed_in:?}"
    );
    Ok(())
}

/// Kill -9 a daemon mid-task, restart it, and time the reclaim and the finish.
async fn kill_and_recover(lease_ms: u64) -> anyhow::Result<Recovery> {
    let dir = tempfile::tempdir()?;
    let timing = Timing {
        lease_ms,
        stub_step_ms: if lease_ms == DEFAULT_LEASE_MS {
            50
        } else {
            300
        },
    };
    let first = Daemon::start(dir.path(), timing).await?;
    let client = first.unix().await?;
    let (plan, tasks) = plan_with_tasks(&client, 4).await?;
    let mut events = client.task_subscribe_status(Some(plan.id), None).await?;
    let run = client
        .run_start(plan.id, None, None, Some("stub".to_owned()))
        .await?;

    // Wait until task 0 is done and task 1 has started, then kill the daemon mid-task.
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.next())
            .await?
            .ok_or_else(|| anyhow::anyhow!("subscription ended"))??;
        if event.task_id == tasks[1].id && event.status == WorkStatus::InProgress {
            break;
        }
    }
    let done_before = client
        .task_get(tasks[0].id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("task 0 gone"))?;
    drop(events);
    drop(client);
    first.kill9().await?;
    let killed_at = Instant::now();

    let second = Daemon::start(dir.path(), timing).await?;
    // The reclaim clock starts once the daemon is ready, so a slow spawn or migration under load
    // does not count against it.
    let ready_at = Instant::now();
    let client = second.unix().await?;
    let interrupted = client
        .run_get(run.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("run gone"))?;
    assert_eq!(
        interrupted.status,
        RunStatus::InProgress,
        "nothing settled the killed run"
    );

    let mut reclaimed_in = None;
    let finished = loop {
        let run = client
            .run_get(run.id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("run gone"))?;
        if reclaimed_in.is_none() && run.attempts == 2 {
            reclaimed_in = Some(ready_at.elapsed());
        }
        if run.status == RunStatus::Completed {
            break run;
        }
        anyhow::ensure!(
            killed_at.elapsed() < Duration::from_secs(20),
            "run never finished: {run:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    let finished_in = killed_at.elapsed();

    assert_eq!(
        finished.attempts, 2,
        "claimed once before the crash and once after"
    );
    let after = client.task_list_by_plan(plan.id).await?;
    assert!(
        after.iter().all(|t| t.status == WorkStatus::Completed),
        "{after:?}"
    );
    assert_eq!(
        after[0].completed_at, done_before.completed_at,
        "work finished before the crash is not redone"
    );
    let reclaimed_in =
        reclaimed_in.ok_or_else(|| anyhow::anyhow!("run completed without a second claim"))?;
    Ok(Recovery {
        reclaimed_in,
        finished_in,
    })
}
