//! Serving the API on a Unix socket and a TCP port.
//!
//! Both transports carry JSON-RPC over WebSocket: jsonrpsee's tower service does the HTTP upgrade,
//! and hyper drives it over whichever stream accepted the connection. One code path, and
//! subscriptions work on both. TLS on TCP comes with phone pairing (ADR-15).

use std::net::SocketAddr;
use std::path::PathBuf;

use jsonrpsee::Methods;
use jsonrpsee::server::{
    Server, ServerHandle, StopHandle, serve_with_graceful_shutdown, stop_channel,
};
use ot_api::OtApiServer;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, UnixListener};

use crate::Service;

/// Where to listen. Either may be left out.
#[derive(Clone, Debug, Default)]
pub struct Listeners {
    pub unix: Option<PathBuf>,
    pub tcp: Option<SocketAddr>,
}

#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error("could not listen on {0}: {1}")]
    Bind(String, #[source] std::io::Error),
    #[error("registering methods: {0}")]
    Register(#[from] jsonrpsee::core::RegisterMethodError),
}

/// What [`serve`] bound, and the handle that stops it.
#[derive(Debug)]
pub struct Serving {
    pub handle: ServerHandle,
    pub tcp: Option<SocketAddr>,
}

/// Start serving `service`. Returns once the listeners are bound; stop with the returned handle.
pub async fn serve(service: Service, listeners: Listeners) -> Result<Serving, ServeError> {
    let methods: Methods = service.into_rpc().into();
    let (stop, handle) = stop_channel();

    let mut tcp_addr = None;
    if let Some(addr) = listeners.tcp {
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|err| ServeError::Bind(addr.to_string(), err))?;
        tcp_addr = listener.local_addr().ok();
        tracing::info!(addr = ?tcp_addr, "listening on TCP");
        tokio::spawn(accept_tcp(listener, methods.clone(), stop.clone()));
    }
    if let Some(path) = listeners.unix {
        // A socket file left by a crashed daemon would make the bind fail.
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path)
            .map_err(|err| ServeError::Bind(path.display().to_string(), err))?;
        tracing::info!(path = %path.display(), "listening on Unix socket");
        tokio::spawn(accept_unix(listener, methods, stop));
    }
    Ok(Serving {
        handle,
        tcp: tcp_addr,
    })
}

async fn accept_tcp(listener: TcpListener, methods: Methods, stop: StopHandle) {
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    let _ = stream.set_nodelay(true);
                    connection(stream, &methods, &stop);
                }
                Err(err) => tracing::warn!(%err, "TCP accept failed"),
            },
            () = stop.clone().shutdown() => return,
        }
    }
}

async fn accept_unix(listener: UnixListener, methods: Methods, stop: StopHandle) {
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => connection(stream, &methods, &stop),
                Err(err) => tracing::warn!(%err, "Unix accept failed"),
            },
            () = stop.clone().shutdown() => return,
        }
    }
}

fn connection<S>(stream: S, methods: &Methods, stop: &StopHandle)
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let service = Server::builder()
        .to_service_builder()
        .build(methods.clone(), stop.clone());
    let stopped = stop.clone().shutdown();
    tokio::spawn(async move {
        if let Err(err) = serve_with_graceful_shutdown(stream, service, stopped).await {
            tracing::debug!(%err, "connection closed");
        }
    });
}
