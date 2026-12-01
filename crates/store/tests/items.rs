//! `Store::resolve_items`: a batch of ids told apart as plans, tasks and neither.

use ot_api::domain::{NewPlan, NewTask, PlanId, WorkStatus};
use ot_api::{ResolvedItem, ResolvedKind, Uuid};
use ot_store::Store;

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn plan(store: &Store, title: &str) -> anyhow::Result<PlanId> {
    let plan = store
        .create_plan(NewPlan {
            title: title.to_owned(),
            author: "visormatt".to_owned(),
            category: "spike".to_owned(),
            ..NewPlan::default()
        })
        .await?;
    Ok(plan.id)
}

#[tokio::test]
async fn plans_tasks_and_unknown_ids_are_told_apart_in_request_order() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan_id = plan(&store, "the plan").await?;
    let other = plan(&store, "another plan").await?;
    let task = store.create_task(NewTask::new(plan_id, "the task")).await?;
    let unknown = Uuid::now_v7();

    let found = store
        .resolve_items(&[
            task.id.as_uuid(),
            unknown,
            plan_id.as_uuid(),
            other.as_uuid(),
        ])
        .await?;
    assert_eq!(
        found,
        vec![
            ResolvedItem {
                id: task.id.as_uuid(),
                kind: ResolvedKind::Task {
                    plan_id,
                    title: "the task".to_owned(),
                    status: WorkStatus::Pending,
                },
            },
            ResolvedItem {
                id: plan_id.as_uuid(),
                kind: ResolvedKind::Plan {
                    title: "the plan".to_owned(),
                    status: WorkStatus::Pending,
                },
            },
            ResolvedItem {
                id: other.as_uuid(),
                kind: ResolvedKind::Plan {
                    title: "another plan".to_owned(),
                    status: WorkStatus::Pending,
                },
            },
        ]
    );
    Ok(())
}

#[tokio::test]
async fn repeated_ids_come_back_once() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let id = plan(&store, "p").await?.as_uuid();
    assert_eq!(store.resolve_items(&[id, id, id]).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn an_empty_batch_runs_no_query() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    // A closed pool fails every query, so success proves none ran.
    store.pool().close().await;
    assert!(store.resolve_items(&[]).await?.is_empty());
    assert!(store.resolve_items(&[Uuid::now_v7()]).await.is_err());
    Ok(())
}
