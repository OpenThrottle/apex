//! The API end to end: a real `otd`, real sockets, the typed client.

use std::time::Duration;

use crate::common::{Daemon, Timing, new_task, plan_with_tasks};
use ot_client::domain::{Patch, PlanId, PlanPatch, RunStatus, TaskPatch, WorkStatus};
use ot_client::{ClientError, OtApiClient, codes};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

#[tokio::test]
async fn both_transports_see_the_same_data() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let (unix, tcp) = (otd.unix().await?, otd.tcp().await?);

    assert_eq!(unix.ping().await?, "pong");
    let (plan, tasks) = plan_with_tasks(&unix, 2).await?;
    assert_eq!(tcp.plan_get(plan.id).await?, Some(plan.clone()));
    assert_eq!(tcp.task_list_by_plan(plan.id).await?, tasks);

    let task = &tasks[0];
    let updated = tcp
        .task_update(task.id, TaskPatch::status(WorkStatus::Blocked))
        .await?;
    assert_eq!(updated.status, WorkStatus::Blocked);
    assert_eq!(unix.task_get(task.id).await?, Some(updated));
    assert!(tcp.plan_list().await?.iter().any(|p| p.id == plan.id));
    Ok(())
}

#[tokio::test]
async fn errors_carry_typed_codes() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;

    let missing = client
        .task_create(new_task(PlanId::new_v7(), "orphan"))
        .await;
    assert!(
        matches!(&missing, Err(ClientError::Call(e)) if e.code() == codes::NOT_FOUND),
        "{missing:?}"
    );

    let blank = client.task_create(new_task(PlanId::new_v7(), " ")).await;
    assert!(
        matches!(&blank, Err(ClientError::Call(e)) if e.code() == codes::INVALID),
        "{blank:?}"
    );

    assert_eq!(client.plan_get(PlanId::new_v7()).await?, None);
    Ok(())
}

#[tokio::test]
async fn a_subscriber_sees_a_run_move_every_task() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.tcp().await?;
    let (plan, tasks) = plan_with_tasks(&client, 3).await?;
    let (other, _) = plan_with_tasks(&client, 1).await?;

    let mut events = client.task_subscribe_status(Some(plan.id), None).await?;
    client
        .run_start(other.id, None, None, Some("stub".to_owned()))
        .await?;
    let run = client
        .run_start(plan.id, None, None, Some("stub".to_owned()))
        .await?;
    // `other`'s one-task stub run can finish under load before `run_start` reads the run back,
    // letting the runner claim this one first: either state is a run that has not finished.
    assert!(
        matches!(run.status, RunStatus::Queued | RunStatus::InProgress),
        "{:?}",
        run.status
    );

    let mut seen = Vec::new();
    while seen.len() < 6 {
        let event = tokio::time::timeout(Duration::from_secs(10), events.next())
            .await?
            .ok_or_else(|| anyhow::anyhow!("subscription ended"))??;
        assert_eq!(event.plan_id, plan.id, "the plan filter holds");
        seen.push((event.task_id, event.status));
    }
    let expected: Vec<_> = tasks
        .iter()
        .flat_map(|t| {
            [
                (t.id, WorkStatus::InProgress),
                (t.id, WorkStatus::Completed),
            ]
        })
        .collect();
    assert_eq!(seen, expected);

    let finished = wait_for_run(&client, run.id).await?;
    assert_eq!(
        (finished.status, finished.attempts),
        (RunStatus::Completed, 1)
    );
    assert_eq!(
        client.plan_get(plan.id).await?.map(|p| p.status),
        Some(WorkStatus::Completed)
    );
    Ok(())
}

