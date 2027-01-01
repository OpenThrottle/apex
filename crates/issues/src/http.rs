//! The HTTP side of the API-backed trackers (Linear, Jira Cloud): one TLS client set up the way
//! the Bitbucket forge's is, and a JSON request that can be cancelled.

use std::sync::Arc;
use std::time::Duration;

use reqwest::StatusCode;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::IssueError;

/// How long one request may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// A client on the platform's certificate verifier, with the ring provider (as ot-oauth and the
/// Bitbucket forge set it up), no proxies.
pub(crate) fn client() -> Result<reqwest::Client, IssueError> {
    use rustls_platform_verifier::BuilderVerifierExt as _;
    let setup =
        |err: &dyn std::fmt::Display| IssueError::Failed(format!("could not set up TLS: {err}"));
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|err| setup(&err))?
    .with_platform_verifier()
    .map_err(|err| setup(&err))?
    .with_no_client_auth();
    reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .timeout(REQUEST_TIMEOUT)
        .user_agent(concat!("OpenThrottle/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|err| setup(&err))
}

/// Send `request`; the response's status and its JSON body (`Null` when it has none or it is not
/// JSON). Only a failure to reach the service is an error here: the caller reads the status.
pub(crate) async fn send(
    service: &str,
    request: reqwest::RequestBuilder,
    cancel: &CancellationToken,
) -> Result<(StatusCode, Value), IssueError> {
    let (status, bytes) = tokio::select! {
        result = async {
            let response = request.send().await?;
            let status = response.status();
            response.bytes().await.map(|bytes| (status, bytes))
        } => result.map_err(|err| unreached(service, err))?,
        () = cancel.cancelled() => return Err(IssueError::Cancelled),
    };
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, json))
}

/// A request that got no answer, with its root cause: reqwest's own words are only "error sending
/// request", whether the name did not resolve, there was no route or TLS failed.
fn unreached(service: &str, err: reqwest::Error) -> IssueError {
    let err = err.without_url();
    let mut root: &dyn std::error::Error = &err;
    while let Some(source) = root.source() {
        root = source;
    }
    let (said, cause) = (err.to_string(), root.to_string());
    IssueError::Failed(if said == cause {
        format!("could not reach {service}: {said}")
    } else {
        format!("could not reach {service}: {said}: {cause}")
    })
}

#[cfg(test)]
pub(crate) mod mock {
    //! A local HTTP server that answers each request with a handler and records it.

    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    /// One request the mock saw.
    #[derive(Clone, Debug)]
    pub(crate) struct Seen {
        pub method: String,
        pub target: String,
        pub authorization: Option<String>,
        pub body: String,
    }

    impl Seen {
        /// The body as JSON (`Null` when it is not).
        pub(crate) fn json(&self) -> serde_json::Value {
            serde_json::from_str(&self.body).unwrap_or(serde_json::Value::Null)
        }
    }

    /// A handler's reply: the status, the body, and how long to wait before sending it.
    type Handler = dyn Fn(&Seen) -> (u16, String, Duration) + Send + Sync;

    #[derive(Debug)]
    pub(crate) struct Mock {
        pub url: String,
        seen: Arc<Mutex<Vec<Seen>>>,
    }

    impl Mock {
        pub(crate) async fn start(
            handler: impl Fn(&Seen) -> (u16, String) + Send + Sync + 'static,
        ) -> std::io::Result<Self> {
            Self::start_delayed(move |seen| {
                let (status, reply) = handler(seen);
                (status, reply, Duration::ZERO)
            })
            .await
        }

        /// Like [`Mock::start`], but the handler also says how long to hold its reply. The wait is
        /// an async sleep on that request's own task, so a slow reply delays only itself and never
        /// blocks a runtime thread the client or its timers need.
        pub(crate) async fn start_delayed(
            handler: impl Fn(&Seen) -> (u16, String, Duration) + Send + Sync + 'static,
        ) -> std::io::Result<Self> {
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let url = format!("http://{}", listener.local_addr()?);
            let seen = Arc::new(Mutex::new(Vec::new()));
            let handler: Arc<Handler> = Arc::new(handler);
            let log = Arc::clone(&seen);
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    let (handler, log) = (Arc::clone(&handler), Arc::clone(&log));
                    tokio::spawn(async move {
                        let mut raw = Vec::new();
                        let mut chunk = [0_u8; 4096];
                        let (head, mut body) = loop {
                            let Ok(n) = stream.read(&mut chunk).await else {
                                return;
                            };
                            if n == 0 {
                                return;
                            }
                            raw.extend_from_slice(&chunk[..n]);
                            if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                                break (
                                    String::from_utf8_lossy(&raw[..at]).into_owned(),
                                    raw[at + 4..].to_vec(),
                                );
                            }
                        };
                        let header = |name: &str| {
                            head.lines().find_map(|line| {
                                let (key, value) = line.split_once(':')?;
                                key.eq_ignore_ascii_case(name)
                                    .then(|| value.trim().to_owned())
                            })
                        };
                        let length: usize = header("content-length")
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(0);
                        while body.len() < length {
                            let Ok(n) = stream.read(&mut chunk).await else {
                                return;
                            };
                            if n == 0 {
                                break;
                            }
                            body.extend_from_slice(&chunk[..n]);
                        }
                        let mut first = head.lines().next().unwrap_or_default().split(' ');
                        let request = Seen {
                            method: first.next().unwrap_or_default().to_owned(),
                            target: first.next().unwrap_or_default().to_owned(),
                            authorization: header("authorization"),
                            body: String::from_utf8_lossy(&body).into_owned(),
                        };
                        let (status, reply, delay) = handler(&request);
                        if let Ok(mut log) = log.lock() {
                            log.push(request);
                        }
                        if !delay.is_zero() {
                            tokio::time::sleep(delay).await;
                        }
                        let response = format!(
                            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n\
                             Content-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                            reply.len()
                        );
                        let _ = stream.write_all(response.as_bytes()).await;
                        let _ = stream.shutdown().await;
                    });
                }
            });
            Ok(Self { url, seen })
        }

        pub(crate) fn seen(&self) -> Vec<Seen> {
            self.seen
                .lock()
                .map(|seen| seen.clone())
                .unwrap_or_default()
        }
    }
}
