//! The prompt limit, checked again by the daemon on `chat.send` and `chat.queue.edit`.

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::OtApiServer as _;
use ot_api::domain::{Chat, ChatTurn, CheckoutKind, MAX_PROMPT_CHARS, NewCheckout, NewRepository};
use ot_service::{Config, Service};
use serde_json::{Value, json};

pub(crate) fn params(value: Value) -> anyhow::Result<ObjectParams> {
    let mut object = ObjectParams::new();
    if let Value::Object(map) = value {
        for (name, value) in map {
            object.insert(&name, value)?;
        }
    }
    Ok(object)
}

#[tokio::test]
async fn a_prompt_over_the_limit_is_refused_by_send_and_queue_edit() -> anyhow::Result<()> {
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
        .call("chat.create", params(json!({"targets": [checkout.id]}))?)
        .await?;
    // Two bytes a character: the limit counts characters.
    let longest = "é".repeat(MAX_PROMPT_CHARS);
    let send = |prompt: String| params(json!({"chatId": chat.id, "prompt": prompt}));

    let refused = module
        .call::<_, Value>("chat.send", send(format!("{longest}é"))?)
        .await
        .err()
        .map(|err| err.to_string())
        .unwrap_or_default();
    assert!(refused.contains("120,001 characters"), "{refused}");

    let _: Value = module.call("chat.send", send(longest.clone())?).await?;
    let sent: Value = module.call("chat.send", send("next".to_owned())?).await?;
    let turn_id = sent["turn"]["id"].clone();
    let edit = |prompt: String| params(json!({"turnId": turn_id, "edit": {"prompt": prompt}}));
    let refused = module
        .call::<_, ChatTurn>("chat.queue.edit", edit(format!("{longest}é"))?)
        .await
        .err()
        .map(|err| err.to_string())
        .unwrap_or_default();
    assert!(refused.contains("120,001 characters"), "{refused}");
    let edited: ChatTurn = module
        .call("chat.queue.edit", edit(longest.clone())?)
        .await?;
    assert_eq!(edited.prompt, longest);
    Ok(())
}
