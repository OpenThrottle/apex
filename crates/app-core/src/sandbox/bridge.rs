//! The host side of the MCP Apps bridge (plan 01a2344c): JSON-RPC 2.0 over `postMessage` between
//! a sandboxed surface and the app. This reads what the content sends and writes what the host
//! answers; [`crate::conversation`] decides what to do.
//!
//! | from the content | what the host does |
//! | --- | --- |
//! | `ui/initialize` | answers with the host's info, capabilities and context (theme) |
//! | `ui/notifications/initialized` | sends the tool's input and result |
//! | `ui/notifications/size-changed` | the UI sizes the frame (`sandbox::reported_height`) |
//! | `tools/call` | calls the tool on the app's own server |
//! | `ui/open-link` | opens the URL (http, https or mailto) |
//! | `ui/message` | sends the text as the user's next prompt |
//! | `ui/download-file` | saves the file to the Downloads folder (OpenThrottle's own request) |
//! | `ui/request-display-mode` | enters or leaves full screen and answers with the mode granted |
//! | anything else | a request is refused (`-32601`); a notification is ignored |
//!
//! `ui/download-file` takes `filename` and the contents as `text`, as `base64`, or as a `data:`
//! `url`, with an optional `mimeType`. The prelude turns a click on an `<a download>` whose `href`
//! is a `data:` URL into one, since the sandbox refuses downloads.
//!
//! An app is shown `inline` or `fullscreen` ([`DISPLAY_MODES`]); a request for any other mode is
//! refused. Each change of mode is followed by `ui/notifications/host-context-changed` carrying the
//! new `displayMode`, also when the host changes it by itself (the user closes full screen).

use base64::Engine;
use serde_json::{Map, Value, json};

/// The MCP Apps protocol version the host speaks.
pub const PROTOCOL_VERSION: &str = "2026-01-26";

/// JSON-RPC: the method is not supported.
pub const METHOD_NOT_FOUND: i64 = -32601;
/// JSON-RPC: the params are wrong.
pub const INVALID_PARAMS: i64 = -32602;
/// The user said no, or the host cannot do it now.
pub const REFUSED: i64 = -32000;

/// The display modes the host offers an app, in the order `availableDisplayModes` lists them.
pub const DISPLAY_MODES: [&str; 2] = [INLINE, FULLSCREEN];
/// The app sits in the thread, below its tool call.
pub const INLINE: &str = "inline";
/// The app fills the window.
pub const FULLSCREEN: &str = "fullscreen";

/// The largest file an app may save, in bytes.
pub const SAVE_MAX_BYTES: usize = 10 * 1024 * 1024;

/// One message from a surface's content, as the host understands it.
#[derive(Clone, Debug, PartialEq)]
pub enum AppRequest {
    Initialize {
        id: Value,
    },
    Initialized,
    SizeChanged,
    CallTool {
        id: Value,
        name: String,
        arguments: Map<String, Value>,
    },
    OpenLink {
        id: Value,
        url: String,
    },
    Message {
        id: Value,
        text: String,
    },
    /// Save a file the app made. `name` is a bare file name (no folders).
    SaveFile {
        id: Value,
        name: String,
        bytes: Vec<u8>,
    },
    /// Show the app in display `mode`, as the app named it (not checked against
    /// [`DISPLAY_MODES`] yet).
    RequestDisplayMode {
        id: Value,
        mode: String,
    },
    /// A request the host does not support (answer it with [`METHOD_NOT_FOUND`]), or one whose
    /// params are wrong (`invalid` is set: answer with [`INVALID_PARAMS`]).
    Unsupported {
        id: Value,
        method: String,
        invalid: bool,
    },
    /// A notification the host has no use for.
    Ignored,
}

