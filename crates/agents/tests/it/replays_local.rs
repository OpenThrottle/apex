//! The local models driver against the recorded sessions in `fixtures/replays/local` (opencode
//! 2.4.1 on Ollama, `qwen3.5:latest`): its argv is the one recorded, and its decoder, OpenCode's,
//! reads every line.

use std::path::{Path, PathBuf};

use ot_agents::local::LocalDriver;
use ot_agents::opencode::events::{Line, parse_line};
use ot_agents::replay::Recording;
use ot_agents::{AgentDriver, AgentEvent, Open, Outcome, PermissionMode, RunRequest, Session};
use uuid::Uuid;

const MODEL: &str = "qwen3.5:latest";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/replays/local")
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
    anyhow::ensure!(recordings.len() >= 5, "expected every local scenario");
    Ok(recordings)
}

fn recording(scenario: &str) -> anyhow::Result<Recording> {
    Ok(Recording::load(
        &fixtures().join(format!("{scenario}.ndjson")),
    )?)
}

fn decode(recording: &Recording) -> Vec<AgentEvent> {
    let mut decoder = LocalDriver::default().decoder();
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
        anyhow::ensure!(recording.header.model.as_deref() == Some(MODEL));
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
    let request = |prompt: &str| RunRequest {
        cwd: Some(PathBuf::from("<CWD>")),
        ..RunRequest::new(prompt, Uuid::nil())
    };
    for recording in recordings()? {
        let prompt = recording.argv.last().cloned().unwrap_or_default();
        let expected = match recording.header.scenario.as_str() {
            "accept-edits" => RunRequest {
                permission: PermissionMode::AcceptEdits,
                ..request(&prompt)
            },
            "resume.turn-2" => RunRequest {
                // The second turn resumes by the id the first turn reported.
                session: Session::Resume(
                    session(&decode(&self::recording("resume.turn-1")?))
                        .map(str::to_owned)
                        .ok_or_else(|| anyhow::anyhow!("resume: no session"))?,
                ),
                ..request(&prompt)
            },
            _ => request(&prompt),
        };
        assert_eq!(
            LocalDriver::args(&expected, MODEL),
            recording.argv,
            "{}",
            recording.header.scenario
        );
        // OpenCode 2's argv: a private server, the injected provider's model, and no `--dir`.
        assert_eq!(
            recording.argv[..4],
            ["run", "--standalone", "--format", "json"]
        );
        assert!(recording.argv.contains(&format!("local/{MODEL}")));
        assert!(!recording.argv.iter().any(|arg| arg == "--dir"));
    }
    Ok(())
}

#[test]
fn scenarios_decode_to_the_right_events() -> anyhow::Result<()> {
    for recording in recordings()? {
        let events = decode(&recording);
        let finishes = events
            .iter()
            .filter(|e| matches!(e, AgentEvent::Finished { .. }))
            .count();
        assert_eq!(finishes, 1, "{}", recording.header.scenario);
        // OpenCode exits 1 when the provider refuses the prompt.
        let exit = if recording.header.scenario == "context-overflow" {
            1
        } else {
            0
        };
        assert_eq!(
            recording.exit_code,
            Some(exit),
            "{}",
            recording.header.scenario
        );
    }

    let simple = decode(&recording("simple-turn")?);
    assert!(session(&simple).is_some_and(|s| s.starts_with("ses_")));
    assert_eq!(finished(&simple), Some((&Outcome::Success, Some("pong"))));

    // Accept edits: the write tool runs, inside the run's own directory.
    let edit = recording("accept-edits")?;
    assert_eq!(tools(&decode(&edit)), ["write"]);
    assert!(
        edit.stdout
            .iter()
            .any(|line| line.contains("<CWD>/out.txt"))
    );

    // Supervised: there is no shell tool to call, so the command never runs and the model says so.
    let denied = decode(&recording("command-denied")?);
    assert!(!tools(&denied).contains(&"bash"));
    assert_eq!(finished(&denied), Some((&Outcome::Success, Some("denied"))));

    // Resume keeps the session and its memory.
    let resumed = decode(&recording("resume.turn-2")?);
    assert_eq!(
        session(&resumed),
        session(&decode(&recording("resume.turn-1")?))
    );
    assert_eq!(finished(&resumed).and_then(|(_, r)| r), Some("heron"));
    Ok(())
}

/// A real overflow (OpenCode 2.4.1 on Ollama 0.40.22 with a 12288-token window, 14,000 words sent):
/// Ollama's own text, passed on as `provider.invalid-request`, ends the run as a context overflow,
/// not a plain error.
#[test]
fn a_prompt_longer_than_the_window_ends_as_a_context_overflow() -> anyhow::Result<()> {
    let events = decode(&recording("context-overflow")?);
    let (outcome, _) = finished(&events).expect("finished");
    let Outcome::ContextOverflow { message } = outcome else {
        anyhow::bail!("not an overflow: {outcome:?}");
    };
    assert!(message.starts_with("the prompt is longer than the context length"));
    Ok(())
}
