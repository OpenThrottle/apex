//! `commands.available`: the commands last reported per agent and checkout.

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::OtApiServer as _;
use ot_api::domain::{AgentCommand, Chat, CheckoutKind, NewCheckout, NewRepository};
use ot_service::{Config, Service};
use serde_json::json;

fn params(value: serde_json::Value) -> anyhow::Result<ObjectParams> {
    let mut object = ObjectParams::new();
    if let serde_json::Value::Object(map) = value {
        for (name, value) in map {
            object.insert(&name, value)?;
        }
    }
    Ok(object)
}

fn command(name: &str, description: &str) -> AgentCommand {
    AgentCommand {
        name: name.to_owned(),
        description: description.to_owned(),
    }
}

#[tokio::test]
async fn a_new_checkout_of_the_repository_lists_what_was_last_seen() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    let module: RpcModule<Service> = service.clone().into_rpc();
    let repository = service
        .store()
        .register_repository(NewRepository {
            id: None,
            name: "r".to_owned(),
            remote_url: None,
            default_branch: None,
        })
        .await?;
    let mut checkouts = Vec::new();
    for (kind, name) in [
        (CheckoutKind::Primary, "main"),
        (CheckoutKind::Worktree, "wt"),
    ] {
        let checkout = service
            .store()
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind,
                path: dir.path().join(name).display().to_string(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        checkouts.push(checkout.id);
    }
    let chat: Chat = module
        .call("chat.create", params(json!({"targets": [checkouts[1]]}))?)
        .await?;
    let listed = async |checkout, driver: &str| {
        module
            .call::<_, Vec<AgentCommand>>(
                "commands.available",
                params(json!({"checkoutIds": [checkout], "driver": driver}))?,
            )
            .await
            .map_err(anyhow::Error::from)
    };
    assert_eq!(listed(checkouts[0], "claude").await?, []);

    service
        .store()
        .save_agent_commands(chat.id, checkouts[1], &[command("probe", "Say it")])
        .await?;
    // A later run that learned only the names keeps the description, and replaces the list.
    service
        .store()
        .save_agent_commands(
            chat.id,
            checkouts[1],
            &[command("probe", ""), command("other", "")],
        )
        .await?;
    let expected = [command("probe", "Say it"), command("other", "")];
    assert_eq!(listed(checkouts[1], "claude").await?, expected);
    assert_eq!(listed(checkouts[0], "claude").await?, expected);
    assert_eq!(listed(checkouts[0], "codex").await?, []);
    Ok(())
}
