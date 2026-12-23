//! The preview tunnel (plan 01a27bad, `ot_api::TUNNEL_PATH`): a paired client loads a dev server
//! on this machine in its own webview, through otd.
//!
//! A tunnel is one TCP+TLS connection from a paired device, authenticated like the API's, whose
//! upgrade request names a browser tab and a port. otd allows it only when the port is one the
//! tab's thread may reach ([`allowed_ports`]): a local `http://` address that a running terminal
//! in one of the thread's checkouts printed (the thread's Running dev servers), or the address of
//! one of the thread's own tabs (what the user typed or opened in its pane). Any other port is
//! refused with a 403, so a phone cannot reach an arbitrary service on the host.
//!
//! Once upgraded, the connection is served as HTTP/1.1: each request goes to `127.0.0.1:<port>`
//! (else `[::1]:<port>`) with `Host` set to the address the user opened (`localhost:5173`,
//! `app.localhost:1355`) and `Origin` and `Referer` moved to that origin, so a dev server that
//! checks them (Vite's allowed hosts, a CSRF check) sees what it would from a browser on this
//! machine. A redirect to that origin comes back as a path. A WebSocket upgrade (hot reload) is
//! proxied too, as bytes once both sides switched.

use std::collections::BTreeSet;
use std::convert::Infallible;
use std::sync::Arc;

use http_body_util::{Either, Full};
use hyper::body::{Bytes, Incoming};
use hyper::{Request, Response, StatusCode, header};
use hyper_util::rt::TokioIo;
use jsonrpsee::server::{HttpBody, HttpRequest, HttpResponse, StopHandle};
use ot_api::domain::{BrowserTabId, ChatId, DeviceId, DeviceScope, DeviceScopes};
use ot_api::{
    TUNNEL_FORWARD_HEADER, TUNNEL_PORT_HEADER, TUNNEL_PROTOCOL, TUNNEL_TAB_HEADER, TerminalStatus,
};
use tokio::net::TcpStream;

use crate::Service;

/// Where a tunnel's requests go, and what they say they are for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TunnelTarget {
    pub port: u16,
    /// The `Host` header a request carries: the address the user opened (`localhost:5173`).
    pub host: String,
    /// The origin `Origin` and `Referer` are moved to (`http://localhost:5173`).
    pub origin: String,
}

/// Why a tunnel was refused: the status and the reason, which the client's webview shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub status: StatusCode,
    pub reason: String,
}

impl Refusal {
    fn new(status: StatusCode, reason: impl Into<String>) -> Self {
        Self {
            status,
            reason: reason.into(),
        }
    }

    fn response(&self) -> HttpResponse {
        let mut response = HttpResponse::new(HttpBody::from(self.reason.clone()));
        *response.status_mut() = self.status;
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("text/plain; charset=utf-8"),
        );
        response
    }
}

/// The ports on this machine a thread may reach through the tunnel: those of the local `http://`
/// addresses among `printed` (its running terminals' URLs) and `opened` (its tabs' addresses).
/// `https://` addresses are left out: the tunnel speaks plain HTTP to the port.
pub(crate) fn allowed_ports<'a>(
    printed: impl IntoIterator<Item = &'a str>,
    opened: impl IntoIterator<Item = &'a str>,
) -> BTreeSet<u16> {
    printed
        .into_iter()
        .chain(opened)
        .filter(|url| ot_terminal::is_local_url(url))
        .filter_map(ot_api::http_host_port)
        .map(|(_, port)| port)
        .collect()
}

/// The `Host` a request to `port` carries for a tab on `tab_url`: the tab's own host when it is a
/// local address on that port (`app.localhost:1355` keeps routing by name), else `localhost`.
/// `0.0.0.0`, where a server listens rather than an address a browser opens, is `localhost`.
fn host_for(tab_url: &str, port: u16) -> String {
    let host = ot_api::http_host_port(tab_url)
        .filter(|(host, tab_port)| {
            *tab_port == port && host != "0.0.0.0" && ot_terminal::is_local_url(tab_url)
        })
        .map_or_else(|| "localhost".to_owned(), |(host, _)| host);
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host
    };
    if port == 80 {
        host
    } else {
        format!("{host}:{port}")
    }
}

