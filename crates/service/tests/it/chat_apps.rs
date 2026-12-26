//! `chat.app.resolve` and `chat.app.callTool` in process (plans 01a2344c and d8f58049), against
//! ot-chat's example MCP App server, set up as a global MCP instance (plan c95247a4) as the chat's
//! agent got it: over stdio, and over streamable HTTP with a secret bearer header.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, ensure};
use jsonrpsee::core::params::ObjectParams;
use jsonrpsee::{MethodsError, RpcModule};
use ot_api::domain::{
    ChatAccess, ChatId, ChatTurnId, CheckoutKind, McpAuth, McpTransport, McpValue, NewChat,
    NewChatTurn, NewCheckout, NewRepository, default_allowed_tools,
};
use ot_api::{ChatAppResolution, ChatAppResource, OtApiServer as _, codes};
use ot_service::{Config, MemorySecretStore, SecretStore, Service};
use ot_store::NewMcpRow;
use serde_json::{Value, json};

/// ot-chat's example server, a bin the workspace's test build makes beside this test's own build:
/// `<target>/<profile>/mcp_app_server`, found as `tests/support/bins.rs` finds the target folder.
/// Never built here: a `cargo build -p ot-chat` from a test resolves features for ot-chat alone,
/// recompiles what the workspace build already made, and queues on cargo's build lock.
fn server_bin() -> anyhow::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let profile = exe
        .ancestors()
        .find(|dir| {
            dir.parent()
                .is_some_and(|target| target.join("CACHEDIR.TAG").is_file())
        })
        .with_context(|| format!("{} is not under a cargo target folder", exe.display()))?;
    let bin = profile.join(format!("mcp_app_server{}", std::env::consts::EXE_SUFFIX));
    ensure!(
        bin.is_file(),
        "no {}: run the workspace's tests (`cargo nextest run --workspace`), which build it",
        bin.display()
    );
    Ok(bin)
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

/// The token the HTTP server requires, saved as the instance's `Authorization` secret.
const TOKEN: &str = "demo-token";

/// How the rig serves the example.
#[derive(Clone, Copy)]
enum Serve {
    Stdio,
    /// Over HTTP, requiring `Bearer TOKEN`; the instance's saved secret is `saved`.
    Http {
        saved: &'static str,
    },
}

/// The example served over HTTP on a free port, stopped when dropped.
async fn http_server() -> anyhow::Result<(tokio::process::Child, String)> {
    use tokio::io::AsyncBufReadExt as _;
    let mut child = tokio::process::Command::new(server_bin()?)
        .args(["--http", "127.0.0.1:0", "--require-header"])
        .arg(format!("Authorization: Bearer {TOKEN}"))
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let stdout = child.stdout.take().context("no stdout")?;
    let url = tokio::io::BufReader::new(stdout)
        .lines()
        .next_line()
        .await?
        .context("the server printed no URL")?;
    Ok((child, url))
}

struct Rig {
    _dir: tempfile::TempDir,
    _server: Option<tokio::process::Child>,
    _service: Service,
    module: RpcModule<Service>,
    chat: ChatId,
    turn: ChatTurnId,
}

impl Rig {
    /// A chat working in a folder whose `.mcp.json` names the example server `demo`, with one turn
    /// that called `mcp__demo__show_forecast` (`app`), `mcp__demo__plain_tool` (`plain`), `Bash`
    /// (`bash`), and `mcp__browser__read_text`, whose server is not in the chat's set, on a page
    /// without (`page`) and with (`uipage`) a `ui://` URI in its text.
    async fn start() -> anyhow::Result<Self> {
        Self::serving(Serve::Stdio).await
    }

