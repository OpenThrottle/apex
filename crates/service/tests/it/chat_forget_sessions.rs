//! Deleting a chat removes what its driver keeps for each of its agent sessions (OT plan
//! 01a26736): a Cline thread's transcripts here, a Hermes home with its copy of the keys alike.

use std::sync::Arc;

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_agents::Drivers;
use ot_agents::cline::ClineDriver;
use ot_api::OtApiServer as _;
use ot_api::domain::{AgentSessionEnd, Chat, CheckoutKind, NewCheckout, NewRepository};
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
async fn deleting_a_chat_removes_its_sessions_folders_and_no_others() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let threads = dir.path().join("threads");
    let cline = ClineDriver {
        program: "cline".into(),
        root: Some(threads.clone()),
        providers: None,
    };
    let config = Config {
        model_dir: dir.path().join("no-model"),
        drivers: Some(Drivers::default().with("cline", Arc::new(cline))),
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
    let create = || async {
        module
            .call::<_, Chat>(
                "chat.create",
                params(
                    json!({"targets": [checkout.id], "driver": "cline", "access": "fullAccess"}),
                )?,
            )
            .await
            .map_err(anyhow::Error::from)
    };
    let (chat, other) = (create().await?, create().await?);
    // Two sessions of the chat (a `/clear` between them), and one of another chat.
    let (first, second, theirs) = (
        "00000000-0000-7000-8000-000000000001",
        "00000000-0000-7000-8000-000000000002",
        "00000000-0000-7000-8000-000000000003",
    );
    let store = service.store();
    store.set_chat_resume_session(chat.id, first).await?;
    store
        .begin_agent_session(chat.id, AgentSessionEnd::Cleared, false, None)
        .await?;
    store.set_chat_resume_session(chat.id, second).await?;
    store.set_chat_resume_session(other.id, theirs).await?;
    // The chat's own id too: its first turn opens a session under it.
    let own = chat.id.to_string();
    for id in [own.as_str(), first, second, theirs] {
        std::fs::create_dir_all(threads.join(id).join("1"))?;
        std::fs::write(threads.join(id).join("1/1.messages.json"), "{}")?;
    }

    let _: Chat = module
        .call("chat.delete", params(json!({"id": chat.id}))?)
        .await?;
    for id in [own.as_str(), first, second] {
        assert!(!threads.join(id).exists(), "{id} was kept");
    }
    assert!(threads.join(theirs).join("1/1.messages.json").is_file());
    Ok(())
}
