//! Steered turns: the recordings of every driver that claims `steer`, and the edges of each
//! protocol that a recording cannot show on demand.

use std::path::PathBuf;

use ot_agents::claude::ClaudeDriver;
use ot_agents::record::{STEER_MESSAGE, STEER_PROMPT};
use ot_agents::{
    AgentDriver, AgentEvent, Decoder, Drivers, Outcome, PermissionMode, RunRequest, Steer,
};
use serde_json::{Value, json};
use uuid::Uuid;

fn request(permission: PermissionMode, permission_prompts: bool) -> RunRequest {
    RunRequest {
        permission,
        permission_prompts,
        steerable: true,
        cwd: Some(std::env::temp_dir()),
        ..RunRequest::new(STEER_PROMPT, Uuid::nil())
    }
}

struct Replayed {
    events: Vec<AgentEvent>,
    /// What the decoder encoded for the message, and what the recording wrote.
    encoded: (Value, Value),
}

/// Feed `driver`'s `steer` recording to its decoder in the order it happened, asking it for the
/// message where the recording wrote it.
fn replay(driver: &dyn AgentDriver, request: &RunRequest) -> anyhow::Result<Replayed> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/replays")
        .join(driver.id())
        .join("steer.ndjson");
    let spec = driver.command(request).map_err(anyhow::Error::msg)?;
    let mut decoder = driver.run_decoder(request, &spec);
    let mut events = Vec::new();
    let mut encoded = None;
    for frame in std::fs::read_to_string(path)?.lines() {
        let frame: Value = serde_json::from_str(frame)?;
        let data = frame["data"].as_str().unwrap_or_default();
        match (frame["type"].as_str(), frame["channel"].as_str()) {
            (Some("inbound"), Some("stdout")) => {
                events.extend(decoder.decode(data));
                decoder.replies();
            }
            (Some("outbound"), Some("stdin")) if data.contains(STEER_MESSAGE) => {
                let written: Value = serde_json::from_str(data)?;
                let id = written["uuid"]
                    .as_str()
                    .or_else(|| written["id"].as_str())
                    .unwrap_or("steered")
                    .to_owned();
                let line = decoder
                    .steer(&Steer {
                        id,
                        text: STEER_MESSAGE.to_owned(),
                    })
                    .ok_or_else(|| anyhow::anyhow!("the decoder did not take the message"))?;
                encoded = Some((serde_json::from_str(&line)?, written));
            }
            _ => {}
        }
    }
    events.extend(decoder.at_end());
    Ok(Replayed {
        events,
        encoded: encoded.ok_or_else(|| anyhow::anyhow!("nothing was steered"))?,
    })
}

fn taken(events: &[AgentEvent]) -> Vec<bool> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Steered { taken, .. } => Some(*taken),
            _ => None,
        })
        .collect()
}

fn results(events: &[AgentEvent]) -> Vec<(Outcome, String)> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Finished {
                outcome, result, ..
            } => Some((outcome.clone(), result.clone().unwrap_or_default())),
            _ => None,
        })
        .collect()
}

#[test]
fn every_driver_that_steers_has_a_recording_of_a_turn_taking_the_message() -> anyhow::Result<()> {
    let drivers = Drivers::standard();
    let mut steering: Vec<String> = drivers
        .capabilities()
        .into_iter()
        .filter(|capabilities| capabilities.steer)
        .map(|capabilities| capabilities.id)
        .collect();
    steering.sort();
    assert_eq!(steering, ["antigravity", "claude", "pi"]);
    for id in &steering {
        let id = id.as_str();
        let driver = drivers.get(id).ok_or_else(|| anyhow::anyhow!("no {id}"))?;
        let request = match id {
            "claude" => request(PermissionMode::Bypass, true),
            "antigravity" => request(PermissionMode::Default, true),
            _ => request(PermissionMode::Bypass, false),
        };
        let replayed = replay(&*driver, &request)?;
        assert_eq!(replayed.encoded.0, replayed.encoded.1, "{id}");
        let unknown: Vec<&AgentEvent> = replayed
            .events
            .iter()
            .filter(|event| {
                matches!(event, AgentEvent::Other { kind, .. } if kind.starts_with("unknown"))
            })
            .collect();
        assert!(unknown.is_empty(), "{id}: {unknown:?}");
        assert_eq!(taken(&replayed.events), [true], "{id}");
        let results = results(&replayed.events);
        assert_eq!(results.len(), 1, "{id}: {results:?}");
        assert_eq!(results[0].0, Outcome::Success, "{id}");
        assert!(results[0].1.contains("PINEAPPLE"), "{id}: {}", results[0].1);
    }
    Ok(())
}

#[test]
fn an_automation_run_with_full_access_cannot_be_steered() {
    let claude = ClaudeDriver::default();
    assert!(!claude.steers_run(PermissionMode::Bypass, true));
    assert!(claude.steers_run(PermissionMode::Bypass, false));
    assert!(claude.steers_run(PermissionMode::Default, true));
    let drivers = Drivers::standard();
    let steers = |id: &str, access, unattended| {
        drivers
            .get(id)
            .is_some_and(|driver| driver.steers_run(access, unattended))
    };
    // agy takes a message only over ACP, which full access and Auto turns do not use.
    assert!(steers("antigravity", PermissionMode::Default, false));
    assert!(!steers("antigravity", PermissionMode::Bypass, false));
    assert!(!steers("antigravity", PermissionMode::Auto, false));
    assert!(!steers("antigravity", PermissionMode::Default, true));
    assert!(steers("pi", PermissionMode::Bypass, true));
    assert!(!steers("codex", PermissionMode::Default, false));
}

