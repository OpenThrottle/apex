//! The relay route (plan 01a2a1cb, R2; it amends ADR-15). The relay is a blind splice: this side
//! opens a WebSocket to `wss://<relay>/c/<account>`, and the bytes of the binary messages are the
//! bytes of a TLS session with the daemon behind it, which the caller runs pinned exactly as on
//! any other route. The relay never sees a key, a token or a byte of plaintext.
//!
//! `ws://` is allowed only to a loopback host (a relay run locally with `wrangler dev`, tests).

use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, DuplexStream};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::Message;
use url::Url;

/// Anything a WebSocket can run over.
pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// A WebSocket to a relay.
pub type Socket = tokio_tungstenite::WebSocketStream<Box<dyn Io>>;

/// Bytes buffered between the socket's pump and the TLS session on top of it.
const BUFFER: usize = 64 * 1024;

/// Why the relay could not be reached.
#[derive(Debug, thiserror::Error)]
pub enum DialError {
    #[error("{0} is not a relay address: {1}")]
    Address(String, &'static str),
    #[error("could not reach the relay: {0}")]
    Io(#[source] std::io::Error),
    #[error("the relay's certificate was refused: {0}")]
    Tls(#[source] std::io::Error),
    #[error("the relay did not accept the connection: {0}")]
    Upgrade(String),
}

impl DialError {
    /// Whether the relay was reached but would not carry this connection (for example, this Mac is
    /// not connected to it): the trace says "rejected", not "unreachable".
    #[must_use]
    pub fn rejected(&self) -> bool {
        matches!(self, Self::Upgrade(_))
    }
}

/// The client address of a relay account: `<relay url>/c/<account>`.
#[must_use]
pub fn client_address(relay_url: &str, account: &str) -> String {
    format!("{}/c/{account}", relay_url.trim_end_matches('/'))
}

/// The address `otd` dials: `<relay url>/o/<account>`.
#[must_use]
pub fn otd_address(relay_url: &str, account: &str) -> String {
    format!("{}/o/{account}", relay_url.trim_end_matches('/'))
}

/// Whether `address` is a relay route's address.
#[must_use]
pub fn is_relay_address(address: &str) -> bool {
    address.starts_with("wss://") || address.starts_with("ws://")
}

/// Check that `url` is a relay URL: `wss://`, or `ws://` to a loopback host.
///
/// # Errors
/// What is wrong with it.
pub fn check_url(url: &str) -> Result<Url, DialError> {
    let parsed = Url::parse(url).map_err(|_| DialError::Address(url.to_owned(), "not a URL"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| DialError::Address(url.to_owned(), "it has no host"))?;
    match parsed.scheme() {
        "wss" => Ok(parsed),
        "ws" => {
            let loopback = host == "localhost"
                || host
                    .trim_matches(['[', ']'])
                    .parse::<IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback());
            if loopback {
                Ok(parsed)
            } else {
                Err(DialError::Address(
                    url.to_owned(),
                    "plain ws:// is only for a relay on this machine; use wss://",
                ))
            }
        }
        _ => Err(DialError::Address(
            url.to_owned(),
            "it must start with wss://",
        )),
    }
}

fn tls_config() -> Result<ClientConfig, DialError> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = rustls_platform_verifier::Verifier::new(provider.clone())
        .map_err(|err| DialError::Tls(std::io::Error::other(err)))?;
    Ok(ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|err| DialError::Tls(std::io::Error::other(err)))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth())
}

/// Open the WebSocket at `url` (TLS verified against the platform's roots for `wss://`).
///
/// # Errors
/// The address, the network, the certificate or the relay's refusal.
pub async fn dial(url: &str, timeout: Duration) -> Result<Socket, DialError> {
    let parsed = check_url(url)?;
    let host = parsed.host_str().unwrap_or_default().to_owned();
    let port = parsed.port_or_known_default().unwrap_or(443);
    let work = async {
        let tcp = TcpStream::connect((host.trim_matches(['[', ']']), port))
            .await
            .map_err(DialError::Io)?;
        let _ = tcp.set_nodelay(true);
        let io: Box<dyn Io> = if parsed.scheme() == "wss" {
            let name = ServerName::try_from(host.clone())
                .map_err(|err| DialError::Tls(std::io::Error::other(err)))?;
            let tls = TlsConnector::from(Arc::new(tls_config()?))
                .connect(name, tcp)
                .await
                .map_err(DialError::Tls)?;
            Box::new(tls)
        } else {
            Box::new(tcp)
        };
        tokio_tungstenite::client_async(url, io)
            .await
            .map(|(socket, _)| socket)
            .map_err(|err| DialError::Upgrade(err.to_string()))
    };
    tokio::time::timeout(timeout, work)
        .await
        .map_err(|_| DialError::Io(std::io::ErrorKind::TimedOut.into()))?
}

/// The bytes of a relay socket as a stream: what is written is sent as binary messages, and what
/// arrives is read. A task pumps both ways until either side ends.
#[must_use]
pub fn into_io(socket: Socket) -> DuplexStream {
    into_io_tracked(socket).0
}

/// [`into_io`], and a flag that is set once the other end has sent anything. A relay that closes
/// the stream before a single byte came back had no Mac connected to splice it to.
#[must_use]
pub fn into_io_tracked(socket: Socket) -> (DuplexStream, Arc<AtomicBool>) {
    let (mine, theirs) = tokio::io::duplex(BUFFER);
    let heard = Arc::new(AtomicBool::new(false));
    tokio::spawn(pump(socket, theirs, heard.clone()));
    (mine, heard)
}

async fn pump(socket: Socket, mut local: DuplexStream, heard: Arc<AtomicBool>) {
    let (mut sink, mut stream) = socket.split();
    let mut buffer = vec![0u8; 16 * 1024];
    loop {
        tokio::select! {
            message = stream.next() => match message {
                Some(Ok(Message::Binary(data))) => {
                    heard.store(true, Ordering::SeqCst);
                    if local.write_all(&data).await.is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
            read = local.read(&mut buffer) => match read {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if sink.send(Message::binary(buffer[..n].to_vec())).await.is_err() {
                        break;
                    }
                }
            },
        }
    }
    let _ = local.shutdown().await;
    let _ = sink.close().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_ws_is_for_loopback_only() {
        assert!(check_url("wss://relay.example.com/c/ab").is_ok());
        assert!(check_url("ws://127.0.0.1:8787/c/ab").is_ok());
        assert!(check_url("ws://localhost:8787/c/ab").is_ok());
        assert!(check_url("ws://relay.example.com/c/ab").is_err());
        assert!(check_url("https://relay.example.com").is_err());
        assert!(check_url("nonsense").is_err());
    }

    #[test]
    fn the_two_addresses_of_an_account() {
        assert_eq!(
            client_address("wss://relay.example.com/", "ab"),
            "wss://relay.example.com/c/ab"
        );
        assert_eq!(otd_address("wss://r.example", "ab"), "wss://r.example/o/ab");
        assert!(is_relay_address("wss://r.example/c/ab"));
        assert!(!is_relay_address("192.168.1.2:7420"));
    }
}
