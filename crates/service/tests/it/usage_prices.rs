//! `usage.prices.*` and `usage.mappings.*` through the JSON-RPC module, and what they do to
//! `usage.summary`.

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::OtApiServer as _;
use ot_api::domain::{HOUR_MILLIS, UnixMillis, UsageBilling, UsageEntry};
use ot_service::{Config, Service};
use serde_json::{Value, json};

async fn call(module: &RpcModule<Service>, method: &str, params: Value) -> anyhow::Result<Value> {
    let mut object = ObjectParams::new();
    if let Value::Object(map) = params {
        for (name, value) in map {
            object.insert(&name, value)?;
        }
    }
    Ok(module.call(method, object).await?)
}

/// An unpriced Claude call of a million input, cache read and cache write tokens each.
fn entry(model: &str, id: &str, speed: Option<&str>) -> UsageEntry {
    UsageEntry {
        provider: "claude".to_owned(),
        session_id: "s".to_owned(),
        message_id: id.to_owned(),
        model: model.to_owned(),
        at: UnixMillis(UnixMillis::now().0 - HOUR_MILLIS),
        input: 1_000_000,
        output: 0,
        cache_read: 1_000_000,
        cache_write: 1_000_000,
        reasoning: 0,
        cost_usd: None,
        cost_estimated: false,
        cost_approximate: false,
        billing: Some(UsageBilling {
            cache_write_5m: Some(1_000_000),
            speed: speed.map(str::to_owned),
            ..UsageBilling::default()
        }),
    }
}

async fn open(entries: &[UsageEntry]) -> anyhow::Result<(tempfile::TempDir, RpcModule<Service>)> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    service.store().insert_usage_entries(entries).await?;
    Ok((dir, service.into_rpc()))
}

fn close(value: &Value, want: f64) -> bool {
    value.as_f64().is_some_and(|got| (got - want).abs() < 1e-9)
}

/// The cost split adds up to the total, and is what `want` says.
fn assert_cost(summary: &Value, want: f64, savings: f64) {
    let split = &summary["costByType"];
    let parts: f64 = ["input", "output", "cacheRead", "cacheWrite"]
        .iter()
        .filter_map(|kind| split[kind].as_f64())
        .sum();
    assert!(close(&summary["totals"]["costUsd"], want), "{summary}");
    assert!((parts - want).abs() < 1e-9, "{split}");
    assert!(close(&summary["cacheSavingsUsd"], savings), "{summary}");
}

#[tokio::test]
async fn a_price_shows_in_the_next_summary_and_its_removal_undoes_it() -> anyhow::Result<()> {
    let (_dir, module) = open(&[entry("proxy-opus", "a", None)]).await?;
    let summary = || call(&module, "usage.summary", json!({ "range": "month" }));
    let before = summary().await?;
    assert_eq!(before["totals"]["costUsd"], Value::Null);
    assert_eq!(before["costByType"], Value::Null);

    let price = json!({ "input": 3.0, "output": 9.0, "cacheRead": 1.0, "cacheWrite": 4.0 });
    let model = json!({ "provider": "claude", "model": "proxy-opus" });
    let mut set = model.clone();
    set["price"] = price.clone();
    let listed = call(&module, "usage.prices.set", set).await?;
    assert_eq!(
        listed[0],
        json!({
            "provider": "claude", "model": "proxy-opus", "calls": 1,
            "shipped": null, "custom": price, "mappedTo": null,
        })
    );
    let priced = summary().await?;
    assert_cost(&priced, 8.0, 2.0);
    assert_eq!(priced["models"][0]["customPrice"], json!(true));

    call(&module, "usage.prices.remove", model).await?;
    assert_eq!(summary().await?, before);
    Ok(())
}

