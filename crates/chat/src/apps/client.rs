//! A minimal MCP client over a child's stdio: newline-delimited JSON-RPC 2.0, as the stdio
//! transport specifies. The daemon only needs a handful of requests (initialize, `tools/list`,
//! `resources/read`, `tools/call`), and passes results through as JSON, so values stay untyped.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use super::AppError;
use super::ServerSpec;

/// The protocol version the daemon asks for.
const PROTOCOL_VERSION: &str = "2025-06-18";

/// The MCP Apps extension's id and the resource type it renders.
pub(crate) const UI_EXTENSION: &str = "io.modelcontextprotocol/ui";
pub(crate) const APP_MIME_TYPE: &str = "text/html;profile=mcp-app";

/// One started server, initialized.
pub(crate) struct Connection {
    child: Child,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    next_id: u64,
    timeout: Duration,
}

impl Connection {
    /// Start the server `spec` describes in `cwd` and initialize it, within `timeout`.
    pub(crate) async fn start(
        spec: &ServerSpec,
        cwd: &Path,
        timeout: Duration,
    ) -> Result<Self, AppError> {
        let ServerSpec::Stdio { command, args, env } = spec else {
            return Err(AppError::Remote);
        };
        let mut child = Command::new(command)
            .args(args)
            .envs(env.iter().map(|(key, value)| (key, value.expose())))
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|err| AppError::Start(format!("{command}: {err}")))?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(AppError::Start(format!("{command}: no stdio")));
        };
        let mut connection = Self {
            child,
            stdin,
            lines: BufReader::new(stdout).lines(),
            next_id: 1,
            timeout,
        };
        connection
            .request(
                "initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {
                        "extensions": { UI_EXTENSION: { "mimeTypes": [APP_MIME_TYPE] } },
                    },
                    "clientInfo": { "name": "OpenThrottle", "version": env!("CARGO_PKG_VERSION") },
                }),
            )
            .await?;
        connection
            .send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await?;
        Ok(connection)
    }

    /// Send `method` and wait for its result. Requests the server makes meanwhile are answered
    /// (`ping`) or refused, and its notifications are skipped.
    pub(crate) async fn request(&mut self, method: &str, params: Value) -> Result<Value, AppError> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await?;
        tokio::time::timeout(self.timeout, self.response(id))
            .await
            .map_err(|_| AppError::Timeout)?
    }

    async fn response(&mut self, id: u64) -> Result<Value, AppError> {
        loop {
            let line = self
                .lines
                .next_line()
                .await
                .map_err(|err| AppError::Protocol(err.to_string()))?
                .ok_or_else(|| AppError::Protocol("the server exited".to_owned()))?;
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                // A server that logs to stdout: not a message.
                continue;
            };
            if message.get("method").is_some() {
                if let Some(request_id) = message.get("id") {
                    let reply = if message["method"] == "ping" {
                        json!({"jsonrpc": "2.0", "id": request_id, "result": {}})
                    } else {
                        json!({"jsonrpc": "2.0", "id": request_id,
                            "error": {"code": -32601, "message": "not supported by OpenThrottle"}})
                    };
                    self.send(&reply).await?;
                }
                continue;
            }
            if message.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = message.get("error") {
                let text = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("the server refused the request");
                return Err(AppError::Server(text.to_owned()));
            }
            return Ok(message.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    async fn send(&mut self, message: &Value) -> Result<(), AppError> {
        let mut line = message.to_string();
        line.push('\n');
        self.stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|err| AppError::Protocol(err.to_string()))?;
        self.stdin
            .flush()
            .await
            .map_err(|err| AppError::Protocol(err.to_string()))
    }

    /// Close the server: end its input, then stop it if it has not exited.
    pub(crate) async fn close(mut self) {
        drop(self.stdin);
        if tokio::time::timeout(Duration::from_millis(500), self.child.wait())
            .await
            .is_err()
        {
            let _ = self.child.kill().await;
        }
    }
}
