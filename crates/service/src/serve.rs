//! Serving the API on a Unix socket and, when enabled, a TCP port with TLS.
//!
//! Both transports carry JSON-RPC over WebSocket: jsonrpsee's tower service does the HTTP upgrade,
//! and hyper drives it over whichever stream accepted the connection. One code path, and
//! subscriptions work on both.
//!
//! **Local clients** use the Unix socket, which is mode 0600: the file permissions are the
//! authentication. An agent's tool server (`ot-mcp`) connects on [`AGENT_PATH`] and may present an
//! outside-agent client's token (`Authorization: Bearer <token>`, OT plan 01a23a7f), which limits
//! it to that client's tier; a wrong, revoked or lapsed token is refused. **Phones** use TCP, always inside TLS with the daemon's self-signed
//! certificate (ADR-15). Every TCP connection is one of two kinds, decided by the path of its
//! WebSocket upgrade request:
//!
//! * `/pair`: not authenticated, and it can make three calls: `pairing.complete`, which
//!   spends a one-time secret for a device token (ADR-10), and `pairing.request` / `pairing.poll`,
//!   which ask to be approved by code (plan 01a2a1cb, R4);
//! * anything else: must carry `Authorization: Bearer <token>`; the token is checked against the
//!   `devices` table on every upgrade, and the connection is closed the moment its device is
//!   revoked or its scopes change. Its methods are bound to that device (see [`Caller`]). On
//!   [`TUNNEL_PATH`] it is a preview tunnel instead of the API (`crate::preview_tunnel`).

use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use jsonrpsee::Methods;
use jsonrpsee::server::{
    HttpBody, HttpRequest, HttpResponse, Server, ServerConfig, ServerHandle, StopHandle,
    serve_with_graceful_shutdown, stop_channel,
};
use ot_api::domain::{AgentClientId, AgentTier, DeviceId};
use ot_api::{AGENT_PATH, IDENTITY_PATH, MAX_NONCE_BYTES, PAIR_PATH, TUNNEL_PATH};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, UnixListener};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use tower::Service as _;

use crate::cut::Cut;
use crate::pairing::Endpoint;
use crate::phone::Started;
use crate::rpc_trace;
use crate::tls::{TlsError, TlsIdentity, load_or_create};
use crate::{Caller, Service};

/// The methods a connection on [`PAIR_PATH`] may call: spend a secret, or ask to be let in.
const PAIR_METHODS: &[&str] = &["pairing.complete", "pairing.request", "pairing.poll"];
/// How long a TCP client has to finish the TLS handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the calls under way on a device's connection have to answer once the device is revoked
/// or its scopes change (a device revoking itself waits for that answer). Then it is cut.
const REVOKED_GRACE: Duration = Duration::from_secs(1);

/// Where to listen. Either may be left out.
#[derive(Clone, Debug, Default)]
pub struct Listeners {
    pub unix: Option<PathBuf>,
    pub tcp: Option<TcpListen>,
    /// The loopback address of the OAuth sign-in server for ot-mcp's HTTP transport (OT plan
    /// 01a23a7f). A bind failure (the port is taken) is logged and the daemon runs without it.
    pub sign_in: Option<SocketAddr>,
}

