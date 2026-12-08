//! MCP secrets (OT plan c95247a4) in the service's secret store: saved under the instance's ref,
//! never in the database, and deleted with the instance.

use std::sync::Arc;

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::OtApiServer as _;
use ot_service::{Config, MemorySecretStore, SecretStore, Service};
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
async fn removing_an_instance_deletes_its_secrets() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let secrets = Arc::new(MemorySecretStore::new());
    let config = Config {
        model_dir: dir.path().join("no-model"),
        secrets: Some(Arc::clone(&secrets) as Arc<dyn SecretStore>),
        ..Config::default()
    };
    let db = dir.path().join("otd.db");
    let service = Service::open(&db, config).await?;
    let module = service.clone().into_rpc();
    let auth = json!({ "kind": "header", "name": "Authorization" });

    for name in ["github", "github-work"] {
        call(
            &module,
            "mcp.add",
            json!({ "instance": { "presetKey": "github", "name": name } }),
        )
        .await?;
        call(
            &module,
            "mcp.setSecret",
            json!({ "instance": name, "field": auth, "value": "ghp_0123456789abcdefghijA3F9" }),
        )
        .await?;
    }
    assert_eq!(secrets.refs().len(), 2);

    // The value is in the store and nowhere in the database file.
    let bytes = std::fs::read(&db)?;
    let needle = b"0123456789abcdefghij";
    assert!(!bytes.windows(needle.len()).any(|w| w == needle));

    call(&module, "mcp.remove", json!({ "instance": "github" })).await?;
    let left = secrets.refs();
    assert_eq!(left.len(), 1);
    let work: Value = call(&module, "mcp.list", json!({})).await?;
    let work_id = work
        .as_array()
        .and_then(|list| list.iter().find(|s| s["instance"]["name"] == "github-work"))
        .map(|s| s["instance"]["id"].as_str().unwrap_or_default().to_owned())
        .unwrap_or_default();
    assert!(left[0].starts_with(&format!("mcp/{work_id}/")));
    Ok(())
}
