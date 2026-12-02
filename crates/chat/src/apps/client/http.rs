//! The streamable-HTTP transport: every message is a POST to the server's URL, answered as JSON,
//! as an event stream of messages, or with 202 for a notification or a reply.
//!
//! A header value never reaches an error or a log, and neither does the URL's query.

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use ot_agents::SecretValue;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use reqwest::{Response, StatusCode};
use serde_json::Value;

use crate::apps::AppError;

const SESSION_HEADER: &str = "mcp-session-id";
const PROTOCOL_HEADER: &str = "mcp-protocol-version";

/// How long `close` waits for the server to end the session.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

/// One server, reached over HTTP.
pub(super) struct Http {
    client: reqwest::Client,
    url: String,
    headers: HeaderMap,
    /// The session the server opened on initialize, if it opened one.
    session: Option<HeaderValue>,
    /// The negotiated protocol version, once initialized.
    protocol: Option<HeaderValue>,
    /// Messages read from JSON answers, not yet taken.
    queue: VecDeque<Value>,
    /// Event streams still open, oldest first.
    streams: VecDeque<EventStream>,
}

impl Http {
    /// Reach `url` with `client`, sending `headers` on every request.
    pub(super) fn new(
        client: reqwest::Client,
        url: &str,
        headers: &BTreeMap<String, SecretValue>,
    ) -> Result<Self, AppError> {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            let invalid = || AppError::Start(format!("the header {name} is not valid"));
            let header = HeaderName::from_bytes(name.as_bytes()).map_err(|_| invalid())?;
            let mut value = HeaderValue::from_str(value.expose()).map_err(|_| invalid())?;
            value.set_sensitive(true);
            map.insert(header, value);
        }
        Ok(Self {
            client,
            url: url.to_owned(),
            headers: map,
            session: None,
            protocol: None,
            queue: VecDeque::new(),
            streams: VecDeque::new(),
        })
    }

    /// Send the negotiated `version` on every later request, as the transport requires.
    pub(super) fn initialized(&mut self, version: &str) {
        self.protocol = HeaderValue::from_str(version).ok();
    }

    /// A request carrying the instance's headers and the session's.
    fn request(&self, method: reqwest::Method) -> reqwest::RequestBuilder {
        let mut request = self
            .client
            .request(method, &self.url)
            .headers(self.headers.clone());
        if let Some(session) = &self.session {
            request = request.header(SESSION_HEADER, session.clone());
        }
        if let Some(protocol) = &self.protocol {
            request = request.header(PROTOCOL_HEADER, protocol.clone());
        }
        request
    }

    /// Before initialize answers, the server could not be reached; after, it broke off.
    fn failed(&self, detail: String) -> AppError {
        let text = format!("{}: {detail}", redact_query(&self.url));
        if self.protocol.is_some() {
            AppError::Protocol(text)
        } else {
            AppError::Unreachable(text)
        }
    }

    pub(super) async fn send(&mut self, message: &Value) -> Result<(), AppError> {
        let response = self
            .request(reqwest::Method::POST)
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json, text/event-stream")
            .body(message.to_string())
            .send()
            .await
            .map_err(|err| self.failed(err.without_url().to_string()))?;
        let status = response.status();
        match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                return Err(AppError::Unauthorized);
            }
            StatusCode::NOT_FOUND if self.session.is_some() => return Err(AppError::Expired),
            StatusCode::ACCEPTED => return Ok(()),
            _ if !status.is_success() => return Err(self.failed(format!("answered {status}"))),
            _ => {}
        }
        if let Some(session) = response.headers().get(SESSION_HEADER) {
            self.session = Some(session.clone());
        }
        let event_stream = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("text/event-stream"));
        if event_stream {
            self.streams.push_back(EventStream::new(response));
            return Ok(());
        }
        let body = response
            .bytes()
            .await
            .map_err(|err| self.failed(err.without_url().to_string()))?;
        if body.is_empty() {
            return Ok(());
        }
        let message = serde_json::from_slice(&body)
            .map_err(|_| self.failed("answered with something other than JSON".to_owned()))?;
        self.enqueue(message);
        Ok(())
    }

    /// Queue `message`, or each message of a batch.
    fn enqueue(&mut self, message: Value) {
        match message {
            Value::Array(batch) => self.queue.extend(batch),
            message => self.queue.push_back(message),
        }
    }

    /// The next message the server sent, from a JSON answer or an open event stream.
    pub(super) async fn next_message(&mut self) -> Result<Value, AppError> {
        loop {
            if let Some(message) = self.queue.pop_front() {
                return Ok(message);
            }
            let Some(stream) = self.streams.front_mut() else {
                return Err(self.failed("closed the stream without an answer".to_owned()));
            };
            match stream.next_data().await {
                Ok(Some(data)) => {
                    // An event that is not JSON (a keep-alive, say) is not a message.
                    if let Ok(message) = serde_json::from_str(&data) {
                        self.enqueue(message);
                    }
                }
                Ok(None) => {
                    self.streams.pop_front();
                }
                Err(err) => return Err(self.failed(err.without_url().to_string())),
            }
        }
    }

    /// End the session, if the server opened one: best effort, briefly.
    pub(super) async fn close(self) {
        if self.session.is_some() {
            let _ = self
                .request(reqwest::Method::DELETE)
                .timeout(CLOSE_TIMEOUT)
                .send()
                .await;
        }
    }
}

