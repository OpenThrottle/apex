//! otd's OAuth 2.1 authorization server, on loopback, for ot-mcp's Streamable HTTP transport (OT
//! plan 01a23a7f).
//!
//! An MCP client that connects over HTTP rather than spawning `ot-mcp` signs in here:
//!
//! 1. it reads this server's metadata (RFC 8414) and registers itself (RFC 7591), getting a
//!    `client_id` (public clients only: no secret, PKCE instead);
//! 2. it opens `/authorize` in the browser, where the user sees which client is asking and picks
//!    its access tier, then allows or denies;
//! 3. it exchanges the code for an access token at `/token`, proving the PKCE verifier (S256).
//!
//! The access token **is** an outside-agent client's token (kind `http`), so `ot-mcp` presents it
//! to otd like any other and otd enforces its tier; it lapses after 30 days without use, and the
//! client then signs in again. A second sign-in by the same registered client re-issues its agent
//! client rather than adding another.
//!
//! The listener binds only a loopback address, checks every request's `Host` (against DNS
//! rebinding), accepts only loopback `http` or private-use-scheme redirect URIs (RFC 8252), and
//! keeps pending consents and codes in memory: a restart forgets them, and a code works once,
//! within a minute.

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use base64::Engine as _;
use http::{Method, Request, Response, StatusCode, header};
use http_body_util::{BodyExt as _, Full, Limited};
use hyper::body::{Bytes, Incoming};
use jsonrpsee::server::StopHandle;
use ot_api::domain::{AgentClientKind, AgentTier};
use ot_api::{NewAgentClient, to_hex};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;

use crate::pairing::{hashes_equal, random_bytes, sha256_hex};
use crate::{Caller, Service};

/// How long a consent page stays answerable.
const CONSENT_TTL: Duration = Duration::from_secs(10 * 60);
/// How long an authorization code works.
const CODE_TTL: Duration = Duration::from_secs(60);
/// Outstanding consents or codes at once; past this the oldest go.
const MAX_PENDING: usize = 32;
/// The largest request body read.
const MAX_BODY: usize = 64 * 1024;
/// The longest `client_name` kept.
const CLIENT_NAME_MAX: usize = 64;

type Body = Full<Bytes>;

/// The sign-in server's state: where it listens, and the consents and codes in flight.
#[derive(Debug, Default)]
pub(crate) struct SignIn {
    issuer: Mutex<Option<String>>,
    consents: Mutex<HashMap<String, Consent>>,
    codes: Mutex<HashMap<String, Grant>>,
}

/// An `/authorize` request waiting for the user's answer, keyed by its nonce.
#[derive(Clone, Debug)]
struct Consent {
    client_id: String,
    redirect_uri: String,
    state: Option<String>,
    code_challenge: String,
    at: Instant,
}

/// An authorization code waiting to be exchanged, keyed by the code's hash.
#[derive(Clone, Debug)]
struct Grant {
    client_id: String,
    redirect_uri: String,
    code_challenge: String,
    tier: AgentTier,
    at: Instant,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Drop expired entries, then the oldest ones until there is room for one more.
fn prune<T>(map: &mut HashMap<String, T>, at: impl Fn(&T) -> Instant, ttl: Duration) {
    map.retain(|_, entry| at(entry).elapsed() < ttl);
    while map.len() >= MAX_PENDING {
        let Some(oldest) = map
            .iter()
            .min_by_key(|(_, entry)| at(entry))
            .map(|(key, _)| key.clone())
        else {
            break;
        };
        map.remove(&oldest);
    }
}

impl SignIn {
    /// The issuer URL (`http://127.0.0.1:<port>`) once the listener is bound.
    pub(crate) fn issuer(&self) -> Option<String> {
        lock(&self.issuer).clone()
    }

    fn set_issuer(&self, issuer: String) {
        *lock(&self.issuer) = Some(issuer);
    }

