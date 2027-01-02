//! The Copilot driver against the recorded sessions in `fixtures/replays/copilot` (copilot 1.0.118,
//! the free plan's `auto` model). There is no `fork`: Copilot forks only interactively.

use std::path::{Path, PathBuf};

use ot_agents::copilot::events::{Line, parse_line};
use ot_agents::copilot::{CopilotDecoder, CopilotDriver};
use ot_agents::record::{swap_args, turn_swaps};
use ot_agents::replay::Recording;
use ot_agents::{AgentEvent, CommandSpec, Open, Outcome, PermissionMode, RunRequest, Session};
use uuid::Uuid;

/// The first sequential id the sanitizer gives: the recorded `--session-id` of every first turn.
const FIRST: &str = "00000000-0000-4000-8000-000000000001";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/replays/copilot")
}

fn recordings() -> anyhow::Result<Vec<Recording>> {
    let mut paths: Vec<_> = std::fs::read_dir(fixtures())?
        .map(|e| e.map(|e| e.path()))
        .collect::<Result<_, _>>()?;
    paths.sort();
    let recordings: Vec<Recording> = paths
        .iter()
        .filter(|p| p.extension().is_some_and(|e| e == "ndjson"))
        .map(|p| Recording::load(p))
        .collect::<Result<_, _>>()?;
    anyhow::ensure!(recordings.len() >= 13, "every scenario but fork");
    Ok(recordings)
}

fn recording(scenario: &str) -> anyhow::Result<Recording> {
    Ok(Recording::load(
        &fixtures().join(format!("{scenario}.ndjson")),
    )?)
}

/// A decoder that reads no session log: the recordings' sessions are not on this machine.
fn decode(recording: &Recording) -> Vec<AgentEvent> {
    let mut decoder = CopilotDecoder::new(None);
    recording
        .stdout
        .iter()
        .flat_map(|line| ot_agents::Decoder::decode(&mut decoder, line))
        .collect()
}

fn finished(events: &[AgentEvent]) -> Option<(&Outcome, Option<&str>)> {
    events.iter().find_map(|e| match e {
        AgentEvent::Finished {
            outcome, result, ..
        } => Some((outcome, result.as_deref())),
        _ => None,
    })
}

fn count_finished(events: &[AgentEvent]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, AgentEvent::Finished { .. }))
        .count()
}

fn session(events: &[AgentEvent]) -> Option<&str> {
    events.iter().find_map(|e| match e {
        AgentEvent::SessionStarted { session_id, .. } => Some(session_id.as_str()),
        _ => None,
    })
}

fn tools(events: &[AgentEvent]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ToolCall { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect()
}

fn denials(events: &[AgentEvent]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, AgentEvent::PermissionDenied { .. }))
        .count()
}

#[test]
fn every_recorded_line_parses_with_nothing_unknown() -> anyhow::Result<()> {
    for recording in recordings()? {
        for line in &recording.stdout {
            match parse_line(line) {
                None | Some(Line::Status(_)) => {}
                Some(Line::Noise(text)) => {
                    anyhow::bail!("{}: noise {text}", recording.header.scenario);
                }
                Some(Line::Event(event)) => anyhow::ensure!(
                    !matches!(*event, Open::Unknown(_)),
                    "{}: unknown event {line}",
                    recording.header.scenario
                ),
            }
        }
        for event in decode(&recording) {
            if let AgentEvent::Other { kind, .. } = &event {
                anyhow::ensure!(
                    !kind.starts_with("unknown/") && !kind.starts_with("malformed/"),
                    "{}: {kind}",
                    recording.header.scenario
                );
            }
        }
    }
    Ok(())
}

#[test]
fn argv_matches_every_recording() -> anyhow::Result<()> {
    let first = Uuid::parse_str(FIRST)?;
    let request = |prompt: &str| RunRequest {
        cwd: Some(PathBuf::from("<CWD>")),
        ..RunRequest::new(prompt, first)
    };
    for recording in recordings()? {
        let prompt = recording.argv[0]
            .strip_prefix("--prompt=")
            .unwrap_or_default()
            .to_owned();
        let expected = match recording.header.scenario.as_str() {
            "accept-edits" => RunRequest {
                permission: PermissionMode::AcceptEdits,
                ..request(&prompt)
            },
            "multi-tool" | "full-access" | "slow-command" | "subagents" => RunRequest {
                permission: PermissionMode::Bypass,
                ..request(&prompt)
            },
            "image" => RunRequest {
                images: vec![PathBuf::from("<EXTRA1>/picture.png")],
                ..request(&prompt)
            },
            "error" => RunRequest {
                model: Some("not-a-real-model".to_owned()),
                ..request(&prompt)
            },
            "multi-dir" => RunRequest {
                add_dirs: vec![PathBuf::from("<EXTRA1>")],
                ..request(&prompt)
            },
            "resume.turn-2" => RunRequest {
                session: Session::Resume(FIRST.to_owned()),
                ..request(&prompt)
            },
            // The Auto live tests: accept-edits with the scenario's swap (plan 01a29438).
            "auto-review.turn-1" => RunRequest {
                permission: PermissionMode::AcceptEdits,
                ..request(&prompt)
            },
            "auto-review.turn-2" => RunRequest {
                permission: PermissionMode::AcceptEdits,
                session: Session::Resume(FIRST.to_owned()),
                ..request(&prompt)
            },
            _ => request(&prompt),
        };
        let mut args = CopilotDriver::args(&expected).map_err(anyhow::Error::msg)?;
        swap_args(&mut args, turn_swaps("copilot", &recording.header.scenario))
            .map_err(anyhow::Error::msg)?;
        assert_eq!(args, recording.argv, "{}", recording.header.scenario);
    }
    Ok(())
}