/// An open `text/event-stream` answer, read an event at a time.
struct EventStream {
    response: Response,
    /// Bytes read but not yet split into lines.
    pending: Vec<u8>,
    /// The `data:` lines of the event being read.
    data: Vec<String>,
}

impl EventStream {
    fn new(response: Response) -> Self {
        Self {
            response,
            pending: Vec::new(),
            data: Vec::new(),
        }
    }

    /// The data of the next event that has any; `None` once the stream ends.
    async fn next_data(&mut self) -> Result<Option<String>, reqwest::Error> {
        loop {
            while let Some(end) = self.pending.iter().position(|&byte| byte == b'\n') {
                let line: Vec<u8> = self.pending.drain(..=end).collect();
                let line = String::from_utf8_lossy(&line);
                if let Some(data) = event_line(&mut self.data, line.trim_end_matches(['\r', '\n']))
                {
                    return Ok(Some(data));
                }
            }
            match self.response.chunk().await? {
                Some(chunk) => self.pending.extend_from_slice(&chunk),
                None => {
                    // A last event without its blank line still counts.
                    let data = std::mem::take(&mut self.data);
                    return Ok((!data.is_empty()).then(|| data.join("\n")));
                }
            }
        }
    }
}

/// Take one line of an event stream into `data`; a blank line ends the event and gives its data,
/// if it had any. Fields other than `data` (`event`, `id`, `retry`) and comments are skipped.
fn event_line(data: &mut Vec<String>, line: &str) -> Option<String> {
    if line.is_empty() {
        let data = std::mem::take(data);
        return (!data.is_empty()).then(|| data.join("\n"));
    }
    if let Some(value) = line.strip_prefix("data:") {
        data.push(value.strip_prefix(' ').unwrap_or(value).to_owned());
    }
    None
}

/// `url` with its query and fragment dropped, for errors.
fn redact_query(url: &str) -> String {
    reqwest::Url::parse(url).map_or_else(
        |_| "<invalid url>".to_owned(),
        |mut parsed| {
            parsed.set_query(None);
            parsed.set_fragment(None);
            parsed.into()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A client for plain HTTP: the workspace's reqwest has TLS but no default crypto provider.
    pub(crate) fn plain_client() -> reqwest::Client {
        let tls = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .expect("ring supports the default versions")
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth();
        reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .build()
            .expect("a plain client builds")
    }

    #[test]
    fn an_event_is_its_data_lines_joined() {
        let mut data = Vec::new();
        let lines = [
            ": keep-alive",
            "event: message",
            "id: 7",
            "data: {\"a\":",
            "data:1}",
            "",
        ];
        let events: Vec<String> = lines
            .iter()
            .filter_map(|line| event_line(&mut data, line))
            .collect();
        assert_eq!(events, vec!["{\"a\":\n1}".to_owned()]);
        assert_eq!(event_line(&mut data, ""), None, "an empty event is skipped");
    }

    #[test]
    fn an_error_never_shows_the_query() {
        assert_eq!(
            redact_query("https://mcp.example.com/mcp?token=abc#x"),
            "https://mcp.example.com/mcp"
        );
        assert_eq!(redact_query("not a url"), "<invalid url>");
    }

    #[test]
    fn a_header_that_cannot_be_sent_is_named_without_its_value() {
        let headers = BTreeMap::from([("X-Key".to_owned(), SecretValue::new("bad\nvalue"))]);
        let Err(AppError::Start(text)) =
            Http::new(plain_client(), "http://127.0.0.1:1/mcp", &headers)
        else {
            panic!("an invalid header is refused");
        };
        assert!(text.contains("X-Key") && !text.contains("bad"), "{text}");
    }
}
