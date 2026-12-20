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

#[tokio::test]
async fn a_pin_reorder_reaches_the_sidebar_stream_of_another_client() -> anyhow::Result<()> {
    use ot_api::domain::{Chat, ChatId, ChatListItem};

    let rig = Rig::start().await?;
    let mut ids = Vec::new();
    for prompt in ["first", "second"] {
        let sent: ChatSent = rig
            .call(
                "chat.send",
                json!({"prompt": prompt, "settings": {"targets": [rig.checkout]}}),
            )
            .await?;
        let _: Chat = rig
            .call("chat.pin", json!({"id": sent.chat.id, "pinned": true}))
            .await?;
        ids.push(sent.chat.id);
    }
    // The newest pin leads; an unknown id is skipped.
    let mut sub = rig.subscribe("chat.subscribeList", json!({})).await?;
    let order: Vec<ChatId> = rig
        .call(
            "chat.pinReorder",
            json!({"ids": [ids[0], ChatId::new_v7(), ids[1]]}),
        )
        .await?;
    assert_eq!(order, [ids[0], ids[1]]);
    let mut seen = std::collections::HashMap::new();
    for _ in 0..2 {
        let item: ChatListItem = next(&mut sub).await?;
        seen.insert(item.chat.id, item.chat.pin_order);
    }
    assert_eq!(seen[&ids[0]], Some(1000));
    assert_eq!(seen[&ids[1]], Some(2000));
    Ok(())
}

#[tokio::test]
async fn groups_are_managed_over_rpc_and_reach_the_sidebar_stream() -> anyhow::Result<()> {
    use ot_api::domain::{Chat, ChatGroup, ChatListItem};

    let rig = Rig::start().await?;
    let sent: ChatSent = rig
        .call(
            "chat.send",
            json!({"prompt": "first prompt", "settings": {"targets": [rig.checkout]}}),
        )
        .await?;
    let id = sent.chat.id;

    let work: ChatGroup = rig
        .call("chat.groupCreate", json!({"name": "  Work  "}))
        .await?;
    let play: ChatGroup = rig
        .call("chat.groupCreate", json!({"name": "Play"}))
        .await?;
    assert_eq!((work.name.as_str(), work.sort_order), ("Work", 1000));
    assert_eq!(play.sort_order, 2000);
    // A bad name is a validation error, not a crash.
    assert!(
        rig.call::<ChatGroup>("chat.groupCreate", json!({"name": "   "}))
            .await
            .is_err()
    );
    assert!(
        rig.call::<ChatGroup>(
            "chat.groupRename",
            json!({"id": work.id, "name": "x".repeat(81)})
        )
        .await
        .is_err()
    );
    let renamed: ChatGroup = rig
        .call("chat.groupRename", json!({"id": work.id, "name": "Job"}))
        .await?;
    assert_eq!(renamed.name, "Job");

    let reordered: Vec<ChatGroup> = rig
        .call("chat.groupReorder", json!({"ids": [play.id, work.id]}))
        .await?;
    assert_eq!(
        reordered.iter().map(|g| g.id).collect::<Vec<_>>(),
        [play.id, work.id]
    );
    let listed: Vec<ChatGroup> = rig.call("chat.groups", json!({})).await?;
    assert_eq!(listed, reordered);

    // Subscribe after the send: only the group changes below arrive.
    let mut sub = rig.subscribe("chat.subscribeList", json!({})).await?;
    let grouped: Chat = rig
        .call("chat.setGroup", json!({"id": id, "groupId": work.id}))
        .await?;
    assert_eq!(grouped.group_id, Some(work.id));
    assert_eq!(grouped.updated_at, sent.chat.updated_at);
    let item: ChatListItem = next(&mut sub).await?;
    assert_eq!(item.chat.group_id, Some(work.id));

    // Pinning takes it out of the group.
    let pinned: Chat = rig
        .call("chat.pin", json!({"id": id, "pinned": true}))
        .await?;
    assert!(pinned.pinned && pinned.group_id.is_none());
    let item: ChatListItem = next(&mut sub).await?;
    assert!(item.chat.pinned && item.chat.group_id.is_none());

    // Deleting a group re-sends its chats, ungrouped.
    let regrouped: Chat = rig
        .call("chat.setGroup", json!({"id": id, "groupId": work.id}))
        .await?;
    assert!(!regrouped.pinned);
    let _: ChatListItem = next(&mut sub).await?;
    let _: () = rig.call("chat.groupDelete", json!({"id": work.id})).await?;
    let item: ChatListItem = next(&mut sub).await?;
    assert_eq!((item.chat.id, item.chat.group_id), (id, None));
    assert_eq!(item.chat.updated_at, sent.chat.updated_at);
    assert!(
        rig.call::<()>("chat.groupDelete", json!({"id": work.id}))
            .await
            .is_err()
    );
    Ok(())
}