/// The message `json` (JSON text a relay passed on), or `None` when it is not a JSON-RPC message.
#[must_use]
pub fn parse(json: &str) -> Option<AppRequest> {
    let message: Value = serde_json::from_str(json).ok()?;
    let method = message.get("method")?.as_str()?.to_owned();
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let Some(id) = message.get("id").filter(|id| !id.is_null()).cloned() else {
        return Some(match method.as_str() {
            "ui/notifications/initialized" => AppRequest::Initialized,
            "ui/notifications/size-changed" => AppRequest::SizeChanged,
            _ => AppRequest::Ignored,
        });
    };
    let invalid = |method: String| AppRequest::Unsupported {
        id: id.clone(),
        method,
        invalid: true,
    };
    Some(match method.as_str() {
        "ui/initialize" => AppRequest::Initialize { id },
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(invalid(method));
            };
            let arguments = match params.get("arguments") {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(arguments)) => arguments.clone(),
                Some(_) => return Some(invalid(method)),
            };
            AppRequest::CallTool {
                id,
                name: name.to_owned(),
                arguments,
            }
        }
        "ui/open-link" => match params.get("url").and_then(Value::as_str) {
            Some(url) => AppRequest::OpenLink {
                id,
                url: url.to_owned(),
            },
            None => invalid(method),
        },
        "ui/message" => match message_text(&params) {
            Some(text) => AppRequest::Message { id, text },
            None => invalid(method),
        },
        "ui/download-file" => match save_file(&params) {
            Some((name, bytes)) => AppRequest::SaveFile { id, name, bytes },
            None => invalid(method),
        },
        "ui/request-display-mode" => match params.get("mode").and_then(Value::as_str) {
            Some(mode) => AppRequest::RequestDisplayMode {
                id,
                mode: mode.to_owned(),
            },
            None => invalid(method),
        },
        _ => AppRequest::Unsupported {
            id,
            method,
            invalid: false,
        },
    })
}

/// The text of a `ui/message`: its text content blocks, joined. `None` when there is none.
fn message_text(params: &Value) -> Option<String> {
    let content = params.get("content")?;
    let blocks: Vec<&Value> = match content {
        Value::Array(blocks) => blocks.iter().collect(),
        block => vec![block],
    };
    let text = blocks
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    (!text.trim().is_empty()).then_some(text)
}

/// A `ui/download-file`'s file: a safe bare name and its bytes, at most [`SAVE_MAX_BYTES`].
fn save_file(params: &Value) -> Option<(String, Vec<u8>)> {
    let name = file_name(params.get("filename").and_then(Value::as_str)?)?;
    let engine = base64::engine::general_purpose::STANDARD;
    let bytes = if let Some(text) = params.get("text").and_then(Value::as_str) {
        text.as_bytes().to_vec()
    } else if let Some(data) = params.get("base64").and_then(Value::as_str) {
        engine.decode(data.trim()).ok()?
    } else {
        data_url(params.get("url").and_then(Value::as_str)?)?
    };
    (bytes.len() <= SAVE_MAX_BYTES).then_some((name, bytes))
}

/// The last path segment of `name`, without control characters or a leading dot; `None` when
/// nothing is left.
fn file_name(name: &str) -> Option<String> {
    let last = name.rsplit(['/', '\\']).next()?;
    let clean: String = last.chars().filter(|c| !c.is_control()).collect();
    let clean = clean.trim().trim_start_matches('.').trim();
    (!clean.is_empty() && clean.len() <= 200).then(|| clean.to_owned())
}

/// The bytes of a `data:` URL: base64 when it says so, else percent-decoded text.
fn data_url(url: &str) -> Option<Vec<u8>> {
    let (meta, data) = url.strip_prefix("data:")?.split_once(',')?;
    if meta.ends_with(";base64") {
        return base64::engine::general_purpose::STANDARD
            .decode(data.trim())
            .ok();
    }
    let mut bytes = Vec::with_capacity(data.len());
    let mut rest = data.as_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        if first == b'%'
            && let Some(hex) = tail.get(..2)
            && let Ok(byte) = u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16)
        {
            bytes.push(byte);
            rest = &tail[2..];
        } else {
            bytes.push(first);
            rest = tail;
        }
    }
    Some(bytes)
}