#[tokio::test]
async fn a_mapped_call_takes_the_shipped_price_it_can_have() -> anyhow::Result<()> {
    // Fast mode has no shipped price, whatever the model.
    let calls = [
        entry("proxy-opus", "a", None),
        entry("proxy-opus", "fast", Some("fast")),
    ];
    let (_dir, module) = open(&calls).await?;
    let target = json!({
        "provider": "claude", "model": "proxy-opus", "target": " claude-opus-5-5 ",
    });
    let listed = call(&module, "usage.mappings.set", target).await?;
    assert_eq!(listed[0]["mappedTo"], json!("claude-opus-5-5"));
    let opus = listed
        .as_array()
        .into_iter()
        .flatten()
        .find(|model| model["model"] == "claude-opus-5-5");
    assert_eq!(
        opus.map(|model| &model["shipped"]["rates"]["cacheWrite1h"]),
        Some(&json!(8.0))
    );

    let summary = call(&module, "usage.summary", json!({ "range": "month" })).await?;
    // $4 in, $0.20 cache read, $5 cache write.
    assert_cost(&summary, 9.2, 3.8);
    assert_eq!(summary["totals"]["unpricedCalls"], json!(1));
    let models = summary["models"].as_array().map(Vec::len);
    assert_eq!(models, Some(1));
    let row = &summary["models"][0];
    assert_eq!(row["key"], json!("claude-opus-5-5"));
    assert_eq!(row["merged"], json!(["proxy-opus"]));
    assert_eq!(row["customPrice"], json!(false));
    Ok(())
}

/// Over the same days the two methods say the same, prices and mappings included, and each day's
/// models add up to it.
#[tokio::test]
async fn days_add_up_to_the_summary() -> anyhow::Result<()> {
    let mut older = entry("claude-sonnet-5-5", "c", None);
    older.at = UnixMillis(older.at.0 - 48 * HOUR_MILLIS);
    let calls = [
        entry("old", "a", None),
        entry("unknown", "b", None),
        older,
        entry("claude-sonnet-5-5", "d", None),
    ];
    let (_dir, module) = open(&calls).await?;
    let mapping = json!({ "provider": "claude", "model": "old", "target": "claude-sonnet-5-5" });
    call(&module, "usage.mappings.set", mapping).await?;
    let summary = call(&module, "usage.summary", json!({ "range": "month" })).await?;
    let report = call(&module, "usage.days", json!({})).await?;
    assert_eq!(report["totals"], summary["totals"]);
    let days = report["days"].as_array().cloned().unwrap_or_default();
    assert_eq!(days.len(), 30);
    assert_eq!(report["since"], days[0]["date"]);
    assert_eq!(report["until"], days[29]["date"]);
    for (day, bucket) in days
        .iter()
        .zip(summary["buckets"].as_array().into_iter().flatten())
    {
        assert_eq!(day["totals"], bucket["totals"]);
        let models = day["models"].as_array().into_iter().flatten();
        let calls: u64 = models.filter_map(|m| m["totals"]["calls"].as_u64()).sum();
        assert_eq!(json!(calls), day["totals"]["calls"], "{day}");
    }
    let merged = days
        .iter()
        .flat_map(|day| day["models"].as_array().into_iter().flatten());
    assert!(
        merged
            .clone()
            .any(|model| model["merged"] == json!(["old"]))
    );
    assert!(merged.clone().all(|model| model["key"] != json!("old")));
    let refused = call(&module, "usage.days", json!({ "since": "soon" })).await;
    assert!(format!("{refused:?}").contains("since must be a date"));
    Ok(())
}

#[tokio::test]
async fn a_bad_price_provider_or_mapping_is_refused() -> anyhow::Result<()> {
    let (_dir, module) = open(&[]).await?;
    let price =
        |input: f64| json!({ "input": input, "output": 1, "cacheRead": 1, "cacheWrite": 1 });
    for (method, params, why) in [
        (
            "usage.prices.set",
            json!({ "provider": "claude", "model": "m", "price": price(-1.0) }),
            "zero or more",
        ),
        (
            "usage.prices.set",
            json!({ "provider": "goose", "model": "m", "price": price(1.0) }),
            "goose",
        ),
        (
            "usage.mappings.set",
            json!({ "provider": "claude", "model": "m", "target": "m" }),
            "itself",
        ),
    ] {
        let refused = call(&module, method, params).await;
        let text = refused.err().map(|err| err.to_string()).unwrap_or_default();
        assert!(text.contains(why), "{method}: {text}");
    }
    // JSON has no infinity: a number too large for one does not parse.
    let request = r#"{"jsonrpc":"2.0","id":1,"method":"usage.prices.set","params":{"provider":"claude",
        "model":"m","price":{"input":1e999,"output":1,"cacheRead":1,"cacheWrite":1}}}"#;
    let (reply, _) = module.raw_json_request(request, 1).await?;
    assert!(reply.get().contains("\"error\""), "{reply}");
    let listed = call(&module, "usage.prices.list", json!({})).await?;
    let custom = listed
        .as_array()
        .into_iter()
        .flatten()
        .any(|model| !model["custom"].is_null() || !model["mappedTo"].is_null());
    assert!(!custom);
    Ok(())
}
