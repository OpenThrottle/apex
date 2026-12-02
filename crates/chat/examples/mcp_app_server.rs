//! An MCP server with an MCP App, for tests and for trying apps in the chat by hand (plan
//! 01a2344c). It speaks stdio by default; add it as an MCP server and turn it on:
//!
//! ```bash
//! cargo build -p ot-chat --example mcp_app_server
//! ot mcp add --custom --name demo-app --command "$PWD/target/debug/examples/mcp_app_server" --enable
//! ```
//!
//! `--http <addr>` serves the same tools on a streamable-HTTP endpoint instead (plan d8f58049),
//! printing its URL (`http://<addr>/mcp`) on the first line, so `127.0.0.1:0` works.
//! `--require-header 'Name: value'` refuses (401) any request without that header. To try it as a
//! remote instance:
//!
//! ```bash
//! target/debug/examples/mcp_app_server --http 127.0.0.1:8931 --require-header 'Authorization: Bearer demo'
//! ot mcp add --custom --name demo-http --url http://127.0.0.1:8931/mcp --secret-header Authorization --enable
//! printf 'Bearer demo' | ot mcp set-secret demo-http Authorization
//! ```
//!
//! Over HTTP it does what a client has to cope with: `tools/call` answers as an event stream that
//! sends a progress notification and a `ping` request first, and waits for the client to answer
//! the ping with its own POST; other requests answer as plain JSON. Initialize sets an
//! `Mcp-Session-Id`, required afterwards along with `MCP-Protocol-Version` (404 and 400 without
//! them); notifications get 202, and DELETE ends the session.
//!
//! `show_forecast` declares the app `ui://demo/forecast` (`_meta.ui.resourceUri`). The app shows
//! the tool's input and result, and its buttons call `get_forecast` (read-only), `set_alarm`
//! (a write), post a message and open a link through the host. `plain_tool` has no app, but its
//! result names `ui://demo/hinted`.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

const FORECAST_APP: &str = r#"<style>
body { padding: var(--ot-space-md); background: var(--ot-color-surface-raised); border-radius: var(--ot-radius-md); }
button { margin-right: var(--ot-space-sm); }
pre { white-space: pre-wrap; }
</style>
<h3 id="title">Forecast app</h3>
<p id="input">Waiting for the tool input…</p>
<p id="result">Waiting for the tool result…</p>
<button id="refresh">Refresh (read-only tool)</button>
<button id="alarm">Set an alarm (write tool)</button>
<button id="message">Ask a follow-up</button>
<a href="https://example.com/forecast">Full forecast</a>
<pre id="log"></pre>
<script>
let next = 1;
const pending = new Map();
const log = (line) => { document.getElementById('log').textContent += line + '\n'; };
const request = (method, params) => new Promise((resolve, reject) => {
  const id = next++;
  pending.set(id, { resolve, reject });
  window.parent.postMessage({ jsonrpc: '2.0', id, method, params }, '*');
});
window.addEventListener('message', (event) => {
  const message = event.data;
  if (message.id !== undefined && pending.has(message.id)) {
    const { resolve, reject } = pending.get(message.id);
    pending.delete(message.id);
    if (message.error) reject(message.error); else resolve(message.result);
    return;
  }
  if (message.method === 'ui/notifications/tool-input') {
    document.getElementById('input').textContent = 'Input: ' + JSON.stringify(message.params.arguments);
  }
  if (message.method === 'ui/notifications/tool-result') {
    const text = (message.params.content || []).map((c) => c.text).join(' ');
    document.getElementById('result').textContent = 'Result: ' + text;
  }
});
document.getElementById('refresh').onclick = async () => {
  try {
    const result = await request('tools/call', { name: 'get_forecast', arguments: { city: 'Oslo' } });
    log('refresh: ' + result.content[0].text);
  } catch (e) { log('refresh failed: ' + e.message); }
};
document.getElementById('alarm').onclick = async () => {
  try {
    const result = await request('tools/call', { name: 'set_alarm', arguments: { at: '07:00' } });
    log('alarm: ' + result.content[0].text);
  } catch (e) { log('alarm refused: ' + e.message); }
};
document.getElementById('message').onclick = async () => {
  try {
    await request('ui/message', { role: 'user', content: [{ type: 'text', text: 'What should I wear in Oslo tomorrow?' }] });
    log('message sent');
  } catch (e) { log('message refused: ' + e.message); }
};
request('ui/initialize', {
  protocolVersion: '2026-01-26',
  appInfo: { name: 'forecast', version: '1' },
  appCapabilities: {},
}).then((result) => {
  log('host: ' + result.hostInfo.name + ', theme ' + result.hostContext.theme);
  window.parent.postMessage({ jsonrpc: '2.0', method: 'ui/notifications/initialized', params: {} }, '*');
});
</script>"#;

