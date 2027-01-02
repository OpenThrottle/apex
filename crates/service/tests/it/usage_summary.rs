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
        cost_approximate: false,
        billing: None,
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

/// `usage.skills` splits each skill by agent, and the split adds up to the skill's totals.
#[tokio::test]
async fn skill_usage_splits_each_skill_by_agent() -> anyhow::Result<()> {
    use ot_api::SkillUsageSummary;
    use ot_api::domain::{
        SkillAgentUsage, SkillCall, SkillCallPath, SkillEvent, SkillOutcome, SkillOutcomeCounts,
        SkillOutcomeReport,
    };

    let dir = tempfile::tempdir()?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    let now = now_millis();
    // Each call in a session of its own, so its outcome is its own; called at `now - ago`.
    let run = |agent: &str, skill: &str, ago: i64, outcome: Option<SkillOutcome>| {
        let key = format!("{agent}-{skill}-{ago}");
        let mut events = vec![SkillEvent::Call(SkillCall {
            agent: agent.to_owned(),
            call_key: key.clone(),
            session_id: key.clone(),
            skill: skill.to_owned(),
            path: SkillCallPath::Tool,
            remote: None,
            branch: None,
            called_at: UnixMillis(now - ago),
        })];
        events.extend(outcome.map(|outcome| {
            SkillEvent::Outcome(SkillOutcomeReport {
                agent: agent.to_owned(),
                outcome_key: key.clone(),
                session_id: key,
                skill: skill.to_owned(),
                outcome,
                at: UnixMillis(now - ago + 1),
            })
        }));
        events
    };
    let events = [
        run("claude", "ot-plans", 5_000, Some(SkillOutcome::Success)),
        run("claude", "ot-plans", 4_000, None),
        run("codex", "ot-plans", 3_000, Some(SkillOutcome::Success)),
        run("codex", "ot-plans", 2_500, Some(SkillOutcome::Error)),
        run("codex", "ot-plans", 2_000, Some(SkillOutcome::Abandoned)),
        run("claude", "grilling", 1_900, None),
        run("claude", "grilling", 1_800, None),
        run("claude", "grilling", 1_700, None),
        run("claude", "grilling", 1_600, None),
        run("codex", "tied", 1_500, None),
        run("claude", "tied", 1_400, None),
    ]
    .concat();
    service.store().record_skill_events(&events).await?;
    let module = service.into_rpc();

    let all: SkillUsageSummary = module.call("usage.skills", ObjectParams::new()).await?;
    let names: Vec<&str> = all.skills.iter().map(|s| s.skill.as_str()).collect();
    // `grilling` has the most calls by one agent; `ot-plans` has the most in all.
    assert_eq!(names, ["ot-plans", "grilling", "tied"]);
    let plans = &all.skills[0];
    let codex_usage = SkillAgentUsage {
        agent: "codex".to_owned(),
        calls: 3,
        outcomes: SkillOutcomeCounts {
            success: 1,
            error: 1,
            abandoned: 1,
            none: 0,
        },
    };
    let claude_usage = SkillAgentUsage {
        agent: "claude".to_owned(),
        calls: 2,
        outcomes: SkillOutcomeCounts {
            success: 1,
            none: 1,
            ..SkillOutcomeCounts::default()
        },
    };
    assert_eq!(plans.agents, [codex_usage.clone(), claude_usage]);
    assert_eq!(plans.sessions, 5);
    assert_eq!(plans.paths.tool, 5);
    assert_eq!(plans.last_called_at, UnixMillis(now - 2_000));
    let tied: Vec<&str> = all.skills[2]
        .agents
        .iter()
        .map(|usage| usage.agent.as_str())
        .collect();
    assert_eq!(tied, ["claude", "codex"]);
    for skill in &all.skills {
        let mut outcomes = SkillOutcomeCounts::default();
        for usage in &skill.agents {
            outcomes += usage.outcomes;
        }
        let calls: u64 = skill.agents.iter().map(|usage| usage.calls).sum();
        assert_eq!(calls, skill.calls, "{}", skill.skill);
        assert_eq!(outcomes, skill.outcomes, "{}", skill.skill);
    }

    let mut params = ObjectParams::new();
    params.insert("agent", "codex")?;
    let codex: SkillUsageSummary = module.call("usage.skills", params).await?;
    assert_eq!(codex.skills[0].skill, "ot-plans");
    assert_eq!(codex.skills[0].calls, 3);
    assert_eq!(codex.skills[0].agents, [codex_usage]);
    Ok(())
}