#[test]
fn scenarios_decode_to_the_right_events() -> anyhow::Result<()> {
    for recording in recordings()? {
        let events = decode(&recording);
        // Every run, a cancelled one included, ends with `result`.
        assert_eq!(count_finished(&events), 1, "{}", recording.header.scenario);
    }

    let simple = decode(&recording("simple-turn")?);
    assert_eq!(session(&simple), Some(FIRST));
    assert_eq!(finished(&simple), Some((&Outcome::Success, Some("pong"))));
    assert!(simple.iter().any(|e| matches!(e, AgentEvent::TextDelta(_))));

    // A resumed session reports no `session.start`; the second turn still remembers.
    let resumed = decode(&recording("resume.turn-2")?);
    assert_eq!(session(&resumed), None);
    assert_eq!(finished(&resumed).and_then(|(_, r)| r), Some("heron"));

    // Supervised: the write and the shell are both denied, and nothing was written.
    let denied = decode(&recording("permission-denied")?);
    assert_eq!(denials(&denied), 2);
    assert_eq!(finished(&denied).and_then(|(_, r)| r), Some("denied."));
    // Accept-edits writes; full access runs the shell; neither is denied anything.
    for scenario in ["accept-edits", "full-access", "multi-tool"] {
        let events = decode(&recording(scenario)?);
        assert_eq!(denials(&events), 0, "{scenario}");
        assert!(!tools(&events).is_empty(), "{scenario}");
    }
    assert_eq!(
        finished(&decode(&recording("multi-dir")?)).and_then(|(_, r)| r),
        Some("# Extra directory notes")
    );
    assert!(
        decode(&recording("thinking")?)
            .iter()
            .any(|e| matches!(e, AgentEvent::Thinking(_)))
    );

    // An unknown model is a `session.error`; a SIGTERM is an `abort`.
    let error = decode(&recording("error")?);
    assert!(matches!(
        finished(&error),
        Some((Outcome::Error { message }, None)) if message.contains("not-a-real-model")
    ));
    assert!(matches!(
        finished(&decode(&recording("interrupt")?)),
        Some((Outcome::Error { .. }, None))
    ));
    Ok(())
}