#[tokio::test]
async fn a_reconnecting_subscriber_replays_what_it_missed_then_goes_live() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let writer = otd.unix().await?;
    let (plan, tasks) = plan_with_tasks(&writer, 3).await?;
    let (other, other_tasks) = plan_with_tasks(&writer, 1).await?;

    // The phone connects, sees one change, and goes away.
    let phone = otd.tcp().await?;
    let mut events = phone.task_subscribe_status(Some(plan.id), None).await?;
    writer
        .task_update(tasks[0].id, TaskPatch::status(WorkStatus::InProgress))
        .await?;
    let first = next_event(&mut events).await?;
    assert_eq!(
        (first.task_id, first.status),
        (tasks[0].id, WorkStatus::InProgress)
    );
    drop(events);
    drop(phone);

    // Changes it misses, with another plan's mixed in.
    let missed = [
        (tasks[0].id, WorkStatus::Completed),
        (tasks[1].id, WorkStatus::InProgress),
        (tasks[1].id, WorkStatus::Blocked),
    ];
    for (id, status) in missed {
        writer.task_update(id, TaskPatch::status(status)).await?;
        writer
            .task_update(other_tasks[0].id, TaskPatch::status(status))
            .await?;
    }
    let _ = other;

    // It comes back with the last id it saw: every missed change arrives, in order, no repeats.
    let phone = otd.tcp().await?;
    let mut events = phone
        .task_subscribe_status(Some(plan.id), Some(first.event_id))
        .await?;
    let mut replayed = Vec::new();
    for _ in 0..missed.len() {
        replayed.push(next_event(&mut events).await?);
    }
    assert_eq!(
        replayed
            .iter()
            .map(|e| (e.task_id, e.status))
            .collect::<Vec<_>>(),
        missed
    );
    assert!(replayed.iter().all(|e| e.plan_id == plan.id));
    assert!(replayed.windows(2).all(|w| w[0].event_id < w[1].event_id));
    assert!(replayed[0].event_id > first.event_id);

    // Then live, with nothing from the replay sent again.
    writer
        .task_update(tasks[2].id, TaskPatch::status(WorkStatus::Skipped))
        .await?;
    let live = next_event(&mut events).await?;
    assert_eq!(
        (live.task_id, live.status),
        (tasks[2].id, WorkStatus::Skipped)
    );
    assert!(live.event_id > replayed[2].event_id);
    Ok(())
}

#[tokio::test]
async fn patches_can_clear_nullable_fields_and_absent_fields_are_kept() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let (plan, tasks) = plan_with_tasks(&client, 1).await?;
    let task = tasks[0].id;

    let set = PlanPatch {
        description: Patch::Set("why".to_owned()),
        summary: Patch::Set("what happened".to_owned()),
        ..PlanPatch::default()
    };
    let updated = client.plan_update(plan.id, set).await?;
    assert_eq!(updated.description.as_deref(), Some("why"));
    assert_eq!(updated.summary.as_deref(), Some("what happened"));

    // Absent fields leave both values alone.
    let updated = client
        .plan_update(
            plan.id,
            PlanPatch {
                title: Some("renamed".to_owned()),
                ..PlanPatch::default()
            },
        )
        .await?;
    assert_eq!(updated.title, "renamed");
    assert_eq!(updated.description.as_deref(), Some("why"));
    assert_eq!(updated.summary.as_deref(), Some("what happened"));

    // Clear one, keep the other.
    let updated = client
        .plan_update(
            plan.id,
            PlanPatch {
                description: Patch::Clear,
                ..PlanPatch::default()
            },
        )
        .await?;
    assert_eq!(updated.description, None);
    assert_eq!(updated.summary.as_deref(), Some("what happened"));

    // The same for tasks.
    client
        .task_update(
            task,
            TaskPatch {
                description: Patch::Set("d".to_owned()),
                summary: Patch::Set("s".to_owned()),
                ..TaskPatch::default()
            },
        )
        .await?;
    let updated = client
        .task_update(
            task,
            TaskPatch {
                description: Patch::Clear,
                summary: Patch::Clear,
                ..TaskPatch::default()
            },
        )
        .await?;
    assert_eq!((updated.description, updated.summary), (None, None));
    assert_eq!(
        client.task_get(task).await?.map(|t| t.title),
        Some("task 0".to_owned())
    );
    Ok(())
}

async fn next_event(
    events: &mut ot_client::Subscription<ot_client::TaskStatusChanged>,
) -> anyhow::Result<ot_client::TaskStatusChanged> {
    Ok(tokio::time::timeout(Duration::from_secs(10), events.next())
        .await?
        .ok_or_else(|| anyhow::anyhow!("subscription ended"))??)
}

async fn wait_for_run(
    client: &ot_client::Client,
    id: ot_client::domain::RunId,
) -> anyhow::Result<ot_client::domain::PlanRun> {
    for _ in 0..200 {
        if let Some(run) = client.run_get(id).await?
            && matches!(run.status, RunStatus::Completed | RunStatus::Failed)
        {
            return Ok(run);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    anyhow::bail!("run did not finish")
}

#[tokio::test]
async fn task_next_is_callable_through_the_client() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.tcp().await?;
    let (plan, tasks) = plan_with_tasks(&client, 2).await?;

    let next = client.task_next(plan.id).await?;
    assert_eq!(next.task.map(|t| t.id), Some(tasks[0].id));
    assert_eq!(next.open_count, 2);

    client
        .task_update(tasks[0].id, TaskPatch::status(WorkStatus::Completed))
        .await?;
    client
        .task_update(tasks[1].id, TaskPatch::status(WorkStatus::Blocked))
        .await?;
    let next = client.task_next(plan.id).await?;
    assert_eq!(next.task, None);
    assert_eq!(next.open_count, 0);
    Ok(())
}
