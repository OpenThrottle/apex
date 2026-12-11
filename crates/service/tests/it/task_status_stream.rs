//! `task.subscribeStatus` refuses a cursor below how far events were pruned.

use std::time::Duration;

use jsonrpsee::MethodsError;
use jsonrpsee::core::params::ObjectParams;
use ot_api::OtApiServer as _;
use ot_api::TaskStatusChanged;
use ot_api::codes;
use ot_api::domain::{NewPlan, NewTask, TaskPatch, UnixMillis, WorkStatus};
use ot_service::{Config, Service};

fn since(cursor: i64) -> anyhow::Result<ObjectParams> {
    let mut params = ObjectParams::new();
    params.insert("since", cursor)?;
    Ok(params)
}

#[tokio::test]
async fn a_cursor_below_the_pruned_mark_is_refused_and_one_at_it_replays() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    let module = service.clone().into_rpc();
    let store = service.store();
    let plan = store
        .create_plan(NewPlan {
            title: "p".to_owned(),
            author: "visormatt".to_owned(),
            category: "spike".to_owned(),
            ..NewPlan::default()
        })
        .await?;
    let task = store.create_task(NewTask::new(plan.id, "t")).await?;
    for status in [WorkStatus::InProgress, WorkStatus::Completed] {
        store
            .update_task(task.id, TaskPatch::status(status))
            .await?;
    }
    store
        .prune_events_before(UnixMillis::now().plus_millis(1_000))
        .await?;
    let mark = store.events_pruned_through().await?;
    assert!(mark > 0, "pruning set the mark");
    store
        .update_task(task.id, TaskPatch::status(WorkStatus::InProgress))
        .await?;

    match module
        .subscribe_unbounded("task.subscribeStatus", since(mark - 1)?)
        .await
    {
        Err(MethodsError::JsonRpc(err)) => assert_eq!(err.code(), codes::EVENT_CURSOR_TOO_OLD),
        Err(other) => anyhow::bail!("expected the cursor refusal, got {other}"),
        Ok(_) => anyhow::bail!("a cursor below the pruned mark was accepted"),
    }

    let mut sub = module
        .subscribe_unbounded("task.subscribeStatus", since(mark)?)
        .await?;
    let (event, _) = tokio::time::timeout(Duration::from_secs(5), sub.next::<TaskStatusChanged>())
        .await?
        .ok_or_else(|| anyhow::anyhow!("subscription ended"))??;
    assert!(event.event_id > mark);
    assert_eq!(
        (event.task_id, event.status),
        (task.id, WorkStatus::InProgress)
    );
    Ok(())
}
