//! Plans and tasks against a real SQLite file.

use ot_api::domain::{NewPlan, NewTask, Patch, PlanId, PlanPatch, TaskPatch, WorkStatus};
use ot_store::{Store, StoreError};

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("nested/otd.db")).await?;
    Ok((dir, store))
}

fn new_plan(title: &str) -> NewPlan {
    NewPlan {
        title: title.to_owned(),
        author: "visormatt".to_owned(),
        category: "spike".to_owned(),
        ..NewPlan::default()
    }
}

fn new_task(plan_id: PlanId, title: &str) -> NewTask {
    NewTask::new(plan_id, title)
}

#[tokio::test]
async fn plans_round_trip_and_list_newest_first() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let first = store.create_plan(new_plan("first")).await?;
    let second = store.create_plan(new_plan("second")).await?;

    assert_eq!(first.status, WorkStatus::Pending);
    assert_eq!(store.get_plan(first.id).await?, Some(first.clone()));
    let ids: Vec<_> = store
        .list_plans()
        .await?
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(ids, vec![second.id, first.id]);
    Ok(())
}

#[tokio::test]
async fn a_v1_id_is_kept() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let v1: PlanId = "9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8".parse()?;
    let plan = store
        .create_plan(NewPlan {
            id: Some(v1),
            ..new_plan("imported")
        })
        .await?;
    assert_eq!(plan.id, v1);
    Ok(())
}

#[tokio::test]
async fn completing_stamps_completed_at_and_reopening_clears_it() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("p")).await?;
    let done = store
        .update_plan(
            plan.id,
            PlanPatch {
                status: Some(WorkStatus::Completed),
                ..PlanPatch::default()
            },
        )
        .await?;
    assert!(done.completed_at.is_some());
    assert_eq!(done.title, "p", "fields not in the patch are kept");

    let reopened = store
        .update_plan(
            plan.id,
            PlanPatch {
                status: Some(WorkStatus::InProgress),
                ..PlanPatch::default()
            },
        )
        .await?;
    assert_eq!(reopened.completed_at, None);
    Ok(())
}

#[tokio::test]
async fn tasks_append_in_gaps_and_list_in_run_order() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("p")).await?;
    let a = store.create_task(new_task(plan.id, "a")).await?;
    let b = store.create_task(new_task(plan.id, "b")).await?;
    let between = store
        .create_task(NewTask {
            sort_order: Some(1500),
            ..new_task(plan.id, "between")
        })
        .await?;

    assert_eq!((a.sort_order, b.sort_order), (1000, 2000));
    let titles: Vec<_> = store
        .list_tasks(plan.id)
        .await?
        .into_iter()
        .map(|t| t.title)
        .collect();
    assert_eq!(titles, ["a", "between", "b"]);
    assert_eq!(
        store.get_task(between.id).await?.map(|t| t.sort_order),
        Some(1500)
    );
    Ok(())
}

#[tokio::test]
async fn a_task_for_a_missing_plan_is_not_found() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let err = store
        .create_task(new_task(PlanId::new_v7(), "orphan"))
        .await;
    assert!(matches!(err, Err(StoreError::NotFound("plan"))), "{err:?}");
    Ok(())
}

#[tokio::test]
async fn status_changes_reach_subscribers() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("p")).await?;
    let task = store.create_task(new_task(plan.id, "t")).await?;
    let mut events = store.subscribe();

    store
        .update_task(
            task.id,
            TaskPatch {
                summary: Patch::Set("no status, no event".to_owned()),
                ..TaskPatch::default()
            },
        )
        .await?;
    store
        .update_task(task.id, TaskPatch::status(WorkStatus::InProgress))
        .await?;

    let event = events.try_recv()?;
    assert_eq!(
        (event.task_id, event.status),
        (task.id, WorkStatus::InProgress)
    );
    assert!(
        events.try_recv().is_err(),
        "only the status change is published"
    );
    Ok(())
}

#[tokio::test]
async fn events_replay_in_order_and_old_ones_are_pruned() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("p")).await?;
    let task = store.create_task(new_task(plan.id, "t")).await?;
    for status in [WorkStatus::InProgress, WorkStatus::Completed] {
        store
            .update_task(task.id, TaskPatch::status(status))
            .await?;
    }

    let all = store.events_after(0, Some(plan.id), 10).await?;
    let statuses: Vec<_> = all.iter().map(|e| e.status).collect();
    assert_eq!(statuses, [WorkStatus::InProgress, WorkStatus::Completed]);
    assert_eq!(store.latest_event_id().await?, all[1].event_id);
    let tail = store.events_after(all[0].event_id, None, 10).await?;
    assert_eq!(tail, all[1..]);
    assert!(
        store
            .events_after(0, Some(PlanId::new_v7()), 10)
            .await?
            .is_empty()
    );

    assert_eq!(store.prune_events(30).await?, 0, "fresh events stay");
    let cutoff = ot_api::domain::UnixMillis::now().plus_millis(1_000);
    assert_eq!(store.prune_events_before(cutoff).await?, 2);
    assert!(store.events_after(0, None, 10).await?.is_empty());
    Ok(())
}
