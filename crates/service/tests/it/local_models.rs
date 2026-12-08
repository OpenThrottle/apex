//! The local models endpoint (`localModels.get`, `localModels.set`, plan 22da6d99): the presets
//! and a custom URL round-trip, the choice survives a restart, and the API key goes to the secret
//! store and nowhere else.

use std::sync::Arc;

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::OtApiServer as _;
use ot_service::{Config, LOCAL_MODELS_KEY_REF, MemorySecretStore, SecretStore, Service};
use serde_json::{Value, json};

const KEY: &str = "sk-local-0123456789abcdef";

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
    secrets: &Arc<MemorySecretStore>,
) -> anyhow::Result<RpcModule<Service>> {
    let config = Config {
        model_dir: dir.join("no-model"),
        secrets: Some(Arc::clone(secrets) as Arc<dyn SecretStore>),
        ..Config::default()
    };
    Ok(Service::open(&dir.join("otd.db"), config).await?.into_rpc())
}

#[tokio::test]
async fn nothing_is_configured_until_a_preset_is_picked() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let secrets = Arc::new(MemorySecretStore::new());
    let module = open(dir.path(), &secrets).await?;

    let state = call(&module, "localModels.get", json!({})).await?;
    assert_eq!(state["config"]["kind"], Value::Null);
    assert_eq!(state["baseUrl"], Value::Null);
    assert_eq!(state["hasKey"], false);
    assert_eq!(
        state["presets"],
        json!([
            { "kind": "ollama", "name": "Ollama", "defaultBaseUrl": "http://localhost:11434/v1" },
            { "kind": "lm_studio", "name": "LM Studio", "defaultBaseUrl": "http://localhost:1234/v1" },
            { "kind": "custom", "name": "Custom", "defaultBaseUrl": null },
        ])
    );

    for (kind, url) in [
        ("ollama", "http://localhost:11434/v1"),
        ("lm_studio", "http://localhost:1234/v1"),
    ] {
        let saved = call(
            &module,
            "localModels.set",
            json!({ "update": { "config": { "kind": kind } } }),
        )
        .await?;
        assert_eq!(saved["config"]["kind"], kind);
        assert_eq!(saved["baseUrl"], url);
        assert_eq!(saved["error"], Value::Null);
    }
    Ok(())
}

#[tokio::test]
async fn a_custom_url_round_trips_and_survives_a_restart() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let secrets = Arc::new(MemorySecretStore::new());
    let module = open(dir.path(), &secrets).await?;

    for config in [
        json!({ "kind": "custom" }),
        json!({ "kind": "custom", "baseUrl": "gpu.local:8000/v1" }),
    ] {
        let refused = call(
            &module,
            "localModels.set",
            json!({ "update": { "config": config } }),
        )
        .await;
        assert!(refused.is_err(), "{refused:?}");
    }
    let state = call(&module, "localModels.get", json!({})).await?;
    assert_eq!(
        state["config"]["kind"],
        Value::Null,
        "a refusal saves nothing"
    );

    let saved = call(
        &module,
        "localModels.set",
        json!({ "update": { "config": { "kind": "custom", "baseUrl": " http://gpu.local:8000/v1/ " } } }),
    )
    .await?;
    assert_eq!(saved["baseUrl"], "http://gpu.local:8000/v1");
    drop(module);

    let module = open(dir.path(), &secrets).await?;
    let state = call(&module, "localModels.get", json!({})).await?;
    assert_eq!(state["config"]["kind"], "custom");
    assert_eq!(state["baseUrl"], "http://gpu.local:8000/v1");

    // A preset may be pointed somewhere else: the given URL wins.
    let moved = call(
        &module,
        "localModels.set",
        json!({ "update": { "config": { "kind": "ollama", "baseUrl": "http://gpu.local:11434/v1" } } }),
    )
    .await?;
    assert_eq!(moved["baseUrl"], "http://gpu.local:11434/v1");
    Ok(())
}

