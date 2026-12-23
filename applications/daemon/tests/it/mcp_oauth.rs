//! OAuth sign-in for an MCP server (OT plan c95247a4) through a real `otd` (secrets in memory,
//! never the Keychain) against a fake authorization and resource server on 127.0.0.1: discovery
//! from the server's 401, dynamic registration or a client ID metadata document, the authorize redirect to otd's loopback
//! listener, the PKCE code exchange, the Bearer header a chat turn's agent gets, a refresh just
//! before a turn, and a failed refresh that leaves the server out with "needs sign-in".

use crate::common;
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::common::{Daemon, Timing};
use anyhow::Context as _;
use base64::Engine as _;
use ot_agents::replay::Recording;
use ot_client::domain::{
    CheckoutKind, McpAuth, McpOAuthStatus, McpResolvedTransport, McpResolvedValue, McpScope,
    McpSkipReason, McpTransport, NewCheckout, NewRepository, TurnStatus,
};
use ot_client::{
    Client, McpInstanceRef, McpInstanceState, NewMcpInstance, OtApiClient, TurnSettings, codes,
};
use serde_json::{Value, json};
use sha2::Digest as _;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

/// What the fake has seen and how it answers.
#[derive(Default)]
struct FakeState {
    /// `code → (code_challenge, redirect_uri, resource)`.
    codes: HashMap<String, (String, String, String)>,
    registrations: usize,
    refreshes: usize,
    issued: usize,
    /// The refresh token currently valid.
    refresh_token: Option<String>,
    /// `expires_in` of the next tokens.
    expires_in: u64,
    /// Refuse the next refreshes with `invalid_grant`.
    refuse_refresh: bool,
    /// The query of the last authorize request.
    authorize: Vec<(String, String)>,
    /// Advertise client ID metadata documents: the client id is then apex's document URL.
    cimd: bool,
}

/// apex's client id where a server takes client ID metadata documents.
const CLIENT_METADATA_URL: &str = "https://openthrottle.ai/oauth/client-metadata.json";

impl FakeState {
    /// The client id the authorize and token endpoints accept.
    fn client_id(&self) -> &'static str {
        if self.cimd {
            CLIENT_METADATA_URL
        } else {
            "fake-client"
        }
    }
}

/// A fake MCP server (`/mcp`, 401 without a token) that is its own authorization server.
struct FakeServer {
    base: String,
    state: Arc<Mutex<FakeState>>,
}

impl FakeServer {
    async fn start() -> anyhow::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let state = Arc::new(Mutex::new(FakeState {
            expires_in: 3600,
            ..FakeState::default()
        }));
        let (served_base, served_state) = (base.clone(), Arc::clone(&state));
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (base, state) = (served_base.clone(), Arc::clone(&served_state));
                tokio::spawn(async move {
                    let _ = serve(stream, &base, &state).await;
                });
            }
        });
        Ok(Self { base, state })
    }

    fn with<T>(&self, f: impl FnOnce(&mut FakeState) -> T) -> T {
        f(&mut self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))
    }
}

fn form(text: &str) -> HashMap<String, String> {
    url::form_urlencoded::parse(text.as_bytes())
        .into_owned()
        .collect()
}

/// One request: method, target, headers (lower-case names) and body.
async fn read_request(
    stream: &mut TcpStream,
) -> anyhow::Result<(String, String, HashMap<String, String>, String)> {
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 4096];
    let head_end = loop {
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break at;
        }
        let n = stream.read(&mut chunk).await?;
        anyhow::ensure!(n > 0, "closed");
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.lines();
    let mut first = lines.next().context("no request line")?.split(' ');
    let method = first.next().context("method")?.to_owned();
    let target = first.next().context("target")?.to_owned();
    let headers: HashMap<String, String> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let length: usize = headers.get("content-length").map_or(Ok(0), |v| v.parse())?;
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < length {
        let n = stream.read(&mut chunk).await?;
        anyhow::ensure!(n > 0, "closed");
        body.extend_from_slice(&chunk[..n]);
    }
    Ok((
        method,
        target,
        headers,
        String::from_utf8_lossy(&body).into_owned(),
    ))
}

