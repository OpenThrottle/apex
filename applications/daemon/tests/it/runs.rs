//! Plan runs through a real `otd`: daemon-started runs the stub runner executes, and interactive
//! runs an agent session registers and drives itself.

use std::time::Duration;

use crate::common::{Daemon, Timing, is_code, plan_with_tasks};
use ot_client::domain::{Patch, PlanId, PlanPatch, PlanRun, RunId, RunStatus, WorkStatus};
use ot_client::{Client, OtApiClient, codes};
use serde_json::{Value, json};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

/// [`FAST`] with a stub step slow enough that a run started by the test is still in flight when
/// the test reads it back, however loaded the machine is.
const IN_FLIGHT: Timing = Timing {
    stub_step_ms: 250,
    ..FAST
};

async fn wait_until_settled(client: &Client, id: RunId) -> anyhow::Result<PlanRun> {
    for _ in 0..200 {
        if let Some(run) = client.run_get(id).await?
            && run.status.is_settled()
        {
            return Ok(run);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    anyhow::bail!("run did not settle")
}

#[tokio::test]
async fn a_started_run_has_a_row_and_a_job_and_settles_when_the_runner_finishes()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), IN_FLIGHT).await?;
    let client = otd.unix().await?;
    let (plan, _) = plan_with_tasks(&client, 2).await?;

    let queued = client
        .run_start(plan.id, None, None, Some("stub".to_owned()))
        .await?;
    // The start reads the run back after queueing its job, so the runner may already have
    // claimed it: either it is still queued, or claimed once and in progress.
    assert!(
        matches!(
            (queued.status, queued.attempts),
            (RunStatus::Queued, 0) | (RunStatus::InProgress, 1)
        ),
        "queued, or claimed by the runner: {:?} after {} attempts",
        queued.status,
        queued.attempts
    );
    assert_eq!(queued.plan_id, plan.id);
    assert!(queued.job_id.is_some(), "the job that executes it");
    assert_eq!(queued.settled_at, None);
    assert_eq!(
        client.run_get(queued.id).await?.map(|r| r.id),
        Some(queued.id)
    );

    let finished = wait_until_settled(&client, queued.id).await?;
    assert_eq!(finished.status, RunStatus::Completed);
    assert_eq!(finished.attempts, 1);
    assert_eq!(finished.job_id, queued.job_id);
    assert!(finished.settled_at.is_some());
    assert!(finished.last_heartbeat_at.is_some());
    assert_eq!(finished.driver, "stub");
    assert_eq!(
        client.plan_get(plan.id).await?.map(|p| p.status),
        Some(WorkStatus::Completed)
    );

    let second = client
        .run_start(plan.id, None, None, Some("stub".to_owned()))
        .await?;
    let runs = client.run_list(plan.id).await?;
    assert_eq!(
        runs.iter().map(|r| r.id).collect::<Vec<_>>(),
        [second.id, queued.id],
        "newest first"
    );

    let ghost = client
        .run_start(PlanId::new_v7(), None, None, Some("stub".to_owned()))
        .await;
    assert!(is_code(&ghost, codes::NOT_FOUND), "{ghost:?}");
    assert_eq!(client.run_get(RunId::new_v7()).await?, None);
    Ok(())
}