/// A TCP+TLS listener: where to bind, and what to tell phones.
#[derive(Clone, Debug)]
pub struct TcpListen {
    pub bind: SocketAddr,
    /// The `host:port` addresses to put in the pairing QR code. When empty, the bind address,
    /// or, if that is unspecified (`0.0.0.0`), this machine's primary LAN address.
    pub advertise: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error("could not listen on {0}: {1}")]
    Bind(String, #[source] std::io::Error),
    #[error("another otd is serving {0}: refusing to take its socket")]
    SocketInUse(String),
    #[error("cannot use the socket path {0}: {1}")]
    SocketPath(String, #[source] std::io::Error),
    #[error("registering methods: {0}")]
    Register(#[from] jsonrpsee::core::RegisterMethodError),
    #[error("TLS identity: {0}")]
    Tls(#[from] TlsError),
}

/// Make `path` free to bind, without ever taking a live daemon's socket.
///
/// Missing: nothing to do. A socket that answers a connect: another otd is serving it, so fail.
/// A socket that refuses (left by a crashed daemon): remove it. Anything else (not a socket, or
/// an error such as permission denied): fail, and never delete a file that is not a socket.
pub fn clear_stale_socket(path: &std::path::Path) -> Result<(), ServeError> {
    use std::io::ErrorKind;
    use std::os::unix::fs::FileTypeExt;
    use std::os::unix::net::UnixStream;

    let name = || path.display().to_string();
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(ServeError::SocketPath(name(), err)),
    };
    if !meta.file_type().is_socket() {
        return Err(ServeError::SocketPath(
            name(),
            std::io::Error::new(ErrorKind::AlreadyExists, "it exists and is not a socket"),
        ));
    }
    match UnixStream::connect(path) {
        Ok(_) => Err(ServeError::SocketInUse(name())),
        Err(err) if err.kind() == ErrorKind::ConnectionRefused => {
            match std::fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
                Err(err) => Err(ServeError::SocketPath(name(), err)),
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(ServeError::SocketPath(name(), err)),
    }
}

/// The socket file one daemon bound, remembered by device and inode so that on shutdown it
/// removes its own file and never a newer daemon's at the same path.
#[derive(Debug, Clone)]
pub struct OwnedSocket {
    path: PathBuf,
    identity: (u64, u64),
}

impl OwnedSocket {
    fn record(path: &std::path::Path) -> std::io::Result<Self> {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::symlink_metadata(path)?;
        Ok(Self {
            path: path.to_owned(),
            identity: (meta.dev(), meta.ino()),
        })
    }

    /// Remove the socket file if it is still the one this daemon bound; otherwise leave it.
    /// Returns whether it was removed.
    ///
    /// The stat and the unlink are two calls, so a daemon binding in between could still lose its
    /// socket. That window is microseconds wide and needs a new daemon to bind at the very moment
    /// this one exits; the old unconditional unlink had the whole shutdown as its window.
    pub fn remove_if_ours(&self) -> bool {
        use std::os::unix::fs::MetadataExt;
        match std::fs::symlink_metadata(&self.path) {
            Ok(meta) if (meta.dev(), meta.ino()) == self.identity => {
                std::fs::remove_file(&self.path).is_ok()
            }
            Ok(_) => {
                tracing::info!(path = %self.path.display(), "socket was replaced; left in place");
                false
            }
            Err(_) => {
                tracing::info!(path = %self.path.display(), "socket is gone; nothing to remove");
                false
            }
        }
    }
}

/// What [`serve`] bound, and the handle that stops it.
#[derive(Debug)]
pub struct Serving {
    pub handle: ServerHandle,
    /// The Unix socket this daemon bound, when it serves one.
    pub unix_socket: Option<OwnedSocket>,
    pub tcp: Option<SocketAddr>,
    /// The certificate fingerprint phones pin, when TCP is on.
    pub fingerprint: Option<String>,
    /// Where the OAuth sign-in server listens, when it is on.
    pub sign_in: Option<SocketAddr>,
}

/// Start serving `service`. Returns once the listeners are bound; stop with the returned handle.
///
/// `listeners.tcp` is the command line's say (`--tcp`), which overrides the saved phone access
/// setting for this run. Without it, the saved setting decides (see [`crate::phone`]).
pub async fn serve(service: Service, listeners: Listeners) -> Result<Serving, ServeError> {
    let (stop, handle) = stop_channel();

    let phone = Arc::clone(&service.phone);
    let tcp = phone.start(&service, stop.clone(), listeners.tcp).await?;
    let (tcp_addr, fingerprint) = match tcp {
        Some((addr, fingerprint)) => (Some(addr), Some(fingerprint)),
        None => (None, None),
    };
    // The relay route, when its setting is on: one outbound connection, nothing listening.
    service.relay.start(&service, stop.clone()).await;
    let mut unix_socket = None;
    if let Some(path) = listeners.unix {
        // A socket file left by a crashed daemon would make the bind fail; a live one stays.
        clear_stale_socket(&path)?;
        let listener = UnixListener::bind(&path)
            .map_err(|err| ServeError::Bind(path.display().to_string(), err))?;
        // The file permissions are the only authentication on this socket (a connection is
        // trusted as the local user), so only the owner may connect.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .map_err(|err| ServeError::Bind(path.display().to_string(), err))?;
        unix_socket = Some(
            OwnedSocket::record(&path)
                .map_err(|err| ServeError::Bind(path.display().to_string(), err))?,
        );
        tracing::info!(path = %path.display(), "listening on Unix socket");
        let methods = UnixMethods {
            local: service.methods_for(Caller::Local)?,
            legacy_agent: service.methods_for(Caller::LEGACY_AGENT)?,
            service: service.clone(),
        };
        tokio::spawn(accept_unix(listener, methods, stop.clone()));
    }
    let sign_in = match listeners.sign_in {
        Some(bind) => match crate::sign_in::start(&service, bind, stop.clone()).await {
            Ok(addr) => Some(addr),
            Err(err) => {
                tracing::warn!(%bind, %err, "OAuth sign-in is off: could not listen");
                None
            }
        },
        None => None,
    };
    Ok(Serving {
        handle,
        unix_socket,
        tcp: tcp_addr,
        fingerprint,
        sign_in,
    })
}

/// Bind `bind` and serve phones on it, inside TLS. The listener (and every phone connection it
/// accepted) stops when `daemon_stop` fires or when the returned handle is stopped; the returned
/// task ends, and the port is free, once it has.
pub(crate) async fn start_tcp(
    service: &Service,
    bind: SocketAddr,
    advertise: &[String],
    daemon_stop: StopHandle,
) -> Result<Started, ServeError> {
    let identity = load_or_create(&service.tls_dir())?;
    let listener = TcpListener::bind(bind)
        .await
        .map_err(|err| ServeError::Bind(bind.to_string(), err))?;
    let local = listener
        .local_addr()
        .map_err(|err| ServeError::Bind(bind.to_string(), err))?;
    // The `ts.net` certificate first, so the first list already says whether HTTPS is on. A slow
    // authority does not hold the listener back: the renewal task tries again a minute on.
    let tailscale_dir = service.tls_dir().join("tailscale");
    let fetched = local.ip().is_unspecified()
        && tokio::time::timeout(
            crate::tailscale_cert::FIRST_FETCH,
            crate::tailscale_cert::refresh(&tailscale_dir, &identity.tailscale),
        )
        .await
        .is_ok();
    let mut addresses = crate::endpoints::advertised(local, advertise, &identity.tailscale).await;
    addresses.extend(service.relay.endpoint());
    service.pairing.set_endpoint(Endpoint {
        fingerprint: identity.fingerprint.clone(),
        endpoints: addresses.clone(),
        listen: local.to_string(),
    });
    tracing::info!(addr = %local, fingerprint = %identity.fingerprint, "listening on TCP+TLS");
    // This listener's own stop: the daemon stopping stops it, and so does turning phone access off.
    let (tcp_stop, tcp_handle) = stop_channel();
    {
        let handle = tcp_handle.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = daemon_stop.shutdown() => { let _ = handle.stop(); }
                () = handle.clone().stopped() => {}
            }
        });
    }
    if local.ip().is_unspecified() {
        crate::tailscale_cert::spawn_renewal(
            tailscale_dir,
            identity.tailscale.clone(),
            tcp_handle.clone(),
            if fetched {
                Duration::from_secs(24 * 60 * 60)
            } else {
                Duration::from_secs(60)
            },
        );
    }
    let fingerprint = identity.fingerprint.clone();
    let tailscale = identity.tailscale.clone();
    let ctx = TcpContext {
        service: service.clone(),
        identity,
        stop: tcp_stop,
    };
    let task = tokio::spawn(accept_tcp(listener, ctx));
    Ok(Started {
        local,
        fingerprint,
        addresses,
        tailscale,
        stop: tcp_handle,
        task,
    })
}

