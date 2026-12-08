//! A small Chrome DevTools Protocol client (plan 01a25310), hand-rolled over a websocket.
//!
//! One connection to the browser (`ws://127.0.0.1:<port>/devtools/browser/<id>`) carries every tab:
//! requests are JSON objects with an `id` the response echoes, events are objects with a `method`, and
//! a *flat session* (`Target.attachToTarget` with `flatten: true`) is addressed by a `sessionId` on
//! each message instead of a connection of its own.
//!
//! Loopback and plain `ws://` only. This never reads the profile; it speaks to the running browser.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

/// How long one request waits for its response.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Why a DevTools call failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not reach the browser's DevTools port: {0}")]
    Connect(String),
    #[error("the browser closed the DevTools connection")]
    Closed,
    #[error("the browser did not answer {0} in time")]
    Timeout(String),
    #[error("{method} failed: {message} (code {code})")]
    Protocol {
        method: String,
        code: i64,
        message: String,
    },
}

/// A DevTools event: `Page.loadEventFired`, `Target.attachedToTarget`, ...
#[derive(Clone, Debug)]
pub struct Event {
    pub method: String,
    pub params: Value,
    /// The flat session it came from; `None` for the browser itself.
    pub session_id: Option<String>,
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, Error>>>>>;

/// A connection to the browser. Cheap to share behind an `Arc`.
#[derive(Debug)]
pub struct Cdp {
    out: mpsc::UnboundedSender<Message>,
    next: AtomicU64,
    pending: Pending,
    events: broadcast::Sender<Event>,
    closed: Arc<AtomicBool>,
}

impl Cdp {
    /// Connect to a browser websocket URL.
    ///
    /// # Errors
    /// [`Error::Connect`] when the handshake fails.
    pub async fn connect(ws_url: &str) -> Result<Self, Error> {
        let (socket, _) = tokio_tungstenite::connect_async(ws_url)
            .await
            .map_err(|err| Error::Connect(err.to_string()))?;
        let (mut sink, mut stream) = socket.split();
        let (out, mut outgoing) = mpsc::unbounded_channel::<Message>();
        let (events, _) = broadcast::channel(4096);
        let pending: Pending = Arc::default();
        let closed = Arc::new(AtomicBool::new(false));

        tokio::spawn(async move {
            while let Some(message) = outgoing.recv().await {
                if sink.send(message).await.is_err() {
                    break;
                }
            }
        });
        let reader = ReadSide {
            pending: Arc::clone(&pending),
            events: events.clone(),
            closed: Arc::clone(&closed),
        };
        tokio::spawn(async move {
            while let Some(Ok(message)) = stream.next().await {
                match message {
                    Message::Text(text) => reader.dispatch(text.as_str()),
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            reader.close();
        });
        Ok(Self {
            out,
            next: AtomicU64::new(1),
            pending,
            events,
            closed,
        })
    }

    /// Connect to the browser listening on `port` (from `DevToolsActivePort`): its websocket URL comes
    /// from `http://127.0.0.1:<port>/json/version`.
    ///
    /// # Errors
    /// [`Error::Connect`] when the port does not answer or names no websocket.
    pub async fn connect_port(port: u16) -> Result<Self, Error> {
        Self::connect(&browser_ws_url(port).await?).await
    }

    /// Whether the connection is still up.
    #[must_use]
    pub fn is_open(&self) -> bool {
        !self.closed.load(Ordering::SeqCst)
    }

    /// Listen for events. Subscribe before the call whose events matter: a receiver sees only what
    /// comes after it exists.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    /// Send `method` (on `session`, or the browser itself) and wait for its result.
    ///
    /// # Errors
    /// [`Error::Protocol`] when the browser refuses it, [`Error::Timeout`] after [`REQUEST_TIMEOUT`],
    /// [`Error::Closed`] when the connection is gone.
    pub async fn send(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, Error> {
        if !self.is_open() {
            return Err(Error::Closed);
        }
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let mut request = json!({ "id": id, "method": method, "params": params });
        if let (Some(session), Some(map)) = (session, request.as_object_mut()) {
            map.insert("sessionId".to_owned(), Value::String(session.to_owned()));
        }
        let (tx, rx) = oneshot::channel();
        self.lock().insert(id, tx);
        if self.out.send(Message::text(request.to_string())).is_err() {
            self.lock().remove(&id);
            return Err(Error::Closed);
        }
        match tokio::time::timeout(REQUEST_TIMEOUT, rx).await {
            Ok(Ok(result)) => result.map_err(|err| match err {
                Error::Protocol { code, message, .. } => Error::Protocol {
                    method: method.to_owned(),
                    code,
                    message,
                },
                other => other,
            }),
            Ok(Err(_)) => Err(Error::Closed),
            Err(_) => {
                self.lock().remove(&id);
                Err(Error::Timeout(method.to_owned()))
            }
        }
    }

    /// Wait on `events` for the first event named `method` from `session`.
    ///
    /// # Errors
    /// [`Error::Timeout`] when none comes within `within`, [`Error::Closed`] when the connection ends.
    pub async fn wait_for(
        events: &mut broadcast::Receiver<Event>,
        session: Option<&str>,
        method: &str,
        within: Duration,
    ) -> Result<Event, Error> {
        let wait = async {
            loop {
                match events.recv().await {
                    Ok(event)
                        if event.method == method && event.session_id.as_deref() == session =>
                    {
                        return Ok(event);
                    }
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return Err(Error::Closed),
                }
            }
        };
        tokio::time::timeout(within, wait)
            .await
            .map_err(|_| Error::Timeout(method.to_owned()))?
    }

    fn lock(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<u64, oneshot::Sender<Result<Value, Error>>>> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

struct ReadSide {
    pending: Pending,
    events: broadcast::Sender<Event>,
    closed: Arc<AtomicBool>,
}

impl ReadSide {
    fn dispatch(&self, text: &str) {
        let Ok(message) = serde_json::from_str::<Value>(text) else {
            return;
        };
        if let Some(id) = message.get("id").and_then(Value::as_u64) {
            let waiting = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&id);
            if let Some(waiting) = waiting {
                let result = match message.get("error") {
                    Some(error) => Err(Error::Protocol {
                        method: String::new(),
                        code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
                        message: error
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown error")
                            .to_owned(),
                    }),
                    None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                };
                let _ = waiting.send(result);
            }
        } else if let Some(method) = message.get("method").and_then(Value::as_str) {
            // No receiver is a normal state.
            let _ = self.events.send(Event {
                method: method.to_owned(),
                params: message.get("params").cloned().unwrap_or(Value::Null),
                session_id: message
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            });
        }
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let waiting: Vec<_> = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain()
            .collect();
        for (_, tx) in waiting {
            let _ = tx.send(Err(Error::Closed));
        }
    }
}

/// The browser's websocket URL, from `GET /json/version` on its DevTools port.
///
/// # Errors
/// [`Error::Connect`] when the port is closed, answers something else, or gives no URL.
pub async fn browser_ws_url(port: u16) -> Result<String, Error> {
    let fail = |why: String| Error::Connect(format!("127.0.0.1:{port}: {why}"));
    let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .map_err(|err| fail(err.to_string()))?;
    let request = format!(
        "GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    socket
        .write_all(request.as_bytes())
        .await
        .map_err(|err| fail(err.to_string()))?;
    // Chrome keeps the connection open whatever `Connection` says, so read by `Content-Length`
    // rather than to the end.
    let raw = tokio::time::timeout(Duration::from_secs(10), read_response(&mut socket))
        .await
        .map_err(|_| fail("no answer".to_owned()))?
        .map_err(|err| fail(err.to_string()))?;
    let text = String::from_utf8_lossy(&raw);
    let body = text.split_once("\r\n\r\n").map_or("", |(_, body)| body);
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|version| {
            version
                .get("webSocketDebuggerUrl")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .ok_or_else(|| fail("/json/version names no webSocketDebuggerUrl".to_owned()))
}

/// One HTTP response: the headers, then `Content-Length` bytes of body, or to the end when the
/// server sends no length.
async fn read_response(socket: &mut tokio::net::TcpStream) -> std::io::Result<Vec<u8>> {
    let mut raw = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        let read = socket.read(&mut chunk).await?;
        if read == 0 {
            return Ok(raw);
        }
        raw.extend_from_slice(&chunk[..read]);
        let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let headers = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
        let length = headers.lines().find_map(|line| {
            line.strip_prefix("content-length:")
                .and_then(|value| value.trim().parse::<usize>().ok())
        });
        if let Some(length) = length
            && raw.len() >= end + 4 + length
        {
            raw.truncate(end + 4 + length);
            return Ok(raw);
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::net::TcpListener;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A websocket server that answers `Echo.ping` and sends an event first.
    async fn serve() -> std::io::Result<u16> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                        return;
                    };
                    while let Some(Ok(Message::Text(text))) = ws.next().await {
                        let request: Value =
                            serde_json::from_str(text.as_str()).unwrap_or_default();
                        let id = request["id"].clone();
                        let session = request.get("sessionId").cloned();
                        let reply = if request["method"] == "Echo.ping" {
                            json!({ "id": id, "result": { "pong": request["params"]["n"] } })
                        } else {
                            json!({ "id": id, "error": { "code": -32601, "message": "no such method" } })
                        };
                        let mut event = json!({ "method": "Echo.happened", "params": {} });
                        if let (Some(session), Some(map)) = (session, event.as_object_mut()) {
                            map.insert("sessionId".to_owned(), session);
                        }
                        let _ = ws.send(Message::text(event.to_string())).await;
                        let _ = ws.send(Message::text(reply.to_string())).await;
                    }
                });
            }
        });
        Ok(port)
    }

