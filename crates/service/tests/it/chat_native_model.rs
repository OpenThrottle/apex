//! A chat holding the model id its CLI recorded, as an imported session's does (plan 01a2a1c5):
//! its next turn runs on the listed model the driver maps that id to, or on the default, saying so.

use jsonrpsee::core::params::ObjectParams;
use ot_api::domain::{ChatAccess, CheckoutKind, NewChat, NewCheckout, NewRepository};
use ot_api::{ChatSent, OtApiServer as _};
use ot_service::{Config, Service};
use serde_json::json;

/// Send on a Claude Code chat stored with `model`: the turn's and the chat's model after it, and
/// the turn's warnings.
async fn send_on(model: &str) -> anyhow::Result<(Option<String>, Option<String>, Vec<String>)> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        ..Config::default()
    };
    // No worker is spawned, so the turn stays queued and no CLI runs.
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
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
    let chat = store
        .create_chat(NewChat {
            id: None,
            title: "Imported".to_owned(),
            title_set_by_user: true,
            driver: "claude".to_owned(),
            model: Some(model.to_owned()),
            effort: None,
            access: ChatAccess::Supervised,
            targets: vec![checkout.id],
        })
        .await?;

    let mut params = ObjectParams::new();
    params.insert("chatId", json!(chat.id))?;
    params.insert("prompt", json!("continue"))?;
    let sent: ChatSent = service.clone().into_rpc().call("chat.send", params).await?;
    let warnings = store
        .chat_events_after(chat.id, 0, 100)
        .await?
        .into_iter()
        .filter(|event| event.kind == "warning")
        .map(|event| {
            event.payload["message"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
        .collect();
    Ok((sent.turn.model, sent.chat.model, warnings))
}

#[tokio::test]
async fn a_recorded_model_id_resumes_on_its_own_family() -> anyhow::Result<()> {
    let (turn, chat, warnings) = send_on("claude-sonnet-5-5").await?;
    assert_eq!(turn.as_deref(), Some("sonnet"));
    assert_eq!(chat.as_deref(), Some("sonnet"));
    assert!(warnings.is_empty(), "{warnings:?}");
    Ok(())
}

#[tokio::test]
async fn a_model_that_maps_to_none_runs_on_the_default_and_says_so() -> anyhow::Result<()> {
    let (turn, chat, warnings) = send_on("claude-haiku-5-5").await?;
    assert_eq!(turn.as_deref(), Some("opus"));
    assert_eq!(chat.as_deref(), Some("opus"));
    assert_eq!(
        warnings,
        ["Claude Code no longer lists the model claude-haiku-5-5, so this turn runs on opus."]
    );
    Ok(())
}