/// The methods of the Unix socket, by who connected: a person's client, or an agent's tool server
/// (it connects on [`AGENT_PATH`]). An agent that presents a token gets its client's tier, built
/// per connection; one that presents none is a legacy install and gets the whole agent surface.
#[derive(Clone)]
struct UnixMethods {
    local: Methods,
    legacy_agent: Methods,
    service: Service,
}

async fn accept_unix(listener: UnixListener, methods: UnixMethods, stop: StopHandle) {
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => unix_connection(stream, &methods, &stop),
                Err(err) => tracing::warn!(%err, "Unix accept failed"),
            },
            () = stop.clone().shutdown() => return,
        }
    }
}

fn unix_connection<S>(stream: S, methods: &UnixMethods, stop: &StopHandle)
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    // This connection's own stop, so an outside agent's connection can be closed when its client
    // is revoked, renewed or re-tiered without disturbing any other.
    let (conn_stop, conn_handle) = stop_channel();
    {
        let handle = conn_handle.clone();
        let daemon_stop = stop.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = daemon_stop.shutdown() => { let _ = handle.stop(); }
                () = handle.clone().stopped() => {}
            }
        });
    }
    let methods = methods.clone();
    let stopped = conn_stop.clone().shutdown();
    let service = tower::service_fn(move |request: http::Request<hyper::body::Incoming>| {
        let (methods, conn_stop, conn_handle) =
            (methods.clone(), conn_stop.clone(), conn_handle.clone());
        async move {
            let request = request.map(HttpBody::new);
            let caller = if request.uri().path() == AGENT_PATH {
                Caller::LEGACY_AGENT
            } else {
                Caller::Local
            };
            let chosen = if request.uri().path() == AGENT_PATH {
                match agent_methods(&methods, bearer_token(&request), conn_handle).await {
                    Ok(chosen) => chosen,
                    Err(response) => return Ok::<_, std::convert::Infallible>(*response),
                }
            } else {
                methods.local.clone()
            };
            let mut service = Server::builder()
                .set_config(message_limits(ServerConfig::builder()).build())
                .set_rpc_middleware(rpc_trace::middleware(&chosen, caller))
                .to_service_builder()
                .build(chosen, conn_stop);
            match service.call(request).await {
                Ok(response) => Ok(response),
                Err(err) => {
                    tracing::debug!(%err, "request failed");
                    Ok(jsonrpsee::server::http::response::internal_error())
                }
            }
        }
    });
    tokio::spawn(async move {
        if let Err(err) = serve_with_graceful_shutdown(stream, service, stopped).await {
            tracing::debug!(%err, "connection closed");
        }
    });
}

