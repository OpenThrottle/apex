//! Credentials saved as 1Password references (plan 01a2c5bb): kept beside the database, and read only
//! when something uses them. `op` is a fake that notes each run.

use std::sync::Arc;

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_agents::testing::FakeOp;
use ot_api::OtApiServer as _;
use ot_service::{Config, MemorySecretStore, SecretStore, Service};
use serde_json::{Value, json};

const VALUE: &str = "resolved-by-the-fake-op";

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
async fn saving_and_showing_references_never_runs_op() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let op = FakeOp::printing(VALUE)?;
    let secrets = Arc::new(MemorySecretStore::new());
    let config = Config {
        model_dir: dir.path().join("no-model"),
        secrets: Some(Arc::clone(&secrets) as Arc<dyn SecretStore>),
        op: op.cli(),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    let module = service.into_rpc();

    let auth = json!({ "kind": "header", "name": "Authorization" });
    for name in ["github", "github-2"] {
        call(
            &module,
            "mcp.add",
            json!({ "instance": { "presetKey": "github", "name": name } }),
        )
        .await?;
        call(
            &module,
            "mcp.setSecret",
            json!({ "instance": name, "field": auth, "value": "op://Work/GitHub/token" }),
        )
        .await?;
    }
    call(
        &module,
        "mcp.setEnabled",
        json!({ "instance": "github", "scope": { "kind": "global" }, "enabled": true }),
    )
    .await?;
    call(
        &module,
        "forge.setCredential",
        json!({ "update": {
            "kind": "bitbucket", "host": "bitbucket.org",
            "username": "me@example.com", "secret": "op://Work/Bitbucket/token"
        } }),
    )
    .await?;
    call(
        &module,
        "issues.setCredential",
        json!({ "update": { "kind": "linear", "secret": "op://Work/Linear/key" } }),
    )
    .await?;
    let textgen = call(
        &module,
        "textgen.set",
        json!({ "update": {
            "key": { "provider": "open_ai", "key": "op://Work/OpenAI/key" },
            "config": { "mode": "api", "provider": "open_ai", "model": "small" }
        } }),
    )
    .await?;
    assert_eq!(textgen["error"], Value::Null, "{textgen}");
    let local = call(
        &module,
        "localModels.set",
        json!({ "update": {
            "key": { "key": "op://Work/Local/key" },
            "config": { "kind": "custom", "baseUrl": "http://127.0.0.1:9/v1" }
        } }),
    )
    .await?;
    assert_eq!(local["hasKey"], true);

    assert!(secrets.refs().is_empty(), "no reference is in the Keychain");
    let kept: Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("secret-references.json"))?)?;
    assert_eq!(
        kept.as_object().map(serde_json::Map::len),
        Some(6),
        "{kept}"
    );

    let source = call(&module, "sourceControl.status", json!({})).await?;
    let bitbucket = source["forges"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["kind"] == "bitbucket"))
        .cloned()
        .unwrap_or_default();
    assert_eq!(bitbucket["credentialSet"], true, "{bitbucket}");
    let issues = call(&module, "issues.status", json!({})).await?;
    assert_eq!(issues["linearCredential"]["isSet"], true, "{issues}");
    for method in [
        "mcp.list",
        "textgen.get",
        "localModels.get",
        "chat.capabilities",
        "agentModels.list",
    ] {
        call(&module, method, json!({})).await?;
    }
    let resolved = call(&module, "mcp.resolve", json!({})).await?;
    assert!(
        resolved["resolution"]["included"]
            .to_string()
            .contains("github"),
        "{resolved}"
    );
    // Two servers with one reference are copies, by the reference.
    let copies = call(&module, "mcp.findDuplicates", json!({})).await?;
    assert_eq!(copies["sets"].as_array().map(Vec::len), Some(1), "{copies}");
    assert_eq!(op.calls(), Vec::<String>::new());

    // A malformed one is refused with what to do about it.
    let refused = call(
        &module,
        "mcp.setSecret",
        json!({ "instance": "github", "field": auth, "value": "op://Work/R&D/token" }),
    )
    .await;
    let why = refused.err().map(|err| err.to_string()).unwrap_or_default();
    assert!(why.contains("use the item's ID"), "{why}");

    // Testing the endpoint uses the key, so it is read then.
    let tested = call(&module, "localModels.test", json!({})).await?;
    assert_ne!(tested["error"], Value::Null, "nothing listens there");
    assert_eq!(op.calls(), ["3|read|--no-newline|op://Work/Local/key"]);
    for entry in std::fs::read_dir(dir.path())? {
        let path = entry?.path();
        if path.is_file() {
            let bytes = std::fs::read(&path)?;
            assert!(
                !bytes.windows(VALUE.len()).any(|w| w == VALUE.as_bytes()),
                "{} holds a resolved value",
                path.display()
            );
        }
    }
    Ok(())
}

