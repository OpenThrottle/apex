//! The `local` driver's availability and models over the API (plan 22da6d99): each reason it
//! cannot run, a model list that changes between asks, and a chat whose model went away.

use std::sync::{Arc, Mutex};

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_agents::claude::ClaudeDriver;
use ot_agents::local::{LocalDriver, NOT_CONFIGURED};
use ot_agents::opencode::BINARY;
use ot_api::domain::{AgentStatus, CheckoutKind, DriverCapabilities, NewCheckout, NewRepository};
use ot_api::{ChatSent, OtApiServer as _};
use ot_service::{Config, Drivers, MemorySecretStore, SecretStore, Service};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpListener;

/// A model endpoint on a loopback port that answers every `GET /models` with the ids in `models`
/// as they are at that moment.
struct Endpoint {
    base: String,
    models: Arc<Mutex<Vec<&'static str>>>,
    asked: Arc<Mutex<usize>>,
}

impl Endpoint {
    async fn start(models: &[&'static str]) -> anyhow::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let base = format!("http://{}/v1", listener.local_addr()?);
        let models = Arc::new(Mutex::new(models.to_vec()));
        let asked = Arc::new(Mutex::new(0));
        let (served, count) = (Arc::clone(&models), Arc::clone(&asked));
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let mut reader = BufReader::new(stream);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).await.is_err() || line.trim().is_empty() {
                        break;
                    }
                }
                let data: Vec<Value> = served
                    .lock()
                    .map(|ids| ids.iter().map(|id| json!({ "id": id })).collect())
                    .unwrap_or_default();
                if let Ok(mut count) = count.lock() {
                    *count += 1;
                }
                let reply = json!({ "object": "list", "data": data }).to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                    reply.len()
                );
                let _ = reader.get_mut().write_all(response.as_bytes()).await;
            }
        });
        Ok(Self {
            base,
            models,
            asked,
        })
    }

    fn serve(&self, models: &[&'static str]) {
        if let Ok(mut served) = self.models.lock() {
            *served = models.to_vec();
        }
    }

    fn asked(&self) -> usize {
        self.asked.lock().map(|count| *count).unwrap_or_default()
    }
}

struct Rig {
    dir: tempfile::TempDir,
    service: Service,
    module: RpcModule<Service>,
}