/// Room for the largest message either way: an attachment upload or read (plan b8f7f54e).
fn message_limits(
    builder: jsonrpsee::server::ServerConfigBuilder,
) -> jsonrpsee::server::ServerConfigBuilder {
    builder
        .max_request_body_size(ot_api::MAX_RPC_MESSAGE_BYTES)
        .max_response_body_size(ot_api::MAX_RPC_MESSAGE_BYTES)
}

/// The methods of an agent's connection: its client's tier when it presents a token (watching for
/// that client to change), the legacy surface when it presents none, and a 401 when its token is
/// wrong, revoked or lapsed.
async fn agent_methods(
    methods: &UnixMethods,
    token: Option<String>,
    conn_handle: ServerHandle,
) -> Result<Methods, Box<HttpResponse>> {
    let Some(token) = token else {
        return Ok(methods.legacy_agent.clone());
    };
    let service = &methods.service;
    // Subscribe before checking, so a change between the check and the watch is seen.
    let changes = service.agent_client_changes();
    let (client, tier) = service
        .authenticate_agent(&token)
        .await
        .map_err(|()| Box::new(unauthorized()))?;
    tokio::spawn(close_on_agent_change(
        client,
        tier,
        changes,
        service.clone(),
        conn_handle,
    ));
    service
        .methods_for(Caller::Agent {
            client: Some(client),
            tier,
        })
        .map_err(|err| {
            tracing::error!(%err, "registering methods");
            Box::new(jsonrpsee::server::http::response::internal_error())
        })
}

