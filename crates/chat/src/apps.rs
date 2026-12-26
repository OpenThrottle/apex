//! MCP Apps (plan 01a2344c): the daemon's side of rendering an MCP server's UI in a chat.
//!
//! The agent CLI is the MCP host while a turn runs, so the daemon is a second client of the same
//! server: it starts the server exactly as the turn gave it to the agent (the chat's resolved MCP
//! set, plan c95247a4: [`server_spec`]), finds the UI resource a tool
//! declares (`_meta.ui.resourceUri`, the MCP Apps extension) or a result names (`ui://…`), reads
//! it, and forwards the app's own tool calls. Each request starts the server, makes its calls and
//! stops it again: nothing is kept running between them. A server's tool list is remembered for
//! [`TOOLS_TTL`], so showing a history full of tools without apps starts each server once.
//!
//! A stdio server is started as a child process; a remote server is reached over streamable HTTP
//! with the instance's headers (an OAuth sign-in's bearer token among them), and its session is
//! ended when the request is done.
//!
//! The chat's resolved set can lack a server the agent had: one the runner adds for a turn (the
//! browser), one from the agent CLI's own configuration, or one since removed or turned off. That
//! is [`AppError::UnknownServer`]. Resolving an app then answers "no app", whatever `ui://` URI
//! the result names, since the user never asked for the lookup and there is no server to ask. An
//! app's own tool call still fails with it, since there the user needs the reason.

mod client;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use ot_agents::SecretValue;
use ot_agents::mcp::PreparedMcp;
use ot_api::ChatAppResource;
use ot_api::domain::{McpResolvedTransport, McpResolvedValue};
use serde_json::{Map, Value, json};

use self::client::{APP_MIME_TYPE, Connection};

/// Why an app could not be shown or a call could not be made.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// The chat's set has no such server: no app when resolving, an error when calling a tool.
    #[error("no MCP server named {0} is on for this chat")]
    UnknownServer(String),
    /// The server is on but was left out of the chat's set; the message is the run's warning.
    #[error("{0}")]
    Skipped(String),
    /// The server refused the instance's credentials (401 or 403).
    #[error("the MCP server did not accept its credentials, so sign in to it again")]
    Unauthorized,
    /// A remote server forgot the session mid-request (404).
    #[error("the MCP server ended its session, so try again")]
    Expired,
    #[error("the MCP server did not start: {0}")]
    Start(String),
    /// A remote server did not answer, or answered initialize with an error status.
    #[error("the MCP server could not be reached: {0}")]
    Unreachable(String),
    #[error("the MCP server broke off: {0}")]
    Protocol(String),
    #[error("the MCP server answered with an error: {0}")]
    Server(String),
    #[error("the MCP server did not answer in time")]
    Timeout,
    #[error("the app's resource is not HTML")]
    NotHtml,
    #[error("{0} is not a ui:// resource")]
    NotUi(String),
}

/// The largest app resource the daemon passes on, in bytes.
pub const APP_HTML_MAX_BYTES: usize = 4 * 1024 * 1024;

/// How long a server's tool list is trusted before it is read again.
pub const TOOLS_TTL: Duration = Duration::from_secs(5 * 60);

/// Tool lists by (working directory, server), with when each was read.
type ToolLists = HashMap<(PathBuf, String), (Instant, Arc<Vec<Value>>)>;

/// How to start one MCP server, secrets in hand. `Debug` shows no secret: every env and header
/// value is a [`SecretValue`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerSpec {
    /// A child process speaking JSON-RPC on stdin and stdout.
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, SecretValue>,
    },
    /// A remote server, reached over streamable HTTP with `headers` on every request. An OAuth
    /// sign-in's bearer token is one of them (`Authorization`).
    Http {
        url: String,
        headers: BTreeMap<String, SecretValue>,
    },
}

