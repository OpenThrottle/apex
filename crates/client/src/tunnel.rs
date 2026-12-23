//! A paired client's end of the preview tunnel (plan 01a27bad, `ot_api::TUNNEL_PATH`): a
//! listener on this device's loopback that a webview loads as if it were the dev server.
//!
//! [`open_preview_tunnel`] binds `127.0.0.1:0` here. Each connection a webview makes to it opens
//! one TCP+TLS connection to the daemon (pinned, with the device token, as the API does), asks
//! for the tunnel to the tab's port, and then carries the webview's bytes both ways untouched:
//! the daemon speaks HTTP to the dev server and rewrites what needs rewriting. A refusal (a port
//! the thread may not reach) or a daemon that cannot be reached becomes a plain-text HTTP answer
//! to the webview, so the page says why. Dropping the [`PreviewTunnel`] stops the listener and
//! every connection through it.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;

use ot_api::domain::BrowserTabId;
use ot_api::domain::ChatId;
use ot_api::{
    TUNNEL_FORWARD_HEADER, TUNNEL_PATH, TUNNEL_PORT_HEADER, TUNNEL_PROTOCOL, TUNNEL_TAB_HEADER,
};
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tokio_rustls::TlsConnector;

use crate::{CONNECT_TIMEOUT, ConnectError, pinned_connector};

/// The longest answer head the daemon sends to a tunnel's request.
const MAX_HEAD: usize = 16 * 1024;
/// The longest refusal text passed on to the webview.
const MAX_REFUSAL: usize = 64 * 1024;

/// Where and as whom a paired device reaches the daemon: what a tunnel needs.
#[derive(Clone)]
pub struct TunnelEndpoint {
    /// The daemon's `host:port` addresses, tried in order.
    pub addresses: Vec<String>,
    pub fingerprint: String,
    pub token: String,
}

impl std::fmt::Debug for TunnelEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TunnelEndpoint")
            .field("addresses", &self.addresses)
            .field("fingerprint", &self.fingerprint)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// An open tunnel: a webview loads `http://<local>/…` for the dev server's pages. Dropping it
/// closes the listener and every connection through it.
#[derive(Debug)]
pub struct PreviewTunnel {
    local: SocketAddr,
    task: tokio::task::AbortHandle,
}

impl PreviewTunnel {
    /// The loopback address the webview loads.
    #[must_use]
    pub const fn local(&self) -> SocketAddr {
        self.local
    }

    /// `http://127.0.0.1:<port>`: the origin that stands for the dev server on this device.
    #[must_use]
    pub fn origin(&self) -> String {
        format!("http://{}", self.local)
    }
}

impl Drop for PreviewTunnel {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Open a tunnel to `port` on the daemon's machine for browser tab `tab_id`. Only the listener is
/// made here; the daemon checks the port on each connection through it.
pub async fn open_preview_tunnel(
    endpoint: &TunnelEndpoint,
    tab_id: BrowserTabId,
    port: u16,
) -> Result<PreviewTunnel, ConnectError> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|err| ConnectError::Io("127.0.0.1".to_owned(), err))?;
    serve_tunnel(
        endpoint,
        listener,
        upgrade_request(&endpoint.token, tab_id, port),
    )
}

/// How many ports after the wanted one a port forward tries when it is taken.
const FORWARD_PORT_SPAN: u16 = 100;