/// Close an outside agent's connection once its client is revoked, renewed or re-tiered: it
/// reconnects with whatever it now holds (a renewed token is a new one, so the old one fails).
async fn close_on_agent_change(
    client: AgentClientId,
    tier: AgentTier,
    mut changes: broadcast::Receiver<AgentClientId>,
    service: Service,
    conn_handle: ServerHandle,
) {
    loop {
        tokio::select! {
            event = changes.recv() => {
                let changed = match event {
                    Ok(id) => id == client,
                    // Missed some: ask the table whether this client still holds what it had.
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        !matches!(service.agent_client_holds(client, tier).await, Ok(true))
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                };
                if changed {
                    tracing::info!(%client, "closing the connection of a changed agent client");
                    let _ = conn_handle.stop();
                    return;
                }
            }
            () = conn_handle.clone().stopped() => return,
        }
    }
}

/// What every TCP connection needs.
#[derive(Clone)]
struct TcpContext {
    service: Service,
    identity: TlsIdentity,
    /// Stops every connection: the daemon is shutting down.
    stop: StopHandle,
}

/// Where relayed streams enter: the same TLS listener path a TCP connection takes (pinned
/// handshake, Bearer auth, `/pair` and `/tunnel`), with a relay stream where the socket was
/// (plan 01a2a1cb, R2).
#[derive(Clone)]
pub(crate) struct Relayed {
    ctx: TcpContext,
}

impl Relayed {
    /// Streams are stopped when `stop` is.
    pub(crate) fn new(service: Service, identity: TlsIdentity, stop: StopHandle) -> Self {
        Self {
            ctx: TcpContext {
                service,
                identity,
                stop,
            },
        }
    }

    /// Serve one relayed stream as a TCP connection would be.
    pub(crate) fn serve<S>(&self, stream: S)
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        tokio::spawn(tcp_connection(stream, "relay", self.ctx.clone()));
    }
}

async fn accept_tcp(listener: TcpListener, ctx: TcpContext) {
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, peer)) => {
                    let _ = stream.set_nodelay(true);
                    tokio::spawn(tcp_connection(stream, peer, ctx.clone()));
                }
                Err(err) => tracing::warn!(%err, "TCP accept failed"),
            },
            () = ctx.stop.clone().shutdown() => return,
        }
    }
}

/// One TCP connection: the TLS handshake, then HTTP, whose every request is authorised (or
/// refused) by [`handle`] before jsonrpsee sees it.
async fn tcp_connection<S, P>(stream: S, peer: P, ctx: TcpContext)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    P: std::fmt::Display,
{
    let tls =
        match tokio::time::timeout(HANDSHAKE_TIMEOUT, ctx.identity.acceptor.accept(stream)).await {
            Ok(Ok(tls)) => tls,
            Ok(Err(err)) => {
                tracing::debug!(%peer, %err, "TLS handshake failed");
                return;
            }
            Err(_) => {
                tracing::debug!(%peer, "TLS handshake timed out");
                return;
            }
        };
    // Stopping it closes this connection and nothing else: revoking one device never disturbs
    // another. It is stopped when the daemon shuts down or the device is revoked. Note that the
    // HTTP connection ends at the WebSocket upgrade; the WebSocket session lives on in its own
    // task holding a `StopHandle`, and `stopped()` resolves only once every one is gone.
    let (conn_stop, conn_handle) = stop_channel();
    {
        let handle = conn_handle.clone();
        let daemon_stop = ctx.stop.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = daemon_stop.shutdown() => { let _ = handle.stop(); }
                () = handle.clone().stopped() => {}
            }
        });
    }
    let cut = CancellationToken::new();
    let stream = Cut::new(tls, &cut);
    let router = TcpRouter {
        ctx,
        conn_stop: conn_stop.clone(),
        conn_handle,
        cut,
    };
    let svc = tower::service_fn(move |request: http::Request<hyper::body::Incoming>| {
        let router = router.clone();
        async move { router.handle(request.map(HttpBody::new)).await }
    });
    if let Err(err) = serve_with_graceful_shutdown(stream, svc, conn_stop.shutdown()).await {
        tracing::debug!(%peer, %err, "connection closed");
    }
}

/// Routes one connection's requests, by path and bearer token, to methods bound to who it is.
#[derive(Clone)]
struct TcpRouter {
    ctx: TcpContext,
    conn_stop: StopHandle,
    conn_handle: ServerHandle,
    /// Ends the connection's stream, whatever is still under way on it.
    cut: CancellationToken,
}