/// The server named `name` in `prepared` (a chat turn's MCP set, as the runner prepares it), with
/// its secrets filled in from the prepared environment.
pub fn server_spec(prepared: &PreparedMcp, name: &str) -> Result<ServerSpec, AppError> {
    if let Some(skipped) = prepared
        .resolution
        .skipped
        .iter()
        .find(|skipped| skipped.name.as_str() == name)
    {
        return Err(AppError::Skipped(skipped.warning()));
    }
    let spec = prepared
        .resolution
        .included
        .iter()
        .find(|spec| spec.name.as_str() == name)
        .ok_or_else(|| AppError::UnknownServer(name.to_owned()))?;
    let value = |value: &McpResolvedValue| match value {
        McpResolvedValue::Plain { value } => Some(SecretValue::new(prepared.expand(value))),
        McpResolvedValue::Secret { var, prefix, .. } => prepared
            .env
            .iter()
            .find(|(name, _)| name == var)
            .map(|(_, secret)| {
                SecretValue::new(format!(
                    "{}{}",
                    prefix.as_deref().unwrap_or_default(),
                    secret.expose()
                ))
            }),
    };
    // A secret missing from the prepared environment is left out, as the runner leaves it out.
    let values = |values: &BTreeMap<String, McpResolvedValue>| {
        values
            .iter()
            .filter_map(|(key, v)| Some((key.clone(), value(v)?)))
            .collect()
    };
    match &spec.transport {
        // `${VAR}`s the run settled are filled in, as the agent's CLI would fill them in.
        McpResolvedTransport::Stdio { command, args, env } => Ok(ServerSpec::Stdio {
            command: prepared.expand(command),
            args: args.iter().map(|arg| prepared.expand(arg)).collect(),
            env: values(env),
        }),
        McpResolvedTransport::Http { url, headers } => Ok(ServerSpec::Http {
            url: prepared.expand(url),
            headers: values(headers),
        }),
    }
}

/// Starts MCP servers to read their apps and forward their calls.
#[derive(Clone, Debug)]
pub struct McpApps {
    /// Reaches remote (HTTP) servers; `None` when the daemon could not set up TLS.
    http: Option<reqwest::Client>,
    timeout: Duration,
    tools: Arc<Mutex<ToolLists>>,
}

impl McpApps {
    /// Remote servers are reached with `http` (the daemon's HTTPS client), and each request gives
    /// up after `timeout`.
    #[must_use]
    pub fn new(http: reqwest::Client, timeout: Duration) -> Self {
        Self {
            http: Some(http),
            timeout,
            tools: Arc::default(),
        }
    }

    /// Stdio servers only: for a daemon whose HTTPS client could not be set up.
    #[must_use]
    pub fn without_http(timeout: Duration) -> Self {
        Self {
            http: None,
            timeout,
            tools: Arc::default(),
        }
    }

    fn cached_tools(&self, cwd: &Path, server: &str) -> Option<Arc<Vec<Value>>> {
        let tools = self.tools.lock().ok()?;
        let (at, list) = tools.get(&(cwd.to_path_buf(), server.to_owned()))?;
        (at.elapsed() < TOOLS_TTL).then(|| Arc::clone(list))
    }

    fn remember_tools(&self, cwd: &Path, server: &str, list: Arc<Vec<Value>>) {
        if let Ok(mut tools) = self.tools.lock() {
            tools.retain(|_, (at, _)| at.elapsed() < TOOLS_TTL);
            tools.insert(
                (cwd.to_path_buf(), server.to_owned()),
                (Instant::now(), list),
            );
        }
    }

    /// The app `tool` of the server `server` (named `name`, started by `spec`) shows, for an agent
    /// working in `cwd`: the resource the tool declares, else `hint` (a `ui://` URI its result
    /// named). `None` when the tool has no app.
    pub async fn resolve(
        &self,
        spec: &ServerSpec,
        cwd: &Path,
        server: &str,
        tool: &str,
        hint: Option<&str>,
    ) -> Result<Option<ChatAppResource>, AppError> {
        // A tool the server recently said has no app, with no hint, needs no server.
        if hint.is_none()
            && let Some(tools) = self.cached_tools(cwd, server)
            && declared_uri(&tools, tool).is_none()
        {
            return Ok(None);
        }
        let mut connection = Connection::start(spec, cwd, self.http.as_ref(), self.timeout).await?;
        let result = async {
            let tools = Arc::new(list_tools(&mut connection).await?);
            self.remember_tools(cwd, server, Arc::clone(&tools));
            resolve_on(&mut connection, &tools, server, tool, hint).await
        }
        .await;
        connection.close().await;
        result
    }

