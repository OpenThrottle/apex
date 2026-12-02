//! Serving the API on a Unix socket and, when enabled, a TCP port with TLS.
//!
//! Both transports carry JSON-RPC over WebSocket: jsonrpsee's tower service does the HTTP upgrade,
//! and hyper drives it over whichever stream accepted the connection. One code path, and
//! subscriptions work on both.
//!
//! **Local clients** use the Unix socket, which is mode 0600: the file permissions are the
//! authentication. **Phones** use TCP, always inside TLS with the daemon's self-signed
//! certificate (ADR-15). Every TCP connection is one of two kinds, decided by the path of its
//! WebSocket upgrade request:
//!
//! * `/pair`: not authenticated, and it can make exactly one call, `pairing.complete`, which
//!   spends a one-time secret for a device token (ADR-10);
//! * anything else: must carry `Authorization: Bearer <token>`; the token is checked against the
//!   `devices` table on every upgrade, and the connection is closed the moment its device is
//!   revoked. Its methods are bound to that device (see [`Caller`]).

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use jsonrpsee::Methods;
use jsonrpsee::server::{
    HttpBody, HttpRequest, HttpResponse, Server, ServerConfig, ServerHandle, StopHandle,
    serve_with_graceful_shutdown, stop_channel,
};
use ot_api::domain::DeviceId;
use ot_api::{AGENT_PATH, PAIR_PATH};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, UnixListener};
use tokio::sync::broadcast;
use tower::Service as _;

use crate::pairing::Endpoint;
use crate::phone::Started;
use crate::tls::{TlsError, TlsIdentity, load_or_create};
use crate::{Caller, Service};

