//! The OAuth 2.1 client `otd` signs in to remote MCP servers with (OT plan c95247a4), following the
//! MCP authorization spec: discover the server's protected-resource metadata (RFC 9728) and its
//! authorization server's metadata (RFC 8414 / OpenID discovery), name the client by its metadata
//! document's URL when the server takes Client ID Metadata Documents ([`CLIENT_METADATA_URL`]) or
//! else register one dynamically (RFC 7591) when the server offers it, send the user to the authorize URL with PKCE S256 and a
//! `resource` (RFC 8707), take the code on a one-shot 127.0.0.1 listener, and exchange and refresh
//! tokens.
//!
//! A leaf: it knows nothing of instances, the database or the secret store; `ot-service` drives it.
//! A token, code, verifier or client secret is a [`Secret`], which never prints.

mod loopback;
mod metadata;
mod pkce;

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use url::Url;

pub use loopback::{CALLBACK_PATH, Loopback};
pub use metadata::{
    Challenge, ResourceMetadata, ServerMetadata, check_endpoint, parse_challenge,
    resource_metadata_urls, secret_auth_method, server_metadata_urls,
};
pub use pkce::{Pkce, random_state};

/// How long one HTTP request may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The client name a dynamic registration gives.
pub const CLIENT_NAME: &str = "OpenThrottle";

/// apex's client ID where a server supports Client ID Metadata Documents (CIMD): the HTTPS URL of
/// the client's metadata, whose canonical copy is `client-metadata.json` in this crate. It is
/// published on openthrottle.ai and must never move (OT plan 01a23052).
pub const CLIENT_METADATA_URL: &str = "https://openthrottle.ai/oauth/client-metadata.json";

/// A secret value: a token, a code, a verifier or a client secret. Redacted in `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The value itself.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// Why a sign-in step failed.
#[derive(Debug, thiserror::Error)]
pub enum OAuthError {
    /// The request did not get an answer (DNS, connection, TLS, timeout, a 5xx).
    #[error("could not reach {url}: {detail}")]
    Unreachable { url: String, detail: String },
    /// The server answered with an OAuth error: the grant or client was refused. For a refresh
    /// this means the user must sign in again.
    #[error("the {endpoint} refused the request: {error}{}", description.as_deref().map(|d| format!(" ({d})")).unwrap_or_default())]
    Rejected {
        endpoint: &'static str,
        error: String,
        description: Option<String>,
    },
    /// The server answered something that is not what the spec says.
    #[error("{0}")]
    Metadata(String),
    /// The user declined, or the provider redirected with an error.
    #[error("sign-in was not completed: {0}")]
    Denied(String),
    #[error("sign-in timed out: the browser never came back")]
    Timeout,
    #[error("no randomness: {0}")]
    Random(String),
    #[error("the HTTP client could not be set up: {0}")]
    Setup(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl OAuthError {
    /// Whether the server itself refused (the grant is dead), rather than could not be reached.
    #[must_use]
    pub const fn is_rejected(&self) -> bool {
        matches!(self, Self::Rejected { .. } | Self::Metadata(_))
    }
}

/// What discovery found for an MCP server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Discovery {
    /// The RFC 8707 resource to ask tokens for: the server's canonical URL.
    pub resource: String,
    /// The authorization server's issuer.
    pub issuer: String,
    pub metadata: ServerMetadata,
    /// The scope the server asks for (its 401's `scope`, else its metadata's `scopes_supported`).
    pub scope: Option<String>,
}

/// A dynamically registered client.
#[derive(Clone, Debug)]
pub struct RegisteredClient {
    pub client_id: String,
    pub client_secret: Option<Secret>,
    /// `none`, `client_secret_basic` or `client_secret_post`.
    pub token_endpoint_auth_method: String,
}

/// The client a token request authenticates as.
#[derive(Clone, Copy, Debug)]
pub struct ClientAuth<'a> {
    pub client_id: &'a str,
    pub client_secret: Option<&'a Secret>,
    /// Send the secret in the body (`client_secret_post`) rather than Basic.
    pub secret_in_body: bool,
}

