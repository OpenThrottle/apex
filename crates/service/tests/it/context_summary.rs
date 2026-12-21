//! Thread summaries (plan 3ec070a7): the `context_summary` job end to end. The agent replays
//! recordings from `fixtures/replays/claude` through `sh`, so the job queue, `process::run` and
//! the Claude decoder are real; only the CLI is not. The summary is written by the generator the
//! text-generation setting picks, and by no other (plan 01a26736).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context as _;
use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_agents::claude::ClaudeDecoder;
use ot_agents::replay::Recording;
use ot_agents::{
    AgentDriver, CommandSpec, Decoder, DriverCapabilities, PermissionMode, RunRequest,
};
use ot_api::domain::{
    ChatAccess, ChatId, ContextItem, ContextItemId, ContextSource, NewChat, NewChatTurn,
    NewProject, ProjectId, TurnStatus,
};
use ot_api::{ContextItemSummary, ContextSourceSummary, OtApiServer as _, codes};
use ot_service::{Config, Drivers, Service};
use ot_store::KIND_TEXT;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::watch;

/// Generous on purpose: a passing test never pays it.
const PATIENCE: Duration = Duration::from_secs(60);

/// One run of the fake CLI.
#[derive(Clone, Copy, Debug)]
enum Script {
    /// Print the recording of this name.
    Replay(&'static str),
    /// Never answer.
    Hang,
}

/// A driver that runs the next script and records the request. It names no CLI to look up, so
/// nothing but `sh` can run.
#[derive(Debug)]
struct ReplayDriver {
    id: &'static str,
    pid_file: PathBuf,
    scripts: Mutex<VecDeque<Script>>,
    requests: Mutex<Vec<RunRequest>>,
}

impl AgentDriver for ReplayDriver {
    fn id(&self) -> &'static str {
        self.id
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            id: self.id.to_owned(),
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
        let next = self.scripts.lock().expect("scripts").pop_front();
        let shell = match next.ok_or("no script left")? {
            Script::Replay(name) => {
                let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../fixtures/replays/claude")
                    .join(format!("{name}.ndjson"));
                let recording = Recording::load(&path).map_err(|err| err.to_string())?;
                let out = self.pid_file.with_extension("out");
                std::fs::write(&out, recording.stdout.join("\n") + "\n")
                    .map_err(|err| err.to_string())?;
                format!("cat '{}'", out.display())
            }
            Script::Hang => format!("echo $$ > '{}'; exec sleep 120", self.pid_file.display()),
        };
        Ok(CommandSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), shell.into()],
            cwd: None,
            env: Vec::new(),
        })
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(ClaudeDecoder::default())
    }
}

/// The parts of a thread item these tests are about.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct State {
    summary: Option<String>,
    stale: bool,
    source_deleted: bool,
    summarizing: bool,
    error: Option<String>,
}

fn state(item: ContextItem) -> anyhow::Result<State> {
    match item.source {
        ContextSource::Thread {
            summary,
            stale,
            source_deleted,
            summarizing,
            summary_error,
            ..
        } => Ok(State {
            summary,
            stale,
            source_deleted,
            summarizing,
            error: summary_error,
        }),
        other => anyhow::bail!("{other:?}"),
    }
}