impl TcpRouter {
    /// `GET /identity?nonce=<hex>`: the daemon's pinned certificate and a signature over the
    /// nonce, for a client on the `ts.net` route (R6). Anonymous: it reveals only a certificate
    /// every handshake on a pinned route reveals anyway.
    fn identity(&self, request: &HttpRequest) -> HttpResponse {
        let nonce = request
            .uri()
            .query()
            .and_then(|query| {
                form_urlencoded::parse(query.as_bytes())
                    .find(|(key, _)| key == "nonce")
                    .and_then(|(_, value)| ot_api::from_hex(&value))
            })
            .filter(|nonce| !nonce.is_empty() && nonce.len() <= MAX_NONCE_BYTES);
        let proof = nonce.and_then(|nonce| self.ctx.identity.prove(&nonce));
        let (status, body) = match proof.and_then(|proof| serde_json::to_string(&proof).ok()) {
            Some(body) => (http::StatusCode::OK, body),
            None => (http::StatusCode::BAD_REQUEST, "bad nonce".to_owned()),
        };
        let mut response = HttpResponse::new(HttpBody::from(body.clone()));
        *response.status_mut() = status;
        let headers = response.headers_mut();
        headers.insert(
            http::header::CONTENT_TYPE,
            http::HeaderValue::from_static("application/json"),
        );
        if let Ok(length) = http::HeaderValue::from_str(&body.len().to_string()) {
            headers.insert(http::header::CONTENT_LENGTH, length);
        }
        response
    }

    async fn handle(self, request: HttpRequest) -> Result<HttpResponse, std::convert::Infallible> {
        if request.uri().path() == IDENTITY_PATH {
            return Ok(self.identity(&request));
        }
        let (caller, watch) = if request.uri().path() == PAIR_PATH {
            (Caller::Anonymous, None)
        } else {
            // Subscribe before checking, so a revocation or a scope change between the check and
            // the watch is seen.
            let revoked = self.ctx.service.revocations();
            let rescoped = self.ctx.service.rescopes();
            let presented = bearer_token(&request);
            match self.ctx.service.authenticate(presented.as_deref()).await {
                Ok(device) => (Caller::Device(device), Some((device, revoked, rescoped))),
                Err(()) => return Ok(unauthorized()),
            }
        };
        // The scopes this connection is registered with, read after the subscriptions above: a
        // change made after the read closes the connection.
        let mut scopes = None;
        if let Caller::Device(device) = caller {
            match self.ctx.service.device_scopes(device).await {
                Ok(Some(found)) => scopes = Some(found),
                Ok(None) => return Ok(unauthorized()),
                Err(err) => {
                    tracing::error!(%err, "reading a device's scopes");
                    return Ok(jsonrpsee::server::http::response::internal_error());
                }
            }
        }
        if let Some((device, revoked, rescoped)) = watch {
            tokio::spawn(close_on_revoke(
                device,
                revoked,
                rescoped,
                self.ctx.service.clone(),
                self.conn_handle.clone(),
                self.cut.clone(),
            ));
        }
        // A preview tunnel (plan 01a27bad): the device's webview reaching a dev server here.
        if let Caller::Device(device) = caller
            && request.uri().path() == TUNNEL_PATH
        {
            return Ok(crate::preview_tunnel::upgrade(
                &self.ctx.service,
                device,
                scopes.unwrap_or_else(|| ot_api::domain::DeviceScopes::new([])),
                request,
                self.conn_stop.clone(),
            )
            .await);
        }
        let methods = match (caller, scopes) {
            (Caller::Device(device), Some(scopes)) => {
                Ok(self.ctx.service.methods_for_device(device, scopes))
            }
            _ => self.ctx.service.methods_for(caller),
        };
        let methods = match methods {
            Ok(methods) => methods,
            Err(err) => {
                tracing::error!(%err, "registering methods");
                return Ok(jsonrpsee::server::http::response::internal_error());
            }
        };
        let mut service = Server::builder()
            .set_config(message_limits(ServerConfig::builder()).ws_only().build())
            .set_rpc_middleware(rpc_trace::middleware(&methods, caller))
            .to_service_builder()
            .build(methods, self.conn_stop.clone());
        match service.call(request).await {
            Ok(response) => Ok(response),
            Err(err) => {
                tracing::debug!(%err, "request failed");
                Ok(jsonrpsee::server::http::response::internal_error())
            }
        }
    }
}

