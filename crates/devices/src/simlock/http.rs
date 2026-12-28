//! The way to a gateway: HTTPS for its calls and streams, and a WebSocket over the same TLS for input.
//! Nothing here can speak plain HTTP, and no redirect is followed, so the token reaches the gateway
//! the user named or nobody.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use reqwest::header::{AUTHORIZATION, HeaderValue};
use rustls::pki_types::ServerName;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::{Error as SocketError, Message};

use super::PoolAddress;
use super::gateway::{Body, Call, Reply, Socket, Stream, Transport};
use crate::run::BoxFuture;

const CONNECT_LIMIT: Duration = Duration::from_secs(10);
/// Finds out that a stream's other end is gone while the screen does not change.
const KEEPALIVE: Duration = Duration::from_secs(20);
/// The longest answer to a call that is taken: a screenshot is the largest there is.
const LONGEST_ANSWER: usize = 64 * 1024 * 1024;
/// How much of a stream or a socket waits for its reader.
const BACKLOG: usize = 64;

/// An agent token of a Simlock gateway. It is never shown: its `Debug` says nothing.
#[derive(Clone)]
pub struct PoolToken(HeaderValue);

impl PoolToken {
    /// Read a token as a user pastes it.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("Enter an agent token of the gateway".to_owned());
        }
        let fits = text.len() <= 1024 && text.bytes().all(|byte| byte.is_ascii_graphic());
        let header = HeaderValue::from_str(&format!("Bearer {text}"));
        let mut header = header
            .ok()
            .filter(|_| fits)
            .ok_or("That is not an agent token: paste what `simlock token create` printed")?;
        header.set_sensitive(true);
        Ok(Self(header))
    }

    /// Whether it is this one, for the made-up pool.
    pub(super) fn is(&self, text: &str) -> bool {
        self.0.as_bytes().strip_prefix(b"Bearer ") == Some(text.as_bytes())
    }
}

impl std::fmt::Debug for PoolToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PoolToken(..)")
    }
}

/// The real way to a gateway.
pub(crate) fn connect(
    address: &PoolAddress,
    token: &PoolToken,
) -> Result<Arc<dyn Transport>, String> {
    Ok(Arc::new(Https::new(address, token, platform_tls()?)?))
}

/// TLS with the platform's certificate verifier, as the issue trackers' (`ot-issues`).
fn platform_tls() -> Result<rustls::ClientConfig, String> {
    use rustls_platform_verifier::BuilderVerifierExt as _;
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|err| tls_failed(&err))?
    .with_platform_verifier()
    .map_err(|err| tls_failed(&err))?
    .with_no_client_auth();
    Ok(tls)
}

fn tls_failed(err: &dyn std::fmt::Display) -> String {
    format!("TLS could not be set up: {err}")
}

pub(super) struct Https {
    address: PoolAddress,
    token: PoolToken,
    client: reqwest::Client,
    tls: tokio_rustls::TlsConnector,
}

