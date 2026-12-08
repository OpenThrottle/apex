//! Forge logins (`forge.setCredential`, `forge.clearCredential`) in the service's secret store:
//! saved under the host's or a repository's ref, returned only as a masked hint, and cleared.

use std::sync::Arc;

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::OtApiServer as _;
use ot_service::{Config, MemorySecretStore, SecretStore, Service};
use serde_json::{Value, json};

const TOKEN: &str = "ATBB0123456789abcdefghijA3F9";

async fn call(module: &RpcModule<Service>, method: &str, params: Value) -> anyhow::Result<Value> {
    let mut object = ObjectParams::new();
    if let Value::Object(map) = params {
        for (name, value) in map {
            object.insert(&name, value)?;
        }
    }
    Ok(module.call(method, object).await?)
}

async fn open(
    dir: &std::path::Path,
) -> anyhow::Result<(Arc<MemorySecretStore>, RpcModule<Service>)> {
    let secrets = Arc::new(MemorySecretStore::new());
    let config = Config {
        model_dir: dir.join("no-model"),
        secrets: Some(Arc::clone(&secrets) as Arc<dyn SecretStore>),
        ..Config::default()
    };
    let service = Service::open(&dir.join("otd.db"), config).await?;
    Ok((secrets, service.into_rpc()))
}

#[tokio::test]
async fn a_credential_is_saved_under_its_ref_and_cleared() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (secrets, module) = open(dir.path()).await?;
    let repo = call(
        &module,
        "repository.register",
        json!({ "repository": { "name": "app", "remoteUrl": "https://bitbucket.org/acme/app" } }),
    )
    .await?;
    let id = repo["id"].as_str().unwrap_or_default().to_owned();

    let saved = call(
        &module,
        "forge.setCredential",
        json!({ "update": {
            "kind": "bitbucket", "host": "Bitbucket.org",
            "username": " me@example.com ", "secret": TOKEN
        } }),
    )
    .await?;
    assert_eq!(
        saved,
        json!({
            "kind": "bitbucket", "host": "bitbucket.org", "repositoryId": null,
            "isSet": true, "username": "me@example.com", "hint": "ATBB…A3F9"
        })
    );
    assert!(!saved.to_string().contains(TOKEN));

    call(
        &module,
        "forge.setCredential",
        json!({ "update": {
            "kind": "bitbucket", "host": "bitbucket.org", "repositoryId": id,
            "username": "repo-user", "secret": TOKEN
        } }),
    )
    .await?;
    assert_eq!(
        secrets.refs(),
        vec![
            "forge/bitbucket/bitbucket.org".to_owned(),
            format!("forge/bitbucket/bitbucket.org/repo/{id}"),
        ]
    );

    let cleared = call(
        &module,
        "forge.clearCredential",
        json!({ "kind": "bitbucket", "host": "bitbucket.org", "repositoryId": id }),
    )
    .await?;
    assert_eq!(cleared["isSet"], json!(false));
    assert_eq!(
        secrets.refs(),
        vec!["forge/bitbucket/bitbucket.org".to_owned()]
    );
    call(
        &module,
        "forge.clearCredential",
        json!({ "kind": "bitbucket", "host": "bitbucket.org" }),
    )
    .await?;
    assert!(secrets.refs().is_empty());
    Ok(())
}

#[tokio::test]
async fn bad_credentials_are_invalid_and_save_nothing() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (secrets, module) = open(dir.path()).await?;
    let attempts = [
        json!({ "kind": "github", "host": "github.com", "username": "u", "secret": TOKEN }),
        json!({ "kind": "bitbucket", "host": "bitbucket.org", "username": " ", "secret": TOKEN }),
        json!({ "kind": "bitbucket", "host": "bitbucket.org", "username": "u", "secret": "  " }),
        json!({ "kind": "bitbucket", "host": "a/b", "username": "u", "secret": TOKEN }),
    ];
    for update in attempts {
        let result = call(&module, "forge.setCredential", json!({ "update": update })).await;
        let why = result.err().map(|err| err.to_string()).unwrap_or_default();
        assert!(why.contains("invalid input"), "{why}");
        assert!(!why.contains(TOKEN));
    }
    let missing = call(
        &module,
        "forge.setCredential",
        json!({ "update": {
            "kind": "bitbucket", "host": "bitbucket.org",
            "repositoryId": "018f0000-0000-7000-8000-000000000000",
            "username": "u", "secret": TOKEN
        } }),
    )
    .await;
    assert!(missing.is_err());
    assert!(secrets.refs().is_empty());
    Ok(())
}
