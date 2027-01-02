//! A secret asked for and answered on an open service: where the value goes, where it does not, and
//! who may ask and answer.

use std::sync::Arc;

use ot_agents::testing::FakeOp;
use ot_agents::turn_grant::TurnGrant;
use ot_api::codes;
use ot_api::domain::{
    AgentTier, ChatAccess, DeviceId, DevicePreset, McpAuth, McpName, NewChat, NewChatTurn,
    default_allowed_tools, mcp_preset, secret_ref,
};
use ot_store::NewMcpRow;

use super::*;
use crate::{Config, MemorySecretStore, SecretStore};

const VALUE: &str = "hunter2-hunter2-hunter2";

struct Rig {
    dir: tempfile::TempDir,
    service: Service,
    secrets: Arc<MemorySecretStore>,
    op: FakeOp,
}

/// A running turn and the grant of its agent.
struct Turn {
    chat: ChatId,
    id: ChatTurnId,
    grant: TurnGrant,
}

impl Rig {
    async fn start() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let op = FakeOp::printing(VALUE)?;
        let secrets = Arc::new(MemorySecretStore::new());
        let config = Config {
            model_dir: dir.path().join("no-model"),
            secrets: Some(Arc::clone(&secrets) as Arc<dyn SecretStore>),
            op: op.cli(),
            secret_hold: Duration::ZERO,
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        Ok(Self {
            dir,
            service,
            secrets,
            op,
        })
    }

    /// The same daemon as `caller` reaches it.
    fn as_caller(&self, caller: Caller) -> Service {
        Service {
            caller,
            ..self.service.clone()
        }
    }

    async fn turn(&self, parent: Option<ChatId>) -> anyhow::Result<Turn> {
        let new = NewChat {
            id: None,
            title: "t".to_owned(),
            title_set_by_user: true,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
        };
        let store = &self.service.store;
        let chat = match parent {
            Some(parent) => store.create_child_chat(new, parent).await?,
            None => store.create_chat(new).await?,
        };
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
        Ok(Turn {
            chat: chat.id,
            id: turn.id,
            grant: self.service.mcp.turn_grants.issue(chat.id, turn.id)?,
        })
    }

    async fn ask(&self, request: SecretRequest) -> RpcResult<SecretRequestState> {
        let agent = self.as_caller(Caller::LEGACY_AGENT);
        agent.request_secret(request).await
    }

    /// Ask for `request` and return its id.
    async fn pending(&self, request: SecretRequest) -> anyhow::Result<String> {
        match self.ask(request).await? {
            SecretRequestState::Pending { request_id } => Ok(request_id),
            other => anyhow::bail!("{other:?}"),
        }
    }

    async fn answer(&self, turn: &Turn, id: &str, value: &str) -> RpcResult<()> {
        let value = value.to_owned();
        self.service
            .answer_secret(turn.chat, turn.id, id, SecretAnswer::Save { value })
            .await
    }

    async fn server(&self) -> anyhow::Result<ot_api::domain::McpInstanceId> {
        let row = NewMcpRow {
            name: "github".parse::<McpName>()?,
            preset_key: Some("github".to_owned()),
            transport: mcp_preset("github")?.transport,
            auth: McpAuth::Static,
            allowed_tools: default_allowed_tools(),
        };
        let store = &self.service.store;
        Ok(store.create_mcp_instance(row, true, None).await?.id)
    }

    /// Every file of the data folder that has the value in it.
    fn holding_the_value(&self) -> anyhow::Result<Vec<std::path::PathBuf>> {
        let mut found = Vec::new();
        let mut folders = vec![self.dir.path().canonicalize()?];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder)? {
                let path = entry?.path();
                if path.is_dir() {
                    folders.push(path);
                } else if path.is_file() {
                    let bytes = std::fs::read(&path)?;
                    if bytes.windows(VALUE.len()).any(|w| w == VALUE.as_bytes()) {
                        found.push(path);
                    }
                }
            }
        }
        Ok(found)
    }
}

impl Turn {
    fn wants(&self, name: &str) -> SecretRequest {
        SecretRequest {
            grant: Some(self.grant.token().expose().to_owned()),
            chat_id: Some(self.chat),
            turn_id: Some(self.id),
            name: name.to_owned(),
            reason: "to call the API".to_owned(),
            target: SecretTarget::File,
            request_id: None,
        }
    }

    fn again(&self, name: &str, id: &str) -> SecretRequest {
        SecretRequest {
            request_id: Some(id.to_owned()),
            ..self.wants(name)
        }
    }