fn tools() -> Value {
    json!([
        {
            "name": "show_forecast",
            "description": "Show the forecast app.",
            "inputSchema": {"type": "object", "properties": {"city": {"type": "string"}}},
            "_meta": {"ui": {"resourceUri": "ui://demo/forecast"}},
        },
        {
            "name": "get_forecast",
            "description": "Read the forecast.",
            "inputSchema": {"type": "object", "properties": {"city": {"type": "string"}}},
            "annotations": {"readOnlyHint": true},
        },
        {
            "name": "set_alarm",
            "description": "Set a weather alarm.",
            "inputSchema": {"type": "object", "properties": {"at": {"type": "string"}}},
        },
        {
            "name": "plain_tool",
            "description": "A tool whose result names an app.",
            "inputSchema": {"type": "object"},
        },
    ])
}

fn answer(method: &str, params: &Value) -> Result<Value, (i64, String)> {
    match method {
        "initialize" => Ok(json!({
            "protocolVersion": params.get("protocolVersion").cloned().unwrap_or(json!("2025-06-18")),
            "capabilities": {"tools": {}, "resources": {}},
            "serverInfo": {"name": "demo-app", "version": "1"},
        })),
        "tools/list" => Ok(json!({ "tools": tools() })),
        "resources/read" => {
            let uri = params
                .get("uri")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let html = match uri {
                "ui://demo/forecast" => FORECAST_APP.to_owned(),
                "ui://demo/hinted" => "<p>hinted app</p>".to_owned(),
                _ => return Err((-32002, format!("no resource {uri}"))),
            };
            Ok(json!({"contents": [{
                "uri": uri,
                "mimeType": "text/html;profile=mcp-app",
                "text": html,
                "_meta": {"ui": {"prefersBorder": true}},
            }]}))
        }
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
            let text = match name {
                "show_forecast" | "get_forecast" => format!(
                    "Sunny in {}",
                    arguments
                        .get("city")
                        .and_then(Value::as_str)
                        .unwrap_or("Oslo")
                ),
                "set_alarm" => format!(
                    "Alarm set for {}",
                    arguments.get("at").and_then(Value::as_str).unwrap_or("?")
                ),
                "plain_tool" => "Done; see ui://demo/hinted".to_owned(),
                _ => return Err((-32602, format!("no tool {name}"))),
            };
            Ok(json!({"content": [{"type": "text", "text": text}]}))
        }
        "ping" => Ok(json!({})),
        _ => Err((-32601, format!("no method {method}"))),
    }
}

/// A JSON-RPC reply to request `id`.
fn reply(id: &Value, method: &str, params: &Value) -> Value {
    match answer(method, params) {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err((code, text)) => {
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": text}})
        }
    }
}

fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| {
        args.iter()
            .position(|arg| arg == name)
            .and_then(|at| args.get(at + 1).cloned())
    };
    match flag("--http") {
        Some(addr) => {
            let required = flag("--require-header").map(|header| {
                let (name, value) = header.split_once(':').unwrap_or((&header, ""));
                (name.trim().to_ascii_lowercase(), value.trim().to_owned())
            });
            tokio::runtime::Runtime::new()?.block_on(serve_http(&addr, required))
        }
        None => serve_stdio(),
    }
}

fn serve_stdio() -> std::io::Result<()> {
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    // A server that logs to stdout before it speaks: the client must skip it.
    writeln!(out, "demo-app starting")?;
    out.flush()?;
    for line in std::io::stdin().lock().lines() {
        let Ok(message) = serde_json::from_str::<Value>(&line?) else {
            continue;
        };
        let (Some(id), Some(method)) = (
            message.get("id"),
            message.get("method").and_then(Value::as_str),
        ) else {
            continue;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        if method == "tools/list" {
            // Ask the client something first: it must answer and carry on.
            writeln!(
                out,
                "{}",
                json!({"jsonrpc": "2.0", "id": "server-1", "method": "ping"})
            )?;
        }
        writeln!(out, "{}", reply(id, method, &params))?;
        out.flush()?;
    }
    Ok(())
}

/// The HTTP server's state: live sessions, and the pings waiting for the client's answer.
#[derive(Default)]
struct Http {
    required: Option<(String, String)>,
    sessions: Mutex<HashSet<String>>,
    pings: Mutex<HashMap<String, oneshot::Sender<()>>>,
    next: Mutex<u64>,
}

impl Http {
    fn next(&self, prefix: &str) -> String {
        let mut next = self
            .next
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *next += 1;
        format!("{prefix}-{}-{next}", std::process::id())
    }
}

/// One HTTP request, as much of it as the server needs.
struct Request {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

async fn serve_http(addr: &str, required: Option<(String, String)>) -> std::io::Result<()> {
    let listener = TcpListener::bind(addr).await?;
    println!("http://{}/mcp", listener.local_addr()?);
    std::io::stdout().flush()?;
    let state = Arc::new(Http {
        required,
        ..Http::default()
    });
    loop {
        let (stream, _) = listener.accept().await?;
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            let _ = connection(stream, &state).await;
        });
    }
}

