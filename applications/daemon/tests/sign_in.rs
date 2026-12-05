//! otd's loopback OAuth 2.1 sign-in for ot-mcp's HTTP transport (OT plan 01a23a7f), against a
//! real `otd`: register, consent with a tier, exchange the code with PKCE, and use the token.

mod common;

use std::collections::HashMap;
use std::net::SocketAddr;

use anyhow::{Context, bail};
use base64::Engine as _;
use common::{Daemon, Timing};
use ot_client::domain::{AgentClientKind, AgentTier, NewPlan};
use ot_client::{OtApiClient, connect_unix_as_agent};
use reqwest::redirect::Policy;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const TIMING: Timing = Timing {
    lease_ms: 30_000,
    stub_step_ms: 10,
};
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const REDIRECT: &str = "http://127.0.0.1:43210/callback";

fn http() -> anyhow::Result<reqwest::Client> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    Ok(reqwest::Client::builder()
        .redirect(Policy::none())
        .build()?)
}

fn challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

async fn started() -> anyhow::Result<(tempfile::TempDir, Daemon, String)> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), TIMING).await?;
    let addr: SocketAddr = otd.sign_in.context("no sign-in listener")?;
    Ok((dir, otd, format!("http://{addr}")))
}

async fn register(http: &reqwest::Client, issuer: &str) -> anyhow::Result<String> {
    let registered: Value = http
        .post(format!("{issuer}/register"))
        .json(&json!({ "client_name": "Cursor", "redirect_uris": [REDIRECT] }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(registered["client_id"]
        .as_str()
        .context("no client_id")?
        .to_owned())
}

/// Open the consent page, pull its nonce out, and answer it. Returns the redirect's query.
async fn consent(
    http: &reqwest::Client,
    issuer: &str,
    client_id: &str,
    redirect: &str,
    decision: &str,
    tier: &str,
) -> anyhow::Result<HashMap<String, String>> {
    let url = url::Url::parse_with_params(
        &format!("{issuer}/authorize"),
        &[
            ("response_type", "code"),
            ("client_id", client_id),
            ("redirect_uri", redirect),
            ("code_challenge", &challenge(VERIFIER)),
            ("code_challenge_method", "S256"),
            ("state", "xyz"),
        ],
    )?;
    let page = http.get(url).send().await?;
    anyhow::ensure!(page.status() == 200, "consent page: {}", page.status());
    anyhow::ensure!(
        page.headers().get("x-frame-options").is_some(),
        "the consent page can be framed"
    );
    let html = page.text().await?;
    anyhow::ensure!(html.contains("Cursor"), "the page does not name the client");
    let nonce = html
        .split("name=\"nonce\" value=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .context("no nonce on the page")?;
    let answer = http
        .post(format!("{issuer}/authorize"))
        .form(&[("nonce", nonce), ("decision", decision), ("tier", tier)])
        .send()
        .await?;
    anyhow::ensure!(answer.status() == 302, "answer: {}", answer.status());
    let location = answer
        .headers()
        .get("location")
        .context("no Location")?
        .to_str()?;
    let url = url::Url::parse(location)?;
    anyhow::ensure!(
        location.starts_with(redirect),
        "redirected elsewhere: {location}"
    );
    Ok(url.query_pairs().into_owned().collect())
}

async fn exchange(
    http: &reqwest::Client,
    issuer: &str,
    client_id: &str,
    code: &str,
    verifier: &str,
) -> anyhow::Result<reqwest::Response> {
    Ok(http
        .post(format!("{issuer}/token"))
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", REDIRECT),
            ("client_id", client_id),
            ("code_verifier", verifier),
        ])
        .send()
        .await?)
}

#[tokio::test]
async fn a_client_signs_in_with_pkce_and_gets_a_tiered_token() -> anyhow::Result<()> {
    let (_dir, otd, issuer) = started().await?;
    let http = http()?;

    let metadata: Value = http
        .get(format!("{issuer}/.well-known/oauth-authorization-server"))
        .send()
        .await?
        .json()
        .await?;
    assert_eq!(metadata["issuer"], issuer);
    assert_eq!(
        metadata["code_challenge_methods_supported"],
        json!(["S256"])
    );
    // otd tells ot-mcp the same issuer.
    let local = otd.unix().await?;
    let agent = connect_unix_as_agent(&otd.socket, None).await?;
    assert_eq!(
        agent.agent_client_issuer().await?.as_deref(),
        Some(issuer.as_str())
    );

    let client_id = register(&http, &issuer).await?;
    let query = consent(&http, &issuer, &client_id, REDIRECT, "allow", "launch").await?;
    assert_eq!(query.get("state").map(String::as_str), Some("xyz"));
    let code = query.get("code").context("no code")?;

    // A wrong verifier spends the code.
    let wrong = exchange(&http, &issuer, &client_id, code, &"x".repeat(43)).await?;
    assert_eq!(wrong.status(), 400);
    let spent = exchange(&http, &issuer, &client_id, code, VERIFIER).await?;
    assert_eq!(spent.status(), 400);

    // Again, properly.
    let query = consent(&http, &issuer, &client_id, REDIRECT, "allow", "launch").await?;
    let code = query.get("code").context("no code")?;
    let token: Value = exchange(&http, &issuer, &client_id, code, VERIFIER)
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(token["token_type"], "Bearer");
    let access = token["access_token"].as_str().context("no access token")?;

    // The token is an outside-agent client's, at the chosen tier.
    let as_agent = connect_unix_as_agent(&otd.socket, Some(access)).await?;
    let me = as_agent
        .agent_client_current()
        .await?
        .context("no client")?;
    assert_eq!(me.tier, AgentTier::Launch);
    assert_eq!(me.kind, AgentClientKind::Http);
    assert_eq!(me.name, "Cursor");
    as_agent
        .plan_create(NewPlan {
            title: "from Cursor".to_owned(),
            ..NewPlan::default()
        })
        .await?;

    // Signing in again (on another loopback port) re-issues the same client at the new tier.
    let other_port = "http://127.0.0.1:50000/callback";
    let query = consent(&http, &issuer, &client_id, other_port, "allow", "readOnly").await?;
    let code = query.get("code").context("no code")?;
    let refused = exchange(&http, &issuer, &client_id, code, VERIFIER).await?;
    // The exchange names the redirect it was given, so the registered one does not match.
    assert_eq!(refused.status(), 400);
    let query = consent(&http, &issuer, &client_id, REDIRECT, "allow", "readOnly").await?;
    let code = query.get("code").context("no code")?;
    let again: Value = exchange(&http, &issuer, &client_id, code, VERIFIER)
        .await?
        .error_for_status()?
        .json()
        .await?;
    let clients = local.agent_client_list().await?;
    assert_eq!(clients.len(), 1);
    assert_eq!(clients[0].tier, AgentTier::ReadOnly);
    // The first token was replaced.
    let old = connect_unix_as_agent(&otd.socket, Some(access)).await;
    assert!(matches!(&old, Err(err) if err.is_unauthorized()), "{old:?}");
    let new = again["access_token"].as_str().context("no access token")?;
    connect_unix_as_agent(&otd.socket, Some(new)).await?;
    Ok(())
}

#[tokio::test]
async fn deny_and_bad_requests_get_nothing() -> anyhow::Result<()> {
    let (_dir, otd, issuer) = started().await?;
    let http = http()?;
    let client_id = register(&http, &issuer).await?;

    let denied = consent(&http, &issuer, &client_id, REDIRECT, "deny", "full").await?;
    assert_eq!(
        denied.get("error").map(String::as_str),
        Some("access_denied")
    );
    assert!(otd.unix().await?.agent_client_list().await?.is_empty());

    // An internet redirect cannot even register.
    let refused = http
        .post(format!("{issuer}/register"))
        .json(&json!({ "redirect_uris": ["https://evil.example/cb"] }))
        .send()
        .await?;
    assert_eq!(refused.status(), 400);

    // An unregistered redirect gets an error page, not a redirect.
    let url = url::Url::parse_with_params(
        &format!("{issuer}/authorize"),
        &[
            ("response_type", "code"),
            ("client_id", client_id.as_str()),
            ("redirect_uri", "http://127.0.0.1:1/elsewhere"),
            ("code_challenge", &challenge(VERIFIER)),
            ("code_challenge_method", "S256"),
        ],
    )?;
    let page = http.get(url).send().await?;
    assert_eq!(page.status(), 400);

    // A request naming another Host is refused (DNS rebinding).
    let addr = otd.sign_in.context("no sign-in")?;
    let rebound = http
        .get(format!("{issuer}/.well-known/oauth-authorization-server"))
        .header("host", format!("evil.example:{}", addr.port()))
        .send()
        .await?;
    if rebound.status().is_success() {
        bail!("a foreign Host was served");
    }
    Ok(())
}
