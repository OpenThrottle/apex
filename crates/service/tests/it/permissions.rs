//! `permissions.get` and `permissions.request` through the JSON-RPC module (plan 01a272da).

use std::sync::Arc;

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::OtApiServer as _;
use ot_permissions::{FakePermissions, Status};
use ot_service::{Config, Service};
use serde_json::{Value, json};

async fn call(module: &RpcModule<Service>, method: &str, params: Value) -> anyhow::Result<Value> {
    let mut object = ObjectParams::new();
    if let Value::Object(map) = params {
        for (name, value) in map {
            object.insert(&name, value)?;
        }
    }
    Ok(module.call(method, object).await?)
}

#[tokio::test]
async fn asking_resets_and_reports_the_new_status() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let fake = FakePermissions::new(Status::NotGranted, Status::Granted);
    let config = Config {
        model_dir: dir.path().join("no-model"),
        permissions: Arc::new(fake.clone()),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    let module = service.into_rpc();

    let before = call(&module, "permissions.get", json!({})).await?;
    assert_eq!(
        before,
        json!([{"permission": "screenRecording", "state": "notGranted"}])
    );
    assert_eq!(fake.asks(), 0, "reading never asks");

    let asked = call(
        &module,
        "permissions.request",
        json!({"permission": "screenRecording"}),
    )
    .await?;
    assert_eq!(
        asked,
        json!({"permission": "screenRecording", "state": "granted"})
    );
    assert_eq!(fake.asks(), 1);
    Ok(())
}