async fn read_request(reader: &mut BufReader<TcpStream>) -> std::io::Result<Option<Request>> {
    let mut line = String::new();
    if reader.read_line(&mut line).await? == 0 {
        return Ok(None);
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();
    let mut headers = HashMap::new();
    loop {
        line.clear();
        reader.read_line(&mut line).await?;
        let header = line.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let length = headers
        .get("content-length")
        .and_then(|length| length.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await?;
    Ok(Some(Request {
        method,
        path,
        headers,
        body,
    }))
}

/// Serve requests on one connection until either side closes it.
async fn connection(stream: TcpStream, state: &Http) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream);
    while let Some(request) = read_request(&mut reader).await? {
        if !respond(reader.get_mut(), state, request).await? {
            break;
        }
    }
    Ok(())
}

async fn write_head(
    stream: &mut TcpStream,
    status: &str,
    headers: &[(&str, &str)],
) -> std::io::Result<()> {
    let mut head = format!("HTTP/1.1 {status}\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await
}

async fn plain(stream: &mut TcpStream, status: &str, body: &str) -> std::io::Result<bool> {
    let length = body.len().to_string();
    write_head(
        stream,
        status,
        &[("Content-Type", "text/plain"), ("Content-Length", &length)],
    )
    .await?;
    stream.write_all(body.as_bytes()).await?;
    Ok(true)
}

/// Answer one request. `false` when the connection must close (an event stream ended it).
async fn respond(stream: &mut TcpStream, state: &Http, request: Request) -> std::io::Result<bool> {
    if request.path != "/mcp" {
        return plain(stream, "404 Not Found", "no such endpoint").await;
    }
    if let Some((name, value)) = &state.required
        && request.headers.get(name) != Some(value)
    {
        return plain(stream, "401 Unauthorized", "missing or wrong credentials").await;
    }
    let session = request.headers.get("mcp-session-id").cloned();
    let live = session.as_ref().is_some_and(|session| {
        state
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(session)
    });
    match request.method.as_str() {
        "POST" => {}
        "DELETE" if live => {
            if let Some(session) = &session {
                state
                    .sessions
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(session);
            }
            return plain(stream, "200 OK", "").await;
        }
        "DELETE" => return plain(stream, "404 Not Found", "no such session").await,
        _ => return plain(stream, "405 Method Not Allowed", "POST or DELETE").await,
    }
    let Ok(message) = serde_json::from_slice::<Value>(&request.body) else {
        return plain(stream, "400 Bad Request", "not JSON").await;
    };
    let method = message.get("method").and_then(Value::as_str);
    if method == Some("initialize") {
        let session = state.next("session");
        state
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session.clone());
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let body = reply(&message["id"], "initialize", &params).to_string();
        let length = body.len().to_string();
        write_head(
            stream,
            "200 OK",
            &[
                ("Content-Type", "application/json"),
                ("Content-Length", &length),
                ("Mcp-Session-Id", &session),
            ],
        )
        .await?;
        stream.write_all(body.as_bytes()).await?;
        return Ok(true);
    }
    if !live {
        return plain(stream, "404 Not Found", "no such session").await;
    }
    if !request.headers.contains_key("mcp-protocol-version") {
        return plain(
            stream,
            "400 Bad Request",
            "MCP-Protocol-Version is required",
        )
        .await;
    }
    let (Some(method), Some(id)) = (method, message.get("id")) else {
        // A notification, or the client's answer to a request of ours.
        if let Some(id) = message.get("id").and_then(Value::as_str)
            && let Some(waiting) = state
                .pings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(id)
        {
            let _ = waiting.send(());
        }
        write_head(stream, "202 Accepted", &[("Content-Length", "0")]).await?;
        return Ok(true);
    };
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    if method != "tools/call" {
        let body = reply(id, method, &params).to_string();
        let length = body.len().to_string();
        write_head(
            stream,
            "200 OK",
            &[
                ("Content-Type", "application/json"),
                ("Content-Length", &length),
            ],
        )
        .await?;
        stream.write_all(body.as_bytes()).await?;
        return Ok(true);
    }
    // An event stream, ended by closing the connection.
    write_head(
        stream,
        "200 OK",
        &[
            ("Content-Type", "text/event-stream"),
            ("Cache-Control", "no-cache"),
            ("Connection", "close"),
        ],
    )
    .await?;
    let event = |message: &Value| format!("event: message\ndata: {message}\n\n");
    let progress = json!({"jsonrpc": "2.0", "method": "notifications/progress",
        "params": {"progressToken": 1, "progress": 0.5}});
    stream.write_all(event(&progress).as_bytes()).await?;
    let ping_id = state.next("ping");
    let (answered, waiting) = oneshot::channel();
    state
        .pings
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(ping_id.clone(), answered);
    let ping = json!({"jsonrpc": "2.0", "id": ping_id, "method": "ping"});
    stream.write_all(event(&ping).as_bytes()).await?;
    stream.flush().await?;
    let result = match tokio::time::timeout(Duration::from_secs(10), waiting).await {
        Ok(Ok(())) => reply(id, method, &params),
        _ => json!({"jsonrpc": "2.0", "id": id,
            "error": {"code": -32000, "message": "the client never answered the ping"}}),
    };
    stream.write_all(event(&result).as_bytes()).await?;
    stream.shutdown().await?;
    Ok(false)
}
