//! `chat.permission.respond` and `chat.question.answer` in process.

use jsonrpsee::core::params::ObjectParams;
use jsonrpsee::core::server::Subscription;
use jsonrpsee::{MethodsError, RpcModule};
use ot_api::domain::{
    ChatAccess, ChatId, ChatTurnId, NewChat, NewChatTurn, Question, QuestionOption, TurnStatus,
};
use ot_api::{ChatStreamEvent, Conflict, OtApiServer as _, codes};
use ot_service::{Config, Service};
use serde_json::json;

fn params(value: serde_json::Value) -> anyhow::Result<ObjectParams> {
    let mut object = ObjectParams::new();
    if let serde_json::Value::Object(map) = value {
        for (name, value) in map {
            object.insert(&name, value)?;
        }
    }
    Ok(object)
}

struct Rig {
    _dir: tempfile::TempDir,
    service: Service,
    module: RpcModule<Service>,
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

    /// A chat with one running turn that has asked for permission as `r1`.
    async fn asking(&self) -> anyhow::Result<(ChatId, ChatTurnId)> {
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
        store
            .record_permission_request(turn.id, "r1", "Bash", &json!({"command": "ls"}), None, None)
            .await?;
        Ok((chat.id, turn.id))
    }

    async fn respond(
        &self,
        chat: ChatId,
        turn: ChatTurnId,
        request: &str,
        decision: &str,
    ) -> Result<(), MethodsError> {
        let mut object = ObjectParams::new();
        for (name, value) in [
            ("chatId", json!(chat)),
            ("turnId", json!(turn)),
            ("requestId", json!(request)),
            ("decision", json!(decision)),
            ("message", json!("not now")),
        ] {
            object.insert(name, value).map_err(MethodsError::Parse)?;
        }
        self.module.call("chat.permission.respond", object).await
    }
}

fn code_of(err: MethodsError) -> Option<i32> {
    match err {
        MethodsError::JsonRpc(call) => Some(call.code()),
        _ => None,
    }
}

#[tokio::test]
async fn respond_records_the_answer_and_publishes_it() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let (chat, turn) = rig.asking().await?;
    let mut sub: Subscription = rig
        .module
        .subscribe_unbounded("chat.subscribe", params(json!({"chatId": chat}))?)
        .await?;
    rig.respond(chat, turn, "r1", "deny").await?;

    let mut resolved = None;
    for _ in 0..20 {
        let item = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            sub.next::<ChatStreamEvent>(),
        )
        .await?
        .ok_or_else(|| anyhow::anyhow!("subscription ended"))??
        .0;
        if let ChatStreamEvent::Event { event } = item
            && event.kind == "permissionResolved"
        {
            resolved = Some(event.payload);
            break;
        }
    }
    let resolved =
        resolved.ok_or_else(|| anyhow::anyhow!("no permissionResolved was published"))?;
    assert!(resolved.to_string().contains("not now"));
    assert_eq!(
        rig.service.store().pending_permission_request(turn).await?,
        None
    );

    // A second answer is the typed conflict.
    let err = rig.respond(chat, turn, "r1", "allow").await.err();
    assert_eq!(
        err.and_then(code_of),
        Some(
            Conflict::PermissionAlreadyAnswered {
                turn_id: turn,
                request_id: String::new()
            }
            .code()
        )
    );
    Ok(())
}

#[tokio::test]
async fn respond_refuses_a_settled_turn_a_mismatched_chat_and_an_unknown_request()
-> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let (chat, turn) = rig.asking().await?;
    let (other_chat, _other_turn) = rig.asking().await?;

    // The turn is not the named chat's.
    let err = rig.respond(other_chat, turn, "r1", "allow").await.err();
    assert_eq!(err.and_then(code_of), Some(codes::NOT_FOUND));
    // No such chat.
    let err = rig
        .respond(ChatId::new_v7(), turn, "r1", "allow")
        .await
        .err();
    assert_eq!(err.and_then(code_of), Some(codes::NOT_FOUND));
    // No such request.
    let err = rig.respond(chat, turn, "zzz", "allow").await.err();
    assert_eq!(err.and_then(code_of), Some(codes::NOT_FOUND));
    // Nothing above answered it.
    assert!(
        rig.service
            .store()
            .pending_permission_request(turn)
            .await?
            .is_some()
    );

    rig.service
        .store()
        .finish_chat_turn(turn, TurnStatus::Cancelled, None, None)
        .await?;
    let err = rig.respond(chat, turn, "r1", "allow").await.err();
    assert_eq!(err.and_then(code_of), Some(codes::PERMISSION_TURN_SETTLED));
    Ok(())
}

/// `chat.question.answer` hands the answers to the store, which publishes `questionAnswered`; a
/// missing answer, a tool prompt and a second answer are refused.
#[tokio::test]
async fn a_question_is_answered_once_with_every_answer() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let (chat, turn) = rig.asking().await?;
    let question = Question {
        question: "Which color?".to_owned(),
        header: None,
        options: vec![QuestionOption {
            label: "blue".to_owned(),
            description: None,
        }],
        multi_select: false,
    };
    rig.service
        .store()
        .record_question(turn, "q1", &[question], &json!({"questions": []}))
        .await?;
    let answer = |request: &'static str, answers: serde_json::Value| {
        let module = &rig.module;
        async move {
            let object = params(json!({
                "chatId": chat, "turnId": turn, "requestId": request, "answers": answers,
            }))
            .map_err(|e| MethodsError::Parse(serde_json::Error::io(std::io::Error::other(e))))?;
            module.call::<_, ()>("chat.question.answer", object).await
        }
    };
    let mut sub: Subscription = rig
        .module
        .subscribe_unbounded("chat.subscribe", params(json!({"chatId": chat}))?)
        .await?;

    let invalid = Some(codes::INVALID);
    assert_eq!(
        answer("q1", json!({})).await.err().and_then(code_of),
        invalid
    );
    assert_eq!(
        answer("r1", json!({"Which color?": "blue"}))
            .await
            .err()
            .and_then(code_of),
        invalid,
        "a tool prompt is not a question"
    );
    answer("q1", json!({"Which color?": "blue"})).await?;

    let mut answered = None;
    for _ in 0..20 {
        let item = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            sub.next::<ChatStreamEvent>(),
        )
        .await?
        .ok_or_else(|| anyhow::anyhow!("subscription ended"))??
        .0;
        if let ChatStreamEvent::Event { event } = item
            && event.kind == "questionAnswered"
        {
            answered = Some(event.payload);
            break;
        }
    }
    let answered = answered.ok_or_else(|| anyhow::anyhow!("no questionAnswered was published"))?;
    assert_eq!(answered["answers"], json!({"Which color?": "blue"}));
    assert_eq!(answered["by"], "user");
    assert!(answer("q1", json!({"Which color?": "red"})).await.is_err());
    Ok(())
}
