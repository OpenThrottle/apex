//! Permission requests of a chat turn: recorded, answered once, refused after the turn settles.

use ot_api::domain::{
    ChatAccess, ChatAgentEvent, ChatAttention, ChatId, ChatTurnId, NewChat, NewChatTurn,
    PermissionAnswer, PermissionResolvedBy, Question, QuestionAnswers, SecretAsk,
    SecretDestination, SecretOutcome, TurnStatus,
};
use ot_store::{Refusal, Store, StoreError};
use serde_json::json;

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

/// A chat with one `RUNNING` turn.
async fn running_turn(store: &Store) -> anyhow::Result<(ChatId, ChatTurnId)> {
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

async fn ask(store: &Store, turn: ChatTurnId, id: &str) -> Result<(), StoreError> {
    store
        .record_permission_request(
            turn,
            id,
            "Bash",
            &json!({"command": "ls"}),
            Some("list files"),
            None,
        )
        .await
        .map(drop)
}

fn refusal(err: StoreError) -> Option<Refusal> {
    match err {
        StoreError::Refused(refusal) => Some(refusal),
        _ => None,
    }
}

#[tokio::test]
async fn a_request_round_trips_from_pending_to_answered() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (chat, turn) = running_turn(&store).await?;
    assert_eq!(store.pending_permission_request(turn).await?, None);

    ask(&store, turn, "r1").await?;
    let pending = store.pending_permission_request(turn).await?;
    let pending = pending.ok_or_else(|| anyhow::anyhow!("no pending request"))?;
    assert_eq!(pending.request_id, "r1");
    assert_eq!(pending.tool, "Bash");
    assert_eq!(pending.input, json!({"command": "ls"}));
    assert_eq!(pending.description.as_deref(), Some("list files"));
    assert!(pending.answer.is_none() && pending.decided_at.is_none());

    let answered = store
        .answer_permission_request(
            turn,
            "r1",
            PermissionAnswer::Deny {
                message: Some("no".to_owned()),
            },
            PermissionResolvedBy::User,
        )
        .await?;
    assert_eq!(
        answered.answer,
        Some(PermissionAnswer::Deny {
            message: Some("no".to_owned())
        })
    );
    assert_eq!(answered.decided_by, Some(PermissionResolvedBy::User));
    assert!(answered.decided_at.is_some());
    assert_eq!(store.pending_permission_request(turn).await?, None);
    assert_eq!(
        store.get_permission_request(turn, "r1").await?,
        Some(answered)
    );

    // Both changes are in the chat's history, in order, as the events the apps decode.
    let kinds: Vec<_> = store
        .chat_events_after(chat, 0, 100)
        .await?
        .into_iter()
        .filter(|e| e.kind.starts_with("permission"))
        .map(|e| (e.kind, e.payload))
        .collect();
    assert_eq!(kinds.len(), 2);
    assert_eq!(kinds[0].0, "permissionRequested");
    assert_eq!(kinds[1].0, "permissionResolved");
    let resolved: ChatAgentEvent = serde_json::from_value(kinds[1].1.clone())?;
    assert!(matches!(
        resolved,
        ChatAgentEvent::PermissionResolved {
            by: PermissionResolvedBy::User,
            ..
        }
    ));
    Ok(())
}

#[tokio::test]
async fn an_answer_is_taken_once() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (_chat, turn) = running_turn(&store).await?;
    ask(&store, turn, "r1").await?;
    store
        .answer_permission_request(
            turn,
            "r1",
            PermissionAnswer::Allow,
            PermissionResolvedBy::User,
        )
        .await?;
    for (answer, by) in [
        (PermissionAnswer::Allow, PermissionResolvedBy::User),
        (
            PermissionAnswer::Deny { message: None },
            PermissionResolvedBy::User,
        ),
        (
            PermissionAnswer::Deny { message: None },
            PermissionResolvedBy::Cancel,
        ),
    ] {
        let err = store
            .answer_permission_request(turn, "r1", answer, by)
            .await
            .err()
            .ok_or_else(|| anyhow::anyhow!("a second answer was accepted"))?;
        assert!(matches!(
            refusal(err),
            Some(Refusal::PermissionAlreadyAnswered { .. })
        ));
    }
    // The first answer stands.
    let kept = store.get_permission_request(turn, "r1").await?;
    assert_eq!(kept.and_then(|r| r.answer), Some(PermissionAnswer::Allow));
    // And a request id is recorded once.
    assert!(ask(&store, turn, "r1").await.is_err());
    Ok(())
}

