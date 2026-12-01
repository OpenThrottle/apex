//! A chat whose driver is not registered (cursor, grok and opencode chats imported from v1) is
//! read-only: a send fails with a clear error, and creates no turn or run on another driver.

use jsonrpsee::core::params::ObjectParams;
use ot_api::OtApiServer as _;
use ot_api::domain::{ChatAccess, NewChat};
use ot_service::{Config, Service};
use serde_json::json;

#[tokio::test]
async fn a_send_on_an_unregistered_driver_is_rejected_cleanly() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    let module = service.clone().into_rpc();
    let chat = service
        .store()
        .create_chat(NewChat {
            id: None,
            title: "From v1".to_owned(),
            title_set_by_user: true,
            driver: "cursor".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
        })
        .await?;

    let mut params = ObjectParams::new();
    params.insert("chatId", json!(chat.id))?;
    params.insert("prompt", json!("continue"))?;
    let err = module
        .call::<_, serde_json::Value>("chat.send", params)
        .await
        .expect_err("a cursor chat cannot take a turn");
    let message = err.to_string();
    assert!(
        message.contains("cursor") && message.contains("read-only"),
        "a clear error: {message}"
    );
    assert!(
        service
            .store()
            .page_chat_turns(chat.id, None, 10)
            .await?
            .turns
            .is_empty(),
        "no turn was written"
    );
    Ok(())
}
