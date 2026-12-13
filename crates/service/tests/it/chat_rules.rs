//! "Always allow in this thread" over `chat.permission.respond`, `chat.rules.*` and
//! `chat.session`, in process.

use jsonrpsee::core::params::ObjectParams;
use jsonrpsee::{MethodsError, RpcModule};
use ot_api::domain::{
    ChatAccess, ChatId, ChatRule, ChatRuleId, ChatTurnId, NewChat, NewChatTurn, PermissionAnswer,
    PermissionResolvedBy,
};
use ot_api::{ChatSession, OtApiServer as _, codes};
use ot_service::{Config, Service};
use serde_json::{Value, json};

struct Rig {
    _dir: tempfile::TempDir,
    service: Service,
    module: RpcModule<Service>,
}

fn object(value: Value) -> anyhow::Result<ObjectParams> {
    let mut object = ObjectParams::new();
    if let Value::Object(map) = value {
        for (name, value) in map {
            object.insert(&name, value)?;
        }
    }
    Ok(object)
}

fn code_of(err: MethodsError) -> Option<i32> {
    match err {
        MethodsError::JsonRpc(call) => Some(call.code()),
        _ => None,
    }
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
        Ok(Self {
            _dir: dir,
            service,
            module,
        })
    }

    async fn running_chat(&self) -> anyhow::Result<(ChatId, ChatTurnId)> {
        let store = self.service.store();
        let chat = store
            .create_chat(NewChat {
                id: None,
                title: "t".to_owned(),
                title_set_by_user: false,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: Vec::new(),
            })
            .await?;
        let turn = store
            .append_turn(NewChatTurn {
                chat_id: chat.id,
                prompt: "go".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: Vec::new(),
                enqueue: false,
                subject: None,
                attachments: Vec::new(),
            })
            .await?;
        store.start_chat_turn(turn.id).await?;
        Ok((chat.id, turn.id))
    }

    async fn ask(&self, turn: ChatTurnId, id: &str, command: &str) -> anyhow::Result<()> {
        self.service
            .store()
            .record_permission_request(turn, id, "Bash", &json!({ "command": command }), None, None)
            .await?;
        Ok(())
    }

    async fn respond(
        &self,
        chat: ChatId,
        turn: ChatTurnId,
        request: &str,
        decision: &str,
    ) -> Result<(), MethodsError> {
        let params = object(json!({
            "chatId": chat, "turnId": turn, "requestId": request, "decision": decision,
        }))
        .map_err(|e| MethodsError::Parse(serde_json::Error::io(std::io::Error::other(e))))?;
        self.module.call("chat.permission.respond", params).await
    }

    async fn rules(&self, chat: ChatId) -> anyhow::Result<Vec<ChatRule>> {
        Ok(self
            .module
            .call("chat.rules.list", object(json!({ "chatId": chat }))?)
            .await?)
    }

    async fn waiting(&self, turn: ChatTurnId) -> anyhow::Result<Option<String>> {
        Ok(self
            .service
            .store()
            .pending_permission_request(turn)
            .await?
            .map(|r| r.request_id))
    }
}

#[tokio::test]
async fn always_allow_answers_this_request_and_covers_the_family_until_revoked()
-> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let (chat, turn) = rig.running_chat().await?;
    rig.ask(turn, "r1", "cargo test -p ot-chat").await?;
    rig.respond(chat, turn, "r1", "alwaysAllow").await?;

    // This one was allowed by the user, and the rule it made is listed and in the session.
    let first = rig
        .service
        .store()
        .get_permission_request(turn, "r1")
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?;
    assert_eq!(first.answer, Some(PermissionAnswer::Allow));
    assert_eq!(first.decided_by, Some(PermissionResolvedBy::User));
    let rules = rig.rules(chat).await?;
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].subject(), "cargo test");
    let session: ChatSession = rig
        .module
        .call("chat.session", object(json!({ "chatId": chat }))?)
        .await?;
    assert_eq!(session.allowed, rules);

    // A later request in the family is allowed by the rule; anything else asks.
    rig.ask(turn, "r2", "cargo test --workspace").await?;
    let second = rig
        .service
        .store()
        .get_permission_request(turn, "r2")
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?;
    assert_eq!(second.decided_by, Some(PermissionResolvedBy::Rule));
    rig.ask(turn, "r3", "cargo publish").await?;
    assert_eq!(rig.waiting(turn).await?.as_deref(), Some("r3"));
    rig.respond(chat, turn, "r3", "deny").await?;

    // Revoked, the very next request asks again.
    rig.module
        .call::<_, ()>(
            "chat.rules.revoke",
            object(json!({ "chatId": chat, "ruleId": rules[0].id }))?,
        )
        .await?;
    assert!(rig.rules(chat).await?.is_empty());
    rig.ask(turn, "r4", "cargo test").await?;
    assert_eq!(rig.waiting(turn).await?.as_deref(), Some("r4"));
    Ok(())
}