    async fn serving(serve: Serve) -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            secrets: Some(Arc::new(MemorySecretStore::new()) as Arc<dyn SecretStore>),
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let module = service.clone().into_rpc();
        let store = service.store();
        let (server, transport) = match serve {
            Serve::Stdio => (
                None,
                McpTransport::Stdio {
                    command: server_bin()?.display().to_string(),
                    args: Vec::new(),
                    env: std::collections::BTreeMap::new(),
                },
            ),
            Serve::Http { .. } => {
                let (child, url) = http_server().await?;
                let headers = std::collections::BTreeMap::from([(
                    "Authorization".to_owned(),
                    McpValue::Secret {
                        prefix: Some("Bearer ".to_owned()),
                        hint: None,
                    },
                )]);
                (Some(child), McpTransport::Http { url, headers })
            }
        };
        store
            .create_mcp_instance(
                NewMcpRow {
                    name: "demo".parse()?,
                    preset_key: None,
                    transport,
                    auth: McpAuth::Static,
                    allowed_tools: default_allowed_tools(),
                },
                true,
                None,
            )
            .await?;
        if let Serve::Http { saved } = serve {
            module
                .call::<_, Value>(
                    "mcp.setSecret",
                    params(json!({"instance": "demo",
                        "field": {"kind": "header", "name": "Authorization"}, "value": saved}))?,
                )
                .await?;
        }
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
                subject: None,
                attachments: Vec::new(),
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
            (
                "toolCall",
                json!({"kind": "toolCall", "id": "page", "name": "mcp__browser__read_text", "input": {}}),
            ),
            (
                "toolResult",
                json!({"kind": "toolResult", "id": "page", "output": "Example Domain", "isError": false}),
            ),
            (
                "toolCall",
                json!({"kind": "toolCall", "id": "uipage", "name": "mcp__browser__read_text", "input": {}}),
            ),
            (
                "toolResult",
                json!({"kind": "toolResult", "id": "uipage", "output": "Docs: see ui://some/page", "isError": false}),
            ),
        ] {
            store
                .append_chat_event(chat.id, Some(turn.id), kind, &payload)
                .await?;
        }
        Ok(Self {
            _dir: dir,
            _server: server,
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
async fn many_calls_resolve_in_one_ask_each_failing_alone() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let calls: Vec<Value> = ["app", "bash", "plain", "nope"]
        .iter()
        .map(|call| json!({"turnId": rig.turn, "callId": call}))
        .collect();
    let answers: Vec<ChatAppResolution> = rig
        .module
        .call(
            "chat.app.resolveMany",
            params(json!({"chatId": rig.chat, "calls": calls}))?,
        )
        .await?;
    let shown: Vec<(&str, Option<&str>, bool)> = answers
        .iter()
        .map(|a| {
            (
                a.call_id.as_str(),
                a.app.as_ref().map(|app| app.uri.as_str()),
                a.error.is_some(),
            )
        })
        .collect();
    // In the order asked; the built-in tool and the unknown call fail alone.
    assert_eq!(
        shown,
        [
            ("app", Some("ui://demo/forecast"), false),
            ("bash", None, true),
            ("plain", Some("ui://demo/hinted"), false),
            ("nope", None, true),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_call_of_an_unknown_server_has_no_app() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    // A `ui://` URI in the result's text is no evidence of an app: it may be a page's words.
    for call in ["page", "uipage"] {
        assert!(rig.resolve(call).await?.is_none(), "{call}");
    }
    let calls: Vec<Value> = ["page", "app", "uipage"]
        .iter()
        .map(|call| json!({"turnId": rig.turn, "callId": call}))
        .collect();
    let answers: Vec<ChatAppResolution> = rig
        .module
        .call(
            "chat.app.resolveMany",
            params(json!({"chatId": rig.chat, "calls": calls}))?,
        )
        .await?;
    let shown: Vec<(&str, Option<&str>, Option<&str>)> = answers
        .iter()
        .map(|a| {
            (
                a.call_id.as_str(),
                a.app.as_ref().map(|app| app.uri.as_str()),
                a.error.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            ("page", None, None),
            ("app", Some("ui://demo/forecast"), None),
            ("uipage", None, None),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn calling_a_tool_on_an_unknown_server_fails_and_names_it() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let answer = rig
        .module
        .call::<_, Value>(
            "chat.app.callTool",
            params(
                json!({"chatId": rig.chat, "turnId": rig.turn, "callId": "page",
                "tool": "read_text"}),
            )?,
        )
        .await;
    let Err(MethodsError::JsonRpc(err)) = answer else {
        anyhow::bail!("a call to an unknown server is an error");
    };
    assert_eq!(err.code(), codes::APP_UNAVAILABLE);
    assert!(
        err.message().contains("no MCP server named browser"),
        "{err:?}"
    );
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

#[tokio::test]
async fn an_http_servers_app_resolves_and_takes_calls() -> anyhow::Result<()> {
    let rig = Rig::serving(Serve::Http { saved: TOKEN }).await?;
    let app = rig
        .resolve("app")
        .await?
        .context("show_forecast has an app")?;
    assert_eq!(app.uri, "ui://demo/forecast");
    assert_eq!(app.read_only_tools, ["get_forecast"]);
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
    Ok(())
}

#[tokio::test]
async fn a_stale_token_asks_to_sign_in_again() -> anyhow::Result<()> {
    let rig = Rig::serving(Serve::Http { saved: "stale" }).await?;
    let Err(MethodsError::JsonRpc(err)) = rig.resolve("app").await else {
        anyhow::bail!("a refused token is an error");
    };
    assert_eq!(err.code(), codes::APP_UNAVAILABLE);
    assert!(err.message().contains("sign in to it again"), "{err:?}");
    assert!(!err.message().contains("stale"), "no secret in the message");
    Ok(())
}
