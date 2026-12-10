//! The stale-run sweep, `run.start` options, `message.list` and the parent-cycle check through a
//! real `otd`.

use std::time::Duration;

use crate::common::{Daemon, Timing, is_code, new_task, plan_with_tasks};
use ot_client::domain::{
    MessageKind, MessageStatus, NewRepository, Patch, PlanId, PlanPatch, PlanRun, RunId, RunStatus,
    TaskPatch,
};
use ot_client::{Client, OtApiClient, codes};

async fn wait_for(
    client: &Client,
    id: RunId,
    what: &str,
    done: impl Fn(&PlanRun) -> bool,
) -> anyhow::Result<PlanRun> {
    for _ in 0..300 {
        if let Some(run) = client.run_get(id).await?
            && done(&run)
        {
            return Ok(run);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    anyhow::bail!("run never {what}")
}

#[tokio::test]
async fn a_run_whose_job_exhausted_its_attempts_is_settled_stale() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    // The stub holds each task for a minute, so every daemon is killed mid-run.
    let timing = Timing {
        lease_ms: 30_000,
        stub_step_ms: 60_000,
    };
    let sweep = ["--sweep-ms", "100"];
    let otd = Daemon::start_with(dir.path(), timing, &sweep).await?;
    let client = otd.unix().await?;
    let (plan, _) = plan_with_tasks(&client, 1).await?;
    let run = client
        .run_start(plan.id, None, None, Some("stub".to_owned()))
        .await?;
    let max_attempts = 5;
    let mut current = otd;
    drop(client);
    for attempt in 1..=max_attempts {
        let client = current.unix().await?;
        let seen = wait_for(&client, run.id, "was attempted", |r| r.attempts >= attempt).await?;
        assert_eq!(seen.status, RunStatus::InProgress, "{seen:?}");
        drop(client);
        current.kill9().await?;
        current = Daemon::start_with(dir.path(), timing, &sweep).await?;
    }
    // The last start finds the job out of attempts: the queue fails it without a handler, and
    // the sweep settles the run it left open.
    let client = current.unix().await?;
    let stale = wait_for(&client, run.id, "settled", |r| r.status.is_settled()).await?;
    assert_eq!(stale.status, RunStatus::Stale, "{stale:?}");
    assert_eq!(stale.attempts, max_attempts);
    let reason = stale.settled_reason.as_deref().unwrap_or_default();
    assert!(reason.contains("failed"), "{reason}");
    assert!(stale.settled_at.is_some());
    Ok(())
}

#[tokio::test]
async fn an_interactive_run_whose_heartbeat_stops_goes_stale_and_a_live_one_does_not()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let timing = Timing {
        lease_ms: 5_000,
        stub_step_ms: 400,
    };
    let args = ["--stale-run-ms", "600", "--sweep-ms", "100"];
    let otd = Daemon::start_with(dir.path(), timing, &args).await?;
    let client = otd.unix().await?;
    let (plan, _) = plan_with_tasks(&client, 3).await?;

    let silent = client
        .run_register(plan.id, Some("m".to_owned()), Some("b".to_owned()), None)
        .await?;
    let alive = client
        .run_register(plan.id, Some("m".to_owned()), Some("b".to_owned()), None)
        .await?;
    // A job-backed run takes longer than the heartbeat timeout, with a live lease throughout.
    let backed = client
        .run_start(plan.id, None, None, Some("stub".to_owned()))
        .await?;

    let stale = {
        let mut stale = None;
        for _ in 0..100 {
            client.run_heartbeat(alive.id).await?;
            let run = client.run_get(silent.id).await?.expect("run");
            if run.status.is_settled() {
                stale = Some(run);
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        stale.ok_or_else(|| anyhow::anyhow!("the silent run never went stale"))?
    };
    assert_eq!(stale.status, RunStatus::Stale);
    assert!(
        stale
            .settled_reason
            .as_deref()
            .is_some_and(|r| r.contains("heartbeat")),
        "{stale:?}"
    );
    assert_eq!(
        client.run_get(alive.id).await?.map(|r| r.status),
        Some(RunStatus::InProgress)
    );
    let finished = wait_for(&client, backed.id, "settled", |r| r.status.is_settled()).await?;
    assert_eq!(finished.status, RunStatus::Completed, "{finished:?}");
    Ok(())
}

#[tokio::test]
async fn run_start_records_the_model_branch_and_driver() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let timing = Timing {
        lease_ms: 5_000,
        stub_step_ms: 20,
    };
    let otd = Daemon::start(dir.path(), timing).await?;
    let client = otd.unix().await?;
    let (plan, _) = plan_with_tasks(&client, 1).await?;
    let (second, _) = plan_with_tasks(&client, 1).await?;
    let (third, _) = plan_with_tasks(&client, 1).await?;
    // An agent run is refused before it is queued unless its plan has a repository to run in.
    let repository = client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    for plan in [&plan, &second, &third] {
        client
            .plan_update(
                plan.id,
                PlanPatch {
                    repository_id: Patch::Set(repository.id.to_string()),
                    ..PlanPatch::default()
                },
            )
            .await?;
    }

    let plain = client.run_start(plan.id, None, None, None).await?;
    // Each start is a loop, and a plan holds one active loop at a time (OT plan 01a25266).
    let again = client.run_start(plan.id, None, None, None).await;
    assert!(is_code(&again, codes::LOOP_REFUSED), "{again:?}");
    assert_eq!(
        (plain.driver.as_str(), plain.model, plain.branch),
        ("claude", None, None),
        "claude is the default driver"
    );
    let full = client
        .run_start(
            second.id,
            Some("opus".into()),
            Some("feat/x".into()),
            Some("claude".into()),
        )
        .await?;
    assert_eq!(full.driver, "claude");
    assert_eq!(full.model.as_deref(), Some("opus"));
    assert_eq!(full.branch.as_deref(), Some("feat/x"));
    let stored = client.run_get(full.id).await?.expect("run");
    assert_eq!(
        (stored.driver, stored.model, stored.branch),
        (full.driver, full.model, full.branch)
    );
    let partial = client
        .run_start(third.id, Some("sonnet".into()), None, None)
        .await?;
    assert_eq!(
        (partial.driver.as_str(), partial.model.as_deref()),
        ("claude", Some("sonnet"))
    );
    let blank = client
        .run_start(plan.id, Some("  ".into()), None, None)
        .await;
    assert!(is_code(&blank, codes::INVALID), "{blank:?}");
    Ok(())
}

#[tokio::test]
async fn message_list_shows_messages_oldest_first_without_delivering_them() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(
        dir.path(),
        Timing {
            lease_ms: 5_000,
            stub_step_ms: 20,
        },
    )
    .await?;
    let client = otd.unix().await?;
    let (plan, _) = plan_with_tasks(&client, 0).await?;
    for (kind, body) in [
        (MessageKind::Queue, "first"),
        (MessageKind::Steer, "second"),
    ] {
        client.message_post(plan.id, kind, body.to_owned()).await?;
    }
    let bodies = |msgs: Vec<ot_client::domain::PlanMessage>| {
        msgs.into_iter().map(|m| m.body).collect::<Vec<_>>()
    };
    assert_eq!(
        bodies(client.message_list(plan.id, None).await?),
        ["first", "second"]
    );
    assert_eq!(
        bodies(
            client
                .message_list(plan.id, Some(MessageStatus::Delivered))
                .await?
        ),
        Vec::<String>::new()
    );
    assert_eq!(client.message_claim(plan.id, None, None).await?.len(), 2);
    assert_eq!(
        bodies(
            client
                .message_list(plan.id, Some(MessageStatus::Delivered))
                .await?
        ),
        ["first", "second"]
    );
    assert!(
        client
            .message_list(plan.id, Some(MessageStatus::Pending))
            .await?
            .is_empty()
    );
    assert!(
        client
            .message_list(PlanId::new_v7(), None)
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn a_task_cannot_be_parented_into_a_cycle() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(
        dir.path(),
        Timing {
            lease_ms: 5_000,
            stub_step_ms: 20,
        },
    )
    .await?;
    let client = otd.unix().await?;
    let (plan, tasks) = plan_with_tasks(&client, 1).await?;
    let mut b = new_task(plan.id, "b");
    b.parent_task_id = Some(tasks[0].id);
    let b = client.task_create(b).await?;
    let mut c = new_task(plan.id, "c");
    c.parent_task_id = Some(b.id);
    let c = client.task_create(c).await?;

    let cycle = client
        .task_update(
            tasks[0].id,
            TaskPatch {
                parent_task_id: Patch::Set(c.id),
                ..TaskPatch::default()
            },
        )
        .await;
    assert!(is_code(&cycle, codes::INVALID), "{cycle:?}");
    assert_eq!(
        client
            .task_get(tasks[0].id)
            .await?
            .expect("a")
            .parent_task_id,
        None
    );
    Ok(())
}