/// The one method a connection on [`PAIR_PATH`] may call.
const PAIR_METHOD: &str = "pairing.complete";
/// How long a TCP client has to finish the TLS handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Where to listen. Either may be left out.
#[derive(Clone, Debug, Default)]
pub struct Listeners {
    pub unix: Option<PathBuf>,
    pub tcp: Option<TcpListen>,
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
    #[error("registering methods: {0}")]
    Register(#[from] jsonrpsee::core::RegisterMethodError),
    #[error("TLS identity: {0}")]
    Tls(#[from] TlsError),
}

/// What [`serve`] bound, and the handle that stops it.
#[derive(Debug)]
pub struct Serving {
    pub handle: ServerHandle,
    pub tcp: Option<SocketAddr>,
    /// The certificate fingerprint phones pin, when TCP is on.
    pub fingerprint: Option<String>,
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
    if let Some(path) = listeners.unix {
        // A socket file left by a crashed daemon would make the bind fail.
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path)
            .map_err(|err| ServeError::Bind(path.display().to_string(), err))?;
        // The file permissions are the only authentication on this socket (a connection is
        // trusted as the local user), so only the owner may connect.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .map_err(|err| ServeError::Bind(path.display().to_string(), err))?;
        tracing::info!(path = %path.display(), "listening on Unix socket");
        let methods = UnixMethods {
            local: service.methods_for(Caller::Local)?,
            agent: service.methods_for(Caller::Agent)?,
        };
        tokio::spawn(accept_unix(listener, methods, stop));
    }
    Ok(Serving {
        handle,
        tcp: tcp_addr,
        fingerprint,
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
    let addresses = advertised(local, advertise);
    service.pairing.set_endpoint(Endpoint {
        fingerprint: identity.fingerprint.clone(),
        addresses: addresses.clone(),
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
    let fingerprint = identity.fingerprint.clone();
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
        stop: tcp_handle,
        task,
    })
}

/// The addresses to give phones.
pub(crate) fn advertised(bound: SocketAddr, explicit: &[String]) -> Vec<String> {
    if !explicit.is_empty() {
        return explicit.to_vec();
    }
    if bound.ip().is_unspecified()
        && let Some(ip) = primary_address()
    {
        return vec![SocketAddr::new(ip, bound.port()).to_string()];
    }
    vec![bound.to_string()]
}

/// The address of the interface that routes to the internet, if any. Connecting a UDP socket sends
/// nothing; it only makes the OS pick a source address.
fn primary_address() -> Option<IpAddr> {
    let socket = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then_some(ip)
}

/// The methods of the Unix socket, by who connected: a person's client, or an agent's tool server
/// (it connects on [`AGENT_PATH`]).
#[derive(Clone)]
struct UnixMethods {
    local: Methods,
    agent: Methods,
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
    let (methods, conn_stop) = (methods.clone(), stop.clone());
    let service = tower::service_fn(move |request: http::Request<hyper::body::Incoming>| {
        let chosen = if request.uri().path() == AGENT_PATH {
            methods.agent.clone()
        } else {
            methods.local.clone()
        };
        let mut service = Server::builder()
            .to_service_builder()
            .build(chosen, conn_stop.clone());
        async move {
            match service.call(request.map(HttpBody::new)).await {
                Ok(response) => Ok::<_, std::convert::Infallible>(response),
                Err(err) => {
                    tracing::debug!(%err, "request failed");
                    Ok(jsonrpsee::server::http::response::internal_error())
                }
            }
        }
    });
    let stopped = stop.clone().shutdown();
    tokio::spawn(async move {
        if let Err(err) = serve_with_graceful_shutdown(stream, service, stopped).await {
            tracing::debug!(%err, "connection closed");
        }
    });
}

/// What every TCP connection needs.
#[derive(Clone)]
struct TcpContext {
    service: Service,
    identity: TlsIdentity,
    /// Stops every connection: the daemon is shutting down.
    stop: StopHandle,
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
async fn tcp_connection(stream: tokio::net::TcpStream, peer: SocketAddr, ctx: TcpContext) {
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
    let router = TcpRouter {
        ctx,
        conn_stop: conn_stop.clone(),
        conn_handle,
    };
    let svc = tower::service_fn(move |request: http::Request<hyper::body::Incoming>| {
        let router = router.clone();
        async move { router.handle(request.map(HttpBody::new)).await }
    });
    if let Err(err) = serve_with_graceful_shutdown(tls, svc, conn_stop.shutdown()).await {
        tracing::debug!(%peer, %err, "connection closed");
    }
}

/// Routes one connection's requests, by path and bearer token, to methods bound to who it is.
#[derive(Clone)]
struct TcpRouter {
    ctx: TcpContext,
    conn_stop: StopHandle,
    conn_handle: ServerHandle,
}

impl TcpRouter {
    async fn handle(self, request: HttpRequest) -> Result<HttpResponse, std::convert::Infallible> {
        let (caller, watch) = if request.uri().path() == PAIR_PATH {
            (Caller::Anonymous, None)
        } else {
            // Subscribe before checking, so a revocation between the check and the watch is seen.
            let revoked = self.ctx.service.revocations();
            let presented = bearer_token(&request);
            match self.ctx.service.authenticate(presented.as_deref()).await {
                Ok(device) => (Caller::Device(device), Some((device, revoked))),
                Err(()) => return Ok(unauthorized()),
            }
        };
        if let Some((device, revoked)) = watch {
            tokio::spawn(close_on_revoke(
                device,
                revoked,
                self.ctx.service.clone(),
                self.conn_handle.clone(),
            ));
        }
        let methods = match self.ctx.service.methods_for(caller) {
            Ok(methods) => methods,
            Err(err) => {
                tracing::error!(%err, "registering methods");
                return Ok(jsonrpsee::server::http::response::internal_error());
            }
        };
        let mut service = Server::builder()
            .set_config(ServerConfig::builder().ws_only().build())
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

/// Close the connection once `device` is revoked.
async fn close_on_revoke(
    device: DeviceId,
    mut revoked: broadcast::Receiver<DeviceId>,
    service: Service,
    conn_handle: ServerHandle,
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
                    let _ = conn_handle.stop();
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
        .filter(|name| *name != PAIR_METHOD)
        .collect();
    for name in others {
        module.remove_method(name);
    }
    module.into()
}