    fn add_consent(&self, consent: Consent) -> Result<String, getrandom::Error> {
        let nonce = to_hex(&random_bytes()?);
        let mut consents = lock(&self.consents);
        prune(&mut consents, |c| c.at, CONSENT_TTL);
        consents.insert(nonce.clone(), consent);
        Ok(nonce)
    }

    fn take_consent(&self, nonce: &str) -> Option<Consent> {
        let mut consents = lock(&self.consents);
        prune(&mut consents, |c| c.at, CONSENT_TTL);
        consents.remove(nonce)
    }

    fn add_grant(&self, grant: Grant) -> Result<String, getrandom::Error> {
        let code = to_hex(&random_bytes()?);
        let mut codes = lock(&self.codes);
        prune(&mut codes, |g| g.at, CODE_TTL);
        codes.insert(sha256_hex(&code), grant);
        Ok(code)
    }

    fn take_grant(&self, code: &str) -> Option<Grant> {
        let mut codes = lock(&self.codes);
        prune(&mut codes, |g| g.at, CODE_TTL);
        codes.remove(&sha256_hex(code))
    }
}

/// Bind `bind` (a loopback address) and serve the sign-in endpoints until `stop` fires. Returns
/// the bound address.
pub(crate) async fn start(
    service: &Service,
    bind: SocketAddr,
    stop: StopHandle,
) -> Result<SocketAddr, std::io::Error> {
    if !bind.ip().is_loopback() {
        return Err(std::io::Error::other(format!(
            "the sign-in server binds only a loopback address, not {bind}"
        )));
    }
    let listener = TcpListener::bind(bind).await?;
    let local = listener.local_addr()?;
    service.sign_in.set_issuer(format!("http://{local}"));
    tracing::info!(addr = %local, "OAuth sign-in for ot-mcp's HTTP transport listening");
    // The routes run as the local user: they issue agent clients, which only a local caller may.
    let service = service.as_local();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                accepted = listener.accept() => match accepted {
                    Ok((stream, _)) => {
                        let service = service.clone();
                        tokio::spawn(async move {
                            let io = hyper_util::rt::TokioIo::new(stream);
                            let svc = hyper::service::service_fn(move |request| {
                                let service = service.clone();
                                async move { Ok::<_, Infallible>(route(&service, local, request).await) }
                            });
                            if let Err(err) = hyper::server::conn::http1::Builder::new()
                                .serve_connection(io, svc)
                                .await
                            {
                                tracing::debug!(%err, "sign-in connection closed");
                            }
                        });
                    }
                    Err(err) => tracing::warn!(%err, "sign-in accept failed"),
                },
                () = stop.clone().shutdown() => return,
            }
        }
    });
    Ok(local)
}

async fn route(service: &Service, local: SocketAddr, request: Request<Incoming>) -> Response<Body> {
    if !host_allowed(&request, local) {
        return text(StatusCode::MISDIRECTED_REQUEST, "unexpected Host");
    }
    let issuer = format!("http://{local}");
    let path = request.uri().path().to_owned();
    match (request.method().clone(), path.as_str()) {
        (Method::GET, "/.well-known/oauth-authorization-server") => metadata(&issuer),
        (Method::POST, "/register") => register(service, request).await,
        (Method::GET, "/authorize") => authorize(service, &request).await,
        (Method::POST, "/authorize") => decide(service, request).await,
        (Method::POST, "/token") => token(service, request).await,
        _ => text(StatusCode::NOT_FOUND, "not found"),
    }
}

/// Whether the request's `Host` names this listener, so a page on another site cannot reach it
/// through DNS rebinding.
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

