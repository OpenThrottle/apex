//! Settled and archived chats over RPC: the lists, `chat.send` and the turn ends that reactivate.

use jsonrpsee::MethodsError;
use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::domain::{Chat, ChatListItem, ChatSettledBy, Question, TurnStatus};
use ot_api::domain::{CheckoutKind, NewCheckout, NewRepository};
use ot_api::{ChatSent, OtApiServer as _, Page, codes};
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
}

fn code_of(err: &anyhow::Error) -> Option<i32> {
    match err.downcast_ref::<MethodsError>() {
        Some(MethodsError::JsonRpc(call)) => Some(call.code()),
        _ => None,
    }
}

impl Rig {
    /// A chat with a queued first turn, from a real `chat.send`.
    async fn sent(&self) -> anyhow::Result<ChatSent> {
        self.call(
            "chat.send",
            json!({"prompt": "first", "settings": {"targets": [self.checkout]}}),
        )
        .await
    }

    async fn send_to(&self, chat: ot_api::domain::ChatId) -> anyhow::Result<ChatSent> {
        self.call("chat.send", json!({"chatId": chat, "prompt": "again"}))
            .await
    }

    async fn settled_at(&self, chat: ot_api::domain::ChatId) -> anyhow::Result<bool> {
        let chat = self
            .service
            .store()
            .get_chat(chat)
            .await?
            .ok_or_else(|| anyhow::anyhow!("gone"))?;
        Ok(chat.settled_at.is_some())
    }

    async fn listed(&self, view: &str) -> anyhow::Result<Vec<ot_api::domain::ChatId>> {
        let page: Page<ChatListItem> = self.call("chat.list", json!({"view": view})).await?;
        Ok(page.items.iter().map(|i| i.chat.id).collect())
    }

    /// Run the chat's queued turn, so a turn end can follow.
    async fn run(&self, turn: ot_api::domain::ChatTurnId) -> anyhow::Result<()> {
        self.service.store().start_chat_turn(turn).await?;
        Ok(())
    }
}

#[tokio::test]
async fn send_to_an_archived_chat_is_refused_and_starts_no_turn() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let sent = rig.sent().await?;
    let id = sent.chat.id;
    let _: Chat = rig.call("chat.archive", json!({"id": id})).await?;
    let before = rig.service.store().list_chat_turns(id).await?.len();

    let err = rig.send_to(id).await.expect_err("refused");
    assert_eq!(code_of(&err), Some(codes::CHAT_ARCHIVED), "{err}");
    assert_eq!(rig.service.store().list_chat_turns(id).await?.len(), before);

    // Unarchived, it takes a send again.
    let _: Chat = rig.call("chat.unarchive", json!({"id": id})).await?;
    rig.send_to(id).await?;
    Ok(())
}

#[tokio::test]
async fn list_view_settled_lists_only_settled_chats() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let active = rig.sent().await?.chat.id;
    let settled = rig.sent().await?.chat.id;
    let archived = rig.sent().await?.chat.id;
    let _: Chat = rig
        .call("chat.pin", json!({"id": settled, "pinned": true}))
        .await?;
    let done: Chat = rig.call("chat.settle", json!({"id": settled})).await?;
    assert!(done.settled_at.is_some() && !done.pinned);
    assert_eq!(done.settled_by, Some(ChatSettledBy::User));
    let _: Chat = rig.call("chat.archive", json!({"id": archived})).await?;

    assert_eq!(rig.listed("settled").await?, [settled]);
    assert_eq!(rig.listed("archived").await?, [archived]);
    assert_eq!(rig.listed("active").await?, [active]);

    let item = rig
        .call::<Page<ChatListItem>>("chat.list", json!({"view": "settled"}))
        .await?
        .items
        .remove(0);
    assert!(item.chat.settled_at.is_some());

    let off: Chat = rig
        .call(
            "chat.setAutoSettle",
            json!({"id": active, "autoSettle": false}),
        )
        .await?;
    assert!(!off.auto_settle);
    let _: Chat = rig.call("chat.unsettle", json!({"id": settled})).await?;
    assert!(rig.listed("settled").await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn settling_is_allowed_while_a_turn_runs_and_cancels_nothing() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let sent = rig.sent().await?;
    rig.run(sent.turn.id).await?;
    let _: Chat = rig.call("chat.settle", json!({"id": sent.chat.id})).await?;
    let turn = rig
        .service
        .store()
        .get_chat_turn(sent.turn.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?;
    assert_eq!(turn.status, TurnStatus::Running);
    Ok(())
}

#[tokio::test]
async fn a_send_reactivates_a_settled_chat() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let id = rig.sent().await?.chat.id;
    let _: Chat = rig.call("chat.settle", json!({"id": id})).await?;
    assert!(rig.settled_at(id).await?);
    rig.send_to(id).await?;
    assert!(!rig.settled_at(id).await?);
    Ok(())
}

