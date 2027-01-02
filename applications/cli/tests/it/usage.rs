//! `ot usage` (OT plan 01a2d21c): the real `ot` against a real `otd` that reads made-up transcripts.

use std::time::Duration;

use anyhow::{Context as _, ensure};
use ot_client::domain::{UnixMillis, UsageConsentKind, UsagePrice, UsageRange};
use ot_client::{OtApiClient as _, UsageSourceDraft};
use serde_json::{Value, json};
use tokio::net::TcpListener;

use crate::ask::{err, ot};
use crate::automation_runs::said;
use crate::step::Rig;

/// Logs each start, and answers nothing.
const AGENT: &str = "echo \"$@\" >> \"$(dirname \"$0\")/starts\"\nexit 1\n";

fn object(text: &str) -> anyhow::Result<Value> {
    let value: Value = serde_json::from_str(text).with_context(|| text.to_owned())?;
    ensure!(value.is_object(), "{text}");
    Ok(value)
}

/// The command fails with nothing on stdout; what it says on stderr.
async fn refused(rig: &Rig, args: &[&str]) -> anyhow::Result<String> {
    let out = ot(rig, args, &[]).await?;
    ensure!(!out.status.success(), "{args:?} passed");
    ensure!(out.stdout.is_empty(), "{args:?} printed on stdout");
    Ok(err(&out))
}

fn near(got: &Value, want: f64) -> bool {
    got.as_f64().is_some_and(|got| (got - want).abs() < 1e-9)
}

#[tokio::test]
async fn limits_start_no_cli_and_ask_no_source() -> anyhow::Result<()> {
    let rig = Rig::start_with_agent(AGENT).await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let draft = UsageSourceDraft {
        label: "Hub".to_owned(),
        url: format!("http://{}/limits", listener.local_addr()?),
        token: None,
    };
    rig.client.usage_sources_set(None, draft).await?;
    rig.client
        .usage_consent_set("claude".to_owned(), UsageConsentKind::Limits, true)
        .await?;

    let got = object(&said(&rig, &["usage", "limits"]).await?)?;
    assert_eq!(got["accounts"], json!([]));
    assert_eq!(got["quotaSources"][0]["label"], json!("Hub"));
    let notices = got["notices"].to_string();
    assert!(notices.contains("Open Usage › Limits"), "{notices}");

    let asked = tokio::time::timeout(Duration::from_millis(300), listener.accept()).await;
    assert!(asked.is_err(), "the source was asked");
    let starts = rig.work.parent().context("no folder")?.join("starts");
    let starts = std::fs::read_to_string(starts).unwrap_or_default();
    assert!(!starts.contains("stream-json"), "{starts}");

    // The accounts are the user's: an agent's shell is refused, as the RPC refuses an agent.
    let agent = ot(&rig, &["usage", "limits"], &[("OT_CHAT_ID", "c")]).await?;
    assert!(!agent.status.success() && agent.stdout.is_empty());
    Ok(())
}

#[tokio::test]
async fn tokens_and_cost_are_the_usage_pages() -> anyhow::Result<()> {
    let at = UnixMillis::now().to_iso();
    let call = |id: &str, model: &str, at: &str| {
        let line = json!({
            "type": "assistant", "sessionId": "s", "requestId": id, "timestamp": at,
            "message": {"id": id, "model": model, "usage": {
                "input_tokens": 1_000_000, "output_tokens": 1_000,
            }},
        });
        format!("{line}\n")
    };
    let text = [
        call("m1", "claude-opus-5-5", &at),
        call("m2", "made-up", &at),
        call("m3", "old", &at),
        call("m4", "claude-opus-5-5", "2026-02-03T12:00:00Z"),
    ];
    let rig = Rig::start_with_transcript(&text.concat()).await?;

    // Nothing was allowed: no calls, and the output says why.
    let none = object(&said(&rig, &["usage", "tokens"]).await?)?;
    assert_eq!(none["totals"]["calls"], json!(0));
    assert_eq!(
        none["accessRequests"][0],
        json!({"agent": "claude", "history": "unanswered"})
    );

    let claude = || "claude".to_owned();
    rig.client
        .usage_consent_set(claude(), UsageConsentKind::History, true)
        .await?;
    ensure!(rig.client.usage_refresh().await?, "the scan is not done");
    let price = UsagePrice {
        input: 3.0,
        ..UsagePrice::default()
    };
    rig.client
        .usage_prices_set(claude(), "new".to_owned(), price)
        .await?;
    rig.client
        .usage_mappings_set(claude(), "old".to_owned(), "new".to_owned())
        .await?;

    let page = rig.client.usage_summary(UsageRange::Month, None).await?;
    let cost = object(&said(&rig, &["usage", "cost"]).await?)?;
    assert_eq!(page.totals.calls, 3);
    let total = page.totals.cost_usd.context("nothing is priced")?;
    assert!(near(&cost["totals"]["costUsd"], total), "{cost}");
    assert_eq!(cost["totals"]["unpricedCalls"], json!(1));
    assert_eq!(cost["totals"]["approximateCalls"], json!(0));
    let days = cost["days"].as_array().context("no days")?;
    assert_eq!(days.len(), 30);
    assert!(!cost["timeZone"].as_str().unwrap_or_default().is_empty());
    let asks = cost["accessRequests"].to_string();
    assert!(!asks.contains("claude") && asks.contains("codex"), "{asks}");
    let models: Vec<&Value> = days
        .iter()
        .filter_map(|day| day["models"].as_array())
        .flatten()
        .collect();
    let row = |name: &str| {
        let found = models.iter().find(|row| row["model"] == json!(name));
        found.copied().context("no row")
    };
    assert!(near(&row("new")?["costUsd"], 3.0));
    assert_eq!(row("new")?["mergedModels"], json!(["old"]));
    assert_eq!(row("new")?["customPrice"], json!(true));
    assert_eq!(row("made-up")?["costUsd"], json!(null));

    let past = ["--since", "2026-02-01", "--until", "2026-02-05"];
    let tokens = said(&rig, &[&["usage", "tokens"], &past[..]].concat()).await?;
    let tokens = object(&tokens)?;
    assert_eq!(tokens["since"], json!("2026-02-01"));
    assert_eq!(tokens["until"], json!("2026-02-05"));
    assert_eq!(tokens["days"].as_array().map(Vec::len), Some(5));
    assert_eq!(tokens["totals"]["total"], json!(1_001_000));

    for (since, until, why) in [
        ("2026-02-05", "2026-02-01", "is after until"),
        ("2026-02-30", "2026-03-01", "must be a date as YYYY-MM-DD"),
        ("2025-01-01", "2026-12-31", "the most is 366"),
    ] {
        for what in ["tokens", "cost"] {
            let said = refused(&rig, &["usage", what, "--since", since, "--until", until]).await?;
            assert!(said.contains(why), "{said}");
        }
    }
    Ok(())
}
