//! `chat.session` and its `sessionChanged` stream event in process (OT plan 180bae08), with the
//! runner's side played by store calls.

use std::time::Duration;

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use jsonrpsee::core::server::Subscription;
use ot_api::domain::{
    Chat, ChatId, CheckoutId, CheckoutKind, NewCheckout, NewRepository, TokenUsage, TurnStatus,
};
use ot_api::{ChatSent, ChatSession, ChatStreamEvent, OtApiServer as _};
use ot_service::{Config, Service};
use serde::de::DeserializeOwned;
use serde_json::json;

struct Rig {
    _dir: tempfile::TempDir,
    service: Service,
    module: RpcModule<Service>,
    checkout: ot_api::domain::CheckoutId,
    worktree: ot_api::domain::CheckoutId,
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
                branch: Some("main".to_owned()),
                display_name: Some("app".to_owned()),
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        let worktree = service
            .store()
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Worktree,
                path: dir.path().join("wt").display().to_string(),
                branch: Some("feature/x".to_owned()),
                display_name: Some("wt".to_owned()),
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        Ok(Self {
            _dir: dir,
            service,
            module,
            checkout: checkout.id,
            worktree: worktree.id,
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

const FINISHED: &str = r#"{"outcome":{"status":"success"},"costUsd":0.25,"turns":2,
    "usage":{"input":900,"output":80,"cacheRead":5000,"cacheCreation":700},
    "lastCallUsage":{"input":10,"output":20,"cacheRead":300,"cacheCreation":40},
    "contextWindow":1000000}"#;

impl Rig {
    async fn create(&self, access: &str, targets: &[CheckoutId]) -> anyhow::Result<Chat> {
        self.call("chat.create", json!({"access": access, "targets": targets}))
            .await
    }

    async fn session(&self, chat: ChatId) -> anyhow::Result<ChatSession> {
        self.call("chat.session", json!({"chatId": chat})).await
    }

    /// Send a prompt, start its turn as the runner does and return the turn.
    async fn run_turn(&self, chat: ChatId) -> anyhow::Result<ot_api::domain::ChatTurn> {
        let sent: ChatSent = self
            .call("chat.send", json!({"chatId": chat, "prompt": "go"}))
            .await?;
        Ok(self.service.store().start_chat_turn(sent.turn.id).await?)
    }

    async fn finish_turn(&self, turn: &ot_api::domain::ChatTurn, cost: f64) -> anyhow::Result<()> {
        let store = self.service.store();
        let mut payload: serde_json::Value = serde_json::from_str(FINISHED)?;
        payload["kind"] = json!("finished");
        store
            .append_chat_event(turn.chat_id, Some(turn.id), "finished", &payload)
            .await?;
        store
            .finish_chat_turn(turn.id, TurnStatus::Completed, None, Some(cost))
            .await?;
        Ok(())
    }
}

#[tokio::test]
async fn a_new_chat_has_targets_and_settings_but_no_usage() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let chat = rig
        .create("supervised", &[rig.worktree, rig.checkout])
        .await?;
    let session = rig.session(chat.id).await?;

    let names: Vec<_> = session
        .targets
        .iter()
        .map(|t| {
            (
                t.display_name.as_str(),
                t.kind,
                t.branch.as_deref(),
                t.is_working_directory,
            )
        })
        .collect();
    assert_eq!(
        names,
        [
            ("wt", CheckoutKind::Worktree, Some("feature/x"), true),
            ("app", CheckoutKind::Primary, Some("main"), false),
        ]
    );
    assert_eq!(session.targets[0].checkout_id, rig.worktree);
    assert!(session.targets[1].path.len() > 1);

    let settings = &session.settings;
    assert_eq!(
        (settings.driver_id.as_str(), settings.driver_name.as_str()),
        ("claude", "Claude Code")
    );
    assert_eq!(settings.model_id.as_deref(), Some("opus"));
    assert!(settings.model_name.is_some() && settings.effort.is_some());
    assert!(!settings.full_access_on_primary);

    // The window is known from the model before any turn; nothing is used yet.
    let context = session
        .context
        .ok_or_else(|| anyhow::anyhow!("no context"))?;
    assert_eq!(context.window, Some(1_000_000));
    assert_eq!((context.used, context.usage), (None, None));
    assert_eq!(session.cost.last_turn_usd, None);
    assert_eq!(session.cost.total_usd, None);
    assert!(!session.activity.running);
    assert_eq!(session.activity.queued_turns, 0);
    Ok(())
}

#[tokio::test]
async fn after_a_finished_turn_the_context_and_cost_are_the_last_call() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let chat = rig.create("supervised", &[rig.checkout]).await?;
    let turn = rig.run_turn(chat.id).await?;
    rig.finish_turn(&turn, 0.25).await?;

    let session = rig.session(chat.id).await?;
    let context = session
        .context
        .ok_or_else(|| anyhow::anyhow!("no context"))?;
    assert_eq!(context.used, Some(10 + 300 + 40));
    assert_eq!(context.window, Some(1_000_000));
    assert_eq!(
        context.usage,
        Some(TokenUsage {
            input: 10,
            output: 20,
            cache_read: 300,
            cache_creation: 40
        })
    );
    assert_eq!(session.cost.last_turn_usd, Some(0.25));
    assert_eq!(session.cost.total_usd, Some(0.25));
    assert!(!session.activity.running);

    // A second turn adds to the total; the last turn's cost is its own.
    let turn = rig.run_turn(chat.id).await?;
    rig.finish_turn(&turn, 0.5).await?;
    let cost = rig.session(chat.id).await?.cost;
    assert_eq!(cost.last_turn_usd, Some(0.5));
    assert_eq!(cost.total_usd, Some(0.75));
    Ok(())
}

