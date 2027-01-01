//! `chat.regenerateTitle` (plan 01a29439): a thread's title written again with the generator the
//! text-generation setting picks. The agent replays `simple-turn` (it answers `pong`) through
//! `sh`, so the generator, the prompt and the store are real; only the CLI is not.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_agents::claude::ClaudeDecoder;
use ot_agents::replay::Recording;
use ot_agents::{AgentDriver, CommandSpec, Decoder, DriverCapabilities, RunRequest};
use ot_api::OtApiServer as _;
use ot_api::domain::{Chat, ChatAccess, ChatId, NewChat, NewChatTurn, TurnStatus};
use ot_service::{Config, Drivers, Service};
use ot_store::KIND_TEXT;
use serde_json::{Value, json};
use tokio::sync::watch;

#[derive(Debug)]
struct ReplayDriver {
    out: PathBuf,
    requests: Mutex<Vec<RunRequest>>,
}

impl AgentDriver for ReplayDriver {
    fn id(&self) -> &'static str {
        "claude"
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            id: "claude".to_owned(),
            name: "Replay".to_owned(),
            models: Vec::new(),
            efforts: Vec::new(),
            default_effort: String::new(),
            access_modes: ChatAccess::ALL.to_vec(),
            max_targets: 8,
            target_required: false,
            fork: false,
            permission_prompts: false,
            steer: false,
            native_compact: false,
            allowed_commands: false,
            hide_skills: false,
            no_tools: true,
            mcp: true,
            images: false,
            native_subagents: false,
        }
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        self.requests
            .lock()
            .expect("requests")
            .push(request.clone());
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/replays/claude/simple-turn.ndjson");
        let recording = Recording::load(&path).map_err(|err| err.to_string())?;
        std::fs::write(&self.out, recording.stdout.join("\n") + "\n")
            .map_err(|err| err.to_string())?;
        Ok(CommandSpec {
            program: ot_platform::shell::sh_here().into(),
            args: vec!["-c".into(), format!("cat '{}'", self.out.display()).into()],
            cwd: None,
            env: Vec::new(),
        })
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(ClaudeDecoder::default())
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    service: Service,
    module: RpcModule<Service>,
    driver: Arc<ReplayDriver>,
    chat: ChatId,
    _shutdown: watch::Sender<bool>,
}

impl Rig {
    /// A chat the user named "Storage", with one finished turn, and the generator picked.
    async fn start(turn: bool) -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let driver = Arc::new(ReplayDriver {
            out: dir.path().join("out.ndjson"),
            requests: Mutex::default(),
        });
        let config = Config {
            model_dir: dir.path().join("no-model"),
            drivers: Some(Drivers::default().with("claude", Arc::clone(&driver) as _)),
            run_scheduler: false,
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let (shutdown, rx) = watch::channel(false);
        service.spawn_worker(rx).await?;
        let store = service.store();
        let chat = store
            .create_chat(NewChat {
                id: None,
                title: "Storage".to_owned(),
                title_set_by_user: true,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: Vec::new(),
            })
            .await?
            .id;
        if turn {
            let new = NewChatTurn {
                chat_id: chat,
                prompt: "How do I store this?".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: Vec::new(),
                enqueue: false,
                subject: None,
                attachments: Vec::new(),
            };
            let turn = store.append_turn(new).await?.id;
            store.start_chat_turn(turn).await?;
            store
                .append_chat_event(
                    chat,
                    Some(turn),
                    KIND_TEXT,
                    &json!({"type": "text", "text": "Use SQLite."}),
                )
                .await?;
            store
                .finish_chat_turn(turn, TurnStatus::Completed, None, None)
                .await?;
        }
        let rig = Self {
            _dir: dir,
            module: service.clone().into_rpc(),
            service,
            driver,
            chat,
            _shutdown: shutdown,
        };
        rig.configure(json!({"mode": "agent", "driver": "claude"}))
            .await?;
        Ok(rig)
    }

    async fn call<T: serde::de::DeserializeOwned + Clone>(
        &self,
        method: &str,
        params: Value,
    ) -> anyhow::Result<T> {
        let mut object = ObjectParams::new();
        for (name, value) in params.as_object().into_iter().flatten() {
            object.insert(name, value).expect("params");
        }
        Ok(self.module.call(method, object).await?)
    }

    async fn configure(&self, config: Value) -> anyhow::Result<()> {
        let _: Value = self
            .call("textgen.set", json!({"update": {"config": config}}))
            .await?;
        Ok(())
    }

    async fn regenerate(&self) -> anyhow::Result<Chat> {
        self.call("chat.regenerateTitle", json!({"id": self.chat}))
            .await
    }

    async fn chat(&self) -> anyhow::Result<Chat> {
        Ok(self
            .service
            .store()
            .get_chat(self.chat)
            .await?
            .expect("the chat"))
    }
}

