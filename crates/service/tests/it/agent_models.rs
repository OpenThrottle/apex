//! `agentModels.*` (plan 01a29437): added and renamed models are served with each driver's own,
//! an id that could read as a flag is refused, and removing one leaves what uses it working.

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::domain::{
    AgentModels, Chat, CheckoutKind, DriverCapabilities, ModelOption, NewCheckout, NewRepository,
};
use ot_api::{ChatSent, OtApiServer as _};
use ot_service::{Config, Service};
use serde_json::{Value, json};

fn params(value: Value) -> anyhow::Result<ObjectParams> {
    let mut object = ObjectParams::new();
    if let Value::Object(map) = value {
        for (name, value) in map {
            object.insert(&name, value)?;
        }
    }
    Ok(object)
}

async fn open(dir: &std::path::Path) -> anyhow::Result<Service> {
    let config = Config {
        model_dir: dir.join("no-model"),
        ..Config::default()
    };
    Ok(Service::open(&dir.join("otd.db"), config).await?)
}

async fn claude(module: &RpcModule<Service>, id: &str) -> anyhow::Result<Option<ModelOption>> {
    let caps: Vec<DriverCapabilities> =
        module.call("chat.capabilities", params(json!({}))?).await?;
    Ok(caps
        .into_iter()
        .find(|caps| caps.id == "claude")
        .and_then(|caps| caps.models.into_iter().find(|model| model.id == id)))
}

#[tokio::test]
async fn added_and_renamed_models_are_served_and_a_removed_one_keeps_working() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let module: RpcModule<Service> = service.clone().into_rpc();
    let save = async |id: &str, name: Value| {
        module
            .call::<_, Vec<AgentModels>>(
                "agentModels.save",
                params(json!({"driver": "claude", "id": id, "name": name}))?,
            )
            .await
            .map_err(anyhow::Error::from)
    };
    for bad in ["-x", "--model", "a b", "a\nb"] {
        assert!(save(bad, Value::Null).await.is_err(), "{bad:?}");
    }
    save("claude-new[1m]", json!("New one")).await?;
    save("opus", json!("Big")).await?;
    let name = |model: Option<ModelOption>| model.map(|m| m.name);
    assert_eq!(name(claude(&module, "opus").await?), Some("Big".to_owned()));

    // Saved: a daemon opened again serves the same list.
    let again = open(dir.path()).await?.into_rpc();
    assert_eq!(
        name(claude(&again, "claude-new[1m]").await?),
        Some("New one".to_owned())
    );

    let repository = service
        .store()
        .register_repository(NewRepository {
            id: None,
            name: "r".to_owned(),
            remote_url: None,
            default_branch: None,
        })
        .await?;
    let checkout = service
        .store()
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: dir.path().display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let chat: Chat = module
        .call(
            "chat.create",
            params(json!({"model": "claude-new[1m]", "targets": [checkout.id]}))?,
        )
        .await?;
    assert_eq!(chat.model.as_deref(), Some("claude-new[1m]"));
    for id in ["claude-new[1m]", "opus"] {
        let _: Vec<AgentModels> = module
            .call(
                "agentModels.remove",
                params(json!({"driver": "claude", "id": id}))?,
            )
            .await?;
    }
    assert_eq!(
        name(claude(&module, "opus").await?),
        Some("Opus".to_owned())
    );
    let gone = claude(&module, "claude-new[1m]").await?;
    assert_eq!(
        gone.map(|m| (m.name, m.removed)),
        Some(("claude-new[1m]".to_owned(), true))
    );
    let sent: ChatSent = module
        .call(
            "chat.send",
            params(json!({"chatId": chat.id, "prompt": "hi"}))?,
        )
        .await?;
    assert_eq!(sent.turn.model.as_deref(), Some("claude-new[1m]"));
    Ok(())
}
