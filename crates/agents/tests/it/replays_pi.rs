//! The Pi driver against the recorded sessions in `fixtures/replays/pi` (Pi 1.9.1, on Ollama's
//! `qwen3.5:latest`). There is no `thinking`: every recording of that model carries thinking.

use std::path::{Path, PathBuf};

use ot_agents::pi::PiDriver;
use ot_agents::pi::events::{Line, parse_line};
use ot_agents::replay::Recording;
use ot_agents::{
    AgentDriver, AgentEvent, CommandSpec, Open, Outcome, PermissionMode, RunRequest, Session,
};
use uuid::Uuid;

/// The first sequential id the sanitizer gives: the recorded `--session-id` of every first turn.
const FIRST: &str = "00000000-0000-4000-8000-000000000001";
/// The second: the fork's.
const SECOND: &str = "00000000-0000-4000-8000-000000000002";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/replays/pi")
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
    anyhow::ensure!(recordings.len() >= 14, "every scenario but thinking");
    Ok(recordings)
}

fn recording(scenario: &str) -> anyhow::Result<Recording> {
    Ok(Recording::load(
        &fixtures().join(format!("{scenario}.ndjson")),
    )?)
}

fn decode(recording: &Recording) -> Vec<AgentEvent> {
    let mut decoder = PiDriver::default().decoder();
    recording
        .stdout
        .iter()
        .flat_map(|line| decoder.decode(line))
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

#[test]
fn every_recorded_line_parses_with_nothing_unknown() -> anyhow::Result<()> {
    // The steered turn speaks Pi's RPC mode, not these events: `replays_steer` reads it.
    for recording in recordings()?
        .into_iter()
        .filter(|recording| recording.header.scenario != "steer")
    {
        for line in &recording.stdout {
            match parse_line(line) {
                None => {}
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
    let extension = Path::new("<OT_PI>/openthrottle.mjs");
    for recording in recordings()? {
        let scenario = recording.header.scenario.as_str();
        let base = RunRequest {
            model: recording.header.model.clone(),
            cwd: Some(PathBuf::from("<CWD>")),
            ..RunRequest::new(
                recording
                    .argv
                    .last()
                    .map(String::as_str)
                    .unwrap_or_default(),
                first,
            )
        };
        let expected = match scenario {
            "accept-edits" => RunRequest {
                permission: PermissionMode::AcceptEdits,
                ..base
            },
            "multi-tool" | "full-access" | "slow-command" => RunRequest {
                permission: PermissionMode::Bypass,
                ..base
            },
            "multi-dir" => RunRequest {
                add_dirs: vec![PathBuf::from("<EXTRA1>")],
                ..base
            },
            "system-prompt" => RunRequest {
                append_system_prompt: Some("You are terse. Always answer in uppercase.".to_owned()),
                ..base
            },
            "resume.turn-2" => RunRequest {
                session: Session::Resume(FIRST.to_owned()),
                ..base
            },
            "fork.turn-2" => RunRequest {
                session: Session::Fork {
                    from: FIRST.to_owned(),
                    new: Uuid::parse_str(SECOND)?,
                },
                ..base
            },
            "image" => RunRequest {
                images: vec![PathBuf::from("<EXTRA1>/picture.png")],
                ..base
            },
            "steer" => RunRequest {
                permission: PermissionMode::Bypass,
                steerable: true,
                ..base
            },
            _ => base,
        };
        assert_eq!(
            PiDriver::args(
                &expected,
                PiDriver::run_config(&expected).map(|_| extension)
            ),
            recording.argv,
            "{scenario}"
        );
    }
    Ok(())
}

#[test]
fn scenarios_decode_to_the_right_events() -> anyhow::Result<()> {
    for recording in recordings()? {
        let events = decode(&recording);
        // A SIGTERM ends Pi with no last event, and an unknown model is refused before the first.
        let ends = match recording.header.scenario.as_str() {
            "interrupt" | "error" => 0,
            _ => 1,
        };
        assert_eq!(
            count_finished(&events),
            ends,
            "{}",
            recording.header.scenario
        );
    }

    let simple = decode(&recording("simple-turn")?);
    assert_eq!(session(&simple), Some(FIRST));
    assert_eq!(finished(&simple), Some((&Outcome::Success, Some("pong"))));
    assert!(simple.iter().any(|e| matches!(e, AgentEvent::Thinking(_))));
    let streamed: String = simple
        .iter()
        .filter_map(|e| match e {
            AgentEvent::TextDelta(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(streamed, "pong");

    // A stopped turn named its session first, so it can be resumed.
    assert_eq!(session(&decode(&recording("interrupt")?)), Some(FIRST));

    // Resume keeps the id; a fork reports the new one and still remembers.
    let resumed = decode(&recording("resume.turn-2")?);
    assert_eq!(session(&resumed), Some(FIRST));
    assert_eq!(finished(&resumed).and_then(|(_, r)| r), Some("heron"));
    let forked = decode(&recording("fork.turn-2")?);
    assert_eq!(session(&forked), Some(SECOND));
    assert_eq!(finished(&forked).and_then(|(_, r)| r), Some("heron"));

    // Supervised has no write tool to call; accept-edits writes; full access runs the shell.
    assert!(tools(&decode(&recording("permission-denied")?)).is_empty());
    assert_eq!(tools(&decode(&recording("accept-edits")?)), ["write"]);
    assert_eq!(tools(&decode(&recording("full-access")?)), ["bash"]);
    assert_eq!(tools(&decode(&recording("multi-dir")?)), ["read"]);
    Ok(())
}

#[test]
fn a_turn_reports_its_turns_and_tokens() -> anyhow::Result<()> {
    let events = decode(&recording("tool-use")?);
    let Some(AgentEvent::Finished {
        cost_usd,
        turns,
        usage: Some(usage),
        last_call_usage: Some(last),
        ..
    }) = events.last()
    else {
        anyhow::bail!("no finish with usage: {events:?}");
    };
    assert_eq!(*turns, Some(2), "a tool call means a second model call");
    assert_eq!(*cost_usd, Some(0.0), "a model on this machine is free");
    assert!(usage.output > last.output && last.output > 0);
    assert!(events.iter().any(
        |e| matches!(e, AgentEvent::ToolResult { output, is_error: false, .. }
            if output.contains("Replay fixture notes"))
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
    ot_agents::process::run(&PiDriver::default(), spec, tx, None).await?;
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