impl Https {
    pub(super) fn new(
        address: &PoolAddress,
        token: &PoolToken,
        tls: rustls::ClientConfig,
    ) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .tls_backend_preconfigured(tls.clone())
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .connect_timeout(CONNECT_LIMIT)
            .tcp_keepalive(KEEPALIVE)
            .user_agent(concat!("OpenThrottle/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|err| tls_failed(&err))?;
        Ok(Self {
            address: address.clone(),
            token: token.clone(),
            client,
            tls: tokio_rustls::TlsConnector::from(Arc::new(tls)),
        })
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let url = format!("{}{path}", self.address.url());
        let request = self.client.request(method, url);
        request.header(AUTHORIZATION, self.token.0.clone())
    }

    async fn answer(&self, call: Call) -> Result<Reply, String> {
        let method = reqwest::Method::from_bytes(call.method.as_bytes());
        let method = method.map_err(|err| err.to_string())?;
        let request = self.request(method, &call.path).timeout(call.limit);
        let request = match call.body {
            Body::None => request,
            Body::Json(json) => request.json(&json),
            Body::Bytes(bytes) => request
                .header("content-type", "application/octet-stream")
                .body(bytes),
        };
        read(request.send().await.map_err(|err| said(&err))?).await
    }

    async fn open(&self, path: &str) -> Result<Stream, String> {
        let request = self.request(reqwest::Method::GET, path).send();
        // Only the answer's start has a limit.
        let response = tokio::time::timeout(Duration::from_secs(60), request)
            .await
            .map_err(|_| "it did not answer in time".to_owned())?;
        let mut response = response.map_err(|err| said(&err))?;
        if !response.status().is_success() {
            return Ok(Stream::Refused(read(response).await?));
        }
        let (chunks, incoming) = mpsc::channel(BACKLOG);
        tokio::spawn(async move {
            loop {
                let chunk = tokio::select! {
                    chunk = response.chunk() => chunk,
                    () = chunks.closed() => return,
                };
                let chunk = match chunk {
                    Ok(Some(chunk)) => Ok(chunk.to_vec()),
                    Ok(None) => return,
                    Err(err) => Err(said(&err)),
                };
                let last = chunk.is_err();
                if chunks.send(chunk).await.is_err() || last {
                    return;
                }
            }
        });
        Ok(Stream::Open(incoming))
    }

    async fn dial(&self, path: &str) -> Result<Socket, String> {
        let text = |err: &dyn std::fmt::Display| err.to_string();
        let mut request = format!("wss://{}{path}", self.address.name())
            .into_client_request()
            .map_err(|err| text(&err))?;
        let token = self.token.0.clone();
        request.headers_mut().insert(AUTHORIZATION, token);
        let host = request.uri().host().unwrap_or_default();
        let host = host.trim_matches(['[', ']']).to_owned();
        let port = request.uri().port_u16().unwrap_or(443);
        let name = ServerName::try_from(host.clone()).map_err(|err| text(&err))?;
        let tcp = tokio::net::TcpStream::connect((host.as_str(), port)).await;
        let tcp = tcp.map_err(|err| text(&err))?;
        // Each touch is on its way at once.
        let _ = tcp.set_nodelay(true);
        let tls = self.tls.connect(name, tcp).await;
        let tls = tls.map_err(|err| text(&err))?;
        let socket = tokio_tungstenite::client_async(request, tls).await;
        let (socket, _) = socket.map_err(|err| match err {
            SocketError::Http(response) => match response.status().as_u16() {
                404 => "input is off there (Simlock's capabilities.input.enabled)".to_owned(),
                status => format!("it answered with status {status}"),
            },
            err => err.to_string(),
        })?;

        let (send, mut outgoing) = mpsc::channel::<Vec<u8>>(BACKLOG);
        let (messages, receive) = mpsc::channel(BACKLOG);
        tokio::spawn(async move {
            let (mut sink, mut stream) = socket.split();
            let why = loop {
                tokio::select! {
                    message = outgoing.recv() => match message {
                        Some(message) => {
                            if let Err(err) = sink.send(Message::Binary(message.into())).await {
                                break err.to_string();
                            }
                        }
                        None => {
                            let _ = sink.close().await;
                            return;
                        }
                    },
                    message = stream.next() => match message {
                        Some(Ok(Message::Binary(message))) => {
                            let _ = messages.send(Ok(message.to_vec())).await;
                        }
                        Some(Ok(Message::Close(frame))) => {
                            let reason = frame.map(|frame| frame.reason.to_string());
                            let reason = reason.filter(|reason| !reason.is_empty());
                            break reason.unwrap_or_else(|| "it closed the connection".to_owned());
                        }
                        Some(Ok(_)) => {}
                        Some(Err(err)) => break err.to_string(),
                        None => break "the connection ended".to_owned(),
                    },
                }
            };
            let _ = messages.send(Err(why)).await;
        });
        Ok(Socket { send, receive })
    }
}

/// All of an answer.
async fn read(mut response: reqwest::Response) -> Result<Reply, String> {
    let status = response.status().as_u16();
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|err| said(&err))? {
        if body.len() + chunk.len() > LONGEST_ANSWER {
            return Err("its answer is too long".to_owned());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Reply { status, body })
}

/// Why a request failed, down to the reason `reqwest` hides behind its own words.
fn said(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        return "it did not answer in time".to_owned();
    }
    let mut cause: &dyn std::error::Error = err;
    while let Some(deeper) = cause.source() {
        cause = deeper;
    }
    cause.to_string()
}

impl Transport for Https {
    fn call(&self, call: Call) -> BoxFuture<'_, Result<Reply, String>> {
        Box::pin(self.answer(call))
    }

    fn stream<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<Stream, String>> {
        Box::pin(self.open(path))
    }

    fn socket<'a>(&'a self, path: &'a str) -> BoxFuture<'a, Result<Socket, String>> {
        Box::pin(async move {
            let limit = CONNECT_LIMIT * 2;
            let dialled = tokio::time::timeout(limit, self.dial(path)).await;
            dialled.unwrap_or_else(|_| Err("it did not answer in time".to_owned()))
        })
    }
}
