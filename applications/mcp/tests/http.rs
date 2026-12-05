//! `ot-mcp --http` (OT plan 01a23a7f), against a real `otd`: a request without a token is told
//! where to sign in, a token reaches exactly its client's tier, and a revoked token is refused.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use ot_client::domain::{AgentClientKind, AgentTier};
use ot_client::{NewAgentClient, OtApiClient};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

#[path = "../../../tests/support/bins.rs"]
mod bins;

/// `otd` with its sign-in server on an ephemeral port, and `ot-mcp --http` beside it.
struct Running {
    _otd: Child,
    _mcp: Child,
    socket: PathBuf,
    issuer: String,
    url: String,
}

async fn first_line(
    lines: &mut (impl AsyncBufReadExt + Unpin),
    prefix: &str,
) -> anyhow::Result<String> {
    let mut lines = lines.lines();
    tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(line) = lines.next_line().await? {
            if line.starts_with(prefix) {
                return Ok(line);
            }
        }
        bail!("exited before printing {prefix:?}")
    })
    .await
    .context("timed out")?
}

fn field(line: &str, name: &str) -> anyhow::Result<String> {
    line.split_whitespace()
        .find_map(|kv| kv.strip_prefix(name))
        .map(str::to_owned)
        .with_context(|| format!("no {name} in {line}"))
}

async fn start(dir: &Path) -> anyhow::Result<Running> {
    let socket = dir.join("otd.sock");
    let mut otd = Command::new(bins::otd()?)
        .arg("--db")
        .arg(dir.join("otd.db"))
        .arg("--socket")
        .arg(&socket)
        .args(["--sign-in", "127.0.0.1:0"])
        .arg("--model-dir")
        .arg(dir.join("no-model"))
        .args(["--secrets", "memory"])
        .env("RUST_LOG", "warn")
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("spawning otd")?;
    let mut stdout = BufReader::new(otd.stdout.take().context("no stdout")?);
    let ready = first_line(&mut stdout, "otd ready").await?;
    let issuer = format!("http://{}", field(&ready, "signin=")?);

    let mut mcp = Command::new(env!("CARGO_BIN_EXE_ot-mcp"))
        .arg("--socket")
        .arg(&socket)
        .args(["--http", "127.0.0.1:0"])
        .env("RUST_LOG", "warn")
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("spawning ot-mcp")?;
    let mut stderr = BufReader::new(mcp.stderr.take().context("no stderr")?);
    let ready = first_line(&mut stderr, "ot-mcp http ready").await?;
    let url = field(&ready, "url=")?;
    Ok(Running {
        _otd: otd,
        _mcp: mcp,
        socket,
        issuer,
        url,
    })
}

fn http() -> anyhow::Result<reqwest::Client> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    Ok(reqwest::Client::builder().build()?)
}

/// The JSON-RPC message in a Streamable HTTP response, whether it came as JSON or as SSE.
async fn message(response: reqwest::Response) -> anyhow::Result<Value> {
    let is_sse = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/event-stream"));
    let text = response.text().await?;
    if !is_sse {
        return Ok(serde_json::from_str(&text)?);
    }
    text.lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(str::trim)
        .filter(|data| !data.is_empty())
        .find_map(|data| {
            serde_json::from_str::<Value>(data)
                .ok()
                .filter(|v| v.get("id").is_some())
        })
        .context("no JSON-RPC message in the event stream")
}

/// An MCP session over HTTP with `token`: initialize, then the initialized notification.
struct Session<'a> {
    http: &'a reqwest::Client,
    url: &'a str,
    token: &'a str,
    id: Option<String>,
    next: u64,
}

impl<'a> Session<'a> {
    async fn open(http: &'a reqwest::Client, url: &'a str, token: &'a str) -> anyhow::Result<Self> {
        let mut session = Self {
            http,
            url,
            token,
            id: None,
            next: 1,
        };
        let response = session
            .post(&json!({
                "jsonrpc": "2.0", "id": 0, "method": "initialize",
                "params": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": { "name": "test", "version": "0" }
                }
            }))
            .await?;
        ensure!(
            response.status() == 200,
            "initialize: {}",
            response.status()
        );
        session.id = response
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        message(response).await?;
        session
            .post(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await?;
        Ok(session)
    }

