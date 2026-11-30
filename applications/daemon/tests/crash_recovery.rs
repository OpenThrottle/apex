//! A plan run survives `kill -9` of the daemon mid-run.

mod common;

use std::time::{Duration, Instant};

use common::{Daemon, Timing, plan_with_tasks};
use ot_client::OtApiClient;
use ot_client::domain::{RunStatus, WorkStatus};

const LEASE_MS: u64 = 1_000;

/// The daemon's default lease. Recovery must not wait for it.
const DEFAULT_LEASE_MS: u64 = 30_000;

#[tokio::test]
async fn a_run_killed_mid_task_resumes_after_restart() -> anyhow::Result<()> {
    let recovered_in = kill_and_recover(LEASE_MS).await?;
    eprintln!("crash recovery (lease {LEASE_MS}ms): finished in {recovered_in:?}");
    Ok(())
}

#[tokio::test]
async fn recovery_does_not_wait_for_the_default_lease() -> anyhow::Result<()> {
    let recovered_in = kill_and_recover(DEFAULT_LEASE_MS).await?;
    eprintln!("crash recovery (lease {DEFAULT_LEASE_MS}ms): finished in {recovered_in:?}");
    assert!(
        recovered_in < Duration::from_secs(1),
        "reclaimed at startup, not after the lease: {recovered_in:?}"
    );
    Ok(())
}

/// Kill -9 a daemon mid-task, restart it, and return how long after the kill the run finished.
async fn kill_and_recover(lease_ms: u64) -> anyhow::Result<Duration> {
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
    let restarted_in = killed_at.elapsed();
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

    let mut resumed_in = None;
    let finished = loop {
        let run = client
            .run_get(run.id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("run gone"))?;
        if resumed_in.is_none() && run.attempts == 2 {
            resumed_in = Some(killed_at.elapsed());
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
    let recovered_in = killed_at.elapsed();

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
    let _ = (restarted_in, resumed_in);
    Ok(recovered_in)
}