#[tokio::test]
async fn always_allow_refuses_a_request_no_safe_rule_covers_and_answers_nothing()
-> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let (chat, turn) = rig.running_chat().await?;
    rig.ask(turn, "r1", "rm -rf build").await?;
    let err = rig.respond(chat, turn, "r1", "alwaysAllow").await.err();
    assert_eq!(err.and_then(code_of), Some(codes::INVALID));
    assert_eq!(rig.waiting(turn).await?.as_deref(), Some("r1"));
    assert!(rig.rules(chat).await?.is_empty());
    // Allowing it once still works.
    rig.respond(chat, turn, "r1", "allow").await?;
    assert!(rig.rules(chat).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn always_allow_saves_the_picked_scope_and_refuses_one_not_offered() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let (chat, turn) = rig.running_chat().await?;
    rig.ask(turn, "r1", "pnpm run social:x-post --dry").await?;
    let pick = |rule: Value| {
        object(json!({
            "chatId": chat, "turnId": turn, "requestId": "r1", "decision": "alwaysAllow",
            "rule": rule,
        }))
    };
    // Wider than anything the request offers: refused, nothing answered or saved.
    let wide = json!({ "tool": "Bash", "kind": "prefix", "value": "pnpm run" });
    let err = rig
        .module
        .call::<_, ()>("chat.permission.respond", pick(wide)?)
        .await
        .err();
    assert_eq!(err.and_then(code_of), Some(codes::INVALID));
    assert_eq!(rig.waiting(turn).await?.as_deref(), Some("r1"));
    assert!(rig.rules(chat).await?.is_empty());

    // The offered prefix is what is saved, and it covers a later run of that script.
    let prefix = json!({ "tool": "Bash", "kind": "prefix", "value": "pnpm run social:x-post" });
    rig.module
        .call::<_, ()>("chat.permission.respond", pick(prefix)?)
        .await?;
    let rules = rig.rules(chat).await?;
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].subject(), "pnpm run social:x-post *");
    rig.ask(turn, "r2", "pnpm run social:x-post").await?;
    assert_eq!(rig.waiting(turn).await?, None);
    rig.ask(turn, "r3", "pnpm run social:x-metrics").await?;
    assert_eq!(rig.waiting(turn).await?.as_deref(), Some("r3"));
    Ok(())
}

#[tokio::test]
async fn a_rule_belongs_to_its_chat_alone() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let (one, turn_one) = rig.running_chat().await?;
    let (two, turn_two) = rig.running_chat().await?;
    rig.ask(turn_one, "r1", "git status").await?;
    rig.respond(one, turn_one, "r1", "alwaysAllow").await?;
    let rule = rig.rules(one).await?.remove(0);

    assert!(rig.rules(two).await?.is_empty());
    rig.ask(turn_two, "r1", "git status").await?;
    assert_eq!(rig.waiting(turn_two).await?.as_deref(), Some("r1"));

    // Chat two cannot revoke chat one's rule, nor can an unknown rule or chat be revoked.
    for (chat, rule_id) in [
        (two, rule.id),
        (one, ChatRuleId::new_v7()),
        (ChatId::new_v7(), rule.id),
    ] {
        let err = rig
            .module
            .call::<_, ()>(
                "chat.rules.revoke",
                object(json!({ "chatId": chat, "ruleId": rule_id }))?,
            )
            .await
            .err();
        assert_eq!(err.and_then(code_of), Some(codes::NOT_FOUND));
    }
    assert_eq!(rig.rules(one).await?.len(), 1);
    Ok(())
}
