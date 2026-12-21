//! The Hermes driver against the recorded sessions in `fixtures/replays/hermes` (Hermes 1.0.2, on
//! Ollama's `qwen3.5:latest`), all with full access.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use ot_agents::hermes::events::{Line, parse_line};
use ot_agents::hermes::{HOME_ENV, HermesDriver, SCRIPT};
use ot_agents::replay::Recording;
use ot_agents::{AgentDriver, AgentEvent, CommandSpec, Open, Outcome, PermissionMode, RunRequest};
use uuid::Uuid;

/// The thread the replayed runs are of.
const THREAD: &str = "00000000-0000-4000-8000-000000000007";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/replays/hermes")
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
    anyhow::ensure!(recordings.len() >= 10, "found {}", recordings.len());
    Ok(recordings)
}

fn recording(scenario: &str) -> anyhow::Result<Recording> {
    Ok(Recording::load(
        &fixtures().join(format!("{scenario}.ndjson")),
    )?)
}

/// A run of `program` in the thread's home.
fn spec(program: &str, args: Vec<OsString>) -> CommandSpec {
    CommandSpec {
        program: program.into(),
        args,
        cwd: None,
        env: vec![(HOME_ENV.into(), Path::new("/threads").join(THREAD).into())],
    }
}

fn decode(recording: &Recording) -> Vec<AgentEvent> {
    let mut decoder = HermesDriver::default().decoder_for(&spec("hermes", Vec::new()));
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
        let scenario = &recording.header.scenario;
        for line in &recording.stdout {
            match parse_line(line) {
                None => {}
                Some(Line::Noise(text)) => anyhow::bail!("{scenario}: noise {text}"),
                Some(Line::Event(event)) => anyhow::ensure!(
                    !matches!(*event, Open::Unknown(_)),
                    "{scenario}: unknown event {line}"
                ),
            }
        }
    }
    Ok(())
}

#[test]
fn argv_matches_every_recording() -> anyhow::Result<()> {
    for recording in recordings()? {
        let scenario = recording.header.scenario.as_str();
        let mut argv = recording.argv.clone();
        anyhow::ensure!(argv.len() >= 8, "{scenario}: {argv:?}");
        // The turn's script may change with no new recording.
        argv[4] = SCRIPT.to_owned();
        let request = RunRequest {
            model: recording.header.model.clone(),
            permission: PermissionMode::Bypass,
            ..RunRequest::new(&*argv[7], Uuid::nil())
        };
        let driver = HermesDriver {
            program: argv[6].clone().into(),
            ..HermesDriver::default()
        };
        assert!(argv[1].ends_with("/guard.sb"), "{scenario}: {}", argv[1]);
        assert_eq!(driver.args(&request, &argv[1]), argv, "{scenario}");
    }
    Ok(())
}

#[test]
fn scenarios_decode_to_the_right_events() -> anyhow::Result<()> {
    for recording in recordings()? {
        let scenario = recording.header.scenario.as_str();
        let events = decode(&recording);
        assert_eq!(count_finished(&events), 1, "{scenario}");
        assert!(
            matches!(&events[0], AgentEvent::SessionStarted { session_id, .. }
                if session_id == THREAD),
            "{scenario}: {:?}",
            events[0]
        );
        // Every call has its result.
        let results = events
            .iter()
            .filter(|e| matches!(e, AgentEvent::ToolResult { .. }))
            .count();
        assert_eq!(tools(&events).len(), results, "{scenario}");
        // The answer is one of the texts.
        if let Some((Outcome::Success, Some(answer))) = finished(&events) {
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, AgentEvent::Text(text) if text == answer)),
                "{scenario}"
            );
        }
    }

    let simple = decode(&recording("simple-turn")?);
    assert_eq!(finished(&simple), Some((&Outcome::Success, Some("pong"))));
    let error = decode(&recording("error")?);
    assert!(matches!(
        finished(&error),
        Some((Outcome::Error { message }, None)) if message.contains("not-a-real-model")
    ));
    let stopped = decode(&recording("interrupt")?);
    assert!(matches!(
        finished(&stopped),
        Some((Outcome::Error { message }, None)) if message.contains("stopped")
    ));
    let resumed = decode(&recording("resume.turn-2")?);
    assert!(finished(&resumed).is_some_and(|(_, r)| r.is_some_and(|r| r.contains("heron"))));
    let terse = decode(&recording("system-prompt")?);
    let shout = finished(&terse)
        .and_then(|(_, r)| r)
        .unwrap_or_default()
        .to_owned();
    assert!(
        !shout.is_empty() && shout == shout.to_uppercase(),
        "{shout}"
    );
    assert!(!tools(&decode(&recording("multi-dir")?)).is_empty());
    assert!(tools(&decode(&recording("full-access")?)).contains(&"terminal"));
    Ok(())
}

#[test]
fn a_turn_reports_its_tokens_and_its_tools_results() -> anyhow::Result<()> {
    let events = decode(&recording("tool-use")?);
    assert!(
        events.iter().any(|e| matches!(
            e,
            AgentEvent::Finished { usage: Some(usage), cost_usd: None, .. }
                if usage.output > 0 && usage.prompt_tokens() > 0
        )),
        "{events:?}"
    );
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
    let spec = spec("/bin/sh", vec!["-c".into(), script.into()]);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    ot_agents::process::run(&HermesDriver::default(), spec, tx, None).await?;
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    Ok(events)
}

#[tokio::test]
async fn a_process_run_names_its_session_and_ends_with_exactly_one_finished() -> anyhow::Result<()>
{
    for scenario in ["simple-turn", "error", "tool-use", "interrupt"] {
        let done = replay_through_process(scenario).await?;
        assert_eq!(count_finished(&done), 1, "{scenario}");
        assert!(
            matches!(&done[0], AgentEvent::SessionStarted { session_id, .. } if session_id == THREAD),
            "{scenario}"
        );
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
