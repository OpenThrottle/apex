//! A minimal MCP client. The daemon only needs a handful of requests (initialize, `tools/list`,
//! `resources/read`, `tools/call`), and passes results through as JSON, so values stay untyped.
//!
//! [`Connection`] is the JSON-RPC session: ids, the initialize handshake, and what to do with each
//! message the server sends. A transport only moves messages: [`stdio`] for a child process,
//! [`http`] for a remote server.

mod http;
mod stdio;

use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use self::http::Http;
use self::stdio::Stdio;
use super::AppError;
use super::ServerSpec;

/// The protocol version the daemon asks for.
const PROTOCOL_VERSION: &str = "2025-06-18";

/// The MCP Apps extension's id and the resource type it renders.
pub(crate) const UI_EXTENSION: &str = "io.modelcontextprotocol/ui";
pub(crate) const APP_MIME_TYPE: &str = "text/html;profile=mcp-app";

/// How messages reach one server.
enum Transport {
    Stdio(Box<Stdio>),
    Http(Box<Http>),
}

impl Transport {
    async fn send(&mut self, message: &Value) -> Result<(), AppError> {
        match self {
            Self::Stdio(stdio) => stdio.send(message).await,
            Self::Http(http) => http.send(message).await,
        }
    }

    async fn next_message(&mut self) -> Result<Value, AppError> {
        match self {
            Self::Stdio(stdio) => stdio.next_message().await,
            Self::Http(http) => http.next_message().await,
        }
    }

    async fn close(self) {
        match self {
            Self::Stdio(stdio) => stdio.close().await,
            Self::Http(http) => http.close().await,
        }
    }
}

/// What one message from the server means for the request waiting on `id`.
#[derive(Debug, PartialEq)]
enum Incoming {
    /// A request of the server's: send this reply and keep waiting.
    Reply(Value),
    /// A notification, or the answer to another request: keep waiting.
    Skip,
    /// The answer.
    Done(Result<Value, String>),
}

fn incoming(message: &Value, id: u64) -> Incoming {
    if let Some(method) = message.get("method") {
        let Some(request_id) = message.get("id") else {
            return Incoming::Skip;
        };
        return Incoming::Reply(if method == "ping" {
            json!({"jsonrpc": "2.0", "id": request_id, "result": {}})
        } else {
            json!({"jsonrpc": "2.0", "id": request_id,
                "error": {"code": -32601, "message": "not supported by OpenThrottle"}})
        });
    }
    if message.get("id").and_then(Value::as_u64) != Some(id) {
        return Incoming::Skip;
    }
    if let Some(error) = message.get("error") {
        let text = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("the server refused the request");
        return Incoming::Done(Err(text.to_owned()));
    }
    Incoming::Done(Ok(message.get("result").cloned().unwrap_or(Value::Null)))
}

/// One started server, initialized.
pub(crate) struct Connection {
    transport: Transport,
    next_id: u64,
    timeout: Duration,
}

impl Connection {
    /// Start the server `spec` describes in `cwd` and initialize it, within `timeout`. A remote
    /// server is reached with `http`.
    pub(crate) async fn start(
        spec: &ServerSpec,
        cwd: &Path,
        http: Option<&reqwest::Client>,
        timeout: Duration,
    ) -> Result<Self, AppError> {
        let transport = match spec {
            ServerSpec::Stdio { command, args, env } => {
                Transport::Stdio(Box::new(Stdio::start(command, args, env, cwd)?))
            }
            ServerSpec::Http { url, headers } => {
                let client = http.ok_or_else(|| {
                    AppError::Start("the daemon could not set up its HTTPS client".to_owned())
                })?;
                Transport::Http(Box::new(Http::new(client.clone(), url, headers)?))
            }
        };
        let mut connection = Self {
            transport,
            next_id: 1,
            timeout,
        };
        let initialized = connection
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
        if let Transport::Http(http) = &mut connection.transport {
            http.initialized(
                initialized
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or(PROTOCOL_VERSION),
            );
        }
        connection
            .transport
            .send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await?;
        Ok(connection)
    }

    /// Send `method` and wait for its result. Requests the server makes meanwhile are answered
    /// (`ping`) or refused, and its notifications are skipped.
    pub(crate) async fn request(&mut self, method: &str, params: Value) -> Result<Value, AppError> {
        let id = self.next_id;
        self.next_id += 1;
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        tokio::time::timeout(self.timeout, self.exchange(&message, id))
            .await
            .map_err(|_| AppError::Timeout)?
    }

    async fn exchange(&mut self, message: &Value, id: u64) -> Result<Value, AppError> {
        self.transport.send(message).await?;
        loop {
            let message = self.transport.next_message().await?;
            match incoming(&message, id) {
                Incoming::Reply(reply) => self.transport.send(&reply).await?,
                Incoming::Skip => {}
                Incoming::Done(result) => return result.map_err(AppError::Server),
            }
        }
    }

    /// Close the server.
    pub(crate) async fn close(self) {
        self.transport.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_message_is_answered_skipped_or_taken() {
        assert_eq!(
            incoming(&json!({"jsonrpc": "2.0", "id": 9, "method": "ping"}), 1),
            Incoming::Reply(json!({"jsonrpc": "2.0", "id": 9, "result": {}}))
        );
        assert!(matches!(
            incoming(&json!({"jsonrpc": "2.0", "id": "s1", "method": "sampling/createMessage"}), 1),
            Incoming::Reply(reply) if reply["error"]["code"] == -32601 && reply["id"] == "s1"
        ));
        assert_eq!(
            incoming(
                &json!({"jsonrpc": "2.0", "method": "notifications/progress"}),
                1
            ),
            Incoming::Skip
        );
        assert_eq!(
            incoming(&json!({"jsonrpc": "2.0", "id": 2, "result": {}}), 1),
            Incoming::Skip
        );
        assert_eq!(
            incoming(&json!({"jsonrpc": "2.0", "id": 1, "result": {"a": 1}}), 1),
            Incoming::Done(Ok(json!({"a": 1})))
        );
        assert_eq!(
            incoming(
                &json!({"jsonrpc": "2.0", "id": 1, "error": {"message": "no"}}),
                1
            ),
            Incoming::Done(Err("no".to_owned()))
        );
    }
}
