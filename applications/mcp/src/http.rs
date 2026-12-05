//! ot-mcp over Streamable HTTP, on loopback (`ot-mcp --http`, OT plan 01a23a7f), for MCP clients
//! that connect to a URL rather than spawning a binary.
//!
//! Every request to `/mcp` carries `Authorization: Bearer <token>`, where the token is an
//! outside-agent client's: the one otd's loopback OAuth server issued the client when the user
//! allowed it (see `crates/service/src/sign_in.rs`). This server does not judge tokens itself. It
//! connects to otd with each token it sees, so otd refuses a wrong, revoked or lapsed one and
//! limits a good one to its client's tier; a refusal becomes a 401 that points the client at the
//! sign-in server through the protected-resource metadata (RFC 9728).
//!
//! Each token gets its own MCP service and its own connection to otd, so one client's tier never
//! leaks to another.

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context as _;
use http::{Request, Response, StatusCode, header};
use http_body_util::{BodyExt as _, Full, combinators::BoxBody};
use hyper::body::{Bytes, Incoming};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::{StreamableHttpServerConfig, StreamableHttpService};
use serde_json::json;
use sha2::Digest as _;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tower::Service as _;

use crate::server::Server;
use crate::state::Shared;
use crate::toolsets::Toolsets;

type Body = BoxBody<Bytes, Infallible>;
type Mcp = StreamableHttpService<Server, LocalSessionManager>;

/// The MCP endpoint's path.
const MCP_PATH: &str = "/mcp";
/// Where the protected-resource metadata lives (RFC 9728 § 3).
const METADATA_PATH: &str = "/.well-known/oauth-protected-resource";

/// One token's MCP service and the otd connection behind it.
struct Entry {
    shared: Arc<Shared>,
    mcp: Mcp,
}

struct Http {
    socket: PathBuf,
    toolsets: Toolsets,
    local: SocketAddr,
    /// By the SHA-256 of the token, so the map holds no credential.
    entries: Mutex<HashMap<String, Arc<Entry>>>,
}

/// Serve MCP over Streamable HTTP on `bind` (a loopback address) until the process ends.
pub(crate) async fn serve(
    socket: PathBuf,
    toolsets: Toolsets,
    bind: SocketAddr,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        bind.ip().is_loopback(),
        "--http binds only a loopback address, not {bind}"
    );
    let listener = TcpListener::bind(bind)
        .await
        .with_context(|| format!("listening on {bind}"))?;
    let local = listener.local_addr()?;
    // One line on stderr once bound, so a supervisor or test can find the port.
    eprintln!("ot-mcp http ready url=http://{local}{MCP_PATH}");
    let http = Arc::new(Http {
        socket,
        toolsets,
        local,
        entries: Mutex::new(HashMap::new()),
    });
    loop {
        let (stream, _) = listener.accept().await.context("accepting")?;
        let http = Arc::clone(&http);
        tokio::spawn(async move {
            let io = hyper_util::rt::TokioIo::new(stream);
            let svc = hyper::service::service_fn(move |request| {
                let http = Arc::clone(&http);
                async move { Ok::<_, Infallible>(http.route(request).await) }
            });
            if let Err(err) = hyper::server::conn::http1::Builder::new()
                .serve_connection(io, svc)
                .await
            {
                tracing::debug!(%err, "HTTP connection closed");
            }
        });
    }
}

impl Http {
    fn base(&self) -> String {
        format!("http://{}", self.local)
    }

    async fn route(&self, request: Request<Incoming>) -> Response<Body> {
        let path = request.uri().path();
        if path == METADATA_PATH || path == format!("{METADATA_PATH}{MCP_PATH}") {
            return self.metadata(&request).await;
        }
        if path != MCP_PATH {
            return plain(StatusCode::NOT_FOUND, "not found");
        }
        let Some(token) = bearer(&request) else {
            return self.unauthorized();
        };
        let entry = match self.entry(&token).await {
            Ok(entry) => entry,
            Err(response) => return *response,
        };
        let mut mcp = entry.mcp.clone();
        match mcp.call(request).await {
            Ok(response) => response,
            Err(never) => match never {},
        }
    }