/// Stop the connection, and cut it if it is still open [`REVOKED_GRACE`] later: stopping alone
/// waits for every call under way, and one that never ends would keep its subscriptions fed.
async fn close(conn_handle: ServerHandle, cut: CancellationToken) {
    let _ = conn_handle.stop();
    let _ = tokio::time::timeout(REVOKED_GRACE, conn_handle.stopped()).await;
    cut.cancel();
}

/// Close the connection once `device` is revoked or its scopes change.
async fn close_on_revoke(
    device: DeviceId,
    mut revoked: broadcast::Receiver<DeviceId>,
    mut rescoped: broadcast::Receiver<DeviceId>,
    service: Service,
    conn_handle: ServerHandle,
    cut: CancellationToken,
) {
    loop {
        tokio::select! {
            event = revoked.recv() => {
                let gone = match event {
                    Ok(id) => id == device,
                    // Missed some: ask the table.
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        !matches!(service.device_is_paired(device).await, Ok(true))
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                };
                if gone {
                    tracing::info!(%device, "closing the connection of a revoked device");
                    close(conn_handle, cut).await;
                    return;
                }
            }
            // Its scopes changed (or the feed lagged, which closes it to be safe): the next
            // connection is registered with the new ones.
            event = rescoped.recv() => {
                let changed = match event {
                    Ok(id) => id == device,
                    Err(broadcast::error::RecvError::Lagged(_)) => true,
                    Err(broadcast::error::RecvError::Closed) => return,
                };
                if changed {
                    tracing::info!(%device, "closing the connection of a device whose scopes changed");
                    close(conn_handle, cut).await;
                    return;
                }
            }
            // The connection is over (every `StopHandle` of it is dropped).
            () = conn_handle.clone().stopped() => return,
        }
    }
}

/// The token of an `Authorization: Bearer <token>` header.
fn bearer_token(request: &HttpRequest) -> Option<String> {
    let value = request.headers().get("authorization")?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim().to_owned())
}

fn unauthorized() -> HttpResponse {
    let mut response = HttpResponse::new(HttpBody::from("unauthorized"));
    *response.status_mut() = http::StatusCode::UNAUTHORIZED;
    response.headers_mut().insert(
        http::header::WWW_AUTHENTICATE,
        http::HeaderValue::from_static("Bearer"),
    );
    response
}

/// Only what `pairing.complete` needs.
pub(crate) fn pairing_only(mut module: jsonrpsee::RpcModule<Service>) -> Methods {
    let others: Vec<&'static str> = module
        .method_names()
        .filter(|name| !PAIR_METHODS.contains(name))
        .collect();
    for name in others {
        module.remove_method(name);
    }
    module.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener as StdListener;

    #[test]
    fn a_live_socket_is_kept_and_refused() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("a.sock");
        let _live = StdListener::bind(&path).expect("bind");
        let err = clear_stale_socket(&path).expect_err("live");
        assert!(matches!(err, ServeError::SocketInUse(_)), "{err}");
        assert!(path.exists());
    }

    #[test]
    fn a_stale_socket_is_removed_and_a_missing_one_is_fine() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("a.sock");
        clear_stale_socket(&path).expect("missing");
        drop(StdListener::bind(&path).expect("bind"));
        assert!(path.exists(), "dropping a listener leaves the file");
        clear_stale_socket(&path).expect("stale");
        assert!(!path.exists());
    }

    #[test]
    fn a_file_that_is_not_a_socket_is_never_removed() {
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("f");
        std::fs::write(&file, "x").expect("write");
        assert!(clear_stale_socket(&file).is_err());
        assert!(file.exists());
        assert!(clear_stale_socket(dir.path()).is_err());
        assert!(dir.path().exists());
    }
}