fn metadata(issuer: &str) -> Response<Body> {
    json_response(
        StatusCode::OK,
        &json!({
            "issuer": issuer,
            "authorization_endpoint": format!("{issuer}/authorize"),
            "token_endpoint": format!("{issuer}/token"),
            "registration_endpoint": format!("{issuer}/register"),
            "response_types_supported": ["code"],
            "grant_types_supported": ["authorization_code"],
            "code_challenge_methods_supported": ["S256"],
            "token_endpoint_auth_methods_supported": ["none"],
            "scopes_supported": [],
        }),
    )
}

#[derive(Debug, Deserialize)]
struct Registration {
    #[serde(default)]
    redirect_uris: Vec<String>,
    #[serde(default)]
    client_name: Option<String>,
}

async fn register(service: &Service, request: Request<Incoming>) -> Response<Body> {
    let Some(body) = read_body(request).await else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "unreadable body",
        );
    };
    let Ok(registration) = serde_json::from_slice::<Registration>(&body) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "not JSON",
        );
    };
    if registration.redirect_uris.is_empty()
        || !registration
            .redirect_uris
            .iter()
            .all(|uri| redirect_allowed(uri))
    {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_redirect_uri",
            "redirect URIs must be loopback http:// or a private-use scheme",
        );
    }
    let name = registration
        .client_name
        .map(|name| clean_name(&name))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "MCP client".to_owned());
    let client_id = ot_api::Uuid::now_v7().to_string();
    match service
        .store
        .create_oauth_client(&client_id, &name, &registration.redirect_uris)
        .await
    {
        Ok(client) => json_response(
            StatusCode::CREATED,
            &json!({
                "client_id": client.client_id,
                "client_id_issued_at": client.created_at.0 / 1000,
                "client_name": client.name,
                "redirect_uris": client.redirect_uris,
                "token_endpoint_auth_method": "none",
                "grant_types": ["authorization_code"],
                "response_types": ["code"],
            }),
        ),
        Err(err) => {
            tracing::error!(%err, "could not register an OAuth client");
            oauth_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                "could not register",
            )
        }
    }
}

/// A redirect URI this server sends codes to: `http` to a loopback host (RFC 8252 § 7.3), or a
/// private-use scheme an app claimed (`cursor://…`, § 7.1). Never `https` to the internet, nor
/// `http` to anything but loopback.
fn redirect_allowed(uri: &str) -> bool {
    let Ok(url) = url::Url::parse(uri) else {
        return false;
    };
    if url.fragment().is_some() {
        return false;
    }
    match url.scheme() {
        "http" => {
            matches!(
                url.host(),
                Some(url::Host::Ipv4(ip)) if ip.is_loopback()
            ) || matches!(url.host(), Some(url::Host::Ipv6(ip)) if ip.is_loopback())
                || url.host_str() == Some("localhost")
        }
        "https" | "javascript" | "data" | "file" | "about" | "blob" | "vbscript" => false,
        _ => true,
    }
}

/// Whether `presented` matches a registered redirect URI. A loopback `http` URI matches with any
/// port, since a native app picks a free one each time (RFC 8252 § 7.3).
fn redirect_matches(registered: &[String], presented: &str) -> bool {
    if registered.iter().any(|uri| uri == presented) {
        return true;
    }
    let Ok(presented) = url::Url::parse(presented) else {
        return false;
    };
    if presented.scheme() != "http" || !redirect_allowed(presented.as_str()) {
        return false;
    }
    registered.iter().any(|uri| {
        url::Url::parse(uri).is_ok_and(|mut registered| {
            registered.scheme() == "http"
                && registered.set_port(presented.port()).is_ok()
                && registered == presented
        })
    })
}

fn clean_name(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_control())
        .take(CLIENT_NAME_MAX)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn query_params(request: &Request<Incoming>) -> HashMap<String, String> {
    request
        .uri()
        .query()
        .map(|query| {
            form_urlencoded::parse(query.as_bytes())
                .into_owned()
                .collect()
        })
        .unwrap_or_default()
}