    fn header(&self, server: &str, header: &str) -> SecretRequest {
        SecretRequest {
            target: SecretTarget::McpServer {
                server: server.to_owned(),
                field: McpField::Header(header.to_owned()),
            },
            ..self.wants("GITHUB_TOKEN")
        }
    }
}

/// The message of a refusal with `code`.
fn refused<T: std::fmt::Debug>(result: RpcResult<T>, code: i32) -> String {
    let err = result.expect_err("a refusal");
    assert_eq!(err.code(), code, "{err:?}");
    err.message().to_owned()
}

#[tokio::test]
async fn an_answer_becomes_a_file_and_the_value_is_nowhere_else() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let turn = rig.turn(None).await?;
    let id = rig.pending(turn.wants("API_KEY")).await?;
    // Asked again without the id, as a retry does: the same request.
    assert_eq!(rig.pending(turn.wants("API_KEY")).await?, id);
    assert_eq!(rig.pending(turn.again("API_KEY", &id)).await?, id);

    rig.answer(&turn, &id, VALUE).await?;
    let given = rig.ask(turn.again("API_KEY", &id)).await?;
    let SecretRequestState::File { path, .. } = &given else {
        anyhow::bail!("{given:?}");
    };
    assert_eq!(std::fs::read_to_string(path)?, VALUE);
    assert_eq!(rig.holding_the_value()?, [std::path::PathBuf::from(path)]);
    let events = rig
        .service
        .store
        .chat_events_after(turn.chat, 0, 100)
        .await?;
    assert!(!format!("{given:?}{events:?}").contains(VALUE));

    // Once: a second answer changes nothing.
    refused(
        rig.answer(&turn, &id, "another-value").await,
        codes::PERMISSION_ALREADY_ANSWERED,
    );
    assert_eq!(std::fs::read_to_string(path)?, VALUE);
    std::fs::remove_file(path)?;
    rig.service.sweep_secret_files().await;
    let gone = rig.ask(turn.again("API_KEY", &id)).await?;
    assert_eq!(gone, SecretRequestState::Gone);
    Ok(())
}

#[tokio::test]
async fn a_reference_is_read_by_otd_and_one_that_fails_leaves_the_request_open()
-> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let turn = rig.turn(None).await?;
    let id = rig.pending(turn.wants("API_KEY")).await?;
    refused(rig.answer(&turn, &id, "op://only").await, codes::INVALID);
    refused(rig.answer(&turn, &id, "  \n").await, codes::INVALID);
    assert_eq!(rig.pending(turn.again("API_KEY", &id)).await?, id);

    rig.answer(&turn, &id, "op://Work/Api/key").await?;
    let given = rig.ask(turn.again("API_KEY", &id)).await?;
    let SecretRequestState::File { path, .. } = &given else {
        anyhow::bail!("{given:?}");
    };
    assert_eq!(std::fs::read_to_string(path)?.trim_end(), VALUE);
    Ok(())
}

#[tokio::test]
async fn a_credential_field_gets_the_value_and_the_agent_hears_only_that() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let turn = rig.turn(None).await?;
    let server = rig.server().await?;
    // What is not there is refused before the user is asked.
    let why = refused(
        rig.ask(turn.header("gone", "Authorization")).await,
        codes::INVALID,
    );
    assert!(why.contains("gone"), "{why}");
    let why = refused(
        rig.ask(turn.header("github", "X-Key")).await,
        codes::INVALID,
    );
    assert!(why.contains("header:Authorization"), "{why}");
    let store = &rig.service.store;
    assert_eq!(store.pending_permission_request(turn.id).await?, None);

    let field = McpField::Header("Authorization".to_owned());
    let at = secret_ref(server, &field);
    let request = turn.header("github", "authorization");
    let id = rig.pending(request.clone()).await?;
    rig.answer(&turn, &id, VALUE).await?;
    let saved = rig.secrets.get(&at)?;
    assert_eq!(saved.as_ref().map(SecretValue::expose), Some(VALUE));
    let told = rig.ask(turn.again("GITHUB_TOKEN", &id)).await?;
    let want = SecretRequestState::Saved {
        server: "github".to_owned(),
        field,
    };
    assert_eq!(told, want);
    assert!(rig.holding_the_value()?.is_empty());

    // A reference is kept as one, and nothing is read.
    let id = rig.pending(request).await?;
    rig.answer(&turn, &id, "op://Work/GitHub/token").await?;
    assert_eq!(rig.secrets.get(&at)?, None);
    let status = rig.service.mcp.secrets.status(&at)?;
    assert_eq!(status.reference(), Some("op://Work/GitHub/token"));
    assert!(rig.op.calls().is_empty());
    Ok(())
}