impl Service {
    /// The local URLs the running terminals in `chat_id`'s checkouts printed: its dev servers.
    async fn printed_urls(&self, chat_id: ChatId) -> Vec<String> {
        let targets = self
            .store
            .get_chat(chat_id)
            .await
            .ok()
            .flatten()
            .map(|chat| chat.targets)
            .unwrap_or_default();
        self.terminals_list_impl()
            .iter()
            .filter(|t| t.status == TerminalStatus::Running)
            .filter(|t| t.checkout_id.is_some_and(|id| targets.contains(&id)))
            .flat_map(|t| t.urls.clone())
            .collect()
    }

    /// Where a port forward to `port` goes, or why it may not (plan 01a2a1cb, R14): a dev server
    /// that `chat` printed needs `operate`, any other port on this machine needs `terminal`.
    pub(crate) async fn forward_target(
        &self,
        scopes: DeviceScopes,
        chat: Option<ChatId>,
        port: u16,
    ) -> Result<TunnelTarget, Refusal> {
        let detected = match chat {
            Some(chat) => {
                allowed_ports(self.printed_urls(chat).await.iter().map(String::as_str), [])
                    .contains(&port)
            }
            None => false,
        };
        let needed = if detected {
            DeviceScope::Operate
        } else {
            DeviceScope::Terminal
        };
        if !scopes.contains(needed) {
            let what = if detected {
                "a dev server of this thread"
            } else {
                "a port the thread did not print"
            };
            return Err(Refusal::new(
                StatusCode::FORBIDDEN,
                format!(
                    "This device may not forward port {port}, {what}: it needs the `{}` access.",
                    needed.as_str()
                ),
            ));
        }
        let host = if port == 80 {
            "localhost".to_owned()
        } else {
            format!("localhost:{port}")
        };
        Ok(TunnelTarget {
            port,
            origin: format!("http://{host}"),
            host,
        })
    }

    /// Where a tunnel for `tab_id` to `port` goes, or why it may not: the tab must exist, and the
    /// port must be one its thread may reach ([`allowed_ports`]).
    pub(crate) async fn tunnel_target(
        &self,
        tab_id: BrowserTabId,
        port: u16,
    ) -> Result<TunnelTarget, Refusal> {
        let tab = self.store.browser_tab(tab_id).await.map_err(|_| {
            Refusal::new(
                StatusCode::NOT_FOUND,
                "That browser tab is gone. Open the page again.",
            )
        })?;
        let printed = self.printed_urls(tab.chat_id).await;
        let tabs = self
            .store
            .browser_tabs(tab.chat_id)
            .await
            .unwrap_or_default();
        let allowed = allowed_ports(
            printed.iter().map(String::as_str),
            tabs.iter().map(|t| t.url.as_str()),
        );
        if !allowed.contains(&port) {
            return Err(Refusal::new(
                StatusCode::FORBIDDEN,
                format!(
                    "Port {port} on the host is not one of this thread's dev servers. Open its \
                     address in the thread's Browser pane on the host, or run the server in the \
                     thread's terminal."
                ),
            ));
        }
        let host = host_for(&tab.url, port);
        Ok(TunnelTarget {
            port,
            origin: format!("http://{host}"),
            host,
        })
    }
}