fn lifecycle(id: &str, state: &str) -> String {
    json!({"type": "command_lifecycle", "command_uuid": id, "state": state, "session_id": "s"})
        .to_string()
}

fn result_line(text: &str, cost: f64) -> String {
    json!({
        "type": "result", "subtype": "success", "is_error": false, "result": text,
        "session_id": "s", "num_turns": 1, "total_cost_usd": cost,
        "usage": {"input_tokens": 1, "output_tokens": 2},
    })
    .to_string()
}

/// A Claude decoder that has seen the CLI report a message's lifecycle, and was then given one.
fn claude_steered() -> anyhow::Result<Box<dyn Decoder>> {
    let mut decoder = ClaudeDriver::default().decoder();
    let message = Steer {
        id: "m".to_owned(),
        text: "and this".to_owned(),
    };
    // Before the CLI says it reports, a message is not written: nothing would say it was taken.
    anyhow::ensure!(decoder.steer(&message).is_none());
    decoder.decode(&lifecycle("prompt", "started"));
    anyhow::ensure!(decoder.steer(&message).is_some());
    Ok(decoder)
}

#[test]
fn a_message_claude_takes_after_its_result_is_one_run_with_one_result() -> anyhow::Result<()> {
    let mut decoder = claude_steered()?;
    let mut events = decoder.decode(&result_line("first", 0.1));
    assert!(results(&events).is_empty(), "held for the queued message");
    events.extend(decoder.decode(&lifecycle("m", "started")));
    events.extend(decoder.decode(&result_line("second", 0.3)));
    events.extend(decoder.at_end());
    assert_eq!(taken(&events), [true]);
    assert_eq!(results(&events), [(Outcome::Success, "second".to_owned())]);
    let cost = events.iter().find_map(|event| match event {
        AgentEvent::Finished { cost_usd, .. } => *cost_usd,
        _ => None,
    });
    // The CLI reports the process's total.
    assert_eq!(cost, Some(0.3));
    Ok(())
}

#[test]
fn a_result_held_for_a_message_claude_never_takes_still_ends_the_run() -> anyhow::Result<()> {
    let mut decoder = claude_steered()?;
    decoder.decode(&result_line("first", 0.1));
    let events = decoder.at_end();
    assert_eq!(results(&events), [(Outcome::Success, "first".to_owned())]);
    assert!(
        taken(&events).is_empty(),
        "the host puts it back in the queue"
    );

    let mut decoder = claude_steered()?;
    decoder.decode(&result_line("first", 0.1));
    let events = decoder.decode(&lifecycle("m", "cancelled"));
    assert_eq!(taken(&events), [false]);
    assert_eq!(results(&events), [(Outcome::Success, "first".to_owned())]);
    Ok(())
}

/// `driver`'s decoder after its `steer` recording up to the message, which it was then given.
fn steered_midway(id: &str, request: &RunRequest) -> anyhow::Result<Box<dyn Decoder>> {
    let driver = Drivers::standard()
        .get(id)
        .ok_or_else(|| anyhow::anyhow!("no {id}"))?;
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/replays")
        .join(id)
        .join("steer.ndjson");
    let spec = driver.command(request).map_err(anyhow::Error::msg)?;
    let mut decoder = driver.run_decoder(request, &spec);
    for frame in std::fs::read_to_string(path)?.lines() {
        let frame: Value = serde_json::from_str(frame)?;
        let data = frame["data"].as_str().unwrap_or_default();
        if frame["channel"] == "stdin" && data.contains(STEER_MESSAGE) {
            break;
        }
        if frame["channel"] == "stdout" {
            decoder.decode(data);
        }
    }
    decoder
        .steer(&Steer {
            id: "m".to_owned(),
            text: STEER_MESSAGE.to_owned(),
        })
        .ok_or_else(|| anyhow::anyhow!("the decoder did not take the message"))?;
    Ok(decoder)
}

#[test]
fn a_message_the_agent_refuses_is_reported_not_taken() -> anyhow::Result<()> {
    let mut pi = steered_midway("pi", &request(PermissionMode::Bypass, false))?;
    let events =
        pi.decode(r#"{"id":"m","type":"response","command":"steer","success":false,"error":"no"}"#);
    assert_eq!(taken(&events), [false]);

    // agy answers the second prompt, request 5, with an error.
    let mut agy = steered_midway("antigravity", &request(PermissionMode::Default, true))?;
    let events =
        agy.decode(r#"{"id":5,"jsonrpc":"2.0","error":{"code":-32603,"message":"not now"}}"#);
    assert_eq!(taken(&events), [false]);
    assert!(results(&events).is_empty(), "the running prompt goes on");
    Ok(())
}