#[tokio::test]
async fn regenerating_replaces_a_title_the_user_typed_and_counts_it_as_generated()
-> anyhow::Result<()> {
    let rig = Rig::start(true).await?;
    let before = rig.chat().await?;
    assert!(before.title_set_by_user);
    let chat = rig.regenerate().await?;
    assert_eq!(chat.title, "pong");
    assert!(!chat.title_set_by_user);
    assert_eq!(chat.updated_at, before.updated_at);
    // The automatic title still leaves a user's title alone, and a generated one is not theirs.
    let kept = rig
        .service
        .store()
        .set_derived_title(rig.chat, "from the prompt")
        .await?;
    assert_eq!(kept.title, "from the prompt");
    Ok(())
}

#[tokio::test]
async fn a_failed_generation_keeps_the_title_and_says_why() -> anyhow::Result<()> {
    let rig = Rig::start(true).await?;
    rig.configure(json!({"mode": "off"})).await?;
    let error = rig.regenerate().await.expect_err("off");
    assert!(
        error.to_string().contains("text generation is off"),
        "{error}"
    );
    let chat = rig.chat().await?;
    assert_eq!(chat.title, "Storage");
    assert!(chat.title_set_by_user);
    Ok(())
}

#[tokio::test]
async fn a_thread_without_a_finished_turn_has_nothing_to_title() -> anyhow::Result<()> {
    let rig = Rig::start(false).await?;
    let error = rig.regenerate().await.expect_err("no turn");
    assert!(error.to_string().contains("no finished turn"), "{error}");
    assert_eq!(rig.chat().await?.title, "Storage");
    Ok(())
}

#[tokio::test]
async fn a_rename_made_while_generating_wins() -> anyhow::Result<()> {
    let rig = Rig::start(true).await?;
    let store = rig.service.store();
    let was = rig.chat().await?;
    store.rename_chat(rig.chat, "Mine").await?;
    // The generation that started before the rename lands now.
    let chat = store
        .replace_title_if_unchanged(rig.chat, &was.title, was.title_set_by_user, "pong")
        .await?;
    assert_eq!(chat.title, "Mine");
    assert!(chat.title_set_by_user);
    Ok(())
}

#[tokio::test]
async fn the_global_title_style_reaches_the_prompt() -> anyhow::Result<()> {
    let rig = Rig::start(true).await?;
    rig.configure(json!({
        "mode": "agent", "driver": "claude", "titleStyle": "start with the ticket number"
    }))
    .await?;
    rig.regenerate().await?;
    let requests = rig.driver.requests.lock().expect("requests");
    let seen = format!("{requests:?}");
    assert!(seen.contains("start with the ticket number"), "{seen}");
    Ok(())
}

#[tokio::test]
async fn a_title_style_over_the_limit_is_refused() -> anyhow::Result<()> {
    let rig = Rig::start(true).await?;
    let long = "x".repeat(301);
    let result = rig
        .configure(json!({"mode": "agent", "driver": "claude", "titleStyle": long}))
        .await;
    assert!(result.is_err());
    Ok(())
}

/// `composer.suggest` answers for the thread's latest completed turn only, and asks once.
#[tokio::test]
async fn a_next_message_is_suggested_once_for_the_latest_turn_of_a_thread_the_user_started()
-> anyhow::Result<()> {
    let rig = Rig::start(true).await?;
    let store = rig.service.store();
    let first = store.list_chat_turns(rig.chat).await?[0].id;
    let suggest = |turn| rig.call::<Option<String>>("composer.suggest", json!({"turnId": turn}));

    rig.configure(json!({"mode": "off"})).await?;
    assert_eq!(suggest(first).await?, None, "no generator");
    let second = store
        .append_turn(NewChatTurn {
            chat_id: rig.chat,
            prompt: "And back it up?".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?
        .id;
    rig.configure(json!({"mode": "agent", "driver": "claude"}))
        .await?;
    assert_eq!(suggest(first).await?, None, "a newer turn waits");
    store.start_chat_turn(second).await?;
    store
        .finish_chat_turn(second, TurnStatus::Failed, None, None)
        .await?;
    assert_eq!(suggest(second).await?, None, "it failed");
    assert!(rig.driver.requests.lock().expect("requests").is_empty());

    let rig = Rig::start(true).await?;
    let turn = rig.service.store().list_chat_turns(rig.chat).await?[0].id;
    for _ in 0..2 {
        let answer: Option<String> = rig
            .call("composer.suggest", json!({"turnId": turn}))
            .await?;
        assert_eq!(answer.as_deref(), Some("pong"));
    }
    assert_eq!(rig.driver.requests.lock().expect("requests").len(), 1);
    Ok(())
}