/// Answer a tunnel's upgrade request from `device`: a 101 and the proxy on the upgraded
/// connection, or the refusal. The proxy ends with the connection, or when `stop` fires (the
/// daemon stops or the device is revoked).
pub(crate) async fn upgrade(
    service: &Service,
    device: DeviceId,
    scopes: DeviceScopes,
    mut request: HttpRequest,
    stop: StopHandle,
) -> HttpResponse {
    let checked = match tunnel_request(&request) {
        Ok(TunnelAsk::Tab(tab_id, port)) => service.tunnel_target(tab_id, port).await,
        Ok(TunnelAsk::Forward(chat, port)) => service.forward_target(scopes, chat, port).await,
        Err(refusal) => Err(refusal),
    };
    let target = match checked {
        Ok(target) => target,
        Err(refusal) => {
            tracing::info!(%device, reason = %refusal.reason, "preview tunnel refused");
            return refusal.response();
        }
    };
    let upgraded = hyper::upgrade::on(&mut request);
    let target = Arc::new(target);
    tokio::spawn(async move {
        let io = match upgraded.await {
            Ok(io) => io,
            Err(err) => {
                tracing::debug!(%err, "preview tunnel upgrade failed");
                return;
            }
        };
        let serve = hyper::server::conn::http1::Builder::new()
            .serve_connection(
                io,
                hyper::service::service_fn(move |request| proxy(Arc::clone(&target), request)),
            )
            .with_upgrades();
        tokio::select! {
            result = serve => {
                if let Err(err) = result {
                    tracing::debug!(%err, "preview tunnel closed");
                }
            }
            () = stop.shutdown() => {}
        }
    });
    let mut response = HttpResponse::new(HttpBody::empty());
    *response.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    let headers = response.headers_mut();
    headers.insert(
        header::UPGRADE,
        header::HeaderValue::from_static(TUNNEL_PROTOCOL),
    );
    headers.insert(
        header::CONNECTION,
        header::HeaderValue::from_static("upgrade"),
    );
    response
}

/// What an upgrade request asks for.
enum TunnelAsk {
    /// A browser tab's page on a port.
    Tab(BrowserTabId, u16),
    /// A port forward, maybe for a thread's dev server.
    Forward(Option<ChatId>, u16),
}

/// The tab (or forward) and port an upgrade request names.
fn tunnel_request(request: &HttpRequest) -> Result<TunnelAsk, Refusal> {
    let header = |name: &str| {
        request
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
    };
    let upgrade = header(header::UPGRADE.as_str()).unwrap_or_default();
    if !upgrade.eq_ignore_ascii_case(TUNNEL_PROTOCOL) {
        return Err(Refusal::new(
            StatusCode::BAD_REQUEST,
            format!("a tunnel asks for `Upgrade: {TUNNEL_PROTOCOL}`"),
        ));
    }
    let forward = header(TUNNEL_FORWARD_HEADER);
    let tab_id = if forward.is_some() {
        None
    } else {
        Some(
            header(TUNNEL_TAB_HEADER)
                .and_then(|tab| tab.parse::<BrowserTabId>().ok())
                .ok_or_else(|| {
                    Refusal::new(
                        StatusCode::BAD_REQUEST,
                        format!("a tunnel names its browser tab in `{TUNNEL_TAB_HEADER}`"),
                    )
                })?,
        )
    };
    let port = header(TUNNEL_PORT_HEADER)
        .and_then(|port| port.parse::<u16>().ok())
        .filter(|port| *port != 0)
        .ok_or_else(|| {
            Refusal::new(
                StatusCode::BAD_REQUEST,
                format!("a tunnel names its port in `{TUNNEL_PORT_HEADER}`"),
            )
        })?;
    if let Some(tab_id) = tab_id {
        return Ok(TunnelAsk::Tab(tab_id, port));
    }
    let chat = match forward.unwrap_or("any") {
        "any" => None,
        id => Some(id.parse::<ChatId>().map_err(|_| {
            Refusal::new(
                StatusCode::BAD_REQUEST,
                format!("`{TUNNEL_FORWARD_HEADER}` is a thread id or `any`"),
            )
        })?),
    };
    Ok(TunnelAsk::Forward(chat, port))
}

type ProxyBody = Either<Incoming, Full<Bytes>>;

fn plain(status: StatusCode, text: String) -> Response<ProxyBody> {
    let mut response = Response::new(Either::Right(Full::new(Bytes::from(text))));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

/// The dev server on `port`: IPv4 loopback, else IPv6 (a server that bound `localhost` may have
/// only the one).
async fn connect(port: u16) -> std::io::Result<TcpStream> {
    match TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).await {
        Ok(stream) => Ok(stream),
        Err(_) => TcpStream::connect((std::net::Ipv6Addr::LOCALHOST, port)).await,
    }
}

