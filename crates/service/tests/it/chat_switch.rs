//! `chat.send` naming another driver switches the thread's agent all or nothing (plan 01a29b70):
//! a send that fails, or is refused while a turn is in flight, leaves the thread as it was.

use jsonrpsee::RpcModule;
use ot_api::domain::{
    AgentSessionEnd, AttachmentId, Chat, CheckoutKind, NewCheckout, NewRepository, TurnStatus,
};
use ot_api::{ChatSent, OtApiServer as _};
use ot_service::{Config, Service};
use serde_json::json;

use crate::chat_prompt_length::params;

/// What a failed or refused switch must leave alone.
fn kept(chat: &Chat) -> serde_json::Value {
    json!({
        "driver": chat.driver,
        "model": chat.model,
        "effort": chat.effort,
        "access": chat.access,
        "targets": chat.targets,
        "browser": chat.browser,
        "resume": chat.resume_session_id,
    })
}

#[tokio::test]
async fn a_switch_whose_send_fails_or_is_refused_leaves_the_thread_as_it_was() -> anyhow::Result<()>
{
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
    let first: ChatSent = module
        .call(
            "chat.send",
            params(json!({
                "prompt": "go",
                "driver": "claude",
                "settings": {"targets": [checkout.id], "browser": true},
            }))?,
        )
        .await?;
    let chat = first.chat.id;
    // No worker runs here: run the first turn by hand, as the CLI reports its session.
    store.start_chat_turn(first.turn.id).await?;
    store
        .set_chat_resume_session(chat, "claude-session")
        .await?;
    store
        .finish_chat_turn(first.turn.id, TurnStatus::Completed, None, None)
        .await?;
    let before = store.get_chat(chat).await?.expect("exists");
    assert!(before.browser);
    let sessions = store.agent_sessions(chat).await?;

    // Grok takes no MCP servers, so the switch would also turn the browser off. The send fails in
    // the store (a file that was never uploaded), after the switch was validated.
    let failed = module
        .call::<_, ChatSent>(
            "chat.send",
            params(json!({
                "chatId": chat,
                "prompt": "now you",
                "driver": "grok",
                "attachments": [AttachmentId::new_v7()],
            }))?,
        )
        .await;
    assert!(failed.is_err(), "{failed:?}");
    let after = store.get_chat(chat).await?.expect("exists");
    assert_eq!(kept(&after), kept(&before));
    assert_eq!(store.agent_sessions(chat).await?, sessions);
    assert_eq!(store.list_chat_turns(chat).await?.len(), 1);

    // A switch while a turn is in flight is refused before anything is written.
    let second: ChatSent = module
        .call(
            "chat.send",
            params(json!({"chatId": chat, "prompt": "more"}))?,
        )
        .await?;
    store.start_chat_turn(second.turn.id).await?;
    let refused = module
        .call::<_, ChatSent>(
            "chat.send",
            params(json!({"chatId": chat, "prompt": "now you", "driver": "grok"}))?,
        )
        .await
        .err()
        .map(|err| err.to_string())
        .unwrap_or_default();
    assert!(refused.contains("a turn is in flight"), "{refused}");
    assert_eq!(
        kept(&store.get_chat(chat).await?.expect("exists")),
        kept(&before)
    );
    assert_eq!(store.agent_sessions(chat).await?, sessions);
    assert_eq!(store.list_chat_turns(chat).await?.len(), 2);
    store
        .finish_chat_turn(second.turn.id, TurnStatus::Completed, None, None)
        .await?;

    // Once nothing runs, the switch goes through with its send.
    let switched: ChatSent = module
        .call(
            "chat.send",
            params(json!({"chatId": chat, "prompt": "now you", "driver": "grok"}))?,
        )
        .await?;
    assert_eq!(switched.chat.driver, "grok");
    assert!(!switched.chat.browser, "grok cannot take the browser");
    assert_eq!(switched.chat.resume_session_id, None);
    let sessions = store.agent_sessions(chat).await?;
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0].driver, "claude");
    assert_eq!(sessions[0].end_reason, Some(AgentSessionEnd::Switched));
    assert_eq!(sessions[1].driver, "grok");
    assert_eq!(sessions[1].after_turn_seq, second.turn.seq);
    assert!(switched.turn.job_id.is_some(), "the switched turn runs now");
    Ok(())
}
