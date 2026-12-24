//! A native subagent's thread is read-only (OT plan 95d8cd91, P8): otd refuses everything that
//! would send to it, and keeps it out of the thread list and the archive guard.

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::OtApiServer as _;
use ot_api::domain::{Chat, CheckoutKind, NewCheckout, NewRepository};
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

#[tokio::test]
async fn a_subagents_thread_refuses_every_send_and_stays_out_of_the_list() -> anyhow::Result<()> {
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
    let parent: Chat = module
        .call(
            "chat.create",
            params(json!({"targets": [checkout.id], "access": "fullAccess"}))?,
        )
        .await?;
    let (child, turn) = service
        .store()
        .create_native_subagent(parent.id, "List the files", "List the files")
        .await?;
    assert!(child.native_subagent);
    // It shows the access the subagent ran under, its parent's, not a default.
    assert_eq!(child.access, ot_api::domain::ChatAccess::FullAccess);
    assert_eq!(turn.access, ot_api::domain::ChatAccess::FullAccess);

    for (method, args) in [
        ("chat.send", json!({"chatId": child.id, "prompt": "hello"})),
        (
            "chat.send",
            json!({"chatId": child.id, "prompt": "hello", "driver": "codex"}),
        ),
        ("chat.fork", json!({"chatId": child.id})),
        ("chat.clear", json!({"chatId": child.id})),
        ("chat.compact", json!({"chatId": child.id})),
        ("chat.restart", json!({"chatId": child.id})),
        (
            "chat.rewind",
            json!({"chatId": child.id, "turnId": turn.id, "confirm": {}}),
        ),
        (
            "chat.rewindPreview",
            json!({"chatId": child.id, "turnId": turn.id}),
        ),
        (
            "chat.delegate",
            json!({"parentChatId": child.id, "prompt": "go"}),
        ),
    ] {
        let err = module
            .call::<_, serde_json::Value>(method, params(args)?)
            .await
            .expect_err(method);
        assert!(
            err.to_string().contains("read-only"),
            "{method} was refused for another reason: {err}"
        );
    }

    // In no list, however it is asked for, and no reason to refuse the parent's archive.
    let page: ot_api::Page<ot_api::domain::ChatListItem> =
        module.call("chat.list", params(json!({}))?).await?;
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].chat.id, parent.id);
    let children: Vec<ot_api::domain::ChatChild> = module
        .call("chat.children", params(json!({"chatId": parent.id}))?)
        .await?;
    assert!(children.is_empty());
    let archived: Chat = module
        .call("chat.archive", params(json!({"id": parent.id}))?)
        .await?;
    assert!(archived.archived_at.is_some());
    Ok(())
}
