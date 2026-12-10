//! "Always allow in this thread" rules (migration 0065): added, listed, revoked, kept per chat, and
//! applied to a tool prompt the moment it is recorded.

use ot_api::domain::{
    ChatAccess, ChatAgentEvent, ChatId, ChatTurnId, NewChat, NewChatTurn, PermissionAnswer,
    PermissionResolvedBy, RuleSpec,
};
use ot_store::{Store, StoreError};
use serde_json::{Value, json};

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn chat_with_running_turn(store: &Store) -> anyhow::Result<(ChatId, ChatTurnId)> {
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

fn spec(command: &str) -> anyhow::Result<RuleSpec> {
    RuleSpec::for_request("Bash", &json!({ "command": command }), None)
        .ok_or_else(|| anyhow::anyhow!("no rule for {command}"))
}

async fn ask(store: &Store, turn: ChatTurnId, id: &str, command: &str) -> anyhow::Result<()> {
    store
        .record_permission_request(turn, id, "Bash", &json!({ "command": command }), None, None)
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_rule_is_added_listed_and_revoked() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (chat, _) = chat_with_running_turn(&store).await?;
    assert!(store.list_chat_rules(chat).await?.is_empty());

    let rule = store.add_chat_rule(chat, &spec("cargo test -p x")?).await?;
    assert_eq!(rule.spec.value, "cargo test");
    assert_eq!(rule.chat_id, chat);
    // The same thing twice is one rule.
    let again = store.add_chat_rule(chat, &spec("cargo test")?).await?;
    assert_eq!(again.id, rule.id);
    store.add_chat_rule(chat, &spec("cargo clippy")?).await?;
    let listed = store.list_chat_rules(chat).await?;
    assert_eq!(
        listed
            .iter()
            .map(|r| r.spec.value.as_str())
            .collect::<Vec<_>>(),
        ["cargo test", "cargo clippy"]
    );

    store.revoke_chat_rule(chat, rule.id).await?;
    assert_eq!(store.list_chat_rules(chat).await?.len(), 1);
    assert!(matches!(
        store.revoke_chat_rule(chat, rule.id).await,
        Err(StoreError::NotFound("rule"))
    ));
    assert!(matches!(
        store
            .add_chat_rule(ChatId::new_v7(), &spec("cargo test")?)
            .await,
        Err(StoreError::NotFound("chat"))
    ));
    Ok(())
}

#[tokio::test]
async fn rules_are_per_chat() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (one, _) = chat_with_running_turn(&store).await?;
    let (two, turn_two) = chat_with_running_turn(&store).await?;
    let rule = store.add_chat_rule(one, &spec("cargo test")?).await?;
    assert!(store.list_chat_rules(two).await?.is_empty());
    // Another chat cannot revoke it by id.
    assert!(matches!(
        store.revoke_chat_rule(two, rule.id).await,
        Err(StoreError::NotFound("rule"))
    ));
    assert_eq!(store.list_chat_rules(one).await?.len(), 1);
    // And it does not answer the other chat's request.
    ask(&store, turn_two, "r1", "cargo test").await?;
    let pending = store.pending_permission_request(turn_two).await?;
    assert!(pending.is_some_and(|r| r.answer.is_none()));
    Ok(())
}

