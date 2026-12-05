//! `loopQueue.*` through the JSON-RPC module: ordering, the state changes and the refusals'
//! codes.

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::OtApiServer as _;
use ot_api::domain::{LoopQueueRefusal, LoopQueueState, PlanId};
use ot_api::{Conflict, codes};
use ot_service::{Config, Service};
use serde_json::{Value, json};

async fn open() -> anyhow::Result<(tempfile::TempDir, RpcModule<Service>)> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    Ok((dir, service.into_rpc()))
}

fn params(value: Value) -> anyhow::Result<ObjectParams> {
    let mut object = ObjectParams::new();
    if let Value::Object(map) = value {
        for (name, value) in map {
            object.insert(&name, value)?;
        }
    }
    Ok(object)
}

async fn call(module: &RpcModule<Service>, method: &str, value: Value) -> anyhow::Result<Value> {
    Ok(module.call(method, params(value)?).await?)
}

/// The conflict a refused call carries.
async fn refused(module: &RpcModule<Service>, method: &str, value: Value) -> Option<Conflict> {
    let object = params(value).ok()?;
    match module.call::<_, Value>(method, object).await {
        Err(jsonrpsee::MethodsError::JsonRpc(err)) => {
            assert_eq!(err.code(), codes::LOOP_QUEUE_REFUSED, "{method}");
            Conflict::from_error(&err)
        }
        _ => None,
    }
}

async fn plan(module: &RpcModule<Service>, title: &str) -> anyhow::Result<PlanId> {
    let plan = call(
        module,
        "plan.create",
        json!({ "plan": { "title": title, "author": "visormatt", "category": "feature" } }),
    )
    .await?;
    Ok(serde_json::from_value(plan["id"].clone())?)
}

fn order(queue: &Value) -> Vec<String> {
    queue["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry["planId"].as_str().map(str::to_owned))
        .collect()
}

#[tokio::test]
async fn plans_queue_reorder_and_leave_in_order() -> anyhow::Result<()> {
    let (_dir, module) = open().await?;
    let (a, b, c) = (
        plan(&module, "a").await?,
        plan(&module, "b").await?,
        plan(&module, "c").await?,
    );
    let queue = call(&module, "loopQueue.add", json!({ "planIds": [a, b, c] })).await?;
    assert_eq!(order(&queue), [a, b, c].map(|id| id.to_string()));
    assert_eq!(queue["state"], "IDLE");
    assert_eq!(queue["settings"]["stack"], true);
    assert_eq!(queue["settings"]["onFailure"], "STOP");
    let first = &queue["entries"][0];
    assert_eq!(first["title"], "a");
    assert_eq!(first["category"], "feature");
    assert_eq!(first["state"], "QUEUED");
    assert_eq!(first["tasksTotal"], 0);
    assert_eq!(first["stacksOn"], Value::Null);

    let queue = call(
        &module,
        "loopQueue.reorder",
        json!({ "planIds": [c, a, b] }),
    )
    .await?;
    assert_eq!(order(&queue), [c, a, b].map(|id| id.to_string()));
    let queue = call(&module, "loopQueue.remove", json!({ "planId": a })).await?;
    assert_eq!(order(&queue), [c, b].map(|id| id.to_string()));
    let read = call(&module, "loopQueue.get", json!({})).await?;
    assert_eq!(read, queue);

    assert_eq!(
        refused(&module, "loopQueue.add", json!({ "planIds": [b] })).await,
        Some(Conflict::LoopQueue(LoopQueueRefusal::AlreadyQueued {
            plan_id: b
        }))
    );
    Ok(())
}

#[tokio::test]
async fn start_pause_and_stop_change_the_persisted_state() -> anyhow::Result<()> {
    let (_dir, module) = open().await?;
    assert_eq!(
        refused(&module, "loopQueue.start", json!({})).await,
        Some(Conflict::LoopQueue(LoopQueueRefusal::NothingQueued))
    );
    assert!(matches!(
        refused(&module, "loopQueue.pause", json!({})).await,
        Some(Conflict::LoopQueue(LoopQueueRefusal::IllegalTransition {
            from: LoopQueueState::Idle,
            ..
        }))
    ));
    let a = plan(&module, "a").await?;
    call(&module, "loopQueue.add", json!({ "planIds": [a] })).await?;
    let queue = call(&module, "loopQueue.start", json!({})).await?;
    assert_eq!(queue["state"], "RUNNING");

    // Queued entries can still be added and removed while it runs.
    let b = plan(&module, "b").await?;
    let queue = call(&module, "loopQueue.add", json!({ "planIds": [b] })).await?;
    assert_eq!(queue["state"], "RUNNING");
    assert_eq!(order(&queue).len(), 2);
    call(&module, "loopQueue.remove", json!({ "planId": b })).await?;

    assert_eq!(
        call(&module, "loopQueue.pause", json!({})).await?["state"],
        "PAUSING"
    );
    assert_eq!(
        call(&module, "loopQueue.start", json!({})).await?["state"],
        "RUNNING"
    );
    let queue = call(&module, "loopQueue.stop", json!({})).await?;
    assert_eq!(queue["state"], "STOPPED");
    // Nothing was running, so there is no stop for the runner to carry out.
    assert_eq!(queue["stopRequestedAt"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn settings_update_through_the_patch() -> anyhow::Result<()> {
    let (_dir, module) = open().await?;
    let queue = call(
        &module,
        "loopQueue.updateSettings",
        json!({ "patch": { "stack": false, "onFailure": "SKIP", "model": "claude-opus-5-5" } }),
    )
    .await?;
    assert_eq!(queue["settings"]["stack"], false);
    assert_eq!(queue["settings"]["onFailure"], "SKIP");
    assert_eq!(queue["settings"]["model"], "claude-opus-5-5");
    let queue = call(
        &module,
        "loopQueue.updateSettings",
        json!({ "patch": { "model": null } }),
    )
    .await?;
    assert_eq!(queue["settings"]["model"], Value::Null);
    assert_eq!(queue["settings"]["onFailure"], "SKIP");
    Ok(())
}