    async fn post(&self, body: &Value) -> anyhow::Result<reqwest::Response> {
        let mut request = self
            .http
            .post(self.url)
            .bearer_auth(self.token)
            .header("accept", "application/json, text/event-stream")
            .json(body);
        if let Some(id) = &self.id {
            request = request.header("mcp-session-id", id);
        }
        Ok(request.send().await?)
    }

    /// Call `tool`; returns the HTTP status and, on 200, the JSON-RPC result.
    async fn call(&mut self, tool: &str, arguments: Value) -> anyhow::Result<(u16, Option<Value>)> {
        let id = self.next;
        self.next += 1;
        let response = self
            .post(&json!({
                "jsonrpc": "2.0", "id": id, "method": "tools/call",
                "params": { "name": tool, "arguments": arguments }
            }))
            .await?;
        let status = response.status().as_u16();
        if status != 200 {
            return Ok((status, None));
        }
        Ok((status, Some(message(response).await?)))
    }
}

fn is_tool_error(result: &Value) -> bool {
    result["result"]["isError"] == json!(true) || result.get("error").is_some()
}

#[tokio::test]
async fn http_clients_are_sent_to_sign_in_and_held_to_their_tier() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let running = start(dir.path()).await?;
    let http = http()?;

    // No token: a 401 naming the protected-resource metadata, which names otd's sign-in server.
    let refused = http
        .post(&running.url)
        .header("accept", "application/json, text/event-stream")
        .json(&json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {} }))
        .send()
        .await?;
    ensure!(refused.status() == 401, "no token: {}", refused.status());
    let challenge = refused
        .headers()
        .get("www-authenticate")
        .context("no WWW-Authenticate")?
        .to_str()?
        .to_owned();
    let metadata_url = challenge
        .split("resource_metadata=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .context("no resource_metadata")?;
    let metadata: Value = http.get(metadata_url).send().await?.json().await?;
    assert_eq!(metadata["resource"], running.url);
    assert_eq!(metadata["authorization_servers"], json!([running.issuer]));

    // A read-only token reads but cannot write.
    let local = ot_client::connect_unix(&running.socket).await?;
    let read = local
        .agent_client_issue(NewAgentClient {
            name: "Cursor".to_owned(),
            kind: AgentClientKind::Http,
            tier: AgentTier::ReadOnly,
        })
        .await?;
    let mut session = Session::open(&http, &running.url, &read.token).await?;
    let (status, listed) = session
        .call("list_plans_by_status", json!({ "statuses": [] }))
        .await?;
    assert_eq!(status, 200);
    let listed = listed.context("no result")?;
    assert!(!is_tool_error(&listed), "{listed}");
    let (_, created) = session
        .call(
            "create_plan",
            json!({ "title": "nope", "category": "feature", "author": "tester" }),
        )
        .await?;
    let created = created.context("no result")?;
    assert!(
        is_tool_error(&created),
        "a read-only token created a plan: {created}"
    );

    // A launch token writes.
    let launch = local
        .agent_client_issue(NewAgentClient {
            name: "VS Code".to_owned(),
            kind: AgentClientKind::Http,
            tier: AgentTier::Launch,
        })
        .await?;
    let mut writer = Session::open(&http, &running.url, &launch.token).await?;
    let (_, created) = writer
        .call(
            "create_plan",
            json!({ "title": "from HTTP", "category": "feature", "author": "tester" }),
        )
        .await?;
    let created = created.context("no result")?;
    assert!(!is_tool_error(&created), "{created}");

    // Revoked: the next request is a 401 again.
    local.agent_client_revoke(launch.client.id).await?;
    let mut status = 0;
    for _ in 0..50 {
        status = writer
            .call("list_plans_by_status", json!({ "statuses": [] }))
            .await?
            .0;
        if status == 401 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(status, 401, "a revoked token still reached otd");
    Ok(())
}