async fn authorize(service: &Service, request: &Request<Incoming>) -> Response<Body> {
    let params = query_params(request);
    let get = |key: &str| params.get(key).map(String::as_str);
    // Until the client and its redirect URI check out, errors go to the browser, never to a
    // redirect (RFC 6749 § 4.1.2.1).
    let Some(client_id) = get("client_id") else {
        return page(
            StatusCode::BAD_REQUEST,
            "Sign-in failed",
            "<p>The request names no client.</p>",
        );
    };
    let client = match service.store.get_oauth_client(client_id).await {
        Ok(Some(client)) => client,
        Ok(None) => {
            return page(
                StatusCode::BAD_REQUEST,
                "Sign-in failed",
                "<p>This client is not registered with OpenThrottle. Ask it to connect again.</p>",
            );
        }
        Err(err) => {
            tracing::error!(%err, "could not look up an OAuth client");
            return page(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Sign-in failed",
                "<p>Try again.</p>",
            );
        }
    };
    let Some(redirect_uri) = get("redirect_uri")
        .filter(|uri| redirect_matches(&client.redirect_uris, uri))
        .map(str::to_owned)
    else {
        return page(
            StatusCode::BAD_REQUEST,
            "Sign-in failed",
            "<p>The redirect address is not one this client registered.</p>",
        );
    };
    let state = get("state").map(str::to_owned);
    let fail = |error: &str| redirect_with(&redirect_uri, &[("error", error)], state.as_deref());
    if get("response_type") != Some("code") {
        return fail("unsupported_response_type");
    }
    let challenge = match (get("code_challenge"), get("code_challenge_method")) {
        (Some(challenge), Some("S256")) if challenge_well_formed(challenge) => challenge.to_owned(),
        _ => return fail("invalid_request"),
    };
    let nonce = match service.sign_in.add_consent(Consent {
        client_id: client.client_id.clone(),
        redirect_uri: redirect_uri.clone(),
        state: state.clone(),
        code_challenge: challenge,
        at: Instant::now(),
    }) {
        Ok(nonce) => nonce,
        Err(err) => {
            tracing::error!(%err, "no randomness for a consent");
            return fail("server_error");
        }
    };
    consent_page(&client.name, &redirect_uri, &nonce)
}

/// A PKCE S256 challenge: 43 base64url characters.
fn challenge_well_formed(challenge: &str) -> bool {
    challenge.len() == 43
        && challenge
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

async fn decide(service: &Service, request: Request<Incoming>) -> Response<Body> {
    let Some(body) = read_body(request).await else {
        return page(
            StatusCode::BAD_REQUEST,
            "Sign-in failed",
            "<p>Unreadable answer.</p>",
        );
    };
    let form: HashMap<String, String> = form_urlencoded::parse(&body).into_owned().collect();
    let Some(consent) = form
        .get("nonce")
        .and_then(|nonce| service.sign_in.take_consent(nonce))
    else {
        return page(
            StatusCode::BAD_REQUEST,
            "Sign-in expired",
            "<p>This sign-in page has expired or was already answered. Start again from your \
             agent.</p>",
        );
    };
    let state = consent.state.as_deref();
    if form.get("decision").map(String::as_str) != Some("allow") {
        return redirect_with(&consent.redirect_uri, &[("error", "access_denied")], state);
    }
    let Some(tier) = form
        .get("tier")
        .and_then(|tier| tier.parse::<AgentTier>().ok())
    else {
        return redirect_with(
            &consent.redirect_uri,
            &[("error", "invalid_request")],
            state,
        );
    };
    match service.sign_in.add_grant(Grant {
        client_id: consent.client_id,
        redirect_uri: consent.redirect_uri.clone(),
        code_challenge: consent.code_challenge,
        tier,
        at: Instant::now(),
    }) {
        Ok(code) => redirect_with(&consent.redirect_uri, &[("code", &code)], state),
        Err(err) => {
            tracing::error!(%err, "no randomness for a code");
            redirect_with(&consent.redirect_uri, &[("error", "server_error")], state)
        }
    }
}

async fn token(service: &Service, request: Request<Incoming>) -> Response<Body> {
    let Some(body) = read_body(request).await else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "unreadable body",
        );
    };
    let form: HashMap<String, String> = form_urlencoded::parse(&body).into_owned().collect();
    let get = |key: &str| form.get(key).map(String::as_str);
    if get("grant_type") != Some("authorization_code") {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "unsupported_grant_type",
            "authorization_code only",
        );
    }
    let (Some(code), Some(client_id), Some(redirect_uri), Some(verifier)) = (
        get("code"),
        get("client_id"),
        get("redirect_uri"),
        get("code_verifier"),
    ) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "missing a parameter",
        );
    };
    // Taken before it is checked: a code is spent by any attempt, right or wrong.
    let Some(grant) = service.sign_in.take_grant(code) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "the code is invalid or expired",
        );
    };
    if grant.client_id != client_id
        || grant.redirect_uri != redirect_uri
        || !hashes_equal(&pkce_challenge(verifier), &grant.code_challenge)
    {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "the code does not match",
        );
    }
    match issue_for(service, client_id, grant.tier).await {
        Ok(access_token) => {
            let mut response = json_response(
                StatusCode::OK,
                &json!({ "access_token": access_token, "token_type": "Bearer" }),
            );
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                http::HeaderValue::from_static("no-store"),
            );
            response
        }
        Err(err) => {
            tracing::error!(%err, "could not issue an access token");
            oauth_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
                "could not issue a token",
            )
        }
    }
}

