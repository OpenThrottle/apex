//! `chat.app.resolve` and `chat.app.callTool` in process (plan 01a2344c), against ot-chat's example
//! MCP App server, set up as a global MCP instance (plan c95247a4) as the chat's agent got it.

use std::path::{Path, PathBuf};

use anyhow::{Context, ensure};
use jsonrpsee::core::params::ObjectParams;
use jsonrpsee::{MethodsError, RpcModule};
use ot_api::domain::{
    ChatAccess, ChatId, ChatTurnId, CheckoutKind, McpAuth, McpTransport, NewChat, NewChatTurn,
    NewCheckout, NewRepository, default_allowed_tools,
};
use ot_api::{ChatAppResource, OtApiServer as _, codes};
use ot_service::{Config, Service};
use ot_store::NewMcpRow;
use serde_json::{Value, json};

/// ot-chat's example server, built on demand; cargo reports where it put the executable.
fn server_bin() -> anyhow::Result<PathBuf> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = std::process::Command::new(cargo)
        .args([
            "build",
            "-q",
            "-p",
            "ot-chat",
            "--example",
            "mcp_app_server",
        ])
        .args(["--message-format", "json"])
        .current_dir(&root)
        .output()?;
    ensure!(
        output.status.success(),
        "building the example server failed"
    );
    String::from_utf8(output.stdout)?
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find_map(|message| {
            let executable = message.get("executable")?.as_str()?;
            executable
                .ends_with("mcp_app_server")
                .then(|| PathBuf::from(executable))
        })
        .context("cargo did not report the example's executable")
}

fn params(value: Value) -> anyhow::Result<ObjectParams> {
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

struct Rig {
    _dir: tempfile::TempDir,
    _service: Service,
    module: RpcModule<Service>,
    chat: ChatId,
    turn: ChatTurnId,
}

impl Rig {
    /// A chat working in a folder whose `.mcp.json` names the example server `demo`, with one turn
    /// that called `mcp__demo__show_forecast` (`app`), `mcp__demo__plain_tool` (`plain`) and
    /// `Bash` (`bash`).
    async fn start() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let store = service.store();
        store
            .create_mcp_instance(
                NewMcpRow {
                    name: "demo".parse()?,
                    preset_key: None,
                    transport: McpTransport::Stdio {
                        command: server_bin()?.display().to_string(),
                        args: Vec::new(),
                        env: std::collections::BTreeMap::new(),
                    },
                    auth: McpAuth::Static,
                    allowed_tools: default_allowed_tools(),
                },
                true,
            )
            .await?;
        let repository = store
            .register_repository(NewRepository {
                id: None,
                name: "app".to_owned(),
                remote_url: None,
                default_branch: None,
            })
            .await?;
        let checkout = store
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
        let chat = store
            .create_chat(NewChat {
                id: None,
                title: "t".to_owned(),
                title_set_by_user: false,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: vec![checkout.id],
            })
            .await?;
        let turn = store
            .append_turn(NewChatTurn {
                chat_id: chat.id,
                prompt: "forecast".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: vec![checkout.id],
                enqueue: false,
            })
            .await?;
        for (kind, payload) in [
            (
                "toolCall",
                json!({"kind": "toolCall", "id": "app", "name": "mcp__demo__show_forecast", "input": {"city": "Oslo"}}),
            ),
            (
                "toolResult",
                json!({"kind": "toolResult", "id": "app", "output": "Sunny in Oslo", "isError": false}),
            ),
            (
                "toolCall",
                json!({"kind": "toolCall", "id": "plain", "name": "mcp__demo__plain_tool", "input": {}}),
            ),
            (
                "toolResult",
                json!({"kind": "toolResult", "id": "plain", "output": "Done; see ui://demo/hinted", "isError": false}),
            ),
            (
                "toolCall",
                json!({"kind": "toolCall", "id": "bash", "name": "Bash", "input": {"command": "ls"}}),
            ),
        ] {
            store
                .append_chat_event(chat.id, Some(turn.id), kind, &payload)
                .await?;
        }
        let module = service.clone().into_rpc();
        Ok(Self {
            _dir: dir,
            _service: service,
            module,
            chat: chat.id,
            turn: turn.id,
        })
    }

    async fn resolve(&self, call: &str) -> Result<Option<ChatAppResource>, MethodsError> {
        let mut object = ObjectParams::new();
        for (name, value) in [
            ("chatId", json!(self.chat)),
            ("turnId", json!(self.turn)),
            ("callId", json!(call)),
        ] {
            object.insert(name, value).map_err(MethodsError::Parse)?;
        }
        self.module.call("chat.app.resolve", object).await
    }
}

#[tokio::test]
async fn a_tool_calls_app_resolves_from_the_server_its_agent_used() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let app = rig
        .resolve("app")
        .await?
        .context("show_forecast has an app")?;
    assert_eq!(app.uri, "ui://demo/forecast");
    assert!(app.html.contains("Forecast app"));
    assert_eq!(app.read_only_tools, ["get_forecast"]);
    // A result that names a ui:// resource shows that app.
    let hinted = rig
        .resolve("plain")
        .await?
        .context("plain_tool's result names an app")?;
    assert_eq!(hinted.uri, "ui://demo/hinted");
    // A built-in tool, an unknown call and another chat's turn are not found.
    for call in ["bash", "nope"] {
        let err = rig.resolve(call).await.err();
        assert_eq!(err.and_then(code_of), Some(codes::NOT_FOUND), "{call}");
    }
    Ok(())
}

#[tokio::test]
async fn an_app_calls_tools_on_its_own_server() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let result: Value = rig
        .module
        .call(
            "chat.app.callTool",
            params(
                json!({"chatId": rig.chat, "turnId": rig.turn, "callId": "app",
                "tool": "set_alarm", "arguments": {"at": "07:00"}}),
            )?,
        )
        .await?;
    assert_eq!(
        result.pointer("/content/0/text"),
        Some(&json!("Alarm set for 07:00"))
    );
    // A server error is the typed conflict, with the server's words.
    let err = rig
        .module
        .call::<_, Value>(
            "chat.app.callTool",
            params(
                json!({"chatId": rig.chat, "turnId": rig.turn, "callId": "app",
                "tool": "nope"}),
            )?,
        )
        .await
        .err();
    assert_eq!(err.and_then(code_of), Some(codes::APP_UNAVAILABLE));
    Ok(())
}
