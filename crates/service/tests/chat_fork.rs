//! `chat.fork` is refused unless the chat's driver can fork and the chat has a session.

use std::sync::Arc;

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_agents::claude::ClaudeDriver;
use ot_agents::{
    AgentDriver, CommandSpec, Decoder, DriverCapabilities, Drivers, RunRequest, Session,
};
use ot_api::OtApiServer as _;
use ot_api::domain::{Chat, CheckoutKind, NewCheckout, NewRepository};
use ot_service::{Config, Service};
use serde_json::json;

/// Claude as far as the CLI goes, but a driver that cannot fork.
struct NoFork(ClaudeDriver);

impl AgentDriver for NoFork {
    fn id(&self) -> &'static str {
        self.0.id()
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            fork: false,
            permission_prompts: false,
            ..self.0.capabilities()
        }
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        if matches!(request.session, Session::Fork { .. }) {
            return Err("this driver cannot fork a session".to_owned());
        }
        self.0.command(request)
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        self.0.decoder()
    }
}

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
async fn a_driver_that_cannot_fork_refuses_even_a_chat_with_a_session() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config)
        .await?
        .with_drivers(Drivers::default().with("claude", Arc::new(NoFork(ClaudeDriver::default()))));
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
    service
        .store()
        .set_chat_resume_session(chat.id, "some-session")
        .await?;

    let refused = module
        .call::<_, Chat>("chat.fork", params(json!({"chatId": chat.id}))?)
        .await;
    let message = refused.err().map(|err| err.to_string()).unwrap_or_default();
    assert!(
        message.contains("cannot fork"),
        "expected a refusal naming the driver, got {message:?}"
    );
    // The store refuses a chat with no session on its own, whatever the driver says.
    let fresh: Chat = module
        .call("chat.create", params(json!({"targets": [checkout.id]}))?)
        .await?;
    assert!(service.store().fork_chat(fresh.id).await.is_err());
    // And nothing was created by the refusals.
    let page: ot_api::Page<ot_api::domain::ChatListItem> =
        module.call("chat.list", params(json!({}))?).await?;
    assert_eq!(page.items.len(), 2);
    Ok(())
}