/// The real process path, with `sh` replaying a recording's stdout and exit code.
async fn replay_through_process(scenario: &str) -> anyhow::Result<Vec<AgentEvent>> {
    let recording = recording(scenario)?;
    let dir = tempfile::tempdir()?;
    let stdout = dir.path().join("stdout");
    std::fs::write(&stdout, recording.stdout.join("\n"))?;
    let script = format!(
        "cat '{}'; exit {}",
        stdout.display(),
        recording.exit_code.unwrap_or(143)
    );
    let spec = CommandSpec {
        program: ot_platform::shell::sh_here().into(),
        args: vec!["-c".into(), script.into()],
        cwd: None,
        env: Vec::new(),
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    ot_agents::process::run(&CopilotDriver::default(), spec, tx, None).await?;
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    Ok(events)
}

#[tokio::test]
async fn a_process_run_ends_with_exactly_one_finished() -> anyhow::Result<()> {
    for scenario in ["simple-turn", "error", "tool-use", "interrupt"] {
        let done = replay_through_process(scenario).await?;
        assert_eq!(count_finished(&done), 1, "{scenario}");
    }
    Ok(())
}

/// OT plan 95d8cd91: two subagents at once. Copilot names each by `agentId`, and its failures
/// (the recording's `subagent.failed`, a model the plan does not serve) end a subagent as failed.
#[test]
fn two_subagents_keep_separate_timelines() -> anyhow::Result<()> {
    let events = decode(&recording("subagents")?);
    let mut started: Vec<(String, String)> = Vec::new();
    let mut ended: Vec<(String, ot_agents::SubagentOutcome)> = Vec::new();
    let mut steps: std::collections::BTreeMap<String, Vec<&AgentEvent>> = Default::default();
    for event in &events {
        match event {
            AgentEvent::SubagentStarted {
                id,
                title,
                call_id,
                prompt,
                ..
            } => {
                assert!(call_id.is_some(), "{title}: the task call that started it");
                assert!(prompt.is_some(), "{title}: what it was asked");
                started.push((id.clone(), title.clone()));
            }
            AgentEvent::SubagentEnded { id, outcome } => ended.push((id.clone(), outcome.clone())),
            AgentEvent::Subagent { id, event } => steps.entry(id.clone()).or_default().push(event),
            _ => {}
        }
    }
    // The recording holds a first try whose two subagents failed, and a second that completed.
    assert_eq!(started.len(), 4, "{started:?}");
    let ids: std::collections::BTreeSet<&String> = started.iter().map(|(id, _)| id).collect();
    assert_eq!(ids.len(), 4, "every subagent has its own id");
    assert_eq!(ended.len(), 4, "{ended:?}");
    assert_eq!(
        ended
            .iter()
            .filter(|(_, o)| matches!(o, ot_agents::SubagentOutcome::Failed { message: Some(_) }))
            .count(),
        2
    );
    assert_eq!(
        ended
            .iter()
            .filter(|(_, o)| *o == ot_agents::SubagentOutcome::Completed)
            .count(),
        2
    );
    // The two that completed ran their own shell command and answered; neither is the parent's.
    for (id, own) in &steps {
        let calls = own
            .iter()
            .filter(|e| matches!(e, AgentEvent::ToolCall { .. }))
            .count();
        assert!(calls <= 1, "{id}: {calls} calls");
    }
    assert_eq!(steps.len(), 2, "only the second try's subagents have steps");
    let own_calls: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ToolCall { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        own_calls.iter().all(|name| *name == "task"),
        "{own_calls:?}"
    );
    Ok(())
}

/// The model saw the picture: it named the stripes' colours, which the prompt does not.
#[test]
fn the_image_recording_answers_with_the_pictures_colours() -> anyhow::Result<()> {
    let answer: String = decode(&recording("image")?)
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Text(text) => Some(text.to_lowercase()),
            _ => None,
        })
        .collect();
    for colour in ["orange", "green", "blue"] {
        assert!(answer.contains(colour), "{answer}");
    }
    Ok(())
}

#[test]
fn an_acp_session_reports_its_commands() -> anyhow::Result<()> {
    let recording = Recording::load(&fixtures().join("acp/commands.ndjson"))?;
    let request = RunRequest {
        permission_prompts: true,
        cwd: Some(PathBuf::from(ot_platform::abs!("/tmp"))),
        ..RunRequest::new("hi", Uuid::nil())
    };
    let driver = CopilotDriver::default();
    let spec = ot_agents::AgentDriver::command(&driver, &request).map_err(anyhow::Error::msg)?;
    let mut decoder = ot_agents::AgentDriver::run_decoder(&driver, &request, &spec);
    let commands = recording
        .stdout
        .iter()
        .flat_map(|line| decoder.decode(line))
        .find_map(|event| match event {
            AgentEvent::Commands(commands) => Some(commands),
            _ => None,
        })
        .ok_or_else(|| anyhow::anyhow!("no commands"))?;
    let names: Vec<_> = commands
        .iter()
        .map(|command| command.name.as_str())
        .collect();
    assert!(names.contains(&"review"), "{names:?}");
    // The repository's own command, with its description.
    assert!(
        commands
            .iter()
            .any(|c| c.name == "probe" && c.description == "Say the probe word")
    );
    // The app's own, and those that change its session, are left out.
    for hidden in ["compact", "model", "allow-all"] {
        assert!(!names.contains(&hidden), "{hidden}");
    }
    Ok(())
}

