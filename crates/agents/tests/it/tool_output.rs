//! A running command's output, from the `slow-command` recordings: a command that prints
//! `tick 1` to `tick 6`, two seconds apart. Every driver reports the tail so far, whether its CLI
//! sends the whole output (Grok, Pi, Copilot over ACP) or only what is new (Copilot headless).

use std::path::{Path, PathBuf};

use ot_agents::acp::{AcpDecoder, AcpRun};
use ot_agents::antigravity::AntigravityDriver;
use ot_agents::claude::ClaudeDriver;
use ot_agents::codex::CodexDriver;
use ot_agents::copilot::CopilotDriver;
use ot_agents::cursor::CursorDriver;
use ot_agents::goose::GooseDriver;
use ot_agents::grok::GrokDriver;
use ot_agents::opencode::OpencodeDriver;
use ot_agents::pi::PiDriver;
use ot_agents::replay::Recording;
use ot_agents::{AgentDriver, AgentEvent, Decoder, RunRequest};
use serde_json::json;
use uuid::Uuid;

fn decode(driver: &str, mut decoder: Box<dyn Decoder>) -> anyhow::Result<Vec<AgentEvent>> {
    let path: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/replays")
        .join(driver)
        .join("slow-command.ndjson");
    Ok(Recording::load(&path)?
        .stdout
        .iter()
        .flat_map(|line| decoder.decode(line))
        .collect())
}

fn ticks(n: u32) -> String {
    (1..=n)
        .map(|i| format!("tick {i}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The outputs of the running call, in order; all must come between its call and its result.
fn outputs(events: &[AgentEvent]) -> Vec<&str> {
    let mut running: Option<&str> = None;
    let mut outputs = Vec::new();
    for event in events {
        match event {
            AgentEvent::ToolCall { id, .. } => running = Some(id),
            AgentEvent::ToolOutput { id, output } => {
                assert_eq!(running, Some(id.as_str()), "output outside its call");
                outputs.push(output.as_str());
            }
            AgentEvent::ToolResult { .. } => running = None,
            _ => {}
        }
    }
    outputs
}

#[test]
fn copilot_grok_and_pi_report_the_tail_while_the_command_runs() -> anyhow::Result<()> {
    let drivers: [(&str, Box<dyn Decoder>); 3] = [
        ("copilot", CopilotDriver::default().decoder()),
        ("grok", GrokDriver::default().decoder()),
        ("pi", PiDriver::default().decoder()),
    ];
    for (driver, decoder) in drivers {
        let events = decode(driver, decoder)?;
        let outputs = outputs(&events);
        assert!(outputs.len() >= 5, "{driver}: {outputs:?}");
        assert_eq!(outputs[0], "tick 1", "{driver}");
        assert_eq!(outputs[1], ticks(2), "{driver}");
        assert!(ticks(6).starts_with(outputs[outputs.len() - 1]), "{driver}");
    }
    Ok(())
}

/// If one of these starts to stream, list it in `crates/AGENTS.md` and read its output.
#[test]
fn the_other_recordings_carry_no_partial_output() -> anyhow::Result<()> {
    let drivers: [(&str, Box<dyn Decoder>); 6] = [
        ("claude", ClaudeDriver::default().decoder()),
        ("codex", CodexDriver::default().decoder()),
        ("cursor", CursorDriver::default().decoder()),
        ("goose", GooseDriver::default().decoder()),
        ("opencode", OpencodeDriver::default().decoder()),
        ("antigravity", AntigravityDriver::default().decoder()),
    ];
    for (driver, decoder) in drivers {
        let events = decode(driver, decoder)?;
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AgentEvent::ToolResult { .. })),
            "{driver} ran the command"
        );
        assert_eq!(outputs(&events), Vec::<&str>::new(), "{driver}");
    }
    Ok(())
}

#[test]
fn codex_item_updates_carry_the_output_so_far() {
    let mut decoder = CodexDriver::default().decoder();
    let events = decoder.decode(
        r#"{"type":"item.updated","item":{"id":"i1","type":"command_execution","command":"x","aggregated_output":"10%\r100%\n\u001b[32mok\u001b[0m\n","exit_code":null,"status":"in_progress"}}"#,
    );
    assert_eq!(
        events,
        [AgentEvent::ToolOutput {
            id: "i1".to_owned(),
            output: "100%\nok".to_owned()
        }]
    );
}

/// The updates `copilot --acp` 1.0.129 sends for a running command (seen on 2026-12-21): no
/// status, and the whole output each time.
#[test]
fn acp_command_updates_carry_the_output_so_far() -> anyhow::Result<()> {
    let request = RunRequest {
        cwd: Some(std::env::temp_dir()),
        permission_prompts: true,
        ..RunRequest::new("go", Uuid::nil())
    };
    let run = AcpRun::from_request(&request).map_err(anyhow::Error::msg)?;
    let mut decoder = AcpDecoder::new(run);
    let mut update = |update: serde_json::Value| {
        decoder.decode(
            &json!({"jsonrpc":"2.0","method":"session/update","params":{"update":update}})
                .to_string(),
        )
    };
    let text = |text: &str| json!([{"type":"content","content":{"type":"text","text":text}}]);
    update(
        json!({"sessionUpdate":"tool_call","toolCallId":"c1","kind":"execute",
        "status":"pending","rawInput":{"command":"x"}}),
    );
    let events = update(
        json!({"sessionUpdate":"tool_call_update","toolCallId":"c1","content":text("tick 1\n")}),
    );
    assert_eq!(
        events,
        [AgentEvent::ToolOutput {
            id: "c1".to_owned(),
            output: "tick 1".to_owned()
        }]
    );
    // An update with no content repeats nothing.
    let events = update(
        json!({"sessionUpdate":"tool_call_update","toolCallId":"c1","status":"in_progress"}),
    );
    assert!(events.is_empty(), "{events:?}");
    let events = update(json!({"sessionUpdate":"tool_call_update","toolCallId":"c1",
        "status":"completed","content":text("tick 1\ntick 2\n")}));
    assert!(matches!(events[..], [AgentEvent::ToolResult { .. }]));
    Ok(())
}
