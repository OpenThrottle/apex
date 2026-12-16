//! The per-thread browser switch over RPC: off for a new chat, turned on when the first send says so
//! or by `chat.setBrowser`, and never by an agent.

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::domain::{Chat, CheckoutKind, NewCheckout, NewRepository};
use ot_api::{ChatSent, OtApiServer as _};
use ot_service::{Config, Service};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

struct Rig {
    _dir: tempfile::TempDir,
    service: Service,
    module: RpcModule<Service>,
    checkout: ot_api::domain::CheckoutId,
}

impl Rig {
    async fn start() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let module = service.clone().into_rpc();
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
        Ok(Self {
            _dir: dir,
            service,
            module,
            checkout: checkout.id,
        })
    }

    async fn call<T: DeserializeOwned + Clone>(
        &self,
        method: &str,
        value: Value,
    ) -> anyhow::Result<T> {
        let mut object = ObjectParams::new();
        if let Value::Object(map) = value {
            for (name, value) in map {
                object.insert(&name, value)?;
            }
        }
        Ok(self.module.call(method, object).await?)
    }

    async fn send(&self, extra: Value) -> anyhow::Result<ChatSent> {
        let mut settings = json!({ "targets": [self.checkout] });
        if let (Some(into), Value::Object(from)) = (settings.as_object_mut(), extra) {
            into.extend(from);
        }
        self.call("chat.send", json!({ "prompt": "go", "settings": settings }))
            .await
    }

    async fn stored(&self, chat: ot_api::domain::ChatId) -> anyhow::Result<Chat> {
        self.service
            .store()
            .get_chat(chat)
            .await?
            .ok_or_else(|| anyhow::anyhow!("chat gone"))
    }
}

#[tokio::test]
async fn a_new_chat_has_no_browser_and_the_first_send_can_turn_it_on() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let plain = rig.send(json!({})).await?;
    assert!(!plain.chat.browser);
    assert!(!rig.stored(plain.chat.id).await?.browser);

    let off = rig.send(json!({ "browser": false })).await?;
    assert!(!off.chat.browser);

    let on = rig.send(json!({ "browser": true })).await?;
    assert!(on.chat.browser);
    assert!(rig.stored(on.chat.id).await?.browser);
    Ok(())
}

#[tokio::test]
async fn set_browser_switches_one_chat_and_leaves_the_rest() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let first = rig.send(json!({})).await?.chat;
    let other = rig.send(json!({})).await?.chat;
    let updated = first.updated_at;

    let on: Chat = rig
        .call(
            "chat.setBrowser",
            json!({ "id": first.id, "browser": true }),
        )
        .await?;
    assert!(on.browser);
    assert_eq!(on.updated_at, updated, "turning it on is not activity");
    assert!(rig.stored(first.id).await?.browser);
    assert!(!rig.stored(other.id).await?.browser);

    // A later send to the chat keeps it, and a send that names nothing does not turn it off.
    let again: ChatSent = rig
        .call("chat.send", json!({ "chatId": first.id, "prompt": "more" }))
        .await?;
    assert!(again.chat.browser);

    let off: Chat = rig
        .call(
            "chat.setBrowser",
            json!({ "id": first.id, "browser": false }),
        )
        .await?;
    assert!(!off.browser);
    let missing = rig
        .call::<Chat>(
            "chat.setBrowser",
            json!({ "id": ot_api::domain::ChatId::new_v7(), "browser": true }),
        )
        .await;
    assert!(missing.is_err());
    Ok(())
}

#[tokio::test]
async fn set_browser_profile_picks_a_profile_for_one_chat() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let first = rig.send(json!({})).await?.chat;
    assert_eq!(first.browser_profile_id, None);
    let profile: ot_api::BrowserProfile = rig
        .call(
            "browserProfiles.create",
            json!({ "profile": { "name": "Work" } }),
        )
        .await?;

    let picked: Chat = rig
        .call(
            "chat.setBrowserProfile",
            json!({ "id": first.id, "profileId": profile.id }),
        )
        .await?;
    assert_eq!(picked.browser_profile_id, Some(profile.id));
    assert_eq!(
        picked.updated_at, first.updated_at,
        "picking one is not activity"
    );
    assert_eq!(
        rig.stored(first.id).await?.browser_profile_id,
        Some(profile.id)
    );

    let unknown = rig
        .call::<Chat>(
            "chat.setBrowserProfile",
            json!({ "id": first.id, "profileId": ot_api::domain::BrowserProfileId::new_v7() }),
        )
        .await;
    assert!(unknown.is_err());
    let back: Chat = rig
        .call(
            "chat.setBrowserProfile",
            json!({ "id": first.id, "profileId": null }),
        )
        .await?;
    assert_eq!(back.browser_profile_id, None);
    Ok(())
}

#[tokio::test]
async fn a_new_chats_first_send_can_pick_its_browser_profile() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let profile: ot_api::BrowserProfile = rig
        .call(
            "browserProfiles.create",
            json!({ "profile": { "name": "Work" } }),
        )
        .await?;
    let sent = rig
        .send(json!({ "browser": true, "browserProfileId": profile.id }))
        .await?;
    assert_eq!(sent.chat.browser_profile_id, Some(profile.id));
    assert_eq!(
        rig.stored(sent.chat.id).await?.browser_profile_id,
        Some(profile.id)
    );

    // An unknown profile is refused before any chat is made.
    let before = rig.service.store().count_chats().await?;
    let unknown = rig
        .send(json!({ "browserProfileId": ot_api::domain::BrowserProfileId::new_v7() }))
        .await;
    assert!(unknown.is_err());
    assert_eq!(rig.service.store().count_chats().await?, before);
    Ok(())
}