    /// Call `tool` on the server `spec` starts, with `arguments`, for an app, for an agent
    /// working in `cwd`. The result is the server's `CallToolResult`, as JSON.
    pub async fn call_tool(
        &self,
        spec: &ServerSpec,
        cwd: &Path,
        tool: &str,
        arguments: Map<String, Value>,
    ) -> Result<Value, AppError> {
        let mut connection = Connection::start(spec, cwd, self.http.as_ref(), self.timeout).await?;
        let result = connection
            .request("tools/call", json!({"name": tool, "arguments": arguments}))
            .await;
        connection.close().await;
        result
    }
}

/// The UI resource `tool` declares in a server's tool list.
fn declared_uri(tools: &[Value], tool: &str) -> Option<String> {
    tools
        .iter()
        .find(|t| t.get("name").and_then(Value::as_str) == Some(tool))
        .and_then(resource_uri)
}

async fn resolve_on(
    connection: &mut Connection,
    tools: &[Value],
    server: &str,
    tool: &str,
    hint: Option<&str>,
) -> Result<Option<ChatAppResource>, AppError> {
    let Some(uri) = declared_uri(tools, tool).or_else(|| hint.map(str::to_owned)) else {
        return Ok(None);
    };
    if !uri.starts_with("ui://") {
        return Err(AppError::NotUi(uri));
    }
    let read = connection
        .request("resources/read", json!({ "uri": uri }))
        .await?;
    let contents = read
        .get("contents")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let content = contents
        .iter()
        .find(|c| c.get("uri").and_then(Value::as_str) == Some(uri.as_str()))
        .or_else(|| contents.first())
        .ok_or(AppError::NotHtml)?;
    let mime = content
        .get("mimeType")
        .and_then(Value::as_str)
        .unwrap_or(APP_MIME_TYPE);
    if !mime.starts_with("text/html") {
        return Err(AppError::NotHtml);
    }
    let html = match (content.get("text"), content.get("blob")) {
        (Some(Value::String(text)), _) => text.clone(),
        (_, Some(Value::String(blob))) => base64::engine::general_purpose::STANDARD
            .decode(blob)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .ok_or(AppError::NotHtml)?,
        _ => return Err(AppError::NotHtml),
    };
    if html.len() > APP_HTML_MAX_BYTES {
        return Err(AppError::NotHtml);
    }
    let read_only_tools = tools
        .iter()
        .filter(|t| t.pointer("/annotations/readOnlyHint") == Some(&Value::Bool(true)))
        .filter_map(|t| t.get("name").and_then(Value::as_str).map(str::to_owned))
        .collect();
    Ok(Some(ChatAppResource {
        server: server.to_owned(),
        tool: tool.to_owned(),
        uri,
        html,
        meta: content.pointer("/_meta/ui").cloned().unwrap_or(Value::Null),
        read_only_tools,
    }))
}