    #[tokio::test]
    async fn answers_by_id_and_carries_sessions_and_errors() -> TestResult {
        let port = serve().await?;
        let cdp = Cdp::connect(&format!("ws://127.0.0.1:{port}/devtools/browser/x")).await?;
        let mut events = cdp.subscribe();
        let ok = cdp.send(Some("S1"), "Echo.ping", json!({ "n": 7 })).await?;
        assert_eq!(ok["pong"], 7);
        let event = Cdp::wait_for(
            &mut events,
            Some("S1"),
            "Echo.happened",
            Duration::from_secs(2),
        )
        .await?;
        assert_eq!(event.session_id.as_deref(), Some("S1"));
        let refused = cdp.send(None, "Nope.nope", json!({})).await;
        assert!(
            matches!(&refused, Err(Error::Protocol { method, code: -32601, .. }) if method == "Nope.nope"),
            "{refused:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_websocket_url_comes_from_json_version() -> TestResult {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let body = r#"{"Browser":"Chrome","webSocketDebuggerUrl":"ws://127.0.0.1:1/devtools/browser/abc"}"#;
                // Like Chrome: no `Connection: close`, and the connection stays open after the body.
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes()).await;
                tokio::time::sleep(Duration::from_secs(30)).await;
                drop(stream);
            }
        });
        assert_eq!(
            browser_ws_url(port).await?,
            "ws://127.0.0.1:1/devtools/browser/abc"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_closed_port_is_a_connect_error() {
        let free = TcpListener::bind("127.0.0.1:0")
            .await
            .map(|l| l.local_addr().map(|a| a.port()));
        let port = free.expect("bind").expect("addr");
        assert!(matches!(
            Cdp::connect_port(port).await,
            Err(Error::Connect(_))
        ));
    }
}
