//! The Cline driver against the recorded sessions in `fixtures/replays/cline` (Cline 3.0.76, on
//! Ollama's `qwen3.5:latest`), all with full access.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use ot_agents::cline::events::{Line, parse_line};
use ot_agents::cline::{ClineDriver, SESSIONS_ENV, SUBMIT};
use ot_agents::replay::Recording;
use ot_agents::{AgentDriver, AgentEvent, CommandSpec, Open, Outcome, PermissionMode, RunRequest};
use uuid::Uuid;

/// The thread the replayed runs are of.
const THREAD: &str = "00000000-0000-4000-8000-000000000007";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/replays/cline")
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

/// A run of `program` in the thread's folder.
fn spec(program: &str, args: Vec<OsString>) -> CommandSpec {
    CommandSpec {
        program: program.into(),
        args,
        cwd: None,
        env: vec![(
            SESSIONS_ENV.into(),
            Path::new("/threads").join(THREAD).into(),
        )],
    }
}

fn decode(recording: &Recording) -> Vec<AgentEvent> {
    let mut decoder = ClineDriver::default().decoder_for(&spec("cline", Vec::new()));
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
        for event in decode(&recording) {
            if let AgentEvent::Other { kind, .. } = &event {
                anyhow::ensure!(
                    !kind.starts_with("unknown/") && !kind.starts_with("malformed/"),
                    "{scenario}: {kind}"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn argv_matches_every_recording() -> anyhow::Result<()> {
    for recording in recordings()? {
        let scenario = recording.header.scenario.as_str();
        let sent = recording
            .argv
            .last()
            .map(String::as_str)
            .unwrap_or_default();
        // What was added to the prompt, and the prompt.
        let (added, prompt) = sent
            .split_once("</openthrottle_context>\n\n")
            .unwrap_or(("", sent));
        let base = RunRequest {
            model: recording.header.model.clone(),
            permission: PermissionMode::Bypass,
            ..RunRequest::new(prompt, Uuid::nil())
        };
        let (expected, history) = match scenario {
            "multi-dir" => (
                RunRequest {
                    add_dirs: vec![PathBuf::from("<EXTRA1>")],
                    ..base
                },
                None,
            ),
            "system-prompt" => (
                RunRequest {
                    append_system_prompt: Some(
                        "You are terse. Always answer in uppercase.".to_owned(),
                    ),
                    ..base
                },
                None,
            ),
            "resume.turn-2" => {
                assert!(added.contains("User: Remember the code word: heron."));
                let history = added
                    .trim_start_matches("<openthrottle_context>\n")
                    .trim_end_matches('\n');
                (base, Some(history.to_owned()))
            }
            _ => (base, None),
        };
        assert_eq!(
            ClineDriver::args(&expected, history),
            recording.argv,
            "{scenario}"
        );
    }
    Ok(())
}

#[test]
fn scenarios_decode_to_the_right_events() -> anyhow::Result<()> {
    for recording in recordings()? {
        let scenario = recording.header.scenario.as_str();
        let events = decode(&recording);
        assert_eq!(count_finished(&events), 1, "{scenario}");
        // The session is named first, also by a run that fails or is stopped.
        assert!(
            matches!(&events[0], AgentEvent::SessionStarted { session_id, .. }
                if session_id == THREAD),
            "{scenario}: {:?}",
            events[0]
        );
        // How a run ends is no tool of its own.
        assert!(!tools(&events).contains(&SUBMIT), "{scenario}");
        // Every call has its result.
        let results = events
            .iter()
            .filter(|e| matches!(e, AgentEvent::ToolResult { .. }))
            .count();
        assert_eq!(tools(&events).len(), results, "{scenario}");
        // The answer is one of the texts.
        if let Some((Outcome::Success, answer)) = finished(&events) {
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, AgentEvent::Text(text) if Some(text.as_str()) == answer)),
                "{scenario}"
            );
        }
    }

    let simple = decode(&recording("simple-turn")?);
    assert!(matches!(
        finished(&simple),
        Some((Outcome::Success, Some(answer))) if answer.contains("pong")
    ));
    assert!(simple.iter().any(|e| matches!(e, AgentEvent::Thinking(_))));
    let error = decode(&recording("error")?);
    assert!(matches!(
        finished(&error),
        Some((Outcome::Error { message }, None)) if message.contains("not-a-real-model")
    ));
    let stopped = decode(&recording("interrupt")?);
    assert!(matches!(
        finished(&stopped),
        Some((Outcome::Error { message }, None)) if message.contains("aborted")
    ));
    let resumed = decode(&recording("resume.turn-2")?);
    assert!(finished(&resumed).is_some_and(|(_, r)| r.is_some_and(|r| r.contains("heron"))));
    let terse = decode(&recording("system-prompt")?);
    assert_eq!(finished(&terse).and_then(|(_, r)| r), Some("HELLO"));
    assert_eq!(tools(&decode(&recording("multi-dir")?)), ["read_files"]);
    assert!(tools(&decode(&recording("full-access")?)).contains(&"run_commands"));
    Ok(())
}

#[test]
fn a_turn_reports_its_tokens_and_its_tools_results() -> anyhow::Result<()> {
    let events = decode(&recording("tool-use")?);
    let Some(AgentEvent::Finished {
        usage: Some(usage),
        last_call_usage: Some(last),
        cost_usd: None,
        turns: Some(turns),
        ..
    }) = events
        .iter()
        .find(|e| matches!(e, AgentEvent::Finished { .. }))
    else {
        anyhow::bail!("no usage");
    };
    assert_eq!((usage.input, usage.output), (9872, 252));
    assert!(last.input < usage.input && *turns > 1);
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
    let spec = spec(
        &ot_platform::shell::sh_here().to_string_lossy(),
        vec!["-c".into(), script.into()],
    );
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    ot_agents::process::run(&ClineDriver::default(), spec, tx, None).await?;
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