/// A result for request `id`, as JSON text.
#[must_use]
pub fn result(id: &Value, result: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()
}

/// An error for request `id`, as JSON text.
#[must_use]
pub fn error(id: &Value, code: i64, message: &str) -> String {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}).to_string()
}

/// A notification, as JSON text.
#[must_use]
pub fn notification(method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string()
}

/// The answer to `ui/initialize`: who the host is, what it lets the app do, the theme and the
/// app's display mode now (`fullscreen` or not).
#[must_use]
pub fn initialize_result(dark: bool, mobile: bool, fullscreen: bool) -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "hostInfo": {"name": "OpenThrottle", "version": env!("CARGO_PKG_VERSION")},
        "hostCapabilities": {
            "openLinks": {},
            "serverTools": {},
            "message": {},
            "downloadFile": {},
        },
        "hostContext": {
            "theme": if dark { "dark" } else { "light" },
            "displayMode": display_mode(fullscreen),
            "availableDisplayModes": DISPLAY_MODES,
            "platform": if mobile { "mobile" } else { "desktop" },
        },
    })
}

/// The display mode an app is in: [`FULLSCREEN`] or [`INLINE`].
#[must_use]
pub fn display_mode(fullscreen: bool) -> &'static str {
    if fullscreen { FULLSCREEN } else { INLINE }
}

/// The notification that tells an app its display mode changed.
#[must_use]
pub fn display_mode_changed(fullscreen: bool) -> String {
    notification(
        "ui/notifications/host-context-changed",
        json!({ "displayMode": display_mode(fullscreen) }),
    )
}

