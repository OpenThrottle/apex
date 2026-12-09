//! `usage.summary` through the JSON-RPC module, for every range and the provider filter.

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::OtApiServer as _;
use ot_api::domain::{DAY_MILLIS, HOUR_MILLIS, UnixMillis, UsageEntry};
use ot_service::{Config, Service};
use serde_json::{Value, json};

async fn summary(module: &RpcModule<Service>, params: Value) -> anyhow::Result<Value> {
    let mut object = ObjectParams::new();
    if let Value::Object(map) = params {
        for (name, value) in map {
            object.insert(&name, value)?;
        }
    }
    Ok(module.call("usage.summary", object).await?)
}

fn now_millis() -> i64 {
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
}

fn entry(provider: &str, id: &str, ago: i64) -> UsageEntry {
    UsageEntry {
        provider: provider.to_owned(),
        session_id: format!("{provider}-session"),
        message_id: id.to_owned(),
        model: if provider == "claude" {
            "claude-sonnet-5-5".to_owned()
        } else {
            "gpt-6-luna".to_owned()
        },
        at: UnixMillis(now_millis() - ago),
        input: 100,
        output: 10,
        cache_read: 0,
        cache_write: 0,
        reasoning: 0,
        cost_usd: Some(1.0),
        cost_estimated: false,
    }
}

fn calls(summary: &Value) -> Option<u64> {
    summary["totals"]["calls"].as_u64()
}

async fn open() -> anyhow::Result<(tempfile::TempDir, RpcModule<Service>)> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    // One claude call in each range's reach, and one codex call two hours ago.
    service
        .store()
        .insert_usage_entries(&[
            entry("claude", "c-2h", 2 * HOUR_MILLIS),
            entry("claude", "c-3d", 3 * DAY_MILLIS),
            entry("claude", "c-20d", 20 * DAY_MILLIS),
            entry("claude", "c-45d", 45 * DAY_MILLIS),
            entry("claude", "c-80d", 80 * DAY_MILLIS),
            entry("claude", "c-200d", 200 * DAY_MILLIS),
            entry("codex", "x-2h", 2 * HOUR_MILLIS),
        ])
        .await?;
    Ok((dir, service.into_rpc()))
}

#[tokio::test]
async fn each_range_covers_its_window_in_its_buckets() -> anyhow::Result<()> {
    let (_dir, module) = open().await?;
    for (range, unit, buckets, expected) in [
        ("day", "hour", 24_usize, 2_u32),
        ("week", "day", 7, 3),
        ("month", "day", 30, 4),
        ("sixtyDays", "day", 60, 5),
        ("ninetyDays", "day", 90, 6),
    ] {
        let got = summary(&module, json!({ "range": range })).await?;
        assert_eq!(got["range"], json!(range));
        assert_eq!(got["bucketUnit"], json!(unit), "{range}");
        assert_eq!(calls(&got), Some(u64::from(expected)), "{range}");
        let count = got["buckets"].as_array().map(Vec::len);
        assert_eq!(count, Some(buckets), "{range}");
        assert_eq!(
            got["bucketLabels"].as_array().map(Vec::len),
            count,
            "{range}"
        );
        assert_eq!(
            got["totals"]["costUsd"].as_f64(),
            Some(f64::from(expected)),
            "{range}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_provider_filter_narrows_everything_but_the_provider_list() -> anyhow::Result<()> {
    let (_dir, module) = open().await?;
    let got = summary(&module, json!({ "range": "month", "provider": "codex" })).await?;
    assert_eq!(got["provider"], json!("codex"));
    assert_eq!(calls(&got), Some(1));
    let models: Vec<&str> = got["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|model| model["key"].as_str())
        .collect();
    assert_eq!(models, ["gpt-6-luna"]);
    let mut providers: Vec<&str> = got["providers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|provider| provider["key"].as_str())
        .collect();
    providers.sort_unstable();
    assert_eq!(providers, ["claude", "codex"]);

    let unknown = summary(&module, json!({ "range": "month", "provider": "grok" })).await?;
    assert_eq!(calls(&unknown), Some(0));
    assert_eq!(unknown["totals"]["costUsd"], Value::Null);
    Ok(())
}

/// `usage.skills` (plan 01a25698): per skill over a window, with the agent filter.
#[tokio::test]
async fn skill_usage_counts_calls_per_skill_over_a_window() -> anyhow::Result<()> {
    use ot_api::domain::{SkillCall, SkillCallPath, SkillEvent, SkillOutcome, SkillOutcomeReport};

    let dir = tempfile::tempdir()?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    let now = now_millis();
    let call = |agent: &str, key: &str, skill: &str, ago: i64| {
        SkillEvent::Call(SkillCall {
            agent: agent.to_owned(),
            call_key: key.to_owned(),
            session_id: format!("{agent}-session"),
            skill: skill.to_owned(),
            path: SkillCallPath::Tool,
            remote: None,
            branch: None,
            called_at: UnixMillis(now - ago),
        })
    };
    service
        .store()
        .record_skill_events(&[
            call("claude", "a", "ot-plans", 2 * HOUR_MILLIS),
            call("claude", "b", "ot-plans", 3 * DAY_MILLIS),
            call("codex", "c", "github-commit", HOUR_MILLIS),
            call("claude", "old", "ot-plans", 45 * DAY_MILLIS),
            SkillEvent::Outcome(SkillOutcomeReport {
                agent: "claude".to_owned(),
                outcome_key: "o".to_owned(),
                session_id: "claude-session".to_owned(),
                skill: "ot-plans".to_owned(),
                outcome: SkillOutcome::Success,
                at: UnixMillis(now - HOUR_MILLIS),
            }),
        ])
        .await?;
    let module = service.into_rpc();
    let skills = |params: Value| {
        let module = &module;
        async move {
            let mut object = ObjectParams::new();
            if let Value::Object(map) = params {
                for (name, value) in map {
                    object.insert(&name, value)?;
                }
            }
            anyhow::Ok(module.call::<_, Value>("usage.skills", object).await?)
        }
    };

    // The default window is the last 30 days.
    let all = skills(json!({})).await?;
    assert_eq!(all["calls"], 3);
    assert_eq!(all["skills"][0]["skill"], "ot-plans");
    assert_eq!(all["skills"][0]["calls"], 2);
    assert_eq!(
        all["skills"][0]["outcomes"],
        json!({ "success": 1, "error": 0, "abandoned": 0, "none": 1 })
    );
    assert_eq!(
        all["skills"][0]["paths"],
        json!({ "tool": 2, "command": 0, "subagent": 0 })
    );

    let codex = skills(json!({ "agent": "Codex" })).await?;
    assert_eq!(codex["agent"], "codex");
    assert_eq!(codex["skills"].as_array().map(Vec::len), Some(1));
    assert_eq!(codex["skills"][0]["skill"], "github-commit");

    let wide = skills(json!({ "start": now - 60 * DAY_MILLIS })).await?;
    assert_eq!(wide["calls"], 4);

    let backwards = skills(json!({ "start": now, "end": now - 1 })).await;
    assert!(backwards.is_err());
    Ok(())
}