async fn reply(
    stream: &mut TcpStream,
    status: &str,
    extra: &[(&str, String)],
    body: &str,
) -> anyhow::Result<()> {
    let mut out = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if !body.is_empty() {
        out.push_str("Content-Type: application/json\r\n");
    }
    for (name, value) in extra {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str("\r\n");
    out.push_str(body);
    stream.write_all(out.as_bytes()).await?;
    stream.shutdown().await?;
    Ok(())
}

fn tokens(state: &mut FakeState) -> Value {
    state.issued += 1;
    let refresh = format!("rt-{}", state.issued);
    state.refresh_token = Some(refresh.clone());
    json!({
        "access_token": format!("at-{}", state.issued),
        "token_type": "Bearer",
        "expires_in": state.expires_in,
        "refresh_token": refresh,
    })
}

async fn serve(mut stream: TcpStream, base: &str, state: &Mutex<FakeState>) -> anyhow::Result<()> {
    let (method, target, _headers, body) = read_request(&mut stream).await?;
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let lock = || {
        state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    match (method.as_str(), path) {
        ("POST", "/mcp") => {
            let challenge = format!(
                "Bearer error=\"invalid_token\", resource_metadata=\"{base}/.well-known/oauth-protected-resource/mcp\""
            );
            reply(
                &mut stream,
                "401 Unauthorized",
                &[("WWW-Authenticate", challenge)],
                "",
            )
            .await
        }
        ("GET", "/.well-known/oauth-protected-resource/mcp") => {
            let body = json!({
                "resource": format!("{base}/mcp"),
                "authorization_servers": [base],
                "scopes_supported": ["read", "write"],
            });
            reply(&mut stream, "200 OK", &[], &body.to_string()).await
        }
        ("GET", "/.well-known/oauth-authorization-server") => {
            let cimd = lock().cimd;
            let body = json!({
                "issuer": base,
                "authorization_endpoint": format!("{base}/authorize"),
                "token_endpoint": format!("{base}/token"),
                "registration_endpoint": format!("{base}/register"),
                "code_challenge_methods_supported": ["S256"],
                "response_types_supported": ["code"],
                "client_id_metadata_document_supported": cimd,
            });
            reply(&mut stream, "200 OK", &[], &body.to_string()).await
        }
        ("POST", "/register") => {
            let request: Value = serde_json::from_str(&body)?;
            let ok = request["redirect_uris"][0]
                .as_str()
                .is_some_and(|uri| uri.starts_with("http://127.0.0.1:"));
            if !ok {
                return reply(
                    &mut stream,
                    "400 Bad Request",
                    &[],
                    r#"{"error":"invalid_redirect_uri"}"#,
                )
                .await;
            }
            lock().registrations += 1;
            reply(
                &mut stream,
                "201 Created",
                &[],
                &json!({"client_id": "fake-client", "token_endpoint_auth_method": "none"})
                    .to_string(),
            )
            .await
        }
        ("GET", "/authorize") => {
            let params = form(query);
            let get = |key: &str| params.get(key).cloned().unwrap_or_default();
            let client_id = lock().client_id();
            let ok = get("response_type") == "code"
                && get("client_id") == client_id
                && get("code_challenge_method") == "S256"
                && !get("code_challenge").is_empty()
                && !get("state").is_empty();
            if !ok {
                return reply(&mut stream, "400 Bad Request", &[], "").await;
            }
            let code = {
                let mut state = lock();
                state.authorize = url::form_urlencoded::parse(query.as_bytes())
                    .into_owned()
                    .collect();
                let code = format!("code-{}", state.codes.len() + 1);
                state.codes.insert(
                    code.clone(),
                    (get("code_challenge"), get("redirect_uri"), get("resource")),
                );
                code
            };
            let location = format!(
                "{}?code={code}&state={}",
                get("redirect_uri"),
                url::form_urlencoded::byte_serialize(get("state").as_bytes()).collect::<String>()
            );
            reply(&mut stream, "302 Found", &[("Location", location)], "").await
        }
        ("POST", "/token") => {
            let params = form(&body);
            let get = |key: &str| params.get(key).cloned().unwrap_or_default();
            let answer = {
                let mut state = lock();
                match get("grant_type").as_str() {
                    "authorization_code" => match state.codes.remove(&get("code")) {
                        Some((challenge, redirect, resource))
                            if base64::engine::general_purpose::URL_SAFE_NO_PAD
                                .encode(sha2::Sha256::digest(get("code_verifier").as_bytes()))
                                == challenge
                                && redirect == get("redirect_uri")
                                && resource == get("resource")
                                && get("client_id") == state.client_id() =>
                        {
                            Ok(tokens(&mut state))
                        }
                        _ => Err("invalid_grant"),
                    },
                    "refresh_token" => {
                        state.refreshes += 1;
                        if state.refuse_refresh
                            || state.refresh_token.as_deref() != Some(get("refresh_token").as_str())
                            || get("resource") != format!("{base}/mcp")
                        {
                            Err("invalid_grant")
                        } else {
                            Ok(tokens(&mut state))
                        }
                    }
                    _ => Err("unsupported_grant_type"),
                }
            };
            match answer {
                Ok(body) => reply(&mut stream, "200 OK", &[], &body.to_string()).await,
                Err(error) => {
                    reply(
                        &mut stream,
                        "400 Bad Request",
                        &[],
                        &json!({"error": error}).to_string(),
                    )
                    .await
                }
            }
        }
        _ => reply(&mut stream, "404 Not Found", &[], "").await,
    }
}

/// A plain HTTP GET of an absolute `http://127.0.0.1:…` URL: (status line, `Location`).
async fn http_get(url: &str) -> anyhow::Result<(String, Option<String>)> {
    let parsed = url::Url::parse(url)?;
    let addr = parsed
        .socket_addrs(|| None)?
        .into_iter()
        .next()
        .context("no address")?;
    let mut target = parsed.path().to_owned();
    if let Some(query) = parsed.query() {
        target.push('?');
        target.push_str(query);
    }
    let mut stream = TcpStream::connect(addr).await?;
    stream
        .write_all(
            format!("GET {target} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await?;
    let mut out = String::new();
    stream.read_to_string(&mut out).await?;
    let status = out.lines().next().unwrap_or_default().to_owned();
    let location = out
        .lines()
        .find_map(|line| line.strip_prefix("Location: "))
        .map(str::to_owned);
    Ok((status, location))
}

/// Go through the browser's part of a sign-in: open the authorize URL, follow its redirect to
/// otd's loopback listener, and wait until the instance is connected with the new tokens.
async fn sign_in(client: &Client, fake: &FakeServer) -> anyhow::Result<McpInstanceState> {
    // The listener answers the browser before otd exchanges the code, so on a second sign-in the
    // old `Connected` status is still there for a moment: wait for it to change.
    let before = linear(client)
        .await?
        .instance
        .auth
        .oauth()
        .map(|o| o.status.clone());
    let started = client.mcp_oauth_start(named("linear")?).await?;
    assert!(
        started
            .authorize_url
            .starts_with(&format!("{}/authorize?", fake.base)),
        "{}",
        started.authorize_url
    );
    assert!(started.redirect_uri.starts_with("http://127.0.0.1:"));
    let (status, location) = http_get(&started.authorize_url).await?;
    assert!(status.contains("302"), "{status}");
    let location = location.context("no redirect")?;
    assert!(location.starts_with(&started.redirect_uri), "{location}");
    let (status, _) = http_get(&location).await?;
    assert!(status.contains("200"), "{status}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let state = linear(client).await?;
        let status = state.instance.auth.oauth().map(|o| &o.status);
        if matches!(status, Some(McpOAuthStatus::Connected { .. })) && status != before.as_ref() {
            return Ok(state);
        }
        anyhow::ensure!(tokio::time::Instant::now() < deadline, "never connected");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn named(name: &str) -> anyhow::Result<McpInstanceRef> {
    Ok(McpInstanceRef::Name(name.parse()?))
}

async fn linear(client: &Client) -> anyhow::Result<McpInstanceState> {
    client
        .mcp_list()
        .await?
        .into_iter()
        .find(|s| s.instance.name.as_str() == "linear")
        .context("no linear")
}

/// A fake `claude` that writes its argv (a line each) and env into `dir`, then prints a recorded
/// simple turn.
fn fake_claude(dir: &Path) -> anyhow::Result<std::path::PathBuf> {
    let replay = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/replays/claude/simple-turn.ndjson");
    let out = dir.join("simple.out");
    std::fs::write(&out, Recording::load(&replay)?.stdout.join("\n") + "\n")?;
    let script = dir.join("claude");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n{probe}for a; do printf '%s\\n' \"$a\"; done > '{dir}/argv'\n\
             env > '{dir}/env'\ncat '{out}'\n",
            probe = common::FAKE_CLI_PROBE,
            dir = dir.display(),
            out = out.display(),
        ),
    )?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
    Ok(script)
}

/// Send a chat turn in `target` and wait for it to complete; returns its warnings.
async fn turn(
    client: &Client,
    target: ot_client::domain::CheckoutId,
) -> anyhow::Result<Vec<String>> {
    let sent = client
        .chat_send(
            None,
            "hello".to_owned(),
            None,
            Some(TurnSettings {
                targets: Some(vec![target]),
                ..TurnSettings::default()
            }),
            None,
        )
        .await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let turns = client.chat_turns(sent.chat.id, None, None).await?.turns;
        if !turns.is_empty() && turns.iter().all(|t| t.turn.status.is_settled()) {
            anyhow::ensure!(
                turns[0].turn.status == TurnStatus::Completed,
                "{:?}",
                turns[0].turn
            );
            let mut lines = Vec::new();
            for event in turns[0].events.iter().filter(|e| e.kind == "mcpSkipped") {
                let servers: Vec<ot_client::domain::McpSkipped> =
                    serde_json::from_value(event.payload["servers"].clone())?;
                lines.extend(ot_client::domain::McpSkipped::grouped_warnings(&servers));
            }
            return Ok(lines);
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the turn never settled"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn an_oauth_server_signs_in_refreshes_before_a_run_and_needs_sign_in_when_refresh_fails()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let fake_bin = root.join("fake");
    let work = root.join("work");
    std::fs::create_dir_all(&fake_bin)?;
    std::fs::create_dir_all(&work)?;
    let claude = fake_claude(&fake_bin)?;
    let otd =
        Daemon::start_with_env(&root, FAST, &[], &[("OT_CLAUDE_BIN", claude.as_path())]).await?;
    let client = otd.unix().await?;
    let fake = FakeServer::start().await?;

    let repository = client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let target = client
        .checkout_register(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: work.display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?
        .id;
    client
        .mcp_set_enabled(named("openthrottle")?, McpScope::Global, Some(false))
        .await?;

    // A custom HTTP server that signs in with OAuth (the Linear preset points at the real host).
    let added = client
        .mcp_add(NewMcpInstance {
            name: Some("linear".parse()?),
            transport: Some(McpTransport::Http {
                url: format!("{}/mcp", fake.base),
                headers: Default::default(),
            }),
            enable_globally: true,
            oauth: true,
            ..NewMcpInstance::default()
        })
        .await?;
    assert!(matches!(
        added.instance.auth.oauth().map(|o| &o.status),
        Some(McpOAuthStatus::SignedOut)
    ));
    let before = client.mcp_resolve(None, None).await?;
    assert_eq!(
        before.resolution.skipped[0].reason,
        McpSkipReason::NeedsSignIn
    );
    // A static server cannot start a sign-in.
    client
        .mcp_add(NewMcpInstance {
            preset_key: Some("github".to_owned()),
            ..NewMcpInstance::default()
        })
        .await?;
    let refused = client.mcp_oauth_start(named("github")?).await;
    assert!(common::is_code(&refused, codes::INVALID), "{refused:?}");
    client.mcp_remove(named("github")?).await?;

    // Sign in: the first token expires within the refresh margin.
    fake.with(|s| s.expires_in = 60);
    let connected = sign_in(&client, &fake).await?;
    let McpAuth::OAuth(oauth) = &connected.instance.auth else {
        anyhow::bail!("oauth");
    };
    let session = oauth.session.as_ref().context("no session")?;
    assert_eq!(session.client_id, "fake-client");
    assert_eq!(session.resource, format!("{}/mcp", fake.base));
    assert_eq!(session.token_endpoint, format!("{}/token", fake.base));
    let authorize = fake.with(|s| s.authorize.clone());
    let param = |key: &str| {
        authorize
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    };
    assert_eq!(param("resource"), Some(format!("{}/mcp", fake.base)));
    assert_eq!(param("scope").as_deref(), Some("read write"));
    assert_eq!(fake.with(|s| (s.registrations, s.issued)), (1, 1));

    // Tokens appear nowhere a client can read.
    let listed = serde_json::to_string(&client.mcp_list().await?)?;
    assert!(
        !listed.contains("at-1") && !listed.contains("rt-1"),
        "{listed}"
    );

    // A turn refreshes the expiring token first, and its agent gets the new one as a Bearer
    // header through the environment only.
    fake.with(|s| s.expires_in = 3600);
    let warnings = turn(&client, target).await?;
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(fake.with(|s| s.refreshes), 1);
    let argv = std::fs::read_to_string(fake_bin.join("argv"))?;
    let args: Vec<&str> = argv.lines().collect();
    let at = args
        .iter()
        .position(|a| *a == "--mcp-config")
        .context("no --mcp-config")?;
    let config: Value = serde_json::from_str(args[at + 1])?;
    assert_eq!(
        config["mcpServers"]["linear"]["headers"]["Authorization"],
        "Bearer ${OT_MCP_LINEAR_AUTHORIZATION}"
    );
    assert!(!argv.contains("at-2"));
    let env = std::fs::read_to_string(fake_bin.join("env"))?;
    assert!(
        env.lines().any(|l| l == "OT_MCP_LINEAR_AUTHORIZATION=at-2"),
        "the refreshed token"
    );

    // Fresh now: resolving again does not refresh, and resolves to the token's reference.
    let resolved = client.mcp_resolve(None, None).await?;
    assert_eq!(fake.with(|s| s.refreshes), 1);
    let spec = resolved
        .resolution
        .included
        .iter()
        .find(|s| s.name.as_str() == "linear")
        .context("linear included")?;
    let McpResolvedTransport::Http { headers, .. } = &spec.transport else {
        anyhow::bail!("http");
    };
    assert_eq!(
        headers.get("Authorization"),
        Some(&McpResolvedValue::Secret {
            var: "OT_MCP_LINEAR_AUTHORIZATION".to_owned(),
            prefix: Some("Bearer ".to_owned()),
            secret_ref: format!("mcp/{}/oauth:access_token", added.instance.id),
        })
    );

    // Sign in again with a short-lived token, then the provider refuses the refresh: the turn
    // goes on without the server, warns, and the server needs sign-in.
    fake.with(|s| s.expires_in = 30);
    sign_in(&client, &fake).await?;
    fake.with(|s| s.refuse_refresh = true);
    let warnings = turn(&client, target).await?;
    assert_eq!(
        warnings,
        ["MCP server `linear` was left out of this run: it needs you to sign in."]
    );
    let state = linear(&client).await?;
    assert!(
        matches!(
            state.instance.auth.oauth().map(|o| &o.status),
            Some(McpOAuthStatus::NeedsSignIn { .. })
        ),
        "{:?}",
        state.instance.auth
    );
    let env = std::fs::read_to_string(fake_bin.join("env"))?;
    assert!(!env.contains("OT_MCP_LINEAR_AUTHORIZATION"));

    // Signing out (and a sign-out of a static server) leaves it signed out.
    let out = client.mcp_oauth_sign_out(named("linear")?).await?;
    assert!(matches!(
        out.instance.auth.oauth().map(|o| &o.status),
        Some(McpOAuthStatus::SignedOut)
    ));
    Ok(())
}

#[tokio::test]
async fn a_server_without_registration_needs_the_users_own_client() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    // Slack offers only OAuth, with the user's own client.
    let slack = client
        .mcp_add(NewMcpInstance {
            preset_key: Some("slack".to_owned()),
            ..NewMcpInstance::default()
        })
        .await?;
    let oauth = slack.instance.auth.oauth().context("slack signs in")?;
    assert!(oauth.needs_own_client && oauth.own_client.is_none());
    let McpTransport::Http { headers, .. } = &slack.instance.transport else {
        anyhow::bail!("http");
    };
    assert!(headers.is_empty());
    let refused = client.mcp_oauth_start(named("slack")?).await;
    assert!(common::is_code(&refused, codes::INVALID), "{refused:?}");

    // The client id is kept; the secret only as a hint, its value in the secret store.
    let set = client
        .mcp_oauth_client(
            named("slack")?,
            Some(" 123.456 ".to_owned()),
            Some("slack-client-secret-0123456789".to_owned()),
        )
        .await?;
    let own = set
        .instance
        .auth
        .oauth()
        .and_then(|o| o.own_client.clone())
        .context("own client")?;
    assert_eq!(own.client_id, "123.456");
    assert_eq!(own.secret_hint.as_deref(), Some("slac…6789"));
    let listed = serde_json::to_string(&client.mcp_list().await?)?;
    assert!(!listed.contains("slack-client-secret"));
    let orphan = client
        .mcp_oauth_client(named("slack")?, None, Some("x".to_owned()))
        .await;
    assert!(common::is_code(&orphan, codes::INVALID));

    // Linear from its preset: OAuth drops the static header; switching back is a patch.
    let linear = client
        .mcp_add(NewMcpInstance {
            preset_key: Some("linear".to_owned()),
            oauth: true,
            ..NewMcpInstance::default()
        })
        .await?;
    assert!(
        linear
            .instance
            .auth
            .oauth()
            .is_some_and(|o| !o.needs_own_client)
    );
    let back = client
        .mcp_update(
            named("linear")?,
            ot_client::McpInstancePatch {
                oauth: Some(false),
                ..ot_client::McpInstancePatch::default()
            },
        )
        .await?;
    assert_eq!(back.instance.auth, McpAuth::Static);
    Ok(())
}

#[tokio::test]
async fn a_server_that_takes_client_metadata_documents_signs_in_without_registering()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let fake = FakeServer::start().await?;
    fake.with(|s| s.cimd = true);
    client
        .mcp_add(NewMcpInstance {
            name: Some("linear".parse()?),
            transport: Some(McpTransport::Http {
                url: format!("{}/mcp", fake.base),
                headers: Default::default(),
            }),
            oauth: true,
            ..NewMcpInstance::default()
        })
        .await?;
    // It also offers dynamic registration; the metadata document wins.
    sign_in(&client, &fake).await?;
    fake.with(|s| {
        assert_eq!(s.registrations, 0);
        assert!(
            s.authorize
                .iter()
                .any(|(key, value)| key == "client_id" && value == CLIENT_METADATA_URL)
        );
    });
    Ok(())
}