async fn configure_run(client: &Client, plan: PlanId, config: Value) -> anyhow::Result<()> {
    client
        .plan_update(
            plan,
            PlanPatch {
                run_config: Patch::Set(config),
                ..PlanPatch::default()
            },
        )
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_start_that_names_no_driver_or_model_takes_the_ones_the_plan_is_configured_for()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;

    // What `ot` and MCP send: no driver at all.
    let (configured, _) = plan_with_tasks(&client, 1).await?;
    configure_run(
        &client,
        configured.id,
        json!({"version": 1, "run": {"driver": " stub ", "model": "opus", "effort": "high"}}),
    )
    .await?;
    let run = client.run_start(configured.id, None, None, None).await?;
    assert_eq!(run.driver, "stub", "the plan's run.driver, not claude");
    assert_eq!(
        run.model.as_deref(),
        Some("opus"),
        "the model the run is pinned to"
    );
    let settled = wait_until_settled(&client, run.id).await?;
    assert_eq!(
        (settled.status, settled.driver.as_str()),
        (RunStatus::Completed, "stub"),
        "the stub runner executed it"
    );

    // A driver the caller names still wins over the plan's.
    let (overridden, _) = plan_with_tasks(&client, 1).await?;
    configure_run(&client, overridden.id, json!({"run": {"driver": "codex"}})).await?;
    let run = client
        .run_start(overridden.id, None, None, Some("stub".to_owned()))
        .await?;
    assert_eq!(run.driver, "stub");
    assert_eq!(
        run.model, None,
        "nothing pinned: each task's model is routed"
    );
    assert_eq!(
        wait_until_settled(&client, run.id).await?.status,
        RunStatus::Completed
    );
    Ok(())
}

#[tokio::test]
async fn a_cancel_request_stops_the_stub_runner_and_settles_the_run_cancelled() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let slow = Timing {
        lease_ms: 5_000,
        stub_step_ms: 300,
    };
    let otd = Daemon::start(dir.path(), slow).await?;
    let client = otd.unix().await?;
    let (plan, _) = plan_with_tasks(&client, 5).await?;
    let mut events = client.task_subscribe_status(Some(plan.id), None).await?;

    let run = client
        .run_start(plan.id, None, None, Some("stub".to_owned()))
        .await?;
    // Wait for the runner to be mid-task, then ask it to stop.
    let first = tokio::time::timeout(Duration::from_secs(10), events.next())
        .await?
        .ok_or_else(|| anyhow::anyhow!("subscription ended"))??;
    assert_eq!(first.status, WorkStatus::InProgress);
    let asked = client.run_request_cancel(run.id).await?;
    assert!(asked.cancel_requested_at.is_some());
    assert!(!asked.status.is_settled(), "a request is not a settle");

    let settled = wait_until_settled(&client, run.id).await?;
    assert_eq!(settled.status, RunStatus::Cancelled);
    assert_eq!(settled.cancel_requested_at, asked.cancel_requested_at);
    let tasks = client.task_list_by_plan(plan.id).await?;
    assert!(
        tasks.iter().any(|t| !t.status.is_resolved()),
        "it stopped before the end: {tasks:?}"
    );
    assert_ne!(
        client.plan_get(plan.id).await?.map(|p| p.status),
        Some(WorkStatus::Completed)
    );
    Ok(())
}