/// A token endpoint's answer.
#[derive(Clone, Debug)]
pub struct Tokens {
    pub access_token: Secret,
    pub refresh_token: Option<Secret>,
    /// Seconds the access token lives, when the server said.
    pub expires_in: Option<u64>,
    pub scope: Option<String>,
}

#[derive(Deserialize)]
struct TokenBody {
    access_token: String,
    #[serde(default)]
    token_type: Option<String>,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<NumberOrText>,
    #[serde(default)]
    scope: Option<String>,
}

/// Some servers send `expires_in` as a string.
#[derive(Deserialize)]
#[serde(untagged)]
enum NumberOrText {
    Number(u64),
    Text(String),
}

#[derive(Deserialize)]
struct ErrorBody {
    error: String,
    #[serde(default)]
    error_description: Option<String>,
}

/// Parse a token endpoint's JSON answer.
///
/// # Errors
/// [`OAuthError::Rejected`] for an OAuth error body, [`OAuthError::Metadata`] for anything else
/// that is not a bearer token.
pub fn parse_token_response(endpoint: &'static str, body: &str) -> Result<Tokens, OAuthError> {
    if let Ok(error) = serde_json::from_str::<ErrorBody>(body) {
        return Err(OAuthError::Rejected {
            endpoint,
            error: error.error,
            description: error.error_description,
        });
    }
    let parsed: TokenBody = serde_json::from_str(body)
        .map_err(|err| OAuthError::Metadata(format!("the {endpoint} answered no token: {err}")))?;
    if parsed
        .token_type
        .as_deref()
        .is_some_and(|kind| !kind.eq_ignore_ascii_case("bearer"))
    {
        return Err(OAuthError::Metadata(format!(
            "the {endpoint} issued a token that is not a bearer token"
        )));
    }
    if parsed.access_token.is_empty() {
        return Err(OAuthError::Metadata(format!(
            "the {endpoint} issued an empty token"
        )));
    }
    Ok(Tokens {
        access_token: Secret::new(parsed.access_token),
        refresh_token: parsed
            .refresh_token
            .filter(|token| !token.is_empty())
            .map(Secret::new),
        expires_in: parsed.expires_in.and_then(|value| match value {
            NumberOrText::Number(n) => Some(n),
            NumberOrText::Text(text) => text.trim().parse().ok(),
        }),
        scope: parsed.scope,
    })
}

/// What goes in an authorize URL.
#[derive(Clone, Debug)]
pub struct AuthorizeRequest<'a> {
    pub client_id: &'a str,
    pub redirect_uri: &'a str,
    pub code_challenge: &'a str,
    pub state: &'a str,
    pub resource: &'a str,
    pub scope: Option<&'a str>,
    /// Provider-specific extras (`access_type=offline`); never override the ones above.
    pub extra: &'a [(String, String)],
}

/// The parameters [`authorize_url`] sets itself, which an extra may not override.
const AUTHORIZE_PARAMS: [&str; 8] = [
    "response_type",
    "client_id",
    "redirect_uri",
    "code_challenge",
    "code_challenge_method",
    "state",
    "resource",
    "scope",
];

/// The URL the user's browser opens: the authorization endpoint with the request in its query.
///
/// # Errors
/// [`OAuthError::Metadata`] when the endpoint is not a URL a sign-in may use.
pub fn authorize_url(endpoint: &str, request: &AuthorizeRequest<'_>) -> Result<String, OAuthError> {
    let mut url = check_endpoint(endpoint)?;
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("response_type", "code")
            .append_pair("client_id", request.client_id)
            .append_pair("redirect_uri", request.redirect_uri)
            .append_pair("code_challenge", request.code_challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", request.state)
            .append_pair("resource", request.resource);
        if let Some(scope) = request.scope.filter(|scope| !scope.is_empty()) {
            query.append_pair("scope", scope);
        }
        for (key, value) in request.extra {
            if !AUTHORIZE_PARAMS.contains(&key.as_str()) {
                query.append_pair(key, value);
            }
        }
    }
    Ok(url.into())
}

/// rustls over the ring provider with the platform's certificate verifier.
fn tls_config() -> Result<rustls::ClientConfig, OAuthError> {
    use rustls_platform_verifier::BuilderVerifierExt as _;
    Ok(rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|err| OAuthError::Setup(err.to_string()))?
    .with_platform_verifier()
    .map_err(|err| OAuthError::Setup(err.to_string()))?
    .with_no_client_auth())
}