impl Rig {
    /// A daemon whose `local` driver runs the CLI named `cli` (`sh` is always installed). With
    /// `beside_claude` a `claude` driver is registered too; only its capabilities may be asked
    /// for, since `agents.list` would probe the host's own CLI.
    async fn start(cli: &'static str, beside_claude: bool) -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let drivers = Drivers::default();
        let local = LocalDriver {
            binary: ot_agents::Binary {
                name: cli,
                override_env: "OT_SURELY_UNSET_LOCAL_BIN",
                version_args: &[],
                ..BINARY
            },
            ..LocalDriver::new(drivers.local().clone())
        };
        let mut drivers = drivers.with("local", Arc::new(local));
        if beside_claude {
            drivers = drivers.with("claude", Arc::new(ClaudeDriver::default()));
        }
        let config = Config {
            model_dir: dir.path().join("no-model"),
            secrets: Some(Arc::new(MemorySecretStore::new()) as Arc<dyn SecretStore>),
            drivers: Some(drivers),
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let module = service.clone().into_rpc();
        Ok(Self {
            dir,
            service,
            module,
        })
    }

    async fn call<T: DeserializeOwned + Clone>(
        &self,
        method: &str,
        value: Value,
    ) -> anyhow::Result<T> {
        let mut object = ObjectParams::new();
        if let Value::Object(map) = value {
            for (name, value) in map {
                object.insert(&name, value)?;
            }
        }
        Ok(self.module.call(method, object).await?)
    }

    async fn point_at(&self, base: &str) -> anyhow::Result<()> {
        let _: Value = self
            .call(
                "localModels.set",
                json!({ "update": { "config": { "kind": "custom", "baseUrl": base } } }),
            )
            .await?;
        Ok(())
    }

    /// The `local` driver's status.
    async fn local_status(&self, method: &str) -> anyhow::Result<AgentStatus> {
        let statuses: Vec<AgentStatus> = self.call(method, json!({})).await?;
        statuses
            .into_iter()
            .find(|status| status.id == "local")
            .ok_or_else(|| anyhow::anyhow!("no local status"))
    }

    async fn models(&self, driver: &str) -> anyhow::Result<Vec<String>> {
        let all: Vec<DriverCapabilities> = self.call("chat.capabilities", json!({})).await?;
        let caps = all
            .into_iter()
            .find(|caps| caps.id == driver)
            .ok_or_else(|| anyhow::anyhow!("no {driver} capabilities"))?;
        Ok(caps.models.into_iter().map(|model| model.id).collect())
    }
}

/// A daemon with only the `local` driver, so `agents.list` probes nothing on the host but `cli`.
async fn local_only(cli: &'static str) -> anyhow::Result<Rig> {
    Rig::start(cli, false).await
}

#[tokio::test]
async fn a_missing_opencode_is_not_installed_with_opencodes_install_hint() -> anyhow::Result<()> {
    let rig = local_only("ot-no-such-opencode").await?;
    let status = rig.local_status("agents.list").await?;
    assert_eq!(status.name, "Local models");
    assert!(!status.installed);
    let install = status
        .install
        .clone()
        .unwrap_or_else(|| ot_api::domain::AgentInstall {
            url: String::new(),
            commands: Vec::new(),
        });
    assert_eq!(install.url, BINARY.install.url);
    assert!(
        status.blocker().is_some_and(
            |fix| fix.contains("not installed") && fix.contains("brew install opencode")
        ),
        "{:?}",
        status.blocker()
    );
    Ok(())
}

#[tokio::test]
async fn no_endpoint_configured_is_unavailable_and_says_where_to_set_one() -> anyhow::Result<()> {
    let rig = local_only("sh").await?;
    let status = rig.local_status("agents.list").await?;
    assert!(status.installed);
    assert_eq!(status.unavailable.as_deref(), Some(NOT_CONFIGURED));
    assert_eq!(
        status.blocker(),
        Some(format!("local is unavailable: {NOT_CONFIGURED}"))
    );
    assert!(rig.models("local").await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn an_endpoint_that_does_not_answer_is_unavailable_with_its_url() -> anyhow::Result<()> {
    let rig = Rig::start("sh", true).await?;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    drop(listener);
    rig.point_at(&base).await?;

    // The other drivers are listed as ever.
    assert!(rig.models("local").await?.is_empty());
    assert!(!rig.models("claude").await?.is_empty());

    let rig = local_only("sh").await?;
    rig.point_at(&base).await?;
    let status = rig.local_status("agents.list").await?;
    assert_eq!(
        status.unavailable,
        Some(format!("nothing is listening at {base}"))
    );
    assert!(status.blocker().is_some());
    Ok(())
}

#[tokio::test]
async fn an_endpoint_with_no_models_is_unavailable() -> anyhow::Result<()> {
    let rig = local_only("sh").await?;
    let endpoint = Endpoint::start(&[]).await?;
    rig.point_at(&endpoint.base).await?;
    let status = rig.local_status("agents.list").await?;
    assert_eq!(
        status.unavailable,
        Some(format!("{} lists no models", endpoint.base))
    );
    assert!(rig.models("local").await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn the_models_follow_the_endpoint_between_asks() -> anyhow::Result<()> {
    let rig = local_only("sh").await?;
    let endpoint = Endpoint::start(&["qwen3:8b"]).await?;
    rig.point_at(&endpoint.base).await?;

    let status = rig.local_status("agents.list").await?;
    assert_eq!(status.unavailable, None);
    assert_eq!(status.blocker(), None);
    assert_eq!(rig.models("local").await?, ["qwen3:8b"]);

    // Within the cache's life the endpoint is not asked again.
    endpoint.serve(&["qwen3:8b", "llama3.3"]);
    assert_eq!(rig.models("local").await?, ["qwen3:8b"]);
    assert_eq!(endpoint.asked(), 1);

    // A refresh asks now: a model pulled since shows up, and one removed goes.
    rig.local_status("agents.refresh").await?;
    assert_eq!(rig.models("local").await?, ["qwen3:8b", "llama3.3"]);
    endpoint.serve(&["llama3.3"]);
    let tested: Value = rig.call("localModels.test", json!({})).await?;
    assert_eq!(tested["models"], json!(["llama3.3"]));
    assert_eq!(rig.models("local").await?, ["llama3.3"]);

    // The endpoint going away takes the models with it, and coming back restores them.
    endpoint.serve(&[]);
    let status = rig.local_status("agents.refresh").await?;
    assert!(status.unavailable.is_some());
    assert!(rig.models("local").await?.is_empty());
    endpoint.serve(&["llama3.3"]);
    let status = rig.local_status("agents.refresh").await?;
    assert_eq!(status.unavailable, None);
    assert_eq!(rig.models("local").await?, ["llama3.3"]);
    Ok(())
}

#[tokio::test]
async fn a_chat_whose_model_went_away_runs_on_the_default_and_says_so() -> anyhow::Result<()> {
    let rig = local_only("sh").await?;
    let endpoint = Endpoint::start(&["qwen3:8b", "llama3.3"]).await?;
    rig.point_at(&endpoint.base).await?;
    let store = rig.service.store();
    let repository = store
        .register_repository(NewRepository {
            id: None,
            name: "r".to_owned(),
            remote_url: None,
            default_branch: None,
        })
        .await?;
    let checkout = store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: rig.dir.path().display().to_string(),
            branch: Some("main".to_owned()),
            display_name: Some("app".to_owned()),
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;

    let first: ChatSent = rig
        .call(
            "chat.send",
            json!({
                "prompt": "hello",
                "driver": "local",
                "settings": { "model": "llama3.3", "targets": [checkout.id] }
            }),
        )
        .await?;
    assert_eq!(first.turn.model.as_deref(), Some("llama3.3"));
    let warnings = |events: Vec<ot_api::domain::ChatEvent>| -> Vec<String> {
        events
            .into_iter()
            .filter(|event| event.kind == "warning")
            .map(|event| {
                event.payload["message"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect()
    };
    assert!(warnings(store.chat_events_after(first.chat.id, 0, 100).await?).is_empty());

    // The model is removed from the endpoint; the next turn names none.
    endpoint.serve(&["qwen3:8b"]);
    rig.local_status("agents.refresh").await?;
    let second: ChatSent = rig
        .call(
            "chat.send",
            json!({ "chatId": first.chat.id, "prompt": "and again" }),
        )
        .await?;
    assert_eq!(second.turn.model.as_deref(), Some("qwen3:8b"));
    assert_eq!(second.chat.model.as_deref(), Some("qwen3:8b"));
    let events = store.chat_events_after(first.chat.id, 0, 100).await?;
    let said: Vec<_> = events
        .iter()
        .filter(|event| event.kind == "warning" && event.turn_id == Some(second.turn.id))
        .cloned()
        .collect();
    assert_eq!(
        warnings(said),
        ["Local models no longer lists the model llama3.3, so this turn runs on qwen3:8b."]
    );

    // A model the caller names is still checked: nothing is swapped behind an explicit choice.
    let refused: anyhow::Result<ChatSent> = rig
        .call(
            "chat.send",
            json!({
                "chatId": first.chat.id,
                "prompt": "use the old one",
                "settings": { "model": "llama3.3" }
            }),
        )
        .await;
    assert!(refused.is_err());
    Ok(())
}
