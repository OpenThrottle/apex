//! The Grok driver against the recorded sessions in `fixtures/replays/grok` (grok 1.0.92, its one
//! model grok-4.7). There is no `multi-dir`: a headless grok session works only in its cwd.

use std::path::{Path, PathBuf};

use ot_agents::grok::GrokDriver;
use ot_agents::grok::events::{Line, parse_line};
use ot_agents::record::{swap_args, turn_swaps};
use ot_agents::replay::Recording;
use ot_agents::{
    AgentDriver, AgentEvent, CommandSpec, Open, Outcome, PermissionMode, RunRequest, Session,
};
use uuid::Uuid;

/// The first sequential id the sanitizer gives: the recorded `--session-id` of every first turn.
const FIRST: &str = "00000000-0000-4000-8000-000000000001";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/replays/grok")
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
    anyhow::ensure!(recordings.len() >= 14, "every scenario but multi-dir");
    Ok(recordings)
}

fn recording(scenario: &str) -> anyhow::Result<Recording> {
    Ok(Recording::load(
        &fixtures().join(format!("{scenario}.ndjson")),
    )?)
}

fn decode(recording: &Recording) -> Vec<AgentEvent> {
    let mut decoder = GrokDriver::default().decoder();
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
    for recording in recordings()? {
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
        anyhow::ensure!(
            !recording
                .stdout
                .iter()
                .any(|l| l.contains("usage limit for now")),
            "{}: recorded a usage limit, not the scenario",
            recording.header.scenario
        );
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
            .strip_prefix("--single=")
            .unwrap_or_default()
            .to_owned();
        let at = |flag: &str| {
            recording
                .argv
                .iter()
                .position(|a| a == flag)
                .and_then(|i| recording.argv.get(i + 1))
                .cloned()
        };
        let expected = match recording.header.scenario.as_str() {
            "accept-edits" => RunRequest {
                permission: PermissionMode::AcceptEdits,
                ..request(&prompt)
            },
            "multi-tool" | "full-access" | "slow-command" => RunRequest {
                permission: PermissionMode::Bypass,
                ..request(&prompt)
            },
            "error" => RunRequest {
                model: Some("not-a-real-model".to_owned()),
                ..request(&prompt)
            },
            "thinking" => RunRequest {
                effort: Some("xhigh".to_owned()),
                ..request(&prompt)
            },
            "system-prompt" => RunRequest {
                append_system_prompt: Some("You are terse. Always answer in uppercase.".to_owned()),
                ..request(&prompt)
            },
            "resume.turn-2" => RunRequest {
                session: Session::Resume(FIRST.to_owned()),
                ..request(&prompt)
            },
            "fork.turn-2" => RunRequest {
                session: Session::Fork {
                    from: FIRST.to_owned(),
                    new: Uuid::parse_str(&at("--session-id").unwrap_or_default())?,
                },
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
        let mut args = GrokDriver::args(&expected);
        swap_args(&mut args, turn_swaps("grok", &recording.header.scenario))
            .map_err(anyhow::Error::msg)?;
        assert_eq!(args, recording.argv, "{}", recording.header.scenario);
    }
    Ok(())
}

#[test]
fn scenarios_decode_to_the_right_events() -> anyhow::Result<()> {
    for recording in recordings()? {
        let events = decode(&recording);
        let scenario = recording.header.scenario.as_str();
        // Every run ends once: a SIGTERM still gets an `end`, with `stopReason: "cancelled"`.
        assert_eq!(count_finished(&events), 1, "{scenario}");
    }

    // The stopped turn is an error that still names its session, so it can be resumed.
    let stopped = decode(&recording("interrupt")?);
    assert_eq!(session(&stopped), Some(FIRST));
    assert!(matches!(
        finished(&stopped),
        Some((Outcome::Error { .. }, None))
    ));

    let simple = decode(&recording("simple-turn")?);
    assert_eq!(session(&simple), Some(FIRST));
    assert_eq!(finished(&simple), Some((&Outcome::Success, Some("pong"))));

    // Resume keeps the id; a fork reports the new one and still remembers.
    let resumed = decode(&recording("resume.turn-2")?);
    assert_eq!(session(&resumed), Some(FIRST));
    assert_eq!(finished(&resumed).and_then(|(_, r)| r), Some("heron"));
    let forked = recording("fork.turn-2")?;
    let events = decode(&forked);
    assert_ne!(session(&events), Some(FIRST));
    assert_eq!(finished(&events).and_then(|(_, r)| r), Some("heron"));

    // Supervised has no write or shell tool; accept-edits writes; full access runs the shell.
    let denied = decode(&recording("permission-denied")?);
    assert!(
        tools(&denied)
            .iter()
            .all(|t| ["read_file", "list_dir", "grep"].contains(t))
    );
    assert!(!tools(&decode(&recording("thinking")?)).contains(&"run_terminal_command"));
    assert!(tools(&decode(&recording("accept-edits")?)).contains(&"write"));
    assert!(tools(&decode(&recording("full-access")?)).contains(&"run_terminal_command"));

    // An unknown model is an `error` event.
    assert!(matches!(
        finished(&decode(&recording("error")?)),
        Some((Outcome::Error { .. }, None))
    ));
    Ok(())
}

#[test]
fn a_turn_reports_its_cost_turns_and_last_call() -> anyhow::Result<()> {
    let events = decode(&recording("tool-use")?);
    let Some(AgentEvent::Finished {
        cost_usd,
        turns,
        usage,
        last_call_usage,
        context_window,
        ..
    }) = events
        .iter()
        .find(|e| matches!(e, AgentEvent::Finished { .. }))
    else {
        anyhow::bail!("no finish");
    };
    assert!(cost_usd.is_some_and(|c| c > 0.0));
    assert!(
        turns.is_some_and(|t| t >= 2),
        "a tool call means a second model call"
    );
    assert!(
        usage
            .zip(*last_call_usage)
            .is_some_and(|(u, l)| u.output > l.output)
    );
    assert_eq!(*context_window, Some(256_000));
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
    ot_agents::process::run(&GrokDriver::default(), spec, tx, None).await?;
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