#[tokio::test]
async fn a_question_reactivates_a_settled_chat() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let sent = rig.sent().await?;
    rig.run(sent.turn.id).await?;
    let _: Chat = rig.call("chat.settle", json!({"id": sent.chat.id})).await?;
    let question = Question {
        question: "Which?".to_owned(),
        header: None,
        options: Vec::new(),
        multi_select: false,
    };
    rig.service
        .store()
        .record_question(sent.turn.id, "q1", &[question], &json!({}))
        .await?;
    assert!(!rig.settled_at(sent.chat.id).await?);
    Ok(())
}

#[tokio::test]
async fn a_plain_finish_leaves_a_settled_chat_settled_and_an_error_reactivates_it()
-> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let sent = rig.sent().await?;
    rig.run(sent.turn.id).await?;
    let _: Chat = rig.call("chat.settle", json!({"id": sent.chat.id})).await?;
    rig.service
        .store()
        .finish_chat_turn(sent.turn.id, TurnStatus::Completed, Some("done"), None)
        .await?;
    assert!(rig.settled_at(sent.chat.id).await?);

    let next = rig.send_to(sent.chat.id).await?;
    let _: Chat = rig.call("chat.settle", json!({"id": sent.chat.id})).await?;
    rig.run(next.turn.id).await?;
    rig.service
        .store()
        .finish_chat_turn(next.turn.id, TurnStatus::Failed, Some("boom"), None)
        .await?;
    assert!(!rig.settled_at(sent.chat.id).await?);
    Ok(())
}

#[tokio::test]
async fn compact_on_an_archived_chat_is_refused_and_adds_no_turn() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let sent = rig.sent().await?;
    let id = sent.chat.id;
    let _: Chat = rig.call("chat.archive", json!({"id": id})).await?;
    let before = rig.service.store().list_chat_turns(id).await?.len();
    let err = rig
        .call::<ot_api::domain::ChatTurn>("chat.compact", json!({"chatId": id}))
        .await
        .expect_err("refused");
    assert_eq!(code_of(&err), Some(codes::CHAT_ARCHIVED), "{err}");
    assert_eq!(rig.service.store().list_chat_turns(id).await?.len(), before);
    Ok(())
}

#[tokio::test]
async fn chat_pin_true_reactivates_a_settled_chat() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let id = rig.sent().await?.chat.id;
    let _: Chat = rig.call("chat.settle", json!({"id": id})).await?;
    assert!(rig.settled_at(id).await?);
    let pinned: Chat = rig
        .call("chat.pin", json!({"id": id, "pinned": true}))
        .await?;
    assert!(pinned.pinned);
    assert!(pinned.settled_at.is_none());
    assert!(!rig.settled_at(id).await?);
    Ok(())
}