/// A finished, current summary.
fn summarized(text: &str) -> State {
    State {
        summary: Some(text.to_owned()),
        ..State::default()
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    service: Service,
    module: RpcModule<Service>,
    driver: Arc<ReplayDriver>,
    /// A second driver, which the setting may pick instead.
    other: Arc<ReplayDriver>,
    project: ProjectId,
    chat: ChatId,
    _shutdown: watch::Sender<bool>,
}

impl Rig {
    /// A running service with a project and a chat in which nothing was said yet, whose text
    /// generation runs the `claude` driver.
    async fn start(scripts: &[Script]) -> anyhow::Result<Self> {
        let rig = Self::start_with(scripts, &[]).await?;
        rig.generate_with(json!({"mode": "agent", "driver": "claude"}))
            .await?;
        Ok(rig)
    }

    /// As [`Self::start`], with text generation Off, and `other_scripts` for the `codex` driver.
    async fn start_with(scripts: &[Script], other_scripts: &[Script]) -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let replay = |id, scripts: &[Script]| {
            Arc::new(ReplayDriver {
                id,
                pid_file: dir.path().join(format!("{id}.pid")),
                scripts: Mutex::new(scripts.iter().copied().collect()),
                requests: Mutex::default(),
            })
        };
        let driver = replay("claude", scripts);
        let other = replay("codex", other_scripts);
        let drivers = Drivers::default()
            .with("claude", Arc::clone(&driver) as _)
            .with("codex", Arc::clone(&other) as _);
        let config = Config {
            model_dir: dir.path().join("no-model"),
            drivers: Some(drivers),
            run_scheduler: false,
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let (shutdown, rx) = watch::channel(false);
        service.spawn_worker(rx).await?;
        let new = NewProject {
            name: "Apex".to_owned(),
            ..NewProject::default()
        };
        let project = service.store().create_project(new).await?.project.id;
        let new = NewChat {
            id: None,
            title: "Storage".to_owned(),
            title_set_by_user: true,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
        };
        let chat = service.store().create_chat(new).await?.id;
        Ok(Self {
            _dir: dir,
            module: service.clone().into_rpc(),
            service,
            driver,
            other,
            project,
            chat,
            _shutdown: shutdown,
        })
    }

    async fn call<T: DeserializeOwned + Clone>(
        &self,
        method: &str,
        params: Value,
    ) -> anyhow::Result<T> {
        let mut object = ObjectParams::new();
        for (name, value) in params.as_object().into_iter().flatten() {
            object.insert(name, value)?;
        }
        Ok(self.module.call(method, object).await?)
    }

    /// Save `config` as the text-generation setting.
    async fn generate_with(&self, config: Value) -> anyhow::Result<()> {
        let _: Value = self
            .call("textgen.set", json!({"update": {"config": config}}))
            .await?;
        Ok(())
    }

    /// A finished turn of the chat, in which the agent also used a tool.
    async fn say(&self, prompt: &str, reply: &str) -> anyhow::Result<()> {
        // Later than any summary made before it.
        tokio::time::sleep(Duration::from_millis(3)).await;
        let store = self.service.store();
        let new = NewChatTurn {
            chat_id: self.chat,
            prompt: prompt.to_owned(),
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
        for (kind, payload) in [
            (KIND_TEXT, json!({"type": "text", "text": reply})),
            (
                "toolResult",
                json!({"type": "toolResult", "id": "1", "output": "TOOL OUTPUT", "isError": false}),
            ),
        ] {
            store
                .append_chat_event(self.chat, Some(turn), kind, &payload)
                .await?;
        }
        store
            .finish_chat_turn(turn, TurnStatus::Completed, None, None)
            .await?;
        tokio::time::sleep(Duration::from_millis(3)).await;
        Ok(())
    }

    async fn attach(&self) -> anyhow::Result<ContextItem> {
        let item = json!({
            "owner": {"type": "project", "projectId": self.project}, "kind": "thread", "title": "Talk",
            "source": {"type": "thread", "chatId": self.chat},
        });
        self.call("project.context.create", json!({"item": item}))
            .await
    }

    async fn refresh(&self, id: ContextItemId) -> anyhow::Result<State> {
        state(
            self.call("project.context.refresh", json!({"id": id}))
                .await?,
        )
    }

    async fn get(&self, id: ContextItemId) -> anyhow::Result<State> {
        let item: Option<ContextItem> = self.call("project.context.get", json!({"id": id})).await?;
        state(item.context("no such item")?)
    }

    /// The item once no job is writing its summary.
    async fn settled(&self, id: ContextItemId) -> anyhow::Result<State> {
        let deadline = tokio::time::Instant::now() + PATIENCE;
        loop {
            let state = self.get(id).await?;
            if !state.summarizing {
                return Ok(state);
            }
            anyhow::ensure!(tokio::time::Instant::now() < deadline, "{state:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// The pid of the agent that hangs, once it runs.
    async fn hanging(&self) -> anyhow::Result<String> {
        let deadline = tokio::time::Instant::now() + PATIENCE;
        loop {
            match std::fs::read_to_string(&self.driver.pid_file) {
                Ok(pid) if pid.ends_with('\n') => return Ok(pid.trim().to_owned()),
                _ => anyhow::ensure!(tokio::time::Instant::now() < deadline, "no agent"),
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Wait until the agent is dead and its job settled, and return how the job ended.
    async fn stopped(&self, pid: &str) -> anyhow::Result<String> {
        let deadline = tokio::time::Instant::now() + PATIENCE;
        loop {
            let alive = std::process::Command::new("/bin/kill")
                .args(["-0", pid])
                .stderr(std::process::Stdio::null())
                .status()?
                .success();
            let status: String = sqlx::query_scalar(
                "SELECT status FROM jobs WHERE kind = 'context_summary' ORDER BY id DESC LIMIT 1",
            )
            .fetch_one(self.service.store().pool())
            .await?;
            if !alive && status != "RUNNING" {
                return Ok(status);
            }
            anyhow::ensure!(tokio::time::Instant::now() < deadline, "{alive} {status}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

#[tokio::test]
async fn a_thread_is_summarized_when_attached_and_again_when_refreshed() -> anyhow::Result<()> {
    let rig = Rig::start(&[Script::Replay("simple-turn"), Script::Replay("simple-turn")]).await?;
    rig.say("Which database?", "SQLite.").await?;
    let item = rig.attach().await?;
    let id = item.id;
    assert!(state(item)?.summarizing);
    // What the recorded agent answers.
    assert_eq!(rig.settled(id).await?, summarized("pong"));

    // The agent got what was said and no tool output, and can use no tools itself.
    let request = rig.driver.requests.lock().expect("requests")[0].clone();
    for said in ["Storage", "Which database?", "SQLite."] {
        assert!(request.prompt.contains(said), "{said}: {}", request.prompt);
    }
    assert!(!request.prompt.contains("TOOL OUTPUT"));
    assert!(
        request
            .append_system_prompt
            .is_some_and(|system| system.contains("## Decisions"))
    );
    assert!(request.no_tools);
    assert_eq!(request.permission, PermissionMode::Default);
    // On the setting's model: the driver's fast one, as none is named.
    assert_eq!(request.model.as_deref(), Some("haiku"));

    // A new turn makes it stale, in lists too, and a refresh brings it up to date.
    rig.say("And the cache?", "None.").await?;
    let stale = State {
        stale: true,
        ..summarized("pong")
    };
    assert_eq!(rig.get(id).await?, stale);
    let listed: Vec<ContextItemSummary> = rig
        .call("project.context.list", json!({"projectId": rig.project}))
        .await?;
    assert!(matches!(
        listed[0].source,
        ContextSourceSummary::Thread { stale: true, .. }
    ));
    let refreshing = rig.refresh(id).await?;
    assert!(refreshing.summarizing);
    assert_eq!(refreshing.summary, stale.summary);
    assert_eq!(rig.settled(id).await?, summarized("pong"));
    assert_eq!(rig.driver.requests.lock().expect("requests").len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_deleted_chat_keeps_its_summary() -> anyhow::Result<()> {
    let rig = Rig::start(&[Script::Replay("simple-turn")]).await?;
    rig.say("Which database?", "SQLite.").await?;
    let id = rig.attach().await?.id;
    rig.settled(id).await?;
    rig.service.store().delete_chat(rig.chat).await?;
    let deleted = State {
        source_deleted: true,
        ..summarized("pong")
    };
    assert_eq!(rig.get(id).await?, deleted);
    let listed: Vec<ContextItemSummary> = rig
        .call("project.context.list", json!({"projectId": rig.project}))
        .await?;
    assert!(matches!(
        listed[0].source,
        ContextSourceSummary::Thread {
            source_deleted: true,
            ..
        }
    ));
    refused(&rig, id, "deleted").await?;
    assert_eq!(rig.get(id).await?, deleted);
    Ok(())
}

/// A refresh is refused, and says `why`.
async fn refused(rig: &Rig, id: ContextItemId, why: &str) -> anyhow::Result<()> {
    let mut params = ObjectParams::new();
    params.insert("id", id)?;
    let result: Result<ContextItem, _> = rig.module.call("project.context.refresh", params).await;
    match result {
        Err(jsonrpsee::core::server::MethodsError::JsonRpc(err)) => {
            assert_eq!(err.code(), codes::CONTEXT_REFRESH_FAILED);
            assert!(err.message().contains(why), "{}", err.message());
            Ok(())
        }
        other => anyhow::bail!("{other:?}"),
    }
}

#[tokio::test]
async fn an_empty_thread_waits_for_its_first_message() -> anyhow::Result<()> {
    let rig = Rig::start(&[Script::Replay("simple-turn")]).await?;
    let id = rig.attach().await?.id;
    assert_eq!(rig.get(id).await?, State::default());
    refused(&rig, id, "no messages").await?;
    rig.say("Which database?", "SQLite.").await?;
    rig.refresh(id).await?;
    assert_eq!(rig.settled(id).await?, summarized("pong"));
    Ok(())
}

#[tokio::test]
async fn a_summary_job_is_cancelled() -> anyhow::Result<()> {
    let rig = Rig::start(&[
        Script::Replay("simple-turn"),
        Script::Hang,
        Script::Replay("simple-turn"),
    ])
    .await?;
    rig.say("Which database?", "SQLite.").await?;
    let id = rig.attach().await?.id;
    rig.settled(id).await?;

    rig.refresh(id).await?;
    let pid = rig.hanging().await?;
    // Asking again does not start another.
    assert!(rig.refresh(id).await?.summarizing);
    let cancel = async || -> anyhow::Result<State> {
        state(
            rig.call("project.context.cancelRefresh", json!({"id": id}))
                .await?,
        )
    };
    assert_eq!(cancel().await?, summarized("pong"));
    assert_eq!(rig.stopped(&pid).await?, "COMPLETED");
    assert_eq!(rig.get(id).await?, summarized("pong"));
    // Nothing to cancel changes nothing.
    assert_eq!(cancel().await?, summarized("pong"));

    // The lane is free again.
    assert!(rig.refresh(id).await?.summarizing);
    assert_eq!(rig.settled(id).await?, summarized("pong"));
    Ok(())
}

#[tokio::test]
async fn an_edit_by_hand_wins_over_a_running_job() -> anyhow::Result<()> {
    let rig = Rig::start(&[Script::Hang]).await?;
    rig.say("Which database?", "SQLite.").await?;
    let id = rig.attach().await?.id;
    let pid = rig.hanging().await?;
    let edited: ContextItem = rig
        .call(
            "project.context.update",
            json!({"id": id, "patch": {"summary": "Mine."}}),
        )
        .await?;
    assert_eq!(state(edited)?, summarized("Mine."));
    rig.stopped(&pid).await?;
    assert_eq!(rig.get(id).await?, summarized("Mine."));
    Ok(())
}

#[tokio::test]
async fn a_job_that_fails_says_why_and_keeps_the_summary() -> anyhow::Result<()> {
    let rig = Rig::start(&[Script::Replay("simple-turn"), Script::Replay("error")]).await?;
    rig.say("Which database?", "SQLite.").await?;
    let id = rig.attach().await?.id;
    rig.settled(id).await?;
    rig.refresh(id).await?;
    let failed = rig.settled(id).await?;
    assert_eq!(failed.summary.as_deref(), Some("pong"));
    assert!(failed.error.is_some_and(|why| !why.is_empty()));
    Ok(())
}

#[tokio::test]
async fn the_summary_goes_to_the_generator_the_setting_picks() -> anyhow::Result<()> {
    let rig = Rig::start_with(&[], &[Script::Replay("simple-turn")]).await?;
    rig.generate_with(json!({"mode": "agent", "driver": "codex", "model": "big"}))
        .await?;
    rig.say("Which database?", "SQLite.").await?;
    let id = rig.attach().await?.id;
    assert_eq!(rig.settled(id).await?, summarized("pong"));
    // Never to Claude, which a chat would run by default.
    assert!(rig.driver.requests.lock().expect("requests").is_empty());
    let requests = rig.other.requests.lock().expect("requests").clone();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].prompt.contains("Which database?"));
    assert_eq!(requests[0].model.as_deref(), Some("big"));
    Ok(())
}

#[tokio::test]
async fn with_text_generation_off_the_item_says_why() -> anyhow::Result<()> {
    let rig = Rig::start_with(
        &[Script::Replay("simple-turn")],
        &[Script::Replay("simple-turn")],
    )
    .await?;
    rig.say("Which database?", "SQLite.").await?;
    let id = rig.attach().await?.id;
    let off = rig.settled(id).await?;
    assert_eq!(off.summary, None);
    assert!(
        off.error
            .as_deref()
            .is_some_and(|why| why.contains("text generation is off")),
        "{off:?}"
    );
    // No generator ran, on any driver.
    assert!(rig.driver.requests.lock().expect("requests").is_empty());
    assert!(rig.other.requests.lock().expect("requests").is_empty());

    // Switched on, a refresh writes it.
    rig.generate_with(json!({"mode": "agent", "driver": "claude"}))
        .await?;
    rig.refresh(id).await?;
    assert_eq!(rig.settled(id).await?, summarized("pong"));
    Ok(())
}
