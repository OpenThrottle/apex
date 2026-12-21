//! `chat.fork` on a driver that cannot fork goes through the handoff history, and needs a turn.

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
            steer: false,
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
async fn a_driver_that_cannot_fork_forks_through_the_handoff_once_a_turn_ran() -> anyhow::Result<()>
{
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

    // A session but no turn: nothing to carry, so no fork.
    assert!(
        module
            .call::<_, Chat>("chat.fork", params(json!({"chatId": chat.id}))?)
            .await
            .is_err()
    );
    let turn = service
        .store()
        .send_chat_turn(ot_api::domain::NewChatTurn {
            chat_id: chat.id,
            prompt: "first".to_owned(),
            model: None,
            effort: None,
            access: chat.access,
            targets: chat.targets.clone(),
            enqueue: true,
            subject: None,
            attachments: Vec::new(),
        })
        .await?;
    service.store().start_chat_turn(turn.id).await?;
    service
        .store()
        .finish_chat_turn(
            turn.id,
            ot_api::domain::TurnStatus::Completed,
            Some("ok"),
            None,
        )
        .await?;
    let fork: Chat = module
        .call("chat.fork", params(json!({"chatId": chat.id}))?)
        .await?;
    assert_eq!(service.store().chat_fork_session(fork.id).await?, None);
    let sessions = service.store().agent_sessions(fork.id).await?;
    assert_eq!(
        sessions[0].end_reason,
        Some(ot_api::domain::AgentSessionEnd::ForkedWithHistory)
    );
    // The source still holds its own session.
    let source = service.store().get_chat(chat.id).await?;
    assert_eq!(
        source.and_then(|c| c.resume_session_id).as_deref(),
        Some("some-session")
    );
    // A chat that never ran has nothing to fork, whatever the driver says.
    let fresh: Chat = module
        .call("chat.create", params(json!({"targets": [checkout.id]}))?)
        .await?;
    assert!(service.store().fork_chat(fresh.id).await.is_err());
    // The source, the fork and the fresh chat; the refusals made none.
    let page: ot_api::Page<ot_api::domain::ChatListItem> =
        module.call("chat.list", params(json!({}))?).await?;
    assert_eq!(page.items.len(), 3);
    Ok(())
}

#[tokio::test]
async fn a_fork_during_a_running_turn_leaves_it_out_of_the_session_too() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config)
        .await?
        .with_drivers(Drivers::default().with("claude", Arc::new(ClaudeDriver::default())));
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
    let mut turns = Vec::new();
    for prompt in ["first", "second"] {
        let turn = service
            .store()
            .send_chat_turn(ot_api::domain::NewChatTurn {
                chat_id: chat.id,
                prompt: prompt.to_owned(),
                model: None,
                effort: None,
                access: chat.access,
                targets: chat.targets.clone(),
                enqueue: true,
                subject: None,
                attachments: Vec::new(),
            })
            .await?;
        service.store().start_chat_turn(turn.id).await?;
        if prompt == "first" {
            service
                .store()
                .finish_chat_turn(
                    turn.id,
                    ot_api::domain::TurnStatus::Completed,
                    Some("ok"),
                    None,
                )
                .await?;
        }
        turns.push(turn);
    }

    let fork: Chat = module
        .call("chat.fork", params(json!({"chatId": chat.id}))?)
        .await?;

    // No session to resume: the source's holds the running turn.
    assert_eq!(service.store().chat_fork_session(fork.id).await?, None);
    let copied = service.store().list_chat_turns(fork.id).await?;
    let prompts: Vec<_> = copied.iter().map(|t| t.prompt.as_str()).collect();
    assert_eq!(prompts, ["first"]);
    let running = service.store().get_chat_turn(turns[1].id).await?;
    assert_eq!(
        running.map(|t| t.status),
        Some(ot_api::domain::TurnStatus::Running)
    );
    Ok(())
}