#[tokio::test]
async fn an_interactive_run_is_registered_kept_alive_and_settled_once() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.tcp().await?;
    let (plan, _) = plan_with_tasks(&client, 1).await?;

    let run = client
        .run_register(
            plan.id,
            Some("opus".to_owned()),
            Some("feat/x".to_owned()),
            None,
        )
        .await?;
    assert_eq!(run.status, RunStatus::InProgress);
    assert_eq!(
        (
            run.model.as_deref(),
            run.branch.as_deref(),
            run.driver.as_str()
        ),
        (Some("opus"), Some("feat/x"), "claude")
    );
    assert_eq!(
        (run.job_id, run.checkout.clone()),
        (None, None),
        "no job, no checkout yet"
    );
    let started = run
        .last_heartbeat_at
        .ok_or_else(|| anyhow::anyhow!("no heartbeat"))?;

    let with_checkout = client
        .run_set_checkout(run.id, ot_platform::abs!("/work/feat-x").to_owned())
        .await?;
    assert_eq!(
        with_checkout.checkout.as_deref(),
        Some(ot_platform::abs!("/work/feat-x"))
    );

    tokio::time::sleep(Duration::from_millis(5)).await;
    let beat = client.run_heartbeat(run.id).await?;
    assert!(beat.last_heartbeat_at > Some(started));
    assert_eq!(beat.cancel_requested_at, None);

    // The stop request reaches the run through its next heartbeat.
    client.run_request_cancel(run.id).await?;
    let beat = client.run_heartbeat(run.id).await?;
    assert!(beat.cancel_requested_at.is_some());
    assert_eq!(beat.status, RunStatus::InProgress);

    let done = client
        .run_settle(
            run.id,
            RunStatus::Completed,
            Some("abc1234".to_owned()),
            Some(42),
            None,
        )
        .await?;
    assert!(done.changed);
    let done = done.run;
    assert_eq!(done.status, RunStatus::Completed);
    assert_eq!(
        (done.head_sha.as_deref(), done.pr_number),
        (Some("abc1234"), Some(42))
    );
    assert!(done.settled_at.is_some());

    // Settling twice is a no-op: same status, same commit, same settle time.
    let again = client
        .run_settle(
            run.id,
            RunStatus::Failed,
            Some("other".to_owned()),
            Some(7),
            Some("late".to_owned()),
        )
        .await?;
    assert!(!again.changed, "{again:?}");
    assert_eq!(again.run, done);
    assert_eq!(client.run_heartbeat(run.id).await?, done);
    assert_eq!(client.run_get(run.id).await?, Some(done));
    Ok(())
}

#[tokio::test]
async fn run_methods_reject_bad_input_and_unknown_runs() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let (plan, _) = plan_with_tasks(&client, 0).await?;
    let run = client
        .run_register(
            plan.id,
            Some("opus".to_owned()),
            Some("b".to_owned()),
            Some("codex".to_owned()),
        )
        .await?;
    assert_eq!(run.driver, "codex");

    for open in [RunStatus::Queued, RunStatus::InProgress] {
        let refused = client.run_settle(run.id, open, None, None, None).await;
        assert!(is_code(&refused, codes::INVALID), "{open}: {refused:?}");
    }
    let bad_pr = client
        .run_settle(run.id, RunStatus::Completed, None, Some(0), None)
        .await;
    assert!(is_code(&bad_pr, codes::INVALID), "{bad_pr:?}");
    let blank = client
        .run_register(plan.id, Some(" ".to_owned()), Some("b".to_owned()), None)
        .await;
    assert!(is_code(&blank, codes::INVALID), "{blank:?}");
    let no_plan = client
        .run_register(
            PlanId::new_v7(),
            Some("opus".to_owned()),
            Some("b".to_owned()),
            None,
        )
        .await;
    assert!(is_code(&no_plan, codes::NOT_FOUND), "{no_plan:?}");

    let ghost = RunId::new_v7();
    assert!(is_code(
        &client.run_heartbeat(ghost).await,
        codes::NOT_FOUND
    ));
    assert!(is_code(
        &client.run_request_cancel(ghost).await,
        codes::NOT_FOUND
    ));
    assert!(is_code(
        &client.run_set_checkout(ghost, "/x".to_owned()).await,
        codes::NOT_FOUND
    ));
    assert!(is_code(
        &client
            .run_settle(ghost, RunStatus::Failed, None, None, None)
            .await,
        codes::NOT_FOUND
    ));
    // The run survived all of that, still open.
    assert_eq!(
        client.run_get(run.id).await?.map(|r| r.status),
        Some(RunStatus::InProgress)
    );
    Ok(())
}

#[tokio::test]
async fn an_interactive_run_may_leave_its_model_and_branch_unset() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let (plan, _) = plan_with_tasks(&client, 0).await?;
    let run = client.run_register(plan.id, None, None, None).await?;
    assert_eq!((run.model, run.branch), (None, None));
    assert_eq!(run.status, RunStatus::InProgress);
    assert_eq!(run.driver, "claude");
    Ok(())
}