/// The daemon's HTTPS client: rustls over the ring provider with the platform's certificate
/// verifier, at most 5 redirects, and an OpenThrottle user agent. Each request gives up after
/// `timeout`. Cheap to clone; build it once and share it.
///
/// # Errors
/// [`OAuthError::Setup`] when TLS cannot be set up.
pub fn https_client(timeout: Duration) -> Result<reqwest::Client, OAuthError> {
    https_client_builder(timeout)?
        .build()
        .map_err(|err| OAuthError::Setup(err.to_string()))
}

/// [`https_client`] before it is built, for a caller that changes how it resolves names or
/// follows redirects.
///
/// # Errors
/// [`OAuthError::Setup`] when TLS cannot be set up.
pub fn https_client_builder(timeout: Duration) -> Result<reqwest::ClientBuilder, OAuthError> {
    Ok(reqwest::Client::builder()
        .tls_backend_preconfigured(tls_config()?)
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::limited(5))
        .user_agent(concat!("OpenThrottle/", env!("CARGO_PKG_VERSION"))))
}

/// [`https_client`] for large downloads: no limit on a whole request, only on connecting and on
/// the silence between two reads.
///
/// # Errors
/// [`OAuthError::Setup`] when TLS cannot be set up.
pub fn download_client(
    connect_timeout: Duration,
    read_timeout: Duration,
) -> Result<reqwest::Client, OAuthError> {
    reqwest::Client::builder()
        .tls_backend_preconfigured(tls_config()?)
        .connect_timeout(connect_timeout)
        .read_timeout(read_timeout)
        .redirect(reqwest::redirect::Policy::limited(5))
        .user_agent(concat!("OpenThrottle/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|err| OAuthError::Setup(err.to_string()))
}

/// The HTTP side of a sign-in. Cheap to clone.
#[derive(Clone, Debug)]
pub struct OAuthClient {
    http: reqwest::Client,
}

#[derive(Deserialize)]
struct Registered {
    client_id: String,
    #[serde(default)]
    client_secret: Option<String>,
    #[serde(default)]
    token_endpoint_auth_method: Option<String>,
}

impl OAuthClient {
    /// A client over rustls (ring) with the platform's certificate verifier: [`https_client`].
    ///
    /// # Errors
    /// [`OAuthError::Setup`] when TLS cannot be set up.
    pub fn new() -> Result<Self, OAuthError> {
        Ok(Self {
            http: https_client(REQUEST_TIMEOUT)?,
        })
    }

    fn unreachable(url: &str, err: reqwest::Error) -> OAuthError {
        OAuthError::Unreachable {
            url: redact_query(url),
            detail: err.without_url().to_string(),
        }
    }

    /// GET a JSON document; `None` when the server has none there (any 4xx).
    async fn get_json<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
    ) -> Result<Option<T>, OAuthError> {
        check_endpoint(url)?;
        let response = self
            .http
            .get(url)
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|err| Self::unreachable(url, err))?;
        if response.status().is_client_error() {
            return Ok(None);
        }
        if !response.status().is_success() {
            return Err(OAuthError::Metadata(format!(
                "{url} answered {}",
                response.status()
            )));
        }
        let text = response
            .text()
            .await
            .map_err(|err| Self::unreachable(url, err))?;
        serde_json::from_str(&text)
            .map(Some)
            .map_err(|err| OAuthError::Metadata(format!("{url} is not valid metadata: {err}")))
    }

    /// Ask the MCP server, without a token, how to get one: its 401's `WWW-Authenticate`.
    async fn challenge(&self, server: &str) -> Result<Challenge, OAuthError> {
        let initialize = serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": CLIENT_NAME, "version": env!("CARGO_PKG_VERSION")},
            },
        });
        let response = self
            .http
            .post(server)
            .header(
                reqwest::header::ACCEPT,
                "application/json, text/event-stream",
            )
            .json(&initialize)
            .send()
            .await
            .map_err(|err| Self::unreachable(server, err))?;
        if response.status() != reqwest::StatusCode::UNAUTHORIZED {
            return Ok(Challenge::default());
        }
        Ok(response
            .headers()
            .get_all(reqwest::header::WWW_AUTHENTICATE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .map(parse_challenge)
            .find(|challenge| challenge.resource_metadata.is_some() || challenge.scope.is_some())
            .unwrap_or_default())
    }

    /// Find the authorization server of the MCP server at `server` and its metadata.
    ///
    /// # Errors
    /// [`OAuthError::Unreachable`] or [`OAuthError::Metadata`] when no usable metadata is found.
    pub async fn discover(&self, server: &str) -> Result<Discovery, OAuthError> {
        let server_url = check_endpoint(server)?;
        let challenge = self.challenge(server).await?;
        let mut candidates = Vec::new();
        if let Some(url) = &challenge.resource_metadata {
            candidates.push(url.clone());
        }
        candidates.extend(resource_metadata_urls(&server_url));
        let mut resource_metadata = None;
        for url in candidates {
            if let Some(found) = self.get_json::<ResourceMetadata>(&url).await? {
                resource_metadata = Some(found);
                break;
            }
        }
        let (resource, issuer, scopes) = match resource_metadata {
            Some(found) => {
                let resource = match found.resource {
                    Some(resource) => {
                        let parsed = check_endpoint(&resource)?;
                        if parsed.origin() != server_url.origin() {
                            return Err(OAuthError::Metadata(format!(
                                "the server's metadata names another resource ({resource})"
                            )));
                        }
                        resource
                    }
                    None => server.to_owned(),
                };
                let issuer = found
                    .authorization_servers
                    .into_iter()
                    .next()
                    .ok_or_else(|| {
                        OAuthError::Metadata(
                            "the server's metadata names no authorization server".to_owned(),
                        )
                    })?;
                (resource, issuer, found.scopes_supported)
            }
            // An older server without resource metadata: its own origin is the issuer.
            None => (
                server.to_owned(),
                server_url.origin().ascii_serialization(),
                Vec::new(),
            ),
        };
        let issuer_url = check_endpoint(&issuer)?;
        let mut metadata = None;
        for url in server_metadata_urls(&issuer_url) {
            if let Some(found) = self.get_json::<ServerMetadata>(&url).await? {
                metadata = Some(found);
                break;
            }
        }
        let metadata = metadata.ok_or_else(|| {
            OAuthError::Metadata(format!(
                "{issuer} publishes no authorization server metadata: this server may not \
                 support OAuth sign-in"
            ))
        })?;
        metadata.check()?;
        let scope = challenge
            .scope
            .or_else(|| (!scopes.is_empty()).then(|| scopes.join(" ")));
        Ok(Discovery {
            resource,
            issuer,
            metadata,
            scope,
        })
    }

    /// Register a public client with `redirect_uri` (RFC 7591).
    ///
    /// # Errors
    /// [`OAuthError::Rejected`] when the server refuses, or a transport failure.
    pub async fn register(
        &self,
        endpoint: &str,
        redirect_uri: &str,
    ) -> Result<RegisteredClient, OAuthError> {
        check_endpoint(endpoint)?;
        let body = serde_json::json!({
            "client_name": CLIENT_NAME,
            "redirect_uris": [redirect_uri],
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
        });
        let response = self
            .http
            .post(endpoint)
            .header(reqwest::header::ACCEPT, "application/json")
            .json(&body)
            .send()
            .await
            .map_err(|err| Self::unreachable(endpoint, err))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|err| Self::unreachable(endpoint, err))?;
        if !status.is_success() {
            let error = serde_json::from_str::<ErrorBody>(&text).ok();
            return Err(OAuthError::Rejected {
                endpoint: "registration endpoint",
                error: error
                    .as_ref()
                    .map_or_else(|| status.to_string(), |e| e.error.clone()),
                description: error.and_then(|e| e.error_description),
            });
        }
        let registered: Registered = serde_json::from_str(&text).map_err(|err| {
            OAuthError::Metadata(format!("the registration answer is not valid: {err}"))
        })?;
        let client_secret = registered
            .client_secret
            .filter(|secret| !secret.is_empty())
            .map(Secret::new);
        let method = registered.token_endpoint_auth_method.unwrap_or_else(|| {
            if client_secret.is_some() {
                "client_secret_basic".to_owned()
            } else {
                "none".to_owned()
            }
        });
        Ok(RegisteredClient {
            client_id: registered.client_id,
            client_secret,
            token_endpoint_auth_method: method,
        })
    }

    async fn token_request(
        &self,
        endpoint: &str,
        client: ClientAuth<'_>,
        mut form: Vec<(&str, &str)>,
    ) -> Result<Tokens, OAuthError> {
        check_endpoint(endpoint)?;
        form.push(("client_id", client.client_id));
        let mut request = self
            .http
            .post(endpoint)
            .header(reqwest::header::ACCEPT, "application/json");
        match client.client_secret {
            Some(secret) if client.secret_in_body => form.push(("client_secret", secret.expose())),
            Some(secret) => {
                request = request.basic_auth(
                    form_encode(client.client_id),
                    Some(form_encode(secret.expose())),
                );
            }
            None => {}
        }
        let response = request
            .form(&form)
            .send()
            .await
            .map_err(|err| Self::unreachable(endpoint, err))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|err| Self::unreachable(endpoint, err))?;
        match parse_token_response("token endpoint", &text) {
            Ok(tokens) if status.is_success() => Ok(tokens),
            // A 5xx with no OAuth error body is the server's trouble, not a dead grant.
            Ok(_) | Err(OAuthError::Metadata(_)) if status.is_server_error() => {
                Err(OAuthError::Unreachable {
                    url: redact_query(endpoint),
                    detail: status.to_string(),
                })
            }
            Ok(_) | Err(OAuthError::Metadata(_)) if !status.is_success() => {
                Err(OAuthError::Rejected {
                    endpoint: "token endpoint",
                    error: status.to_string(),
                    description: None,
                })
            }
            Ok(tokens) => Ok(tokens),
            Err(err) => Err(err),
        }
    }

    /// Exchange an authorization code (with its PKCE verifier) for tokens.
    ///
    /// # Errors
    /// [`OAuthError::Rejected`] when the server refuses, or a transport failure.
    pub async fn exchange_code(
        &self,
        endpoint: &str,
        client: ClientAuth<'_>,
        code: &Secret,
        pkce: &Pkce,
        redirect_uri: &str,
        resource: &str,
    ) -> Result<Tokens, OAuthError> {
        self.token_request(
            endpoint,
            client,
            vec![
                ("grant_type", "authorization_code"),
                ("code", code.expose()),
                ("code_verifier", pkce.verifier.expose()),
                ("redirect_uri", redirect_uri),
                ("resource", resource),
            ],
        )
        .await
    }

    /// Trade a refresh token for new tokens.
    ///
    /// # Errors
    /// [`OAuthError::Rejected`] when the grant is dead (sign in again), or a transport failure.
    pub async fn refresh(
        &self,
        endpoint: &str,
        client: ClientAuth<'_>,
        refresh_token: &Secret,
        resource: &str,
    ) -> Result<Tokens, OAuthError> {
        self.token_request(
            endpoint,
            client,
            vec![
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token.expose()),
                ("resource", resource),
            ],
        )
        .await
    }
}