/// The base64url (no padding) SHA-256 of a PKCE verifier.
fn pkce_challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// The access token for a registered client's sign-in at `tier`: its agent client re-issued when
/// it has one, else a new one linked to it. Errors are only logged, so they are plain text.
async fn issue_for(service: &Service, client_id: &str, tier: AgentTier) -> Result<String, String> {
    let rpc = |err: jsonrpsee::types::ErrorObjectOwned| err.message().to_owned();
    let client = service
        .store
        .get_oauth_client(client_id)
        .await
        .map_err(|err| err.to_string())?
        .ok_or_else(|| "the client is no longer registered".to_owned())?;
    if let Some(agent) = client.agent_client_id {
        service
            .set_agent_client_tier(agent, tier)
            .await
            .map_err(rpc)?;
        return Ok(service.renew_agent_client(agent).await.map_err(rpc)?.token);
    }
    let issued = service
        .issue_agent_client(NewAgentClient {
            name: client.name,
            kind: AgentClientKind::Http,
            tier,
        })
        .await
        .map_err(rpc)?;
    service
        .store
        .link_oauth_client(client_id, issued.client.id)
        .await
        .map_err(|err| err.to_string())?;
    Ok(issued.token)
}

async fn read_body(request: Request<Incoming>) -> Option<Bytes> {
    Limited::new(request.into_body(), MAX_BODY)
        .collect()
        .await
        .ok()
        .map(http_body_util::Collected::to_bytes)
}

/// A 302 to `redirect_uri` with `params` (and `state`, when the client sent one) added to its
/// query.
fn redirect_with(
    redirect_uri: &str,
    params: &[(&str, &str)],
    state: Option<&str>,
) -> Response<Body> {
    let Ok(mut url) = url::Url::parse(redirect_uri) else {
        return text(StatusCode::BAD_REQUEST, "bad redirect URI");
    };
    {
        let mut query = url.query_pairs_mut();
        for (key, value) in params {
            query.append_pair(key, value);
        }
        if let Some(state) = state {
            query.append_pair("state", state);
        }
    }
    let mut response = Response::new(Body::default());
    *response.status_mut() = StatusCode::FOUND;
    if let Ok(location) = http::HeaderValue::from_str(url.as_str()) {
        response.headers_mut().insert(header::LOCATION, location);
    }
    response
}