#[tokio::test]
async fn the_key_is_kept_in_the_secret_store_and_never_returned() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let secrets = Arc::new(MemorySecretStore::new());
    let module = open(dir.path(), &secrets).await?;

    let saved = call(
        &module,
        "localModels.set",
        json!({ "update": { "config": { "kind": "lm_studio" }, "key": { "key": KEY } } }),
    )
    .await?;
    assert_eq!(saved["hasKey"], true);
    assert!(!saved.to_string().contains(KEY));
    assert!(
        !call(&module, "localModels.get", json!({}))
            .await?
            .to_string()
            .contains(KEY)
    );
    assert_eq!(secrets.refs(), [LOCAL_MODELS_KEY_REF]);
    assert_eq!(
        secrets
            .get(LOCAL_MODELS_KEY_REF)?
            .map(|value| value.expose().to_owned()),
        Some(KEY.to_owned())
    );

    // Neither the settings file nor the database holds it.
    for entry in std::fs::read_dir(dir.path())? {
        let path = entry?.path();
        if path.is_file() {
            let bytes = std::fs::read(&path)?;
            assert!(
                !bytes.windows(KEY.len()).any(|w| w == KEY.as_bytes()),
                "{} holds the key",
                path.display()
            );
        }
    }

    // An empty key deletes the saved one and leaves the endpoint alone.
    let cleared = call(
        &module,
        "localModels.set",
        json!({ "update": { "key": { "key": " " } } }),
    )
    .await?;
    assert_eq!(cleared["hasKey"], false);
    assert_eq!(cleared["config"]["kind"], "lm_studio");
    assert!(secrets.refs().is_empty());
    Ok(())
}

/// Answer one `GET /models` on a loopback port with `ids`; returns the base URL and the request
/// head once it arrives.
async fn serve_models(
    ids: &[&str],
) -> anyhow::Result<(String, tokio::task::JoinHandle<anyhow::Result<String>>)> {
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let data: Vec<Value> = ids.iter().map(|id| json!({ "id": id })).collect();
    let reply = json!({ "object": "list", "data": data }).to_string();
    let task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await?;
        let mut reader = BufReader::new(stream);
        let mut head = String::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).await?;
            if line.trim().is_empty() {
                break;
            }
            head.push_str(&line.to_ascii_lowercase());
        }
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
            reply.len()
        );
        reader.get_mut().write_all(response.as_bytes()).await?;
        Ok(head)
    });
    Ok((base, task))
}

#[tokio::test]
async fn testing_an_endpoint_lists_its_models_with_the_saved_key() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let secrets = Arc::new(MemorySecretStore::new());
    let module = open(dir.path(), &secrets).await?;

    let nothing = call(&module, "localModels.test", json!({})).await?;
    assert_eq!(
        nothing["error"],
        "no endpoint is configured: choose one in Settings, Local models"
    );

    call(
        &module,
        "localModels.set",
        json!({ "update": { "key": { "key": KEY } } }),
    )
    .await?;
    let (base, served) = serve_models(&["qwen3:8b", "llama3.3"]).await?;
    let tested = call(
        &module,
        "localModels.test",
        json!({ "config": { "kind": "custom", "baseUrl": base } }),
    )
    .await?;
    assert_eq!(tested["models"], json!(["qwen3:8b", "llama3.3"]));
    assert_eq!(tested["baseUrl"], base);
    assert_eq!(tested["error"], Value::Null);
    assert!(!tested.to_string().contains(KEY));
    assert!(
        served
            .await??
            .contains(&format!("authorization: bearer {KEY}"))
    );

    // Testing a draft saves nothing.
    let state = call(&module, "localModels.get", json!({})).await?;
    assert_eq!(state["config"]["kind"], Value::Null);

    let down = call(
        &module,
        "localModels.test",
        json!({ "config": { "kind": "custom", "baseUrl": base } }),
    )
    .await?;
    assert_eq!(down["models"], json!([]));
    assert_eq!(down["error"], format!("nothing is listening at {base}"));
    Ok(())
}