/// Plan 01a29b70: a supervised run over ACP that starts two subagents (copilot 1.0.129). The
/// stream tags each subagent's steps with `_meta."github.com/copilot".agentId`; which `task` call
/// started each, and its end, come from the session's `events.jsonl` (the fixture's
/// `subagents-home`, the recorded file's `subagent.*` lines).
#[test]
fn an_acp_run_keeps_each_subagents_steps_apart() -> anyhow::Result<()> {
    let recording = Recording::load(&fixtures().join("acp/subagents.ndjson"))?;
    let request = RunRequest {
        permission_prompts: true,
        cwd: Some(PathBuf::from(ot_platform::abs!("/tmp"))),
        ..RunRequest::new("start two subagents", Uuid::nil())
    };
    let run = ot_agents::acp::AcpRun::from_request(&request).map_err(anyhow::Error::msg)?;
    let mut decoder = CopilotDriver::acp_decoder(run, Some(fixtures().join("acp/subagents-home")));
    let events: Vec<AgentEvent> = recording
        .stdout
        .iter()
        .flat_map(|line| ot_agents::Decoder::decode(&mut decoder, line))
        .collect();
    let mut started = Vec::new();
    let mut ended = Vec::new();
    let mut steps: std::collections::BTreeMap<&str, Vec<&AgentEvent>> = Default::default();
    let mut own_calls = Vec::new();
    for event in &events {
        match event {
            AgentEvent::SubagentStarted {
                id,
                parent,
                call_id,
                title,
                prompt,
            } => {
                assert!(parent.is_none(), "{title}");
                assert!(
                    prompt.as_deref().is_some_and(|p| p.contains("echo")),
                    "{title}: {prompt:?}"
                );
                started.push((id.as_str(), call_id.clone(), title.as_str()));
            }
            AgentEvent::SubagentEnded { id, outcome } => {
                assert_eq!(*outcome, ot_agents::SubagentOutcome::Completed);
                ended.push(id.as_str());
            }
            AgentEvent::Subagent { id, event } => {
                assert!(
                    matches!(
                        **event,
                        AgentEvent::Text(_)
                            | AgentEvent::Thinking(_)
                            | AgentEvent::ToolCall { .. }
                            | AgentEvent::ToolOutput { .. }
                            | AgentEvent::ToolResult { .. }
                    ),
                    "{event:?}"
                );
                steps.entry(id.as_str()).or_default().push(event);
            }
            AgentEvent::ToolCall { id, .. } => own_calls.push(id.as_str()),
            _ => {}
        }
    }
    assert_eq!(started.len(), 2, "{started:?}");
    // Beta thought first, so it starts first.
    let titles: Vec<&str> = started.iter().map(|(_, _, t)| *t).collect();
    assert_eq!(titles, ["Write and read beta", "Write and read alpha"]);
    // Each starts under its own task call, which stays in the run's timeline.
    for (_, call, title) in &started {
        let call = call
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("{title}: no call"))?;
        assert!(
            own_calls.contains(&call),
            "{title}: {call} not the run's own"
        );
    }
    assert_eq!(
        own_calls.len(),
        2,
        "only the two task calls are the run's: {own_calls:?}"
    );
    // Both end, as the session recorded, before the run does.
    assert_eq!(ended.len(), 2, "{ended:?}");
    // Alpha ran one command, beta two (`echo beta > b.txt`, then `cat b.txt`).
    let commands = |id: &str| {
        steps
            .get(id)
            .into_iter()
            .flatten()
            .filter_map(|e| match e {
                AgentEvent::ToolCall { input, .. } => input
                    .get("command")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let (beta, alpha) = (started[0].0, started[1].0);
    assert_eq!(commands(alpha), ["echo alpha > a.txt && cat a.txt"]);
    assert_eq!(commands(beta), ["echo beta > b.txt", "cat b.txt"]);
    // Beta's thinking is its own, not the run's.
    assert!(
        steps[beta]
            .iter()
            .any(|e| matches!(e, AgentEvent::Thinking(t) if t.contains("echo beta")))
    );
    // Its permission requests still reach the app, naming the subagent's call.
    let asked: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::PermissionRequested { tool_use_id, .. } => tool_use_id.as_deref(),
            _ => None,
        })
        .collect();
    assert_eq!(asked.len(), 3, "{asked:?}");
    // The run's answer is the parent's text only.
    let Some((Outcome::Success, Some(result))) = finished(&events) else {
        anyhow::bail!("not a success: {:?}", finished(&events));
    };
    assert!(
        result.contains("alpha") && result.contains("beta"),
        "{result}"
    );
    assert!(!result.contains("Executing commands"), "{result}");
    Ok(())
}

/// Without the session's record the steps are still each subagent's, under no call.
#[test]
fn an_acp_run_without_the_session_record_still_keeps_steps_apart() -> anyhow::Result<()> {
    let recording = Recording::load(&fixtures().join("acp/subagents.ndjson"))?;
    let request = RunRequest {
        permission_prompts: true,
        cwd: Some(PathBuf::from(ot_platform::abs!("/tmp"))),
        ..RunRequest::new("start two subagents", Uuid::nil())
    };
    let run = ot_agents::acp::AcpRun::from_request(&request).map_err(anyhow::Error::msg)?;
    let missing = fixtures().join("acp/no-such-home");
    let mut decoder = CopilotDriver::acp_decoder(run, Some(missing));
    let events: Vec<AgentEvent> = recording
        .stdout
        .iter()
        .flat_map(|line| ot_agents::Decoder::decode(&mut decoder, line))
        .collect();
    let started: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::SubagentStarted { call_id, .. } => Some(call_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(started, [None, None]);
    // No end was recorded: the turn's end ends them.
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AgentEvent::SubagentEnded { .. }))
    );
    Ok(())
}