#[tokio::test]
async fn activity_lists_the_running_turns_open_tool_calls() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let chat = rig.create("supervised", &[rig.checkout]).await?;
    let turn = rig.run_turn(chat.id).await?;
    let store = rig.service.store();
    for (id, name) in [("a", "Read"), ("b", "Bash")] {
        store
            .append_chat_event(
                chat.id,
                Some(turn.id),
                "toolCall",
                &json!({"kind": "toolCall", "id": id, "name": name, "input": {}}),
            )
            .await?;
    }
    store
        .append_chat_event(
            chat.id,
            Some(turn.id),
            "toolResult",
            &json!({"kind": "toolResult", "id": "a", "output": "ok", "isError": false}),
        )
        .await?;
    // A follow-up waits behind the running turn.
    let queued: ChatSent = rig
        .call("chat.send", json!({"chatId": chat.id, "prompt": "next"}))
        .await?;
    assert!(queued.queued);

    let activity = rig.session(chat.id).await?.activity;
    assert!(activity.running);
    assert_eq!(activity.queued_turns, 1);
    assert_eq!(activity.finished_tool_calls, 1);
    assert_eq!(activity.in_flight.len(), 1);
    assert_eq!(
        (
            activity.in_flight[0].id.as_str(),
            activity.in_flight[0].name.as_str()
        ),
        ("b", "Bash")
    );
    assert!(activity.in_flight[0].started_at.0 > 0);
    Ok(())
}

#[tokio::test]
async fn full_access_on_a_primary_checkout_is_flagged() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let flagged = |chat: ChatSession| chat.settings.full_access_on_primary;
    let on_primary = rig.create("fullAccess", &[rig.checkout]).await?;
    let mixed = rig
        .create("fullAccess", &[rig.worktree, rig.checkout])
        .await?;
    let on_worktree = rig.create("fullAccess", &[rig.worktree]).await?;
    let supervised = rig.create("supervised", &[rig.checkout]).await?;
    assert!(flagged(rig.session(on_primary.id).await?));
    assert!(flagged(rig.session(mixed.id).await?));
    assert!(!flagged(rig.session(on_worktree.id).await?));
    assert!(!flagged(rig.session(supervised.id).await?));
    Ok(())
}

/// Read the stream until a session satisfies `want`. A session is built from the store as it is
/// when its event is handled, so it may be ahead of that event: wait for the state, not the count.
async fn session_where(
    sub: &mut Subscription,
    want: impl Fn(&ChatSession) -> bool,
) -> anyhow::Result<ChatSession> {
    loop {
        match next::<ChatStreamEvent>(sub).await? {
            ChatStreamEvent::SessionChanged { session } if want(&session) => return Ok(session),
            ChatStreamEvent::SessionChanged { .. } | ChatStreamEvent::Event { .. } => {}
            other => anyhow::bail!("unexpected {other:?}"),
        }
    }
}

#[tokio::test]
async fn a_subscriber_gets_the_session_as_a_turn_runs_and_ends() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let store = rig.service.store();
    let chat = rig.create("supervised", &[rig.checkout]).await?;
    // A prompt waits queued until the runner starts it. The subscriber builds the session it
    // compares against before it replays, so the first replayed event says it has one.
    let sent: ChatSent = rig
        .call("chat.send", json!({"chatId": chat.id, "prompt": "go"}))
        .await?;
    let mut sub = rig
        .subscribe("chat.subscribe", json!({"chatId": chat.id, "since": 0}))
        .await?;
    let ChatStreamEvent::Event { event } = next(&mut sub).await? else {
        anyhow::bail!("expected the replayed turnAdded");
    };
    assert_eq!(event.kind, "turnAdded");

    let turn = store.start_chat_turn(sent.turn.id).await?;
    session_where(&mut sub, |s| {
        s.activity.running && s.activity.queued_turns == 0
    })
    .await?;

    store
        .append_chat_event(
            chat.id,
            Some(turn.id),
            "toolCall",
            &json!({"kind": "toolCall", "id": "a", "name": "Read", "input": {}}),
        )
        .await?;
    session_where(&mut sub, |s| s.activity.in_flight.len() == 1).await?;

    store
        .append_chat_event(
            chat.id,
            Some(turn.id),
            "toolResult",
            &json!({"kind": "toolResult", "id": "a", "output": "ok", "isError": false}),
        )
        .await?;
    session_where(&mut sub, |s| {
        s.activity.in_flight.is_empty() && s.activity.finished_tool_calls == 1
    })
    .await?;

    // Usage arrives with the `finished` event, then the turn settles.
    let mut payload: serde_json::Value = serde_json::from_str(FINISHED)?;
    payload["kind"] = json!("finished");
    store
        .append_chat_event(chat.id, Some(turn.id), "finished", &payload)
        .await?;
    let session = session_where(&mut sub, |s| {
        s.context.as_ref().is_some_and(|c| c.used.is_some())
    })
    .await?;
    assert_eq!(session.context.as_ref().and_then(|c| c.used), Some(350));

    store
        .finish_chat_turn(turn.id, TurnStatus::Completed, None, Some(0.25))
        .await?;
    // The turn's settle and its cost can arrive as separate session updates: wait for both.
    let session = session_where(&mut sub, |s| {
        !s.activity.running && s.cost.last_turn_usd.is_some()
    })
    .await?;
    assert_eq!(session.cost.last_turn_usd, Some(0.25));
    Ok(())
}