/// Every tool the server lists, following `nextCursor`.
async fn list_tools(connection: &mut Connection) -> Result<Vec<Value>, AppError> {
    let mut tools = Vec::new();
    let mut cursor: Option<String> = None;
    // A server that pages forever is cut off.
    for _ in 0..20 {
        let params = cursor
            .as_ref()
            .map_or_else(|| json!({}), |cursor| json!({ "cursor": cursor }));
        let page = connection.request("tools/list", params).await?;
        if let Some(items) = page.get("tools").and_then(Value::as_array) {
            tools.extend(items.iter().cloned());
        }
        cursor = page
            .get("nextCursor")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    Ok(tools)
}

/// The UI resource a tool declares: `_meta.ui.resourceUri`, or the older `_meta["ui/resourceUri"]`.
fn resource_uri(tool: &Value) -> Option<String> {
    let meta = tool.get("_meta")?;
    meta.pointer("/ui/resourceUri")
        .or_else(|| meta.get("ui/resourceUri"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use ot_api::domain::{McpResolution, McpServerSpec, McpSkipReason, McpSkipped};

    use super::*;

    #[test]
    fn a_server_starts_as_the_turn_got_it_with_its_secrets()
    -> Result<(), Box<dyn std::error::Error>> {
        let prepared = PreparedMcp {
            resolution: McpResolution {
                included: vec![
                    McpServerSpec {
                        name: "db".parse()?,
                        transport: McpResolvedTransport::Stdio {
                            command: "pg-mcp".to_owned(),
                            args: vec!["--ro".to_owned()],
                            env: BTreeMap::from([
                                (
                                    "MODE".to_owned(),
                                    McpResolvedValue::Plain {
                                        value: "ro".to_owned(),
                                    },
                                ),
                                (
                                    "URL".to_owned(),
                                    McpResolvedValue::Secret {
                                        var: "OT_MCP_DB_URL".to_owned(),
                                        prefix: Some("postgres://".to_owned()),
                                        secret_ref: "ref".to_owned(),
                                    },
                                ),
                            ]),
                        },
                        allowed_tools: vec!["*".to_owned()],
                    },
                    McpServerSpec {
                        name: "linear".parse()?,
                        transport: McpResolvedTransport::Http {
                            url: "https://mcp.linear.app/mcp".to_owned(),
                            headers: BTreeMap::from([
                                (
                                    "X-Team".to_owned(),
                                    McpResolvedValue::Plain {
                                        value: "core".to_owned(),
                                    },
                                ),
                                (
                                    "Authorization".to_owned(),
                                    McpResolvedValue::Secret {
                                        var: "OT_MCP_LINEAR_TOKEN".to_owned(),
                                        prefix: Some("Bearer ".to_owned()),
                                        secret_ref: "token".to_owned(),
                                    },
                                ),
                                (
                                    "X-Missing".to_owned(),
                                    McpResolvedValue::Secret {
                                        var: "OT_MCP_LINEAR_GONE".to_owned(),
                                        prefix: None,
                                        secret_ref: "gone".to_owned(),
                                    },
                                ),
                            ]),
                        },
                        allowed_tools: vec!["*".to_owned()],
                    },
                ],
                skipped: vec![McpSkipped {
                    name: "github".parse()?,
                    reason: McpSkipReason::NeedsSignIn,
                }],
            },
            env: vec![
                ("OT_MCP_DB_URL".to_owned(), SecretValue::new("u@h/db")),
                ("OT_MCP_LINEAR_TOKEN".to_owned(), SecretValue::new("t0k")),
            ],
        };
        let ServerSpec::Stdio { command, args, env } = server_spec(&prepared, "db")? else {
            panic!("db runs over stdio");
        };
        assert_eq!(
            (command.as_str(), args),
            ("pg-mcp", vec!["--ro".to_owned()])
        );
        assert_eq!(env.get("MODE").map(SecretValue::expose), Some("ro"));
        assert_eq!(
            env.get("URL").map(SecretValue::expose),
            Some("postgres://u@h/db")
        );
        let linear = server_spec(&prepared, "linear")?;
        assert!(
            !format!("{linear:?}").contains("t0k"),
            "Debug shows no secret"
        );
        let ServerSpec::Http { url, headers } = linear else {
            panic!("linear is remote");
        };
        assert_eq!(url, "https://mcp.linear.app/mcp");
        assert_eq!(headers.get("X-Team").map(SecretValue::expose), Some("core"));
        assert_eq!(
            headers.get("Authorization").map(SecretValue::expose),
            Some("Bearer t0k")
        );
        assert!(
            !headers.contains_key("X-Missing"),
            "a secret the run lacks is left out"
        );
        assert!(matches!(
            server_spec(&prepared, "github"),
            Err(AppError::Skipped(_))
        ));
        assert!(matches!(
            server_spec(&prepared, "nope"),
            Err(AppError::UnknownServer(_))
        ));
        Ok(())
    }

    #[test]
    fn a_tool_declares_its_app_either_way() {
        assert_eq!(
            resource_uri(&json!({"name": "t", "_meta": {"ui": {"resourceUri": "ui://a/b"}}})),
            Some("ui://a/b".to_owned())
        );
        assert_eq!(
            resource_uri(&json!({"name": "t", "_meta": {"ui/resourceUri": "ui://old"}})),
            Some("ui://old".to_owned())
        );
        assert_eq!(resource_uri(&json!({"name": "t"})), None);
    }
}