/// `usage.skill` and `usage.skillCalls` (plan 01a256a6): one skill's days add up to its totals,
/// and its calls page newest first with their outcome, session, repository and chat.
#[tokio::test]
async fn one_skills_days_and_calls() -> anyhow::Result<()> {
    use ot_api::domain::{
        ChatAccess, NewChat, NewRepository, SkillCall, SkillCallEntry, SkillCallPath, SkillEvent,
        SkillOutcome, SkillOutcomeCounts, SkillOutcomeReport,
    };
    use ot_api::{Page, SkillUsageDetail};

    const REMOTE: &str = "https://example.com/org/app";

    let dir = tempfile::tempdir()?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    let store = service.store();
    let repository = store
        .register_repository(NewRepository {
            name: "app".to_owned(),
            remote_url: Some(REMOTE.to_owned()),
            ..NewRepository::default()
        })
        .await?;
    let chat = store
        .create_chat(NewChat {
            id: None,
            title: "Plan it".to_owned(),
            title_set_by_user: true,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
        })
        .await?;
    store.set_chat_resume_session(chat.id, "in-chat").await?;

    let now = now_millis();
    let start = now - 10 * DAY_MILLIS;
    // Each call in a session of its own, named by the key.
    let run = |key: &str, agent: &str, skill: &str, at: i64, outcome: Option<SkillOutcome>| {
        let mut events = vec![SkillEvent::Call(SkillCall {
            agent: agent.to_owned(),
            call_key: key.to_owned(),
            session_id: key.to_owned(),
            skill: skill.to_owned(),
            path: SkillCallPath::Command,
            remote: match key {
                "in-chat" => Some(REMOTE.to_owned()),
                "failed" => Some("https://example.com/org/unknown".to_owned()),
                _ => None,
            },
            branch: (key == "in-chat").then(|| "main".to_owned()),
            called_at: UnixMillis(at),
        })];
        events.extend(outcome.map(|outcome| {
            SkillEvent::Outcome(SkillOutcomeReport {
                agent: agent.to_owned(),
                outcome_key: key.to_owned(),
                session_id: key.to_owned(),
                skill: skill.to_owned(),
                outcome,
                at: UnixMillis(at + 1),
            })
        }));
        events
    };
    let success = Some(SkillOutcome::Success);
    let events = [
        run("before", "claude", "ot-plans", start - 1, success),
        run("first", "claude", "ot-plans", start, success),
        run(
            "failed",
            "codex",
            "ot-plans",
            now - 4 * DAY_MILLIS,
            Some(SkillOutcome::Error),
        ),
        // Two at the same moment: the later stored one is the newer.
        run("tie-a", "claude", "ot-plans", now - 3 * DAY_MILLIS, None),
        run(
            "tie-b",
            "claude",
            "ot-plans",
            now - 3 * DAY_MILLIS,
            Some(SkillOutcome::Abandoned),
        ),
        run("in-chat", "claude", "ot-plans", now - 1, success),
        run("other", "claude", "grilling", now - 1, success),
    ]
    .concat();
    store.record_skill_events(&events).await?;
    let module = service.into_rpc();
    let params = |value: Value| -> anyhow::Result<ObjectParams> {
        let mut object = ObjectParams::new();
        if let Value::Object(map) = value {
            for (name, value) in map {
                object.insert(&name, value)?;
            }
        }
        Ok(object)
    };

    let of = json!({ "skill": "ot-plans", "start": start, "end": now });
    let detail: SkillUsageDetail = module.call("usage.skill", params(of)?).await?;
    let stats = detail.stats.ok_or_else(|| anyhow::anyhow!("no stats"))?;
    assert_eq!(stats.calls, 5);
    assert_eq!(
        stats.outcomes,
        SkillOutcomeCounts {
            success: 2,
            error: 1,
            abandoned: 1,
            none: 1,
        }
    );
    let mut summed = SkillOutcomeCounts::default();
    for day in &detail.daily {
        assert_eq!(day.calls, day.outcomes.total());
        summed += day.outcomes;
    }
    assert_eq!(summed, stats.outcomes);
    // Ten days back from now touch eleven calendar days, a clock change aside.
    assert!(
        (10..=12).contains(&detail.daily.len()),
        "{:?}",
        detail.daily
    );
    assert_eq!(detail.daily[0].start, UnixMillis(start));
    assert!(detail.daily[0].outcomes.success >= 1);
    assert!(detail.daily.iter().any(|day| day.calls == 0));

    let codex = json!({ "skill": "ot-plans", "start": start, "end": now, "agent": "Codex" });
    let codex: SkillUsageDetail = module.call("usage.skill", params(codex)?).await?;
    assert_eq!(codex.stats.map(|stats| stats.calls), Some(1));
    assert_eq!(codex.daily.iter().map(|day| day.calls).sum::<u64>(), 1);
    let never = params(json!({ "skill": "never" }))?;
    let never: SkillUsageDetail = module.call("usage.skill", never).await?;
    assert_eq!(never.stats, None);
    assert!(never.daily.iter().all(|day| day.calls == 0));
    for bad in [
        json!({ "skill": " " }),
        json!({ "skill": "x", "start": now, "end": now }),
        json!({ "skill": "x", "start": 0 }),
    ] {
        let got = module.call::<_, Value>("usage.skill", params(bad)?).await;
        assert!(got.is_err());
    }

    // No window: every stored call, two to a page.
    let mut calls: Vec<SkillCallEntry> = Vec::new();
    let mut after = Value::Null;
    loop {
        let ask = params(json!({ "skill": "ot-plans", "limit": 2, "after": after }))?;
        let page: Page<SkillCallEntry> = module.call("usage.skillCalls", ask).await?;
        assert!(page.items.len() <= 2);
        calls.extend(page.items);
        let Some(next) = page.next else { break };
        after = json!(next);
    }
    let sessions: Vec<(&str, Option<SkillOutcome>)> = calls
        .iter()
        .map(|call| (call.session_id.as_str(), call.outcome))
        .collect();
    assert_eq!(
        sessions,
        [
            ("in-chat", success),
            ("tie-b", Some(SkillOutcome::Abandoned)),
            ("tie-a", None),
            ("failed", Some(SkillOutcome::Error)),
            ("first", success),
            ("before", success),
        ]
    );
    let newest = &calls[0];
    assert_eq!(newest.agent, "claude");
    assert_eq!(newest.path, SkillCallPath::Command);
    assert_eq!(newest.branch.as_deref(), Some("main"));
    let link = newest.chat.as_ref().map(|c| (c.id, c.title.as_str()));
    assert_eq!(link, Some((chat.id, "Plan it")));
    let place = newest.repository.as_ref();
    assert_eq!(place.and_then(|r| r.id), Some(repository.id));
    assert_eq!(place.and_then(|r| r.name.as_deref()), Some("app"));
    // A repository apex does not know keeps its remote; a call outside one has none.
    let unknown = calls[3].repository.as_ref();
    assert!(unknown.is_some_and(|r| r.id.is_none() && r.remote.ends_with("/unknown")));
    assert_eq!((&calls[4].repository, &calls[4].chat), (&None, &None));

    let windowed = json!({ "skill": "ot-plans", "start": start, "end": now, "agent": "codex" });
    let windowed: Page<SkillCallEntry> = module.call("usage.skillCalls", params(windowed)?).await?;
    assert_eq!(windowed.items.len(), 1);
    assert_eq!(windowed.next, None);
    Ok(())
}

