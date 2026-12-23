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

#[tokio::test]
async fn merging_copies_keeps_one_carries_the_override_and_deletes_their_secrets()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let secrets = Arc::new(MemorySecretStore::new());
    let config = Config {
        model_dir: dir.path().join("no-model"),
        secrets: Some(Arc::clone(&secrets) as Arc<dyn SecretStore>),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    let module = service.clone().into_rpc();
    let auth = json!({ "kind": "header", "name": "Authorization" });
    let repo = call(
        &module,
        "repository.register",
        json!({ "repository": { "name": "app" } }),
    )
    .await?;
    let repo_id = repo["id"].as_str().unwrap_or_default().to_owned();

    // Three identical copies, and one whose secret differs.
    for (name, token) in [
        ("github", "ghp_0123456789abcdefghijA3F9"),
        ("github-2", "ghp_0123456789abcdefghijA3F9"),
        ("github-3", "ghp_0123456789abcdefghijA3F9"),
        ("github-work", "ghp_ZZZZZZZZZZZZZZZZZZZZB4G0"),
    ] {
        call(
            &module,
            "mcp.add",
            json!({ "instance": { "presetKey": "github", "name": name } }),
        )
        .await?;
        call(
            &module,
            "mcp.setSecret",
            json!({ "instance": name, "field": auth, "value": token }),
        )
        .await?;
    }
    // Only a copy is on for the repository, and another is on globally.
    call(
        &module,
        "mcp.setEnabled",
        json!({ "instance": "github-2",
                "scope": { "kind": "repository", "id": repo_id }, "enabled": true }),
    )
    .await?;
    call(
        &module,
        "mcp.setEnabled",
        json!({ "instance": "github-3", "scope": { "kind": "global" }, "enabled": true }),
    )
    .await?;
    assert_eq!(secrets.refs().len(), 4);

    let found = call(&module, "mcp.findDuplicates", json!({})).await?;
    assert_eq!(found["sets"].as_array().map(Vec::len), Some(1), "{found}");
    assert_eq!(found["sets"][0]["kept"]["name"], "github");
    assert_eq!(
        found["sets"][0]["removed"].as_array().map(Vec::len),
        Some(2)
    );
    // The one with another secret is reported, not merged.
    assert_eq!(
        found["differing"][0]["differsIn"],
        json!(["secrets"]),
        "{found}"
    );
    assert_eq!(secrets.refs().len(), 4, "finding removes nothing");

    call(&module, "mcp.mergeDuplicates", json!({})).await?;
    let list = call(&module, "mcp.list", json!({})).await?;
    let state = |name: &str| {
        list.as_array()
            .and_then(|all| all.iter().find(|s| s["instance"]["name"] == name))
            .cloned()
    };
    assert!(state("github-2").is_none() && state("github-3").is_none());
    let kept = state("github").ok_or_else(|| anyhow::anyhow!("github was removed"))?;
    assert_eq!(kept["enabledGlobally"], true);
    assert_eq!(
        kept["repositoryOverrides"],
        json!([{ "repositoryId": repo_id, "enabled": true }])
    );
    assert!(state("github-work").is_some());
    // The removed copies' secrets are gone; the kept and the different one stay.
    let kept_id = kept["instance"]["id"].as_str().unwrap_or_default();
    let left = secrets.refs();
    assert_eq!(left.len(), 2, "{left:?}");
    assert!(
        left.iter()
            .any(|r| r.starts_with(&format!("mcp/{kept_id}/")))
    );
    let again = call(&module, "mcp.findDuplicates", json!({})).await?;
    assert_eq!(again["sets"].as_array().map(Vec::len), Some(0));
    Ok(())
}
