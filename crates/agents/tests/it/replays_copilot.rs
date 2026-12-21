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
            "multi-tool" | "full-access" => RunRequest {
                permission: PermissionMode::Bypass,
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
        program: "/bin/sh".into(),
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