#[tokio::test]
async fn chat_bulk_settles_what_it_can_and_names_what_it_could_not() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let a = rig.sent().await?.chat.id;
    let b = rig.sent().await?.chat.id;
    let archived = rig.sent().await?.chat.id;
    let _: Chat = rig.call("chat.archive", json!({"id": archived})).await?;

    let result: ot_api::domain::ChatBulkResult = rig
        .call(
            "chat.bulk",
            json!({"ids": [a, archived, b, a], "action": "settle"}),
        )
        .await?;

    let changed: Vec<_> = result.changed.iter().map(|c| c.id).collect();
    assert_eq!(changed, vec![a, b], "a repeated id is handled once");
    assert_eq!(result.failed.len(), 1);
    assert_eq!(result.failed[0].id, archived);
    assert!(
        result.failed[0].message.contains("archived"),
        "{:?}",
        result.failed
    );
    assert!(rig.settled_at(a).await? && rig.settled_at(b).await?);
    assert!(!rig.settled_at(archived).await?);
    Ok(())
}

#[tokio::test]
async fn chat_bulk_marks_read_and_moves_to_a_group() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let a = rig.sent().await?.chat.id;
    let b = rig.sent().await?.chat.id;
    let group: ot_api::domain::ChatGroup = rig
        .call("chat.groupCreate", json!({"name": "Batch"}))
        .await?;

    let moved: ot_api::domain::ChatBulkResult = rig
        .call(
            "chat.bulk",
            json!({"ids": [a, b], "action": "setGroup", "groupId": group.id}),
        )
        .await?;
    assert!(moved.failed.is_empty(), "{:?}", moved.failed);
    assert!(moved.changed.iter().all(|c| c.group_id == Some(group.id)));

    let read: ot_api::domain::ChatBulkResult = rig
        .call("chat.bulk", json!({"ids": [a, b], "action": "markRead"}))
        .await?;
    assert_eq!(read.changed.len(), 2);
    assert!(read.changed.iter().all(|c| !c.unread));
    Ok(())
}

#[tokio::test]
async fn chat_bulk_from_a_group_settles_every_active_thread_past_one_page() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let group: ot_api::domain::ChatGroup =
        rig.call("chat.groupCreate", json!({"name": "Big"})).await?;
    let other: ot_api::domain::ChatGroup = rig
        .call("chat.groupCreate", json!({"name": "Other"}))
        .await?;
    let store = rig.service.store();
    let mut members = Vec::new();
    for n in 0..120 {
        let chat = store
            .create_chat(ot_api::domain::NewChat {
                id: None,
                title: format!("thread {n}"),
                title_set_by_user: false,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ot_api::domain::ChatAccess::Supervised,
                targets: vec![rig.checkout],
            })
            .await?;
        store.set_chat_group(chat.id, Some(group.id)).await?;
        members.push(chat.id);
    }
    let outsider = store
        .create_chat(ot_api::domain::NewChat {
            id: None,
            title: "outsider".to_owned(),
            title_set_by_user: false,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ot_api::domain::ChatAccess::Supervised,
            targets: vec![rig.checkout],
        })
        .await?;
    store.set_chat_group(outsider.id, Some(other.id)).await?;

    let result: ot_api::domain::ChatBulkResult = rig
        .call(
            "chat.bulk",
            json!({"ids": [], "action": "settle", "fromGroupId": group.id}),
        )
        .await?;
    assert_eq!(result.changed.len(), 120, "{:?}", result.failed);
    for id in members {
        assert!(rig.settled_at(id).await?);
    }
    assert!(!rig.settled_at(outsider.id).await?);

    // Settling keeps the group but the chats no longer show in it: a second pass has nothing to do.
    let again: ot_api::domain::ChatBulkResult = rig
        .call(
            "chat.bulk",
            json!({"ids": [], "action": "archive", "fromGroupId": group.id}),
        )
        .await?;
    assert!(again.changed.is_empty() && again.failed.is_empty());

    let missing = rig
        .call::<ot_api::domain::ChatBulkResult>(
            "chat.bulk",
            json!({"ids": [], "action": "settle", "fromGroupId": ot_api::domain::ChatGroupId::new_v7()}),
        )
        .await;
    assert!(missing.is_err());
    Ok(())
}
