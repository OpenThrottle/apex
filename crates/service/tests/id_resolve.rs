//! `id.resolve` through the JSON-RPC module, as a client calls it.

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::OtApiServer as _;
use ot_api::domain::{NewPlan, NewTask};
use ot_service::{Config, Service};
use serde_json::{Value, json};

const PLAN: &str = "9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8";
const TASK: &str = "01a2300c-10aa-7bcd-8e12-34567890abcd";

async fn call(module: &RpcModule<Service>, params: Value) -> anyhow::Result<Value> {
    let mut object = ObjectParams::new();
    if let Value::Object(map) = params {
        for (name, value) in map {
            object.insert(&name, value)?;
        }
    }
    Ok(module.call("id.resolve", object).await?)
}

#[tokio::test]
async fn id_resolve_round_trips_plans_tasks_and_junk() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    let module = service.clone().into_rpc();
    let plan = service
        .store()
        .create_plan(NewPlan {
            id: Some(PLAN.parse()?),
            title: "the plan".to_owned(),
            author: "visormatt".to_owned(),
            category: "spike".to_owned(),
            ..NewPlan::default()
        })
        .await?;
    service
        .store()
        .create_task(NewTask {
            id: Some(TASK.parse()?),
            ..NewTask::new(plan.id, "the task")
        })
        .await?;

    let found = call(&module, json!({ "query": "Plan-Id: 27D7" })).await?;
    assert_eq!(
        found,
        json!([{
            "kind": "plan", "id": PLAN, "title": "the plan", "status": "PENDING",
            "matched": { "start": 9, "end": 13 },
        }])
    );

    let found = call(&module, json!({ "query": "34567890", "limit": 5 })).await?;
    assert_eq!(
        found,
        json!([{
            "kind": "task", "id": TASK, "planId": PLAN, "planTitle": "the plan",
            "title": "the task", "status": "PENDING",
            "matched": { "start": 24, "end": 32 },
        }])
    );

    // Not an id: an empty list, never an error.
    for junk in ["hello", "abc", "   ", "zzzzzz"] {
        assert_eq!(call(&module, json!({ "query": junk })).await?, json!([]));
    }
    Ok(())
}
