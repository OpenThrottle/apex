//! `item.resolve` through the JSON-RPC module, as a client calls it.

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::OtApiServer as _;
use ot_api::domain::{NewPlan, NewTask};
use ot_service::{Config, Service};
use serde_json::{Value, json};

const PLAN: &str = "9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8";
const TASK: &str = "01a2300c-10aa-7bcd-8e12-34567890abcd";
const RUN: &str = "11111111-2222-7333-8444-555555555555";

async fn call(module: &RpcModule<Service>, ids: Vec<String>) -> Result<Value, String> {
    let mut object = ObjectParams::new();
    object.insert("ids", ids).map_err(|e| e.to_string())?;
    module
        .call("item.resolve", object)
        .await
        .map_err(|e| e.to_string())
}

#[tokio::test]
async fn item_resolve_round_trips_mixed_ids_and_refuses_an_oversized_batch() -> anyhow::Result<()> {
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

    let ids = [TASK, RUN, PLAN, TASK].map(str::to_owned).to_vec();
    let found = call(&module, ids).await.map_err(anyhow::Error::msg)?;
    assert_eq!(
        found,
        json!([
            { "id": TASK, "kind": "task", "planId": PLAN, "title": "the task", "status": "PENDING" },
            { "id": PLAN, "kind": "plan", "title": "the plan", "status": "PENDING" },
        ])
    );
    assert_eq!(
        call(&module, Vec::new())
            .await
            .map_err(anyhow::Error::msg)?,
        json!([])
    );

    let over: Vec<String> = (0..=ot_api::ITEM_RESOLVE_MAX)
        .map(|_| ot_api::Uuid::now_v7().to_string())
        .collect();
    let refused = call(&module, over).await;
    assert!(
        refused.as_ref().is_err_and(|e| e.contains("at most 200")),
        "{refused:?}"
    );
    Ok(())
}