/// The settings over RPC: saved, applied at once and kept over a restart, with the token in the
/// secret store only, and neither it nor a resolved value in any answer.
#[tokio::test]
async fn the_connection_is_set_checked_and_kept() -> anyhow::Result<()> {
    const TOKEN: &str = "ops_a_service_account_token";
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("otd.db");
    let op = FakeOp::printing(VALUE)?;
    let secrets = Arc::new(MemorySecretStore::new());
    let config = || Config {
        model_dir: dir.path().join("no-model"),
        secrets: Some(Arc::clone(&secrets) as Arc<dyn SecretStore>),
        op: op.cli(),
        ..Config::default()
    };
    let mut answers = Vec::new();
    {
        let module = Service::open(&db, config()).await?.into_rpc();
        let status = call(&module, "secrets.status", json!({})).await?;
        assert_eq!(status["setUp"], false, "{status}");
        assert_eq!(status["mode"], "desktop_app");
        assert_eq!(status["opVersion"], FakeOp::VERSION);

        // One bad part refuses the whole change, without saying the address back.
        let refused = call(
            &module,
            "secrets.set",
            json!({ "update": {
                "config": { "mode": "connect", "connectHost": "http://me:pw@example.com" },
                "token": { "mode": "connect", "token": TOKEN }
            } }),
        )
        .await;
        let why = refused.err().map(|err| err.to_string()).unwrap_or_default();
        assert!(why.contains("Connect server"), "{why}");
        assert!(!why.contains("pw@") && !why.contains(TOKEN), "{why}");
        assert!(secrets.refs().is_empty());

        let status = call(
            &module,
            "secrets.set",
            json!({ "update": {
                "config": { "mode": "service_account" },
                "token": { "mode": "service_account", "token": TOKEN }
            } }),
        )
        .await?;
        assert_eq!(status["tokenSource"], "saved", "{status}");
        assert_eq!(status["problem"], Value::Null, "{status}");
        answers.push(status);
        let reference = json!({ "reference": "op://Work/GitHub/token" });
        let checked = call(&module, "secrets.check", reference).await?;
        assert_eq!(checked["ok"], true, "{checked}");
        assert_eq!(checked["error"], Value::Null, "{checked}");
        assert!(
            op.env()
                .contains(&format!("OP_SERVICE_ACCOUNT_TOKEN={TOKEN}"))
        );
        answers.push(checked);
        let checked = call(&module, "secrets.check", json!({ "reference": TOKEN })).await?;
        assert_eq!(checked["ok"], false);
        assert_eq!(checked["problem"], "malformed", "{checked}");
        answers.push(checked);
    }
    assert_eq!(secrets.refs(), ["one-password/service-account"]);
    let kept = std::fs::read_to_string(dir.path().join("one-password.json"))?;
    assert!(!kept.contains(TOKEN), "{kept}");

    let module = Service::open(&db, config()).await?.into_rpc();
    let status = call(&module, "secrets.status", json!({})).await?;
    assert_eq!(status["mode"], "service_account", "{status}");
    answers.push(status);
    for answer in answers {
        let text = answer.to_string();
        assert!(!text.contains(TOKEN) && !text.contains(VALUE), "{text}");
    }
    Ok(())
}