fn text(status: StatusCode, body: &'static str) -> Response<Body> {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    response
}

fn json_response(status: StatusCode, value: &serde_json::Value) -> Response<Body> {
    let mut response = Response::new(Body::from(value.to_string()));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        http::HeaderValue::from_static("application/json"),
    );
    response
}

fn oauth_error(status: StatusCode, error: &str, description: &str) -> Response<Body> {
    json_response(
        status,
        &json!({ "error": error, "error_description": description }),
    )
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// An HTML page that cannot be framed (against clickjacking the Allow button) and runs no script.
fn page(status: StatusCode, title: &str, body: &str) -> Response<Body> {
    let html = format!(
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{title} · OpenThrottle</title><style>{STYLE}</style></head>\
         <body><main><h1>{title}</h1>{body}</main></body></html>",
        title = escape(title),
    );
    let mut response = Response::new(Body::from(html));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        http::HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        http::HeaderValue::from_static(
            "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; \
             frame-ancestors 'none'",
        ),
    );
    headers.insert(
        header::X_FRAME_OPTIONS,
        http::HeaderValue::from_static("DENY"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        http::HeaderValue::from_static("no-store"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        http::HeaderValue::from_static("no-referrer"),
    );
    response
}

const STYLE: &str = "body{font:15px/1.5 -apple-system,system-ui,sans-serif;margin:0;\
background:#f6f6f7;color:#1d1d1f}main{max-width:28rem;margin:4rem auto;background:#fff;\
border-radius:12px;padding:2rem;box-shadow:0 1px 3px rgba(0,0,0,.08)}h1{font-size:1.25rem;\
margin:0 0 1rem}label{display:block;padding:.6rem .75rem;border:1px solid #ddd;border-radius:8px;\
margin:.5rem 0;cursor:pointer}label small{display:block;color:#666}code{font-size:.85em;\
word-break:break-all}.actions{display:flex;gap:.75rem;margin-top:1.25rem}button{flex:1;\
padding:.6rem;border-radius:8px;border:1px solid #ccc;background:#fff;font:inherit;\
cursor:pointer}button[value=allow]{background:#1d1d1f;color:#fff;border-color:#1d1d1f}\
@media(prefers-color-scheme:dark){body{background:#1c1c1e;color:#f2f2f7}main{background:#2c2c2e}\
label{border-color:#48484a}label small{color:#aeaeb2}button{background:#3a3a3c;color:#f2f2f7;\
border-color:#48484a}button[value=allow]{background:#f2f2f7;color:#1c1c1e}}";

fn consent_page(client_name: &str, redirect_uri: &str, nonce: &str) -> Response<Body> {
    let target = url::Url::parse(redirect_uri)
        .ok()
        .and_then(|url| {
            url.host_str()
                .map(|host| format!("{}://{host}", url.scheme()))
        })
        .unwrap_or_else(|| redirect_uri.to_owned());
    let tiers: String = AgentTier::ALL
        .iter()
        .map(|tier| {
            let checked = if *tier == AgentTier::ReadOnly {
                " checked"
            } else {
                ""
            };
            format!(
                "<label><input type=\"radio\" name=\"tier\" value=\"{value}\"{checked}> \
                 {name}<small>{what}</small></label>",
                value = tier.as_str(),
                name = tier.display_name(),
                what = tier_description(*tier),
            )
        })
        .collect();
    let body = format!(
        "<p><strong>{name}</strong> wants to connect to OpenThrottle. It will send you back to \
         <code>{target}</code>.</p><form method=\"post\" action=\"/authorize\">\
         <input type=\"hidden\" name=\"nonce\" value=\"{nonce}\">{tiers}\
         <p><small>You can change or revoke this in OpenThrottle's Connected agents. It lapses \
         after 30 days without use.</small></p><div class=\"actions\">\
         <button type=\"submit\" name=\"decision\" value=\"deny\">Deny</button>\
         <button type=\"submit\" name=\"decision\" value=\"allow\">Allow</button></div></form>",
        name = escape(client_name),
        target = escape(&target),
    );
    page(StatusCode::OK, "Connect an agent", &body)
}

const fn tier_description(tier: AgentTier) -> &'static str {
    match tier {
        AgentTier::ReadOnly => "Read plans, tasks, chats, notes and runs. Changes nothing.",
        AgentTier::Launch => {
            "Also create and update plans, tasks and notes, and start or message chats."
        }
        AgentTier::Full => "Also delete, and create or run automations.",
    }
}

impl Service {
    /// This service acting as a local client: what the sign-in routes run as.
    fn as_local(&self) -> Self {
        Self {
            caller: Caller::Local,
            ..self.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirect_uris_are_loopback_http_or_private_use_schemes() {
        for ok in [
            "http://127.0.0.1:33418/callback",
            "http://localhost:6274/oauth/callback",
            "http://[::1]:5000/cb",
            "cursor://anysphere.cursor-retrieval/oauth/callback",
            "com.example.app:/oauth",
        ] {
            assert!(redirect_allowed(ok), "{ok}");
        }
        for bad in [
            "https://evil.example/cb",
            "http://evil.example/cb",
            "http://192.168.1.2/cb",
            "javascript:alert(1)",
            "data:text/html,x",
            "http://127.0.0.1/cb#frag",
            "not a url",
        ] {
            assert!(!redirect_allowed(bad), "{bad}");
        }
    }

    #[test]
    fn a_loopback_redirect_matches_on_any_port_and_others_exactly() {
        let registered = vec![
            "http://127.0.0.1:1000/callback".to_owned(),
            "cursor://x/cb".to_owned(),
        ];
        assert!(redirect_matches(
            &registered,
            "http://127.0.0.1:1000/callback"
        ));
        assert!(redirect_matches(
            &registered,
            "http://127.0.0.1:54321/callback"
        ));
        assert!(!redirect_matches(
            &registered,
            "http://127.0.0.1:54321/other"
        ));
        assert!(!redirect_matches(
            &registered,
            "http://localhost:1000/callback"
        ));
        assert!(redirect_matches(&registered, "cursor://x/cb"));
        assert!(!redirect_matches(&registered, "cursor://x/cb2"));
    }

    #[test]
    fn pkce_matches_the_rfc_example() {
        // RFC 7636 appendix B.
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert!(challenge_well_formed(
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        ));
        assert!(!challenge_well_formed("short"));
    }

    #[test]
    fn names_are_cleaned_and_html_escaped() {
        assert_eq!(clean_name("  Cursor\n "), "Cursor");
        assert_eq!(clean_name(&"x".repeat(100)).len(), CLIENT_NAME_MAX);
        assert_eq!(escape("<b>\"&'"), "&lt;b&gt;&quot;&amp;&#39;");
    }

    #[test]
    fn codes_work_once_and_consents_once() -> Result<(), getrandom::Error> {
        let sign_in = SignIn::default();
        let grant = Grant {
            client_id: "c".to_owned(),
            redirect_uri: "http://127.0.0.1/cb".to_owned(),
            code_challenge: "x".to_owned(),
            tier: AgentTier::Launch,
            at: Instant::now(),
        };
        let code = sign_in.add_grant(grant)?;
        assert!(sign_in.take_grant(&code).is_some());
        assert!(sign_in.take_grant(&code).is_none());
        let nonce = sign_in.add_consent(Consent {
            client_id: "c".to_owned(),
            redirect_uri: "http://127.0.0.1/cb".to_owned(),
            state: None,
            code_challenge: "x".to_owned(),
            at: Instant::now(),
        })?;
        assert!(sign_in.take_consent(&nonce).is_some());
        assert!(sign_in.take_consent(&nonce).is_none());
        Ok(())
    }
}