/// Forward `port` on the daemon's machine to a loopback port on this one (plan 01a2a1cb, R14):
/// the same number when it is free, otherwise the next free one. `chat` names the thread whose
/// printed dev server it is, if it is one (the daemon then asks for `operate` instead of
/// `terminal`). A browser or `curl` outside the app reaches the port at `http://localhost:<n>`.
/// Dropping the [`PreviewTunnel`] closes the listener and every connection through it.
pub async fn open_port_forward(
    endpoint: &TunnelEndpoint,
    chat: Option<ChatId>,
    port: u16,
) -> Result<PreviewTunnel, ConnectError> {
    let mut last = None;
    let mut listener = None;
    for candidate in port..=port.saturating_add(FORWARD_PORT_SPAN) {
        match TcpListener::bind((Ipv4Addr::LOCALHOST, candidate)).await {
            Ok(bound) => {
                listener = Some(bound);
                break;
            }
            Err(err) => last = Some(err),
        }
    }
    let Some(listener) = listener else {
        let err = last.unwrap_or_else(|| std::io::Error::other("no free port"));
        return Err(ConnectError::Io(format!("127.0.0.1:{port}"), err));
    };
    let chat = chat.map_or_else(|| "any".to_owned(), |chat| chat.to_string());
    let request = format!(
        "GET {TUNNEL_PATH} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {}\r\n\
         Connection: Upgrade\r\nUpgrade: {TUNNEL_PROTOCOL}\r\n{TUNNEL_FORWARD_HEADER}: {chat}\r\n\
         {TUNNEL_PORT_HEADER}: {port}\r\n\r\n",
        endpoint.token
    )
    .into_bytes();
    // Ask once now, so a refusal (a port this device may not forward) is said here, not left to
    // the first connection through the listener.
    let connector = pinned_connector(&endpoint.fingerprint)?;
    let mut last = ConnectError::Timeout("no daemon address is known".to_owned());
    let mut reached = false;
    for address in &endpoint.addresses {
        match tokio::time::timeout(CONNECT_TIMEOUT, open(address, &connector, &request)).await {
            Ok(Ok(Opened::Tunnel(..))) => {
                reached = true;
                break;
            }
            Ok(Ok(Opened::Refused { reason, .. })) => return Err(ConnectError::Refused(reason)),
            Ok(Err(err)) => last = err,
            Err(_) => last = ConnectError::Timeout(address.clone()),
        }
    }
    if !reached {
        return Err(last);
    }
    serve_tunnel(endpoint, listener, request)
}

/// Accept on `listener`, each connection going through the daemon with `request`.
fn serve_tunnel(
    endpoint: &TunnelEndpoint,
    listener: TcpListener,
    request: Vec<u8>,
) -> Result<PreviewTunnel, ConnectError> {
    let connector = pinned_connector(&endpoint.fingerprint)?;
    let local = listener
        .local_addr()
        .map_err(|err| ConnectError::Io("127.0.0.1".to_owned(), err))?;
    let request = Arc::new(request);
    let addresses = Arc::new(endpoint.addresses.clone());
    let task = tokio::spawn(async move {
        // Each connection's task, so dropping the tunnel ends them too.
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                accepted = listener.accept() => match accepted {
                    Ok((stream, _)) => {
                        let _ = stream.set_nodelay(true);
                        connections.spawn(forward(
                            stream,
                            connector.clone(),
                            Arc::clone(&addresses),
                            Arc::clone(&request),
                        ));
                    }
                    Err(_) => return,
                },
                Some(_) = connections.join_next(), if !connections.is_empty() => {}
            }
        }
    });
    Ok(PreviewTunnel {
        local,
        task: task.abort_handle(),
    })
}

/// The upgrade request a tunnel's connection opens with.
fn upgrade_request(token: &str, tab_id: BrowserTabId, port: u16) -> Vec<u8> {
    format!(
        "GET {TUNNEL_PATH} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\
         Connection: Upgrade\r\nUpgrade: {TUNNEL_PROTOCOL}\r\n{TUNNEL_TAB_HEADER}: {tab_id}\r\n\
         {TUNNEL_PORT_HEADER}: {port}\r\n\r\n"
    )
    .into_bytes()
}

/// One webview connection: through the daemon, or a plain-text answer saying why not.
async fn forward(
    mut webview: TcpStream,
    connector: TlsConnector,
    addresses: Arc<Vec<String>>,
    request: Arc<Vec<u8>>,
) {
    let mut last = "no daemon address is known".to_owned();
    for address in addresses.iter() {
        let opened =
            tokio::time::timeout(CONNECT_TIMEOUT, open(address, &connector, &request)).await;
        match opened {
            Ok(Ok(Opened::Tunnel(mut daemon, early))) => {
                if !early.is_empty() && webview.write_all(&early).await.is_err() {
                    return;
                }
                let _ = tokio::io::copy_bidirectional(&mut webview, &mut daemon).await;
                return;
            }
            Ok(Ok(Opened::Refused { status, reason })) => {
                answer(&mut webview, status, &reason).await;
                return;
            }
            Ok(Err(err)) => last = err.to_string(),
            Err(_) => last = format!("timed out reaching the daemon at {address}"),
        }
    }
    answer(
        &mut webview,
        502,
        &format!("Could not reach the host's OpenThrottle daemon: {last}"),
    )
    .await;
}

/// What the daemon said to a tunnel's request.
enum Opened<S> {
    /// Upgraded: the stream, and any bytes that came after the answer's head.
    Tunnel(S, Vec<u8>),
    Refused {
        status: u16,
        reason: String,
    },
}