#[tokio::test]
async fn a_fork_and_a_child_start_with_no_rules() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (chat, _) = chat_with_running_turn(&store).await?;
    store.add_chat_rule(chat, &spec("cargo test")?).await?;
    store.set_chat_resume_session(chat, "session-1").await?;
    let fork = store.fork_chat(chat).await?;
    assert!(store.list_chat_rules(fork.id).await?.is_empty());
    let child = store
        .create_child_chat(
            NewChat {
                id: None,
                title: "child".to_owned(),
                title_set_by_user: false,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: Vec::new(),
            },
            chat,
        )
        .await?;
    assert!(store.list_chat_rules(child.id).await?.is_empty());
    assert_eq!(store.list_chat_rules(chat).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_matching_request_is_allowed_by_the_rule_and_shown() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (chat, turn) = chat_with_running_turn(&store).await?;
    store.add_chat_rule(chat, &spec("cargo test")?).await?;

    ask(&store, turn, "r1", "cargo test -p foo").await?;
    assert_eq!(store.pending_permission_request(turn).await?, None);
    let request = store
        .get_permission_request(turn, "r1")
        .await?
        .ok_or_else(|| anyhow::anyhow!("not recorded"))?;
    assert_eq!(request.answer, Some(PermissionAnswer::Allow));
    assert_eq!(request.decided_by, Some(PermissionResolvedBy::Rule));
    assert!(request.decided_at.is_some());

    // The transcript has both events, in order.
    let events = store.chat_events_after(chat, 0, 100).await?;
    let kinds: Vec<&str> = events.iter().map(|e| e.kind.as_str()).collect();
    let asked = kinds.iter().position(|k| *k == "permissionRequested");
    let allowed = kinds.iter().position(|k| *k == "permissionResolved");
    assert!(asked.is_some() && allowed > asked, "{kinds:?}");
    let resolved = events
        .iter()
        .find(|e| e.kind == "permissionResolved")
        .ok_or_else(|| anyhow::anyhow!("no resolved event"))?;
    let event: ChatAgentEvent = serde_json::from_value(resolved.payload.clone())?;
    assert!(matches!(
        event,
        ChatAgentEvent::PermissionResolved {
            decision: PermissionAnswer::Allow,
            by: PermissionResolvedBy::Rule,
            ..
        }
    ));
    Ok(())
}

#[tokio::test]
async fn a_request_outside_the_rule_still_waits() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (chat, turn) = chat_with_running_turn(&store).await?;
    store.add_chat_rule(chat, &spec("cargo test")?).await?;
    for (id, command) in [
        ("a", "cargo publish"),
        ("b", "cargo test && rm -rf x"),
        ("c", "git status"),
    ] {
        ask(&store, turn, id, command).await?;
        let request = store
            .get_permission_request(turn, id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("not recorded"))?;
        assert!(request.answer.is_none(), "{command}");
    }
    // A request that needs a path outside the thread's folders is never allowed by a rule.
    store
        .record_permission_request(
            turn,
            "d",
            "Bash",
            &json!({ "command": "cargo test" }),
            None,
            Some("/etc"),
        )
        .await?;
    let outside = store
        .get_permission_request(turn, "d")
        .await?
        .ok_or_else(|| anyhow::anyhow!("not recorded"))?;
    assert!(outside.answer.is_none());
    Ok(())
}

#[tokio::test]
async fn revoking_takes_effect_on_the_next_request() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (chat, turn) = chat_with_running_turn(&store).await?;
    let rule = store.add_chat_rule(chat, &spec("cargo test")?).await?;
    ask(&store, turn, "r1", "cargo test").await?;
    assert_eq!(store.pending_permission_request(turn).await?, None);

    store.revoke_chat_rule(chat, rule.id).await?;
    ask(&store, turn, "r2", "cargo test").await?;
    let pending = store
        .pending_permission_request(turn)
        .await?
        .ok_or_else(|| anyhow::anyhow!("the request should ask again"))?;
    assert_eq!(pending.request_id, "r2");
    // The earlier allowance stands.
    let first = store
        .get_permission_request(turn, "r1")
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?;
    assert_eq!(first.answer, Some(PermissionAnswer::Allow));
    Ok(())
}

#[tokio::test]
async fn a_question_is_never_answered_by_a_rule() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (chat, turn) = chat_with_running_turn(&store).await?;
    store
        .add_chat_rule(chat, &spec_for_tool("mcp__x__y", &json!({"a": 1}))?)
        .await?;
    let question = ot_api::domain::Question {
        question: "Which?".to_owned(),
        header: None,
        options: Vec::new(),
        multi_select: false,
    };
    store
        .record_question(turn, "q1", &[question], &json!({"a": 1}))
        .await?;
    assert!(store.pending_permission_request(turn).await?.is_some());
    Ok(())
}

fn spec_for_tool(tool: &str, input: &Value) -> anyhow::Result<RuleSpec> {
    RuleSpec::for_request(tool, input, None).ok_or_else(|| anyhow::anyhow!("no rule"))
}