/// The tool result an app is sent, from the text the transcript keeps of it.
#[must_use]
pub fn tool_result(output: &str, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": output}], "isError": is_error})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_and_notifications_are_told_apart() {
        assert_eq!(
            parse(r#"{"jsonrpc":"2.0","id":1,"method":"ui/initialize","params":{}}"#),
            Some(AppRequest::Initialize { id: json!(1) })
        );
        assert_eq!(
            parse(r#"{"jsonrpc":"2.0","method":"ui/notifications/initialized"}"#),
            Some(AppRequest::Initialized)
        );
        assert_eq!(
            parse(
                r#"{"jsonrpc":"2.0","method":"ui/notifications/size-changed","params":{"height":3}}"#
            ),
            Some(AppRequest::SizeChanged)
        );
        assert_eq!(
            parse(r#"{"jsonrpc":"2.0","method":"notifications/message","params":{}}"#),
            Some(AppRequest::Ignored)
        );
        assert_eq!(parse(r#"{"jsonrpc":"2.0","id":4,"result":{}}"#), None);
        assert_eq!(parse("nope"), None);
    }

    #[test]
    fn tool_calls_links_and_messages_are_read() {
        assert_eq!(
            parse(
                r#"{"id":"a","method":"tools/call","params":{"name":"get","arguments":{"x":1}}}"#
            ),
            Some(AppRequest::CallTool {
                id: json!("a"),
                name: "get".to_owned(),
                arguments: json!({"x": 1}).as_object().cloned().unwrap_or_default(),
            })
        );
        assert!(matches!(
            parse(r#"{"id":2,"method":"tools/call","params":{"name":"get"}}"#),
            Some(AppRequest::CallTool { arguments, .. }) if arguments.is_empty()
        ));
        assert_eq!(
            parse(r#"{"id":3,"method":"tools/call","params":{"arguments":{}}}"#),
            Some(AppRequest::Unsupported {
                id: json!(3),
                method: "tools/call".to_owned(),
                invalid: true
            })
        );
        assert_eq!(
            parse(r#"{"id":5,"method":"ui/open-link","params":{"url":"https://e.com"}}"#),
            Some(AppRequest::OpenLink {
                id: json!(5),
                url: "https://e.com".to_owned()
            })
        );
        assert_eq!(
            parse(
                r#"{"id":6,"method":"ui/message","params":{"role":"user","content":[{"type":"text","text":"hi"},{"type":"image"},{"type":"text","text":"there"}]}}"#
            ),
            Some(AppRequest::Message {
                id: json!(6),
                text: "hi\nthere".to_owned()
            })
        );
        assert!(matches!(
            parse(r#"{"id":7,"method":"ui/message","params":{"content":[]}}"#),
            Some(AppRequest::Unsupported { invalid: true, .. })
        ));
        assert_eq!(
            parse(r#"{"id":8,"method":"ui/request-display-mode","params":{"mode":"fullscreen"}}"#),
            Some(AppRequest::RequestDisplayMode {
                id: json!(8),
                mode: "fullscreen".to_owned()
            })
        );
        assert!(matches!(
            parse(r#"{"id":9,"method":"ui/request-display-mode","params":{}}"#),
            Some(AppRequest::Unsupported { invalid: true, .. })
        ));
        assert!(matches!(
            parse(r#"{"id":10,"method":"ui/teleport","params":{}}"#),
            Some(AppRequest::Unsupported { invalid: false, .. })
        ));
    }

    #[test]
    fn files_to_save_are_read_in_every_form() {
        let save = |params: Value| {
            parse(&json!({"id": 1, "method": "ui/download-file", "params": params}).to_string())
        };
        let file = |name: &str, bytes: &[u8]| {
            Some(AppRequest::SaveFile {
                id: json!(1),
                name: name.to_owned(),
                bytes: bytes.to_vec(),
            })
        };
        assert_eq!(
            save(json!({"filename": "a.csv", "text": "x,y"})),
            file("a.csv", b"x,y")
        );
        assert_eq!(
            save(json!({"filename": "b.bin", "base64": "AAEC"})),
            file("b.bin", &[0, 1, 2])
        );
        assert_eq!(
            save(json!({"filename": "c.txt", "url": "data:text/plain,hi%20there"})),
            file("c.txt", b"hi there")
        );
        assert_eq!(
            save(json!({"filename": "d.png", "url": "data:image/png;base64,AAE="})),
            file("d.png", &[0, 1])
        );
        // Folders and hidden names are taken away.
        assert_eq!(
            save(json!({"filename": "../../.ssh/.config", "text": "x"})),
            file("config", b"x")
        );
        for bad in [
            json!({"filename": "..", "text": "x"}),
            json!({"text": "x"}),
            json!({"filename": "e.txt"}),
            json!({"filename": "e.txt", "url": "https://example.com/e.txt"}),
        ] {
            assert!(
                matches!(
                    save(bad.clone()),
                    Some(AppRequest::Unsupported { invalid: true, .. })
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn answers_are_json_rpc() -> Result<(), serde_json::Error> {
        let answer: Value = serde_json::from_str(&result(&json!(1), json!({"ok": true})))?;
        assert_eq!(
            answer,
            json!({"jsonrpc": "2.0", "id": 1, "result": {"ok": true}})
        );
        let refused: Value = serde_json::from_str(&error(&json!("x"), REFUSED, "no"))?;
        assert_eq!(refused["error"], json!({"code": REFUSED, "message": "no"}));
        let note: Value = serde_json::from_str(&notification("ui/x", json!({})))?;
        assert!(note.get("id").is_none());
        let init = initialize_result(true, false, true);
        assert_eq!(init["hostContext"]["theme"], "dark");
        assert_eq!(init["hostContext"]["displayMode"], "fullscreen");
        assert_eq!(
            init["hostContext"]["availableDisplayModes"],
            json!(["inline", "fullscreen"])
        );
        let changed: Value = serde_json::from_str(&display_mode_changed(false))?;
        assert_eq!(
            changed,
            json!({
                "jsonrpc": "2.0",
                "method": "ui/notifications/host-context-changed",
                "params": {"displayMode": "inline"},
            })
        );
        Ok(())
    }
}