    /// The protected-resource metadata: this resource, and otd's sign-in server as its
    /// authorization server.
    async fn metadata(&self, request: &Request<Incoming>) -> Response<Body> {
        if !host_allowed(request, self.local) {
            return plain(StatusCode::MISDIRECTED_REQUEST, "unexpected Host");
        }
        let issuer = match self.issuer().await {
            Ok(Some(issuer)) => issuer,
            Ok(None) => {
                return plain(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "otd's OAuth sign-in is off: start otd without `--sign-in off`",
                );
            }
            Err(err) => {
                tracing::warn!(%err, "could not ask otd for its sign-in server");
                return plain(StatusCode::BAD_GATEWAY, "otd is not reachable");
            }
        };
        let body = json!({
            "resource": format!("{}{MCP_PATH}", self.base()),
            "authorization_servers": [issuer],
            "bearer_methods_supported": ["header"],
            "resource_name": "OpenThrottle",
        });
        let mut response = Response::new(full(body.to_string()));
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            http::HeaderValue::from_static("application/json"),
        );
        response
    }

    /// Where otd's sign-in server is. Asked over a token-less agent connection, which reaches only
    /// the agent surface.
    async fn issuer(&self) -> anyhow::Result<Option<String>> {
        let client = ot_client::connect_unix_as_agent(&self.socket, None).await?;
        Ok(ot_client::OtApiClient::agent_client_issuer(&client).await?)
    }

    /// The MCP service for `token`, made on first sight once otd accepts the token, and dropped
    /// (with a 401) once otd refuses it.
    async fn entry(&self, token: &str) -> Result<Arc<Entry>, Box<Response<Body>>> {
        let key = format!("{:x}", sha2::Sha256::digest(token.as_bytes()));
        let existing = self.entries.lock().await.get(&key).cloned();
        let entry = match existing {
            Some(entry) => entry,
            None => {
                let shared = Shared::new(self.socket.clone(), Some(token.to_owned()));
                let factory = {
                    let (shared, toolsets) = (Arc::clone(&shared), self.toolsets);
                    move || Ok(Server::new(Arc::clone(&shared), toolsets))
                };
                let mcp = StreamableHttpService::new(
                    factory,
                    Arc::new(LocalSessionManager::default()),
                    StreamableHttpServerConfig::default(),
                );
                Arc::new(Entry { shared, mcp })
            }
        };
        // Connects on first use, reconnects after otd closed the connection (a re-tier, renewal
        // or revoke), and fails when otd refuses the token.
        match entry.shared.connect().await {
            Ok(()) => {
                self.entries.lock().await.insert(key, Arc::clone(&entry));
                Ok(entry)
            }
            Err(err) if err.is_unauthorized() => {
                self.entries.lock().await.remove(&key);
                Err(Box::new(self.unauthorized()))
            }
            Err(err) => {
                tracing::warn!(%err, "could not reach otd");
                Err(Box::new(plain(
                    StatusCode::BAD_GATEWAY,
                    "otd is not reachable",
                )))
            }
        }
    }

    /// A 401 that tells the client where to sign in (RFC 9728 § 5.1).
    fn unauthorized(&self) -> Response<Body> {
        let mut response = plain(StatusCode::UNAUTHORIZED, "sign in to OpenThrottle");
        if let Ok(value) = http::HeaderValue::from_str(&format!(
            "Bearer resource_metadata=\"{}{METADATA_PATH}\"",
            self.base()
        )) {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, value);
        }
        response
    }
}

fn bearer(request: &Request<Incoming>) -> Option<String> {
    let value = request
        .headers()
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim().to_owned())
        .filter(|token| !token.is_empty())
}

/// Whether the request's `Host` names this listener (against DNS rebinding). The MCP endpoint
/// gets the same check from rmcp.
fn host_allowed(request: &Request<Incoming>, local: SocketAddr) -> bool {
    let Some(host) = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let port = local.port();
    [
        format!("127.0.0.1:{port}"),
        format!("localhost:{port}"),
        format!("[::1]:{port}"),
    ]
    .iter()
    .any(|allowed| allowed.eq_ignore_ascii_case(host))
}

fn full(body: impl Into<Bytes>) -> Body {
    Full::new(body.into()).boxed()
}

fn plain(status: StatusCode, body: &'static str) -> Response<Body> {
    let mut response = Response::new(full(body));
    *response.status_mut() = status;
    response
}