#[tokio::test]
async fn nobody_waits_where_nobody_can_answer() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let turn = rig.turn(None).await?;
    // A loop run has no grant.
    let loop_run = SecretRequest {
        grant: None,
        chat_id: None,
        turn_id: None,
        ..turn.wants("API_KEY")
    };
    let why = refused(rig.ask(loop_run).await, codes::FORBIDDEN);
    assert!(why.contains("API_KEY") && why.contains("stop"), "{why}");

    // An automation's turn, and one of a chat its agent delegated to.
    let fired = automation_turn(&rig).await?;
    let child = rig.turn(Some(fired.chat)).await?;
    for turn in [&fired, &child] {
        let why = refused(rig.ask(turn.wants("API_KEY")).await, codes::FORBIDDEN);
        assert!(
            why.contains("API_KEY") && why.contains("unattended"),
            "{why}"
        );
        let store = &rig.service.store;
        assert_eq!(store.pending_permission_request(turn.id).await?, None);
    }

    // A chat an attended one delegated to may ask.
    let child = rig.turn(Some(turn.chat)).await?;
    rig.pending(child.wants("API_KEY")).await?;
    Ok(())
}

/// A turn an automation started, running.
async fn automation_turn(rig: &Rig) -> anyhow::Result<Turn> {
    use ot_api::domain::{
        AutomationDraft, AutomationRunTrigger, AutomationSpec, CheckoutKind, Destination,
        MisfirePolicy, NewAutomation, NewCheckout, NewRepository, Weekday, Workspace,
    };
    let store = &rig.service.store;
    let path = rig.dir.path().join("automation");
    std::fs::create_dir_all(&path)?;
    let repository = store
        .register_repository(NewRepository {
            name: "automation".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let checkout = store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: path.to_string_lossy().into_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let now = rig.service.now();
    let draft = AutomationDraft {
        tags: Vec::new(),
        name: "Nightly".to_owned(),
        prompt: "look".to_owned(),
        driver: "claude".to_owned(),
        model: None,
        effort: None,
        access: ChatAccess::Supervised,
        destination: Destination::NewChat,
        when_busy: Default::default(),
        compact_between_runs: true,
        workspace: Workspace::Checkout {
            repository_id: repository.id,
            checkout_id: checkout.id,
        },
        spec: AutomationSpec::AtTime {
            time: "09:00".to_owned(),
            weekdays: Weekday::WEEKDAYS.to_vec(),
        },
        timezone: "UTC".to_owned(),
        misfire: MisfirePolicy::RunOnce,
        action: Default::default(),
        overlap: Default::default(),
        if_interrupted: Default::default(),
        agent_access: Default::default(),
        timeout_minutes: 15,
        notify_on_success: false,
        allowed_commands: Vec::new(),
        keep_worktrees: 5,
        keep_days: None,
    };
    let automation = store
        .create_automation(
            NewAutomation {
                id: None,
                draft,
                enabled: true,
                imported_cron: None,
                idempotency_key: None,
            },
            now,
        )
        .await?;
    let fired = store
        .fire_automation(automation.id, AutomationRunTrigger::RunNow, now, now)
        .await?;
    store.start_chat_turn(fired.turn.id).await?;
    let (chat, id) = (fired.turn.chat_id, fired.turn.id);
    Ok(Turn {
        chat,
        id,
        grant: rig.service.mcp.turn_grants.issue(chat, id)?,
    })
}

#[tokio::test]
async fn a_thread_asks_only_in_its_own_turn_while_it_runs() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let (one, two) = (rig.turn(None).await?, rig.turn(None).await?);
    let id = rig.pending(one.wants("API_KEY")).await?;
    for request in [
        SecretRequest {
            chat_id: Some(two.chat),
            ..one.wants("API_KEY")
        },
        SecretRequest {
            turn_id: Some(two.id),
            ..one.wants("API_KEY")
        },
    ] {
        refused(rig.ask(request).await, codes::FORBIDDEN);
    }
    // Another thread's request is not there to be read.
    refused(rig.ask(two.again("API_KEY", &id)).await, codes::INVALID);
    refused(rig.ask(one.again("OTHER", &id)).await, codes::INVALID);
    refused(rig.ask(one.wants("not a name")).await, codes::INVALID);
    let silent = SecretRequest {
        reason: " ".to_owned(),
        ..one.wants("API_KEY")
    };
    refused(rig.ask(silent).await, codes::INVALID);

    // A note goes back, and that is the end of it.
    let no = SecretAnswer::Decline {
        note: Some("use the sandbox".to_owned()),
    };
    rig.service.answer_secret(one.chat, one.id, &id, no).await?;
    let told = rig.ask(one.again("API_KEY", &id)).await?;
    let note = Some("use the sandbox".to_owned());
    assert_eq!(told, SecretRequestState::Declined { note });

    // The turn ends: what is open is canceled, and its agent can ask no more.
    let id = rig.pending(two.wants("API_KEY")).await?;
    let store = &rig.service.store;
    store
        .finish_chat_turn(two.id, TurnStatus::Completed, None, None)
        .await?;
    let told = rig.ask(two.again("API_KEY", &id)).await?;
    assert_eq!(told, SecretRequestState::Canceled);
    refused(
        rig.answer(&two, &id, VALUE).await,
        codes::PERMISSION_TURN_SETTLED,
    );
    assert!(rig.holding_the_value()?.is_empty());
    let over = two.wants("API_KEY");
    drop(two);
    let why = refused(rig.ask(over).await, codes::FORBIDDEN);
    assert!(why.contains("API_KEY"), "{why}");
    Ok(())
}

/// Over the methods each caller really gets, and past them.
#[tokio::test]
async fn only_the_user_answers() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let turn = rig.turn(None).await?;
    let id = rig.pending(turn.wants("API_KEY")).await?;
    let answer = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "chat.secrets.answer",
        "params": {
            "chatId": turn.chat, "turnId": turn.id, "requestId": id,
            "answer": {"kind": "save", "value": VALUE},
        },
    })
    .to_string();
    let device = |preset: DevicePreset| {
        rig.service
            .methods_for_device(DeviceId::new_v7(), preset.scopes())
    };
    let mut refused_to = vec![
        device(DevicePreset::ReadOnly),
        rig.service.methods_for(Caller::Anonymous)?,
    ];
    for tier in [AgentTier::ReadOnly, AgentTier::Launch, AgentTier::Full] {
        let caller = Caller::Agent { client: None, tier };
        refused_to.push(rig.service.methods_for(caller)?);
    }
    for caller in [Caller::LEGACY_AGENT, Caller::Anonymous] {
        let past_the_list = rig.as_caller(caller);
        refused_to.push(ot_api::OtApiServer::into_rpc(past_the_list).into());
    }
    for methods in &refused_to {
        let (reply, _) = methods.raw_json_request(&answer, 1).await?;
        assert!(reply.get().contains("\"error\""), "{reply}");
        assert!(!reply.get().contains(VALUE), "{reply}");
    }
    assert_eq!(rig.pending(turn.again("API_KEY", &id)).await?, id);

    // A badly formed answer is refused without repeating it.
    let bad = answer.replace("\"kind\":\"save\"", "\"kind\":\"give\"");
    assert_ne!(bad, answer);
    let operator = device(DevicePreset::Standard);
    let (reply, _) = operator.raw_json_request(&bad, 1).await?;
    assert!(reply.get().contains("\"error\""), "{reply}");
    assert!(!reply.get().contains(VALUE), "{reply}");

    let (reply, _) = operator.raw_json_request(&answer, 1).await?;
    assert!(!reply.get().contains("\"error\""), "{reply}");
    // A phone does not ask, whatever grant it shows.
    let phone = rig.as_caller(Caller::Device(DeviceId::new_v7()));
    refused(
        phone.request_secret(turn.wants("API_KEY")).await,
        codes::FORBIDDEN,
    );
    Ok(())
}

/// A call that is waiting when the answer comes returns it.
#[tokio::test]
async fn a_waiting_call_returns_the_answer() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let turn = rig.turn(None).await?;
    let id = rig.pending(turn.wants("API_KEY")).await?;
    let mut agent = rig.as_caller(Caller::LEGACY_AGENT);
    agent.config.secret_hold = Duration::from_secs(30);
    let request = turn.again("API_KEY", &id);
    let waiting = tokio::spawn(async move { agent.request_secret(request).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!waiting.is_finished());
    rig.answer(&turn, &id, VALUE).await?;
    let told = waiting.await??;
    assert!(matches!(told, SecretRequestState::File { .. }), "{told:?}");
    Ok(())
}
