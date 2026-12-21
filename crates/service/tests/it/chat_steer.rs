//! `chat.steer` against a driver that cannot take a message mid-turn (plan 01a29437).

use jsonrpsee::RpcModule;
use ot_api::OtApiServer as _;
use ot_api::domain::{Chat, ChatTurn, CheckoutKind, NewCheckout, NewRepository, TurnStatus};
use ot_service::{Config, Service};
use serde_json::{Value, json};

use crate::chat_prompt_length::params;

#[tokio::test]
async fn a_driver_that_cannot_steer_says_so_and_the_message_stays_queued() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    let module: RpcModule<Service> = service.clone().into_rpc();
    let store = service.store();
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
            params(json!({"targets": [checkout.id], "driver": "codex"}))?,
        )
        .await?;
    let send = |prompt: &str| params(json!({"chatId": chat.id, "prompt": prompt}));
    let first: Value = module.call("chat.send", send("go")?).await?;
    let second: Value = module.call("chat.send", send("and this")?).await?;
    // No worker runs here: put the first turn in flight by hand.
    store
        .start_chat_turn(serde_json::from_value(first["turn"]["id"].clone())?)
        .await?;

    let refused = module
        .call::<_, ChatTurn>(
            "chat.steer",
            params(json!({"turnId": second["turn"]["id"]}))?,
        )
        .await
        .err()
        .map(|err| err.to_string())
        .unwrap_or_default();
    assert!(
        refused.contains("cannot take a message while it works"),
        "{refused}"
    );
    assert!(refused.contains("-32039"), "{refused}");
    let waiting = store
        .get_chat_turn(serde_json::from_value(second["turn"]["id"].clone())?)
        .await?
        .ok_or_else(|| anyhow::anyhow!("the message is gone"))?;
    assert_eq!(waiting.status, TurnStatus::Queued);
    assert!(!waiting.steering);
    Ok(())
}
