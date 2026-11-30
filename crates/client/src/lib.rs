//! Typed client for the daemon's API over a Unix socket or TCP+TLS.
//!
//! [`connect_unix`] and [`connect_tcp`] return a jsonrpsee [`Client`], which implements
//! [`OtApiClient`]: every API method, typed, including the subscriptions. TLS on TCP comes with
//! phone pairing (ADR-15); until then TCP is plain WebSocket.

use std::net::SocketAddr;
use std::path::Path;

use jsonrpsee::async_client::ClientBuilder;
use jsonrpsee::client_transport::ws::{Url, WsHandshakeError, WsTransportClientBuilder};
use tokio::net::{TcpStream, UnixStream};

pub use jsonrpsee::async_client::Client;
pub use jsonrpsee::core::ClientError;
pub use jsonrpsee::core::client::Subscription;
pub use ot_api::{OtApiClient, TaskStatusChanged, codes, domain};

/// Why a connection could not be made.
#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error("could not reach the daemon at {0}: {1}")]
    Io(String, #[source] std::io::Error),
    #[error("WebSocket handshake with the daemon failed: {0}")]
    Handshake(#[from] WsHandshakeError),
}

/// Connect over the daemon's local Unix socket.
pub async fn connect_unix(path: &Path) -> Result<Client, ConnectError> {
    let stream = UnixStream::connect(path)
        .await
        .map_err(|err| ConnectError::Io(path.display().to_string(), err))?;
    over(stream).await
}

/// Connect over TCP, for clients off this machine.
pub async fn connect_tcp(addr: SocketAddr) -> Result<Client, ConnectError> {
    let stream = TcpStream::connect(addr)
        .await
        .map_err(|err| ConnectError::Io(addr.to_string(), err))?;
    let _ = stream.set_nodelay(true);
    over(stream).await
}

async fn over<S>(stream: S) -> Result<Client, ConnectError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    // The host only fills the HTTP upgrade request; the stream is already connected.
    let url = Url::parse("ws://localhost")
        .map_err(|err| ConnectError::Io("ws://localhost".to_owned(), std::io::Error::other(err)))?;
    let (sender, receiver) = WsTransportClientBuilder::default()
        .build_with_stream(url, stream)
        .await?;
    Ok(ClientBuilder::default().build_with_tokio(sender, receiver))
}