/// RFC 6749 § 2.3.1: the client id and secret are form-encoded before Basic.
fn form_encode(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

/// `url` with its query and fragment dropped, for errors and logs.
#[must_use]
pub fn redact_query(url: &str) -> String {
    Url::parse(url).map_or_else(
        |_| "<invalid url>".to_owned(),
        |mut parsed| {
            parsed.set_query(None);
            parsed.set_fragment(None);
            parsed.into()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The published document must say what otd sends: its URL as `client_id`, the loopback
    /// redirect any port of which a sign-in uses, and a public client.
    #[test]
    fn the_client_metadata_document_agrees_with_the_client() -> anyhow::Result<()> {
        let document: serde_json::Value =
            serde_json::from_str(include_str!("../client-metadata.json"))?;
        assert_eq!(document["client_id"], CLIENT_METADATA_URL);
        assert_eq!(document["client_name"], CLIENT_NAME);
        assert_eq!(
            document["redirect_uris"],
            serde_json::json!([format!("http://127.0.0.1{CALLBACK_PATH}")])
        );
        assert_eq!(
            document["grant_types"],
            serde_json::json!(["authorization_code", "refresh_token"])
        );
        assert_eq!(document["response_types"], serde_json::json!(["code"]));
        assert_eq!(document["token_endpoint_auth_method"], "none");
        let url = Url::parse(CLIENT_METADATA_URL)?;
        assert_eq!(url.scheme(), "https");
        assert!(url.path().len() > 1, "a CIMD client_id needs a path");
        Ok(())
    }

    fn request<'a>(extra: &'a [(String, String)]) -> AuthorizeRequest<'a> {
        AuthorizeRequest {
            client_id: "client 1",
            redirect_uri: "http://127.0.0.1:5123/callback",
            code_challenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
            state: "st",
            resource: "https://mcp.example.com/mcp",
            scope: Some("read write"),
            extra,
        }
    }

    #[test]
    fn the_authorize_url_carries_the_whole_request() -> anyhow::Result<()> {
        let extra = [
            ("access_type".to_owned(), "offline".to_owned()),
            ("state".to_owned(), "forged".to_owned()),
        ];
        let url = authorize_url(
            "https://auth.example.com/authorize?tenant=a",
            &request(&extra),
        )?;
        let parsed = Url::parse(&url)?;
        let pairs: Vec<(String, String)> = parsed.query_pairs().into_owned().collect();
        let get = |key: &str| -> Vec<&str> {
            pairs
                .iter()
                .filter(|(k, _)| k == key)
                .map(|(_, v)| v.as_str())
                .collect()
        };
        assert_eq!(get("tenant"), ["a"]);
        assert_eq!(get("response_type"), ["code"]);
        assert_eq!(get("client_id"), ["client 1"]);
        assert_eq!(get("redirect_uri"), ["http://127.0.0.1:5123/callback"]);
        assert_eq!(
            get("code_challenge"),
            ["E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"]
        );
        assert_eq!(get("code_challenge_method"), ["S256"]);
        assert_eq!(get("state"), ["st"], "an extra never overrides ours");
        assert_eq!(get("resource"), ["https://mcp.example.com/mcp"]);
        assert_eq!(get("scope"), ["read write"]);
        assert_eq!(get("access_type"), ["offline"]);
        assert!(authorize_url("http://evil.example/authorize", &request(&[])).is_err());
        Ok(())
    }

    #[test]
    fn token_responses_parse_and_errors_are_rejections() -> anyhow::Result<()> {
        let tokens = parse_token_response(
            "token endpoint",
            r#"{"access_token":"at","token_type":"Bearer","expires_in":3600,"refresh_token":"rt","scope":"read"}"#,
        )?;
        assert_eq!(tokens.access_token.expose(), "at");
        assert_eq!(
            tokens.refresh_token.as_ref().map(Secret::expose),
            Some("rt")
        );
        assert_eq!(tokens.expires_in, Some(3600));
        assert_eq!(tokens.scope.as_deref(), Some("read"));
        assert!(!format!("{tokens:?}").contains("\"at\""));

        let text_expiry = parse_token_response(
            "t",
            r#"{"access_token":"a","token_type":"bearer","expires_in":"60"}"#,
        )?;
        assert_eq!(text_expiry.expires_in, Some(60));
        assert!(text_expiry.refresh_token.is_none());

        let refused = parse_token_response(
            "token endpoint",
            r#"{"error":"invalid_grant","error_description":"expired"}"#,
        );
        assert!(
            matches!(&refused, Err(OAuthError::Rejected { error, .. }) if error == "invalid_grant")
        );
        assert!(refused.as_ref().err().is_some_and(OAuthError::is_rejected));
        assert!(parse_token_response("t", r#"{"access_token":"a","token_type":"mac"}"#).is_err());
        assert!(parse_token_response("t", "<html>").is_err());
        Ok(())
    }

    #[test]
    fn secrets_never_print() {
        assert_eq!(format!("{:?}", Secret::new("tok")), "Secret(<redacted>)");
        assert_eq!(
            redact_query("https://a.example/authorize?code=1#x"),
            "https://a.example/authorize"
        );
    }

    #[test]
    fn the_client_builds_with_ring_and_the_platform_verifier() -> Result<(), OAuthError> {
        OAuthClient::new().map(drop)
    }
}