#[tokio::test]
async fn an_unknown_request_is_not_found() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (_chat, turn) = running_turn(&store).await?;
    let err = store
        .answer_permission_request(
            turn,
            "nope",
            PermissionAnswer::Allow,
            PermissionResolvedBy::User,
        )
        .await
        .err()
        .ok_or_else(|| anyhow::anyhow!("an unknown request was answered"))?;
    assert!(matches!(err, StoreError::NotFound("permission request")));
    Ok(())
}

#[tokio::test]
async fn a_user_cannot_answer_once_the_turn_settled_but_the_runner_can_resolve()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (_chat, turn) = running_turn(&store).await?;
    ask(&store, turn, "r1").await?;
    ask(&store, turn, "r2").await?;
    store
        .finish_chat_turn(turn, TurnStatus::Cancelled, Some("cancelled"), None)
        .await?;

    let err = store
        .answer_permission_request(
            turn,
            "r1",
            PermissionAnswer::Allow,
            PermissionResolvedBy::User,
        )
        .await
        .err()
        .ok_or_else(|| anyhow::anyhow!("a settled turn took a user's answer"))?;
    assert!(matches!(
        refusal(err),
        Some(Refusal::PermissionTurnSettled { .. })
    ));
    assert!(store.pending_permission_request(turn).await?.is_some());

    // The runner's own resolution of what was pending is still allowed, once.
    for (id, by) in [
        ("r1", PermissionResolvedBy::Cancel),
        ("r2", PermissionResolvedBy::Interrupted),
    ] {
        let resolved = store
            .answer_permission_request(turn, id, PermissionAnswer::Deny { message: None }, by)
            .await?;
        assert_eq!(resolved.decided_by, Some(by));
    }
    assert_eq!(store.pending_permission_request(turn).await?, None);

    // A settled turn also takes no new request.
    assert!(ask(&store, turn, "r3").await.is_err());
    Ok(())
}

/// The chat's attention follows its running turn: working, then needs approval while a prompt
/// is open, needs input while a question is, and idle once the turn settles. `chat.get` and
/// `chat.list` read the same value.
#[tokio::test]
async fn the_chats_attention_follows_what_its_turn_waits_on() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (chat, turn) = running_turn(&store).await?;
    let attention = |store: &Store| {
        let store = store.clone();
        async move {
            let item = store.get_chat_item(chat).await?;
            let listed = store.chat_attentions(&[chat]).await?;
            let one = item.map(|i| i.attention).unwrap_or_default();
            anyhow::ensure!(
                listed.get(&chat).copied().unwrap_or_default() == one,
                "chat.get and chat.list disagree"
            );
            Ok::<_, anyhow::Error>(one)
        }
    };
    assert_eq!(attention(&store).await?, ChatAttention::Working);

    ask(&store, turn, "r1").await?;
    assert_eq!(attention(&store).await?, ChatAttention::NeedsApproval);
    store
        .answer_permission_request(
            turn,
            "r1",
            PermissionAnswer::Allow,
            PermissionResolvedBy::User,
        )
        .await?;
    assert_eq!(attention(&store).await?, ChatAttention::Working);

    let question = Question {
        question: "Which?".to_owned(),
        header: None,
        options: Vec::new(),
        multi_select: false,
    };
    store
        .record_question(turn, "q1", &[question], &json!({}))
        .await?;
    // An open prompt alongside does not hide the question.
    ask(&store, turn, "r2").await?;
    assert_eq!(attention(&store).await?, ChatAttention::NeedsInput);
    store
        .answer_question(
            turn,
            "q1",
            Some(QuestionAnswers::from([(
                "Which?".to_owned(),
                "this".to_owned(),
            )])),
        )
        .await?;
    assert_eq!(attention(&store).await?, ChatAttention::NeedsApproval);

    store
        .finish_chat_turn(turn, TurnStatus::Completed, None, None)
        .await?;
    assert_eq!(attention(&store).await?, ChatAttention::Idle);
    Ok(())
}