/// Connect to the daemon at `address` and ask for the tunnel.
async fn open(
    address: &str,
    connector: &TlsConnector,
    request: &[u8],
) -> Result<Opened<impl AsyncRead + AsyncWrite + Unpin + use<>>, ConnectError> {
    let tcp = TcpStream::connect(address)
        .await
        .map_err(|err| ConnectError::Io(address.to_owned(), err))?;
    let _ = tcp.set_nodelay(true);
    // The name is never checked (the pin is), but the handshake needs one to send.
    let name = ServerName::try_from("localhost")
        .map_err(|err| ConnectError::Io(address.to_owned(), std::io::Error::other(err)))?;
    let mut tls = connector
        .connect(name, tcp)
        .await
        .map_err(|err| ConnectError::Tls(address.to_owned(), err))?;
    let io = |err| ConnectError::Io(address.to_owned(), err);
    tls.write_all(request).await.map_err(io)?;
    tls.flush().await.map_err(io)?;
    let (head, rest) = read_head(&mut tls).await.map_err(io)?;
    let (status, length) = parse_head(&head).ok_or_else(|| {
        io(std::io::Error::other(
            "the daemon's answer to the tunnel was not HTTP",
        ))
    })?;
    if status == 101 {
        return Ok(Opened::Tunnel(tls, rest));
    }
    // Read the refusal's text, as much as it says it has (bounded).
    let want = length.unwrap_or(0).min(MAX_REFUSAL);
    let mut body = rest;
    while body.len() < want {
        let mut chunk = [0_u8; 4096];
        match tls.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
        }
    }
    body.truncate(want);
    Ok(Opened::Refused {
        status,
        reason: String::from_utf8_lossy(&body).into_owned(),
    })
}

/// Read up to the end of an HTTP answer's head: the head, and what came after it.
async fn read_head<S: AsyncRead + Unpin>(stream: &mut S) -> std::io::Result<(Vec<u8>, Vec<u8>)> {
    let mut buf = Vec::new();
    loop {
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buf.split_off(end + 4);
            return Ok((buf, rest));
        }
        if buf.len() > MAX_HEAD {
            return Err(std::io::Error::other(
                "the daemon's answer head is too long",
            ));
        }
        let mut chunk = [0_u8; 2048];
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

/// The status and `Content-Length` of an answer's head.
fn parse_head(head: &[u8]) -> Option<(u16, Option<usize>)> {
    let text = std::str::from_utf8(head).ok()?;
    let mut lines = text.split("\r\n");
    let status = lines
        .next()?
        .strip_prefix("HTTP/1.")?
        .split(' ')
        .nth(1)?
        .parse::<u16>()
        .ok()?;
    let length = lines.find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case("content-length")
            .then(|| value.trim().parse::<usize>().ok())
            .flatten()
    });
    Some((status, length))
}

/// A plain-text answer to the webview, then close. Its request is read first: closing a socket
/// with unread bytes resets it, and the webview would show that instead of the answer.
async fn answer(webview: &mut TcpStream, status: u16, text: &str) {
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), read_head(webview)).await;
    let reason = match status {
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        401 => "Unauthorized",
        _ => "Bad Gateway",
    };
    let message = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Content-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n{text}",
        text.len()
    );
    let _ = webview.write_all(message.as_bytes()).await;
    let _ = webview.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_head_gives_its_status_and_length() {
        assert_eq!(
            parse_head(b"HTTP/1.1 101 Switching Protocols\r\nupgrade: ot-tunnel\r\n\r\n"),
            Some((101, None))
        );
        assert_eq!(
            parse_head(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 12\r\n\r\n"),
            Some((403, Some(12)))
        );
        assert_eq!(parse_head(b"SSH-2.0-OpenSSH\r\n\r\n"), None);
    }

    #[test]
    fn the_upgrade_request_names_the_tab_and_port() {
        let tab = BrowserTabId::new_v7();
        let text = String::from_utf8(upgrade_request("t.k", tab, 5173)).unwrap_or_default();
        assert!(text.starts_with("GET /tunnel HTTP/1.1\r\n"), "{text}");
        assert!(text.contains("Authorization: Bearer t.k\r\n"), "{text}");
        assert!(text.contains("Upgrade: ot-tunnel\r\n"), "{text}");
        assert!(
            text.contains(&format!("x-ot-tunnel-tab: {tab}\r\n")),
            "{text}"
        );
        assert!(text.contains("x-ot-tunnel-port: 5173\r\n"), "{text}");
        assert!(text.ends_with("\r\n\r\n"), "{text}");
    }
}