/// Each credential that is a reference comes back as that reference, also after a restart, and
/// `secrets.status` lists them by name. None of it runs `op` to read one.
#[tokio::test]
async fn references_are_shown_whole_and_listed_after_a_restart() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("otd.db");
    let op = FakeOp::printing(VALUE)?;
    let secrets = Arc::new(MemorySecretStore::new());
    let config = || Config {
        model_dir: dir.path().join("no-model"),
        secrets: Some(Arc::clone(&secrets) as Arc<dyn SecretStore>),
        op: op.cli(),
        ..Config::default()
    };
    {
        let module = Service::open(&db, config()).await?.into_rpc();
        for (method, params) in [
            (
                "mcp.add",
                json!({ "instance": { "presetKey": "github", "name": "github" } }),
            ),
            (
                "mcp.setSecret",
                json!({
                    "instance": "github",
                    "field": { "kind": "header", "name": "Authorization" },
                    "value": "op://Work/GitHub/token"
                }),
            ),
            (
                "forge.setCredential",
                json!({ "update": {
                    "kind": "bitbucket", "host": "bitbucket.org",
                    "username": "me@example.com", "secret": "op://Work/Bitbucket/token"
                } }),
            ),
            (
                "issues.setCredential",
                json!({ "update": { "kind": "linear", "secret": "op://Work/Linear/key" } }),
            ),
            (
                "textgen.set",
                json!({ "update": {
                    "key": { "provider": "open_ai", "key": "op://Work/OpenAI/key" }
                } }),
            ),
            (
                "localModels.set",
                json!({ "update": { "key": { "key": "op://Work/Local/key" } } }),
            ),
        ] {
            call(&module, method, params).await?;
        }
    }

    let module = Service::open(&db, config()).await?.into_rpc();
    for (method, reference) in [
        ("mcp.list", "op://Work/GitHub/token"),
        ("sourceControl.status", "op://Work/Bitbucket/token"),
        ("issues.status", "op://Work/Linear/key"),
        ("textgen.get", "op://Work/OpenAI/key"),
        ("localModels.get", "op://Work/Local/key"),
    ] {
        let shown = call(&module, method, json!({})).await?.to_string();
        assert!(shown.contains(reference), "{method}: {shown}");
    }
    let status = call(&module, "secrets.refresh", json!({})).await?;
    let uses: Vec<String> = status["uses"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|used| {
            let text = |key: &str| used[key].as_str().unwrap_or("-").to_owned();
            [
                text("field"),
                text("owner"),
                text("detail"),
                text("reference"),
            ]
            .join("|")
        })
        .collect();
    assert_eq!(
        uses,
        [
            "mcp_server|github|Authorization|op://Work/GitHub/token",
            "forge|Bitbucket|bitbucket.org|op://Work/Bitbucket/token",
            "issue_tracker|Linear|-|op://Work/Linear/key",
            "text_generation|OpenAI|-|op://Work/OpenAI/key",
            "local_models||-|op://Work/Local/key",
        ]
    );
    assert!(
        !op.calls().iter().any(|call| call.contains("read")),
        "{:?}",
        op.calls()
    );
    Ok(())
}

/// Why a check failed decides whether a reference may be saved all the same.
#[tokio::test]
async fn a_failed_check_says_what_kind_of_problem_it_is() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let op = FakeOp::new(
        "case \"$*\" in *Missing*) echo 'could not find item' >&2;; \
         *) echo 'You are not currently signed in.' >&2;; esac; exit 1",
    )?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        secrets: Some(Arc::new(MemorySecretStore::new()) as Arc<dyn SecretStore>),
        op: op.cli(),
        ..Config::default()
    };
    let module = Service::open(&dir.path().join("otd.db"), config)
        .await?
        .into_rpc();
    for (reference, problem) in [
        ("op://Work/R&D/key", "malformed"),
        ("op://Work/Missing/key", "not_found"),
        ("op://Work/Linear/key", "unavailable"),
    ] {
        let checked = call(&module, "secrets.check", json!({ "reference": reference })).await?;
        assert_eq!(checked["ok"], false, "{checked}");
        assert_eq!(checked["problem"], problem, "{checked}");
        assert!(checked["error"].is_string(), "{checked}");
    }
    Ok(())
}