/// `days` (plan 01a263af): a range of N days has exactly N bars, and the filters of
/// `usage.skills` combine.
#[tokio::test]
async fn a_range_of_days_and_the_skill_filters() -> anyhow::Result<()> {
    use ot_api::domain::{NewRepository, SkillCall, SkillCallPath, SkillEvent};
    use ot_api::{SkillUsageDetail, SkillUsageSummary};

    const REMOTE: &str = "https://example.com/org/app";

    let dir = tempfile::tempdir()?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    let store = service.store();
    let repository = store
        .register_repository(NewRepository {
            name: "app".to_owned(),
            remote_url: Some(REMOTE.to_owned()),
            ..NewRepository::default()
        })
        .await?;
    let now = now_millis();
    let call = |key: &str, agent: &str, path: SkillCallPath, remote: Option<&str>, at: i64| {
        SkillEvent::Call(SkillCall {
            agent: agent.to_owned(),
            call_key: key.to_owned(),
            session_id: key.to_owned(),
            skill: "ot-plans".to_owned(),
            path,
            remote: remote.map(str::to_owned),
            branch: None,
            called_at: UnixMillis(at),
        })
    };
    let (tool, command) = (SkillCallPath::Tool, SkillCallPath::Command);
    store
        .record_skill_events(&[
            call("a", "claude", tool, Some(REMOTE), now),
            call("b", "claude", command, Some(REMOTE), now),
            call("c", "codex", tool, Some(REMOTE), now),
            call("d", "claude", tool, None, now),
            call("old", "claude", tool, None, now - 20 * DAY_MILLIS),
        ])
        .await?;
    let module = service.into_rpc();
    let params = |value: Value| -> anyhow::Result<ObjectParams> {
        let mut object = ObjectParams::new();
        if let Value::Object(map) = value {
            for (name, value) in map {
                object.insert(&name, value)?;
            }
        }
        Ok(object)
    };

    for days in [7, 30, 90] {
        let ask = params(json!({ "skill": "ot-plans", "days": days }))?;
        let detail: SkillUsageDetail = module.call("usage.skill", ask).await?;
        assert_eq!(detail.daily.len(), days);
        let calls: u64 = detail.daily.iter().map(|day| day.calls).sum();
        assert_eq!(calls, if days == 7 { 4 } else { 5 });
        assert_eq!(detail.stats.map(|stats| stats.calls), Some(calls));
        // The oldest call is 20 days back: only the week before this one is known.
        assert_eq!(detail.previous_calls, (days == 7).then_some(0));
        let listed: SkillUsageSummary = module
            .call("usage.skills", params(json!({ "days": days }))?)
            .await?;
        assert_eq!((listed.calls, listed.sessions), (calls, calls));
        assert_eq!((listed.start, listed.end.0 >= now), (detail.start, true));
        let ask = params(json!({ "skill": "ot-plans", "days": days, "limit": 100 }))?;
        let page: Value = module.call("usage.skillCalls", ask).await?;
        let paged = page["items"].as_array().map(Vec::len);
        assert_eq!(paged, usize::try_from(calls).ok());
    }

    for (filter, calls) in [
        (json!({ "agent": "claude" }), 3),
        (json!({ "repository": repository.id }), 3),
        (json!({ "path": "tool" }), 3),
        (json!({ "repository": repository.id, "path": "tool" }), 2),
        (
            json!({ "agent": "claude", "repository": repository.id, "path": "tool" }),
            1,
        ),
        (json!({ "path": "subagent" }), 0),
        // No repository has this id.
        (
            json!({ "repository": "01a263af-0000-7000-8000-000000000000" }),
            0,
        ),
    ] {
        let mut ask = params(filter.clone())?;
        ask.insert("days", 7)?;
        let got: SkillUsageSummary = module.call("usage.skills", ask).await?;
        assert_eq!((got.calls, got.sessions), (calls, calls), "{filter}");
    }

    for bad in [
        json!({ "skill": "x", "days": 0 }),
        json!({ "skill": "x", "days": 367 }),
        json!({ "skill": "x", "days": 7, "end": now }),
    ] {
        for method in ["usage.skill", "usage.skillCalls"] {
            let got = module.call::<_, Value>(method, params(bad.clone())?).await;
            assert!(got.is_err(), "{method} {bad}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn allowing_history_queues_a_scan_and_nothing_else_does() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    let pool = service.store().pool().clone();
    let scans = async || {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM jobs WHERE kind = 'usage_scan'")
            .fetch_one(&pool)
            .await
    };
    let module = service.into_rpc();
    let set = async |agent: &str, kind: &str, allowed: bool| -> anyhow::Result<Value> {
        let mut params = ObjectParams::new();
        params.insert("agent", agent)?;
        params.insert("kind", kind)?;
        params.insert("allowed", allowed)?;
        Ok(module.call("usage.consent.set", params).await?)
    };
    let asked: Value = module
        .call("usage.consent.get", ObjectParams::new())
        .await?;
    assert_eq!(
        asked,
        json!([
            {"agent": "claude", "history": "unanswered", "limits": "unanswered"},
            {"agent": "codex", "history": "unanswered", "limits": "unanswered"},
        ])
    );
    set("claude", "limits", true).await?;
    set("codex", "history", false).await?;
    assert_eq!(scans().await?, 0);
    assert_eq!(
        set("claude", "history", true).await?,
        json!([
            {"agent": "claude", "history": "allowed", "limits": "allowed"},
            {"agent": "codex", "history": "refused", "limits": "unanswered"},
        ])
    );
    assert_eq!(scans().await?, 1);
    assert!(set("goose", "history", true).await.is_err());
    Ok(())
}