/// A child's prompt bubbles up (plan 01a2344c): every chat above it gets a `childRequest` event,
/// under its running turn when it has one, and needs approval until the child's prompt is answered.
#[tokio::test]
async fn a_childs_prompt_bubbles_up_to_every_chat_above_it() -> anyhow::Result<()> {
    use ot_api::domain::{CHILD_REQUEST_EVENT, ChildRequest};

    let (_dir, store) = store().await?;
    let (parent, parent_turn) = running_turn(&store).await?;
    let new = |title: &str| NewChat {
        id: None,
        title: title.to_owned(),
        title_set_by_user: false,
        driver: "claude".to_owned(),
        model: None,
        effort: None,
        access: ChatAccess::Supervised,
        targets: Vec::new(),
    };
    let child = store
        .create_child_chat(new("Write the docs"), parent)
        .await?;
    let grandchild = store.create_child_chat(new("Proofread"), child.id).await?;
    let turn = store
        .append_turn(NewChatTurn {
            chat_id: grandchild.id,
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

    ask(&store, turn.id, "r1").await?;
    let mirrored = |chat: ChatId| {
        let store = store.clone();
        async move {
            anyhow::Ok(
                store
                    .chat_events_after(chat, 0, 1_000)
                    .await?
                    .into_iter()
                    .filter(|e| e.kind == CHILD_REQUEST_EVENT)
                    .collect::<Vec<_>>(),
            )
        }
    };
    let on_parent = mirrored(parent).await?;
    assert_eq!(on_parent.len(), 1);
    assert_eq!(on_parent[0].turn_id, Some(parent_turn));
    let request: ChildRequest = serde_json::from_value(on_parent[0].payload.clone())?;
    assert_eq!(request.child_chat_id, grandchild.id);
    assert_eq!(request.child_title, "Proofread");
    assert_eq!(request.child_turn_id, turn.id);
    assert!(matches!(
        request.event,
        ChatAgentEvent::PermissionRequested { ref request_id, .. } if request_id == "r1"
    ));
    // The middle chat has no running turn: its copy is about the chat itself.
    let on_child = mirrored(child.id).await?;
    assert_eq!(on_child.len(), 1);
    assert_eq!(on_child[0].turn_id, None);

    // Both above need approval, even the idle one, until the prompt is answered.
    let item = |id| {
        let store = store.clone();
        async move { anyhow::Ok(store.get_chat_item(id).await?.map(|i| i.attention)) }
    };
    assert_eq!(item(parent).await?, Some(ChatAttention::NeedsApproval));
    assert_eq!(item(child.id).await?, Some(ChatAttention::NeedsApproval));
    let listed = store.chat_attentions(&[parent, child.id]).await?;
    assert_eq!(listed.get(&child.id), Some(&ChatAttention::NeedsApproval));

    store
        .answer_permission_request(
            turn.id,
            "r1",
            PermissionAnswer::Allow,
            PermissionResolvedBy::User,
        )
        .await?;
    assert_eq!(mirrored(parent).await?.len(), 2);
    assert_eq!(item(parent).await?, Some(ChatAttention::Working));
    assert_eq!(item(child.id).await?, Some(ChatAttention::Idle));
    Ok(())
}

fn stripe_key() -> SecretAsk {
    SecretAsk {
        name: "STRIPE_KEY".to_owned(),
        reason: "to test a charge".to_owned(),
        destination: SecretDestination::File,
    }
}

/// A secret request waits like a question: the chat needs the user, and only `chat.secrets.answer`'s
/// own path answers it, once.
#[tokio::test]
async fn a_secret_request_needs_the_user_and_is_answered_once() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (chat, turn) = running_turn(&store).await?;
    let asked = store
        .record_secret_request(turn, "s1", &stripe_key())
        .await?;
    assert!(asked.is_secret() && !asked.is_question() && !asked.is_tool_prompt());
    let attention = store.chat_attentions(&[chat]).await?;
    assert_eq!(attention.get(&chat), Some(&ChatAttention::NeedsInput));
    let item = store.get_chat_item(chat).await?;
    let item = item.ok_or_else(|| anyhow::anyhow!("no chat"))?;
    assert_eq!(item.attention, ChatAttention::NeedsInput);
    let line = item.detail.activity.map(|activity| activity.text);
    assert_eq!(line.as_deref(), Some("Wants a secret: STRIPE_KEY"));
    let open = store.open_secret_request(turn, &stripe_key()).await?;
    assert_eq!(open.map(|open| open.request_id).as_deref(), Some("s1"));
    let other = SecretAsk {
        name: "OTHER".to_owned(),
        ..stripe_key()
    };
    assert_eq!(store.open_secret_request(turn, &other).await?, None);

    // Neither an allow nor an answer to a question settles it.
    let allowed = store
        .answer_permission_request(
            turn,
            "s1",
            PermissionAnswer::Allow,
            PermissionResolvedBy::User,
        )
        .await;
    assert!(matches!(allowed, Err(StoreError::Invalid(_))));
    let answered = store.answer_question(turn, "s1", None).await;
    assert!(matches!(answered, Err(StoreError::Invalid(_))));
    // Nor does a secret answer a tool prompt.
    ask(&store, turn, "r1").await?;
    let saved = SecretOutcome::Saved { file_id: None };
    let wrong = store.answer_secret_request(turn, "r1", saved.clone()).await;
    assert!(matches!(wrong, Err(StoreError::Invalid(_))));

    store
        .answer_secret_request(turn, "s1", saved.clone())
        .await?;
    let again = store.answer_secret_request(turn, "s1", saved).await;
    assert!(matches!(
        again.err().and_then(refusal),
        Some(Refusal::PermissionAlreadyAnswered { .. })
    ));
    let events = store.chat_events_after(chat, 0, 100).await?;
    let secret: Vec<_> = events
        .into_iter()
        .filter(|event| event.kind.starts_with("secret"))
        .map(|event| (event.kind, event.payload))
        .collect();
    assert_eq!(
        secret,
        [
            (
                "secretRequested".to_owned(),
                json!({
                    "kind": "secretRequested", "requestId": "s1", "name": "STRIPE_KEY",
                    "reason": "to test a charge", "destination": {"kind": "file"},
                })
            ),
            (
                "secretResolved".to_owned(),
                json!({
                    "kind": "secretResolved", "requestId": "s1", "by": "user",
                    "outcome": {"status": "saved"},
                })
            ),
        ]
    );
    Ok(())
}

/// What the runner does when a turn ends: the request is canceled, not declined.
#[tokio::test]
async fn a_secret_request_ends_with_its_turn() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (chat, turn) = running_turn(&store).await?;
    store
        .record_secret_request(turn, "s1", &stripe_key())
        .await?;
    store
        .finish_chat_turn(turn, TurnStatus::Cancelled, None, None)
        .await?;
    let late = SecretOutcome::Declined { note: None };
    let late = store.answer_secret_request(turn, "s1", late).await;
    assert!(matches!(
        late.err().and_then(refusal),
        Some(Refusal::PermissionTurnSettled { .. })
    ));
    store
        .answer_permission_request(
            turn,
            "s1",
            PermissionAnswer::Deny { message: None },
            PermissionResolvedBy::Cancel,
        )
        .await?;
    let events = store.chat_events_after(chat, 0, 100).await?;
    let last = events.iter().rev().find(|e| e.kind == "secretResolved");
    let last = last.ok_or_else(|| anyhow::anyhow!("no event"))?;
    assert_eq!(last.payload["outcome"], json!({"status": "canceled"}));
    let after = store.record_secret_request(turn, "s2", &stripe_key()).await;
    assert!(matches!(after, Err(StoreError::Invalid(_))));
    Ok(())
}