/// One request through the tunnel to the dev server, its headers rewritten (see the module docs).
async fn proxy(
    target: Arc<TunnelTarget>,
    mut request: Request<Incoming>,
) -> Result<Response<ProxyBody>, Infallible> {
    rewrite_request(&target, request.headers_mut());
    let upgrade = request.headers().contains_key(header::UPGRADE);
    let client_side = upgrade.then(|| hyper::upgrade::on(&mut request));
    let stream = match connect(target.port).await {
        Ok(stream) => stream,
        Err(err) => {
            return Ok(plain(
                StatusCode::BAD_GATEWAY,
                format!(
                    "Nothing answers on {} on the host ({err}). Is the dev server running?",
                    target.host
                ),
            ));
        }
    };
    let _ = stream.set_nodelay(true);
    let (mut sender, connection) = match hyper::client::conn::http1::Builder::new()
        .handshake::<_, Incoming>(TokioIo::new(stream))
        .await
    {
        Ok(pair) => pair,
        Err(err) => {
            return Ok(plain(
                StatusCode::BAD_GATEWAY,
                format!("The dev server on {} did not answer: {err}", target.host),
            ));
        }
    };
    tokio::spawn(async move {
        if let Err(err) = connection.with_upgrades().await {
            tracing::debug!(%err, "preview tunnel: dev server connection closed");
        }
    });
    let mut response = match sender.send_request(request).await {
        Ok(response) => response,
        Err(err) => {
            return Ok(plain(
                StatusCode::BAD_GATEWAY,
                format!("The dev server on {} did not answer: {err}", target.host),
            ));
        }
    };
    rewrite_response(&target, response.headers_mut());
    if response.status() == StatusCode::SWITCHING_PROTOCOLS
        && let Some(client_side) = client_side
    {
        let server_side = hyper::upgrade::on(&mut response);
        tokio::spawn(async move {
            let (Ok(client), Ok(server)) = tokio::join!(client_side, server_side) else {
                return;
            };
            let _ =
                tokio::io::copy_bidirectional(&mut TokioIo::new(client), &mut TokioIo::new(server))
                    .await;
        });
    }
    Ok(response.map(Either::Left))
}

/// `Host` to the address the user opened, `Origin` and `Referer` to its origin.
fn rewrite_request(target: &TunnelTarget, headers: &mut header::HeaderMap) {
    if let Ok(host) = header::HeaderValue::from_str(&target.host) {
        headers.insert(header::HOST, host);
    }
    if headers.contains_key(header::ORIGIN)
        && let Ok(origin) = header::HeaderValue::from_str(&target.origin)
    {
        headers.insert(header::ORIGIN, origin);
    }
    let referer = headers
        .get(header::REFERER)
        .and_then(|value| value.to_str().ok())
        .map(|referer| with_origin(referer, &target.origin));
    if let Some(Ok(referer)) = referer.map(|r| header::HeaderValue::from_str(&r)) {
        headers.insert(header::REFERER, referer);
    }
}

/// A redirect to the dev server's own origin comes back as a path, which the client's webview
/// resolves against the tunnel's address.
fn rewrite_response(target: &TunnelTarget, headers: &mut header::HeaderMap) {
    let location = headers
        .get(header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|location| location.strip_prefix(target.origin.as_str()))
        .filter(|rest| rest.is_empty() || rest.starts_with(['/', '?', '#']))
        .map(|rest| if rest.is_empty() { "/" } else { rest }.to_owned());
    if let Some(Ok(location)) = location.map(|l| header::HeaderValue::from_str(&l)) {
        headers.insert(header::LOCATION, location);
    }
}

/// `url` with its scheme and authority replaced by `origin`; not an absolute URL: as it is.
fn with_origin(url: &str, origin: &str) -> String {
    let Some((_, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let tail = rest.find(['/', '?', '#']).map_or("", |at| &rest[at..]);
    format!("{origin}{tail}")
}

#[cfg(test)]
mod tests;
