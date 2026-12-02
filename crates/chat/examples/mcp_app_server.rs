//! A stdio MCP server with an MCP App, for tests and for trying apps in the chat by hand (plan
//! 01a2344c). Add it as an MCP server and turn it on:
//!
//! ```bash
//! cargo build -p ot-chat --example mcp_app_server
//! ot mcp add --custom --name demo-app --command "$PWD/target/debug/examples/mcp_app_server" --enable
//! ```
//!
//! `show_forecast` declares the app `ui://demo/forecast` (`_meta.ui.resourceUri`). The app shows
//! the tool's input and result, and its buttons call `get_forecast` (read-only), `set_alarm`
//! (a write), post a message and open a link through the host. `plain_tool` has no app, but its
//! result names `ui://demo/hinted`.

use std::io::{BufRead, Write};

use serde_json::{Value, json};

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

fn main() -> std::io::Result<()> {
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
        let reply = match answer(method, &params) {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err((code, text)) => {
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": text}})
            }
        };
        writeln!(out, "{reply}")?;
        out.flush()?;
    }
    Ok(())
}
