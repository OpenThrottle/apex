//! `chat.subscribe` and `chat.subscribeList` in process, with deltas published as the runner will.

use std::time::Duration;

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use jsonrpsee::core::server::Subscription;
use ot_api::domain::{CheckoutKind, NewCheckout, NewRepository};
use ot_api::{ChatSent, ChatStreamEvent, OtApiServer as _};
use ot_service::{Config, Service};
use serde::de::DeserializeOwned;
use serde_json::json;

struct Rig {
    _dir: tempfile::TempDir,
    service: Service,
    module: RpcModule<Service>,
    checkout: ot_api::domain::CheckoutId,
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
        value: serde_json::Value,
    ) -> anyhow::Result<T> {
        Ok(self.module.call(method, params(value)?).await?)
    }

    async fn subscribe(
        &self,
        method: &str,
        value: serde_json::Value,
    ) -> anyhow::Result<Subscription> {
        Ok(self
            .module
            .subscribe_unbounded(method, params(value)?)
            .await?)
    }
}

async fn next<T: DeserializeOwned>(sub: &mut Subscription) -> anyhow::Result<T> {
    let item = tokio::time::timeout(Duration::from_secs(5), sub.next::<T>())
        .await?
        .ok_or_else(|| anyhow::anyhow!("subscription ended"))??;
    Ok(item.0)
}

#[tokio::test]
async fn a_subscriber_gets_the_replay_then_the_text_so_far_then_live_items() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let sent: ChatSent = rig
        .call(
            "chat.send",
            json!({"prompt": "hello there", "settings": {"targets": [rig.checkout]}}),
        )
        .await?;
    let (chat_id, turn_id) = (sent.chat.id, sent.turn.id);
    let store = rig.service.store();

    // The runner's side: a stored event, then text still streaming.
    let stored = store
        .append_chat_event(chat_id, Some(turn_id), "thinking", &json!({"t": 1}))
        .await?;
    store.publish_delta(chat_id, turn_id, "Hel");
    store.publish_delta(chat_id, turn_id, "lo");

    // Joins mid-turn from the start: the send's `turnAdded`, the stored event, the text so far.
    let mut sub = rig
        .subscribe("chat.subscribe", json!({"chatId": chat_id, "since": 0}))
        .await?;
    let mut kinds = Vec::new();
    let mut last_id = 0;
    for _ in 0..2 {
        let ChatStreamEvent::Event { event } = next(&mut sub).await? else {
            anyhow::bail!("expected an event first");
        };
        kinds.push(event.kind);
        last_id = event.id;
    }
    assert_eq!(kinds, ["turnAdded", "thinking"]);
    assert_eq!(last_id, stored.id);
    assert_eq!(
        next::<ChatStreamEvent>(&mut sub).await?,
        ChatStreamEvent::Snapshot {
            chat_id,
            turn_id,
            text: "Hello".to_owned()
        }
    );

    // Live: a delta, then the complete text, which is stored and so has a cursor.
    store.publish_delta(chat_id, turn_id, "!");
    assert_eq!(
        next::<ChatStreamEvent>(&mut sub).await?,
        ChatStreamEvent::Delta {
            chat_id,
            turn_id,
            text: "!".to_owned()
        }
    );
    let text = store
        .append_chat_event(chat_id, Some(turn_id), "text", &json!({"text": "Hello!"}))
        .await?;
    let ChatStreamEvent::Event { event } = next(&mut sub).await? else {
        anyhow::bail!("expected the text event");
    };
    assert_eq!((event.id, event.kind.as_str()), (text.id, "text"));

    // A subscriber that joins after the text event gets no snapshot: it was superseded. It
    // resumes from a cursor and gets only what came after.
    let mut resumed = rig
        .subscribe(
            "chat.subscribe",
            json!({"chatId": chat_id, "since": stored.id}),
        )
        .await?;
    let ChatStreamEvent::Event { event } = next(&mut resumed).await? else {
        anyhow::bail!("expected the replayed text event");
    };
    assert_eq!(event.id, text.id);
    store.publish_delta(chat_id, turn_id, "next");
    assert!(matches!(
        next::<ChatStreamEvent>(&mut resumed).await?,
        ChatStreamEvent::Delta { .. }
    ));
    Ok(())
}

#[tokio::test]
async fn without_since_a_subscriber_starts_from_now() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let sent: ChatSent = rig
        .call(
            "chat.send",
            json!({"prompt": "hi", "settings": {"targets": [rig.checkout]}}),
        )
        .await?;
    let mut sub = rig
        .subscribe("chat.subscribe", json!({"chatId": sent.chat.id}))
        .await?;
    let live = rig
        .service
        .store()
        .append_chat_event(sent.chat.id, None, "queueChanged", &json!({}))
        .await?;
    let ChatStreamEvent::Event { event } = next(&mut sub).await? else {
        anyhow::bail!("expected an event");
    };
    assert_eq!(event.id, live.id);
    Ok(())
}

#[tokio::test]
async fn the_sidebar_stream_carries_each_change() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let mut sub = rig.subscribe("chat.subscribeList", json!({})).await?;
    let sent: ChatSent = rig
        .call(
            "chat.send",
            json!({"prompt": "first prompt", "settings": {"targets": [rig.checkout]}}),
        )
        .await?;
    let id = sent.chat.id;
    let _: ot_api::domain::Chat = rig
        .call("chat.rename", json!({"id": id, "title": "Renamed"}))
        .await?;
    let _: ot_api::domain::Chat = rig
        .call("chat.pin", json!({"id": id, "pinned": true}))
        .await?;

    let mut seen = Vec::new();
    // created, then the send (running), the derived title, rename, pin
    for _ in 0..5 {
        let item: ot_api::domain::ChatListItem = next(&mut sub).await?;
        assert_eq!(item.chat.id, id);
        seen.push((item.chat.title, item.chat.pinned, item.running));
    }
    assert_eq!(
        seen.last(),
        Some(&("Renamed".to_owned(), true, true)),
        "{seen:?}"
    );
    assert!(seen.iter().any(|(title, _, _)| title == "first prompt"));
    Ok(())
}
