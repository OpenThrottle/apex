//! The Goose driver against the recorded sessions in `fixtures/replays/goose` (Goose 1.63.0, on
//! Ollama's `qwen3.5:latest`), all with full access.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use ot_agents::goose::events::{Line, parse_line};
use ot_agents::goose::{DEFAULT_MODEL, GooseDriver};
use ot_agents::replay::Recording;
use ot_agents::{
    AgentDriver, AgentEvent, CommandSpec, Open, Outcome, PermissionMode, RunRequest, Session,
};
use uuid::Uuid;

/// The first sequential id the sanitizer gives: the recorded session's name.
const FIRST: &str = "00000000-0000-4000-8000-000000000001";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/replays/goose")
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

/// The run `recording` was made by.
fn spec(recording: &Recording) -> CommandSpec {
    CommandSpec {
        program: "goose".into(),
        args: recording.argv.iter().map(OsString::from).collect(),
        cwd: None,
        env: Vec::new(),
    }
}

fn decode_with(driver: &GooseDriver, recording: &Recording) -> Vec<AgentEvent> {
    let mut decoder = driver.decoder_for(&spec(recording));
    recording
        .stdout
        .iter()
        .flat_map(|line| decoder.decode(line))
        .collect()
}

fn decode(recording: &Recording) -> Vec<AgentEvent> {
    decode_with(&GooseDriver::default(), recording)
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
    for recording in recordings()? {
        let scenario = recording.header.scenario.as_str();
        let prompt = recording
            .argv
            .last()
            .and_then(|arg| arg.strip_prefix("--text="))
            .unwrap_or_default();
        let base = RunRequest {
            model: recording.header.model.clone(),
            permission: PermissionMode::Bypass,
            ..RunRequest::new(prompt, Uuid::parse_str(FIRST)?)
        };
        let expected = match scenario {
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
            _ => base,
        };
        assert_eq!(GooseDriver::args(&expected), recording.argv, "{scenario}");
        assert_ne!(recording.header.model.as_deref(), Some(DEFAULT_MODEL));
    }
    Ok(())
}

#[test]
fn scenarios_decode_to_the_right_events() -> anyhow::Result<()> {
    for recording in recordings()? {
        let scenario = recording.header.scenario.as_str();
        let events = decode(&recording);
        // A SIGTERM ends Goose with no last event.
        let ends = usize::from(scenario != "interrupt");
        assert_eq!(count_finished(&events), ends, "{scenario}");
        // The session is named first, also by a run that fails or is stopped.
        assert!(
            matches!(&events[0], AgentEvent::SessionStarted { session_id, model }
                if session_id == FIRST
                    && (scenario == "error" || model.as_deref() == Some("qwen3.5:latest"))),
            "{scenario}: {:?}",
            events[0]
        );
        // Every answer streams, and the pieces are the whole.
        let streamed: String = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::TextDelta(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        if let Some((Outcome::Success, Some(answer))) = finished(&events) {
            assert!(streamed.ends_with(answer), "{scenario}: {streamed}");
        }
    }

    let simple = decode(&recording("simple-turn")?);
    assert_eq!(finished(&simple), Some((&Outcome::Success, Some("pong"))));
    assert!(simple.iter().any(|e| matches!(e, AgentEvent::Thinking(_))));
    let error = decode(&recording("error")?);
    assert!(matches!(
        finished(&error),
        Some((Outcome::Error { message }, None)) if message.contains("not-a-real-model")
    ));
    let resumed = decode(&recording("resume.turn-2")?);
    assert_eq!(finished(&resumed).and_then(|(_, r)| r), Some("heron"));
    let terse = decode(&recording("system-prompt")?);
    assert_eq!(finished(&terse).and_then(|(_, r)| r), Some("HELLO!"));
    assert_eq!(tools(&decode(&recording("multi-dir")?)), ["shell"]);
    assert!(tools(&decode(&recording("full-access")?)).contains(&"shell"));
    Ok(())
}

#[test]
fn a_turn_reports_its_own_tokens() -> anyhow::Result<()> {
    let driver = GooseDriver::default();
    let usage = |events: &[AgentEvent]| match events.last() {
        Some(AgentEvent::Finished {
            usage,
            turns,
            cost_usd: None,
            ..
        }) => Ok((*usage, *turns)),
        last => Err(anyhow::anyhow!("no finish: {last:?}")),
    };
    let (Some(first), Some(1)) = usage(&decode_with(&driver, &recording("resume.turn-1")?))? else {
        anyhow::bail!("turn 1 has no usage");
    };
    assert_eq!((first.input, first.cache_read, first.output), (6805, 0, 39));
    let second = recording("resume.turn-2")?;
    let (Some(second_usage), Some(1)) = usage(&decode_with(&driver, &second))? else {
        anyhow::bail!("turn 2 has no usage");
    };
    // The recorded totals, 13728 in (6801 of it cached) and 88 out, are the session's.
    assert_eq!(
        (
            second_usage.input,
            second_usage.cache_read,
            second_usage.output
        ),
        (122, 6801, 49)
    );
    assert_eq!(usage(&decode(&second))?, (None, Some(1)));

    let events = decode(&recording("tool-use")?);
    assert_eq!(
        usage(&events)?.1,
        Some(2),
        "a tool call means a second model call"
    );
    assert!(events.iter().any(
        |e| matches!(e, AgentEvent::ToolResult { output, is_error: false, .. }
            if output.contains("Replay fixture notes"))
    ));
    Ok(())
}

/// The real process path, with `sh` replaying a recording's stdout and exit code. `--name` is
/// passed on, as the decoder reads it.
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
    let mut args: Vec<OsString> = vec!["-c".into(), script.into(), "sh".into()];
    args.extend(spec(&recording).args);
    let spec = CommandSpec {
        program: ot_platform::shell::sh_here().into(),
        args,
        cwd: None,
        env: Vec::new(),
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    ot_agents::process::run(&GooseDriver::default(), spec, tx, None).await?;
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
            matches!(&done[0], AgentEvent::SessionStarted { session_id, .. } if session_id == FIRST),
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

/// Plan 01a29b70's follow-up: a turn that starts two subagents at once (goose 1.64.0, on Ollama's
/// `qwen3.5:latest`). Each `delegate` result names its child; the children's steps are read from
/// the `sessions.db` the fixture's `subagents-home` stands in for, read-only. Each keeps its
/// own timeline, out of the run's, and the run's cost and tokens are a decoder's without children.
#[test]
fn a_run_keeps_each_subagents_steps_apart_and_out_of_its_own() -> anyhow::Result<()> {
    let recording = recording("subagents")?;
    let db = fixtures().join("subagents-home/data/sessions/sessions.db");
    let decode_with = |mut decoder: ot_agents::goose::GooseDecoder| -> Vec<AgentEvent> {
        recording
            .stdout
            .iter()
            .flat_map(|line| ot_agents::Decoder::decode(&mut decoder, line))
            .collect()
    };
    let events = decode_with(ot_agents::goose::GooseDecoder::with_children(Some(db)));
    let (alpha, beta) = ("20261224_2", "20261224_3");
    let mut started = Vec::new();
    let mut ended = Vec::new();
    let mut steps: std::collections::BTreeMap<&str, Vec<&AgentEvent>> = Default::default();
    let mut own_calls = Vec::new();
    for event in &events {
        match event {
            AgentEvent::SubagentStarted {
                id,
                call_id,
                prompt,
                ..
            } => {
                assert!(prompt.as_deref().is_some_and(|p| p.contains("echo")));
                started.push((id.as_str(), call_id.clone()));
            }
            AgentEvent::Subagent { id, event } => {
                assert!(!ended.contains(&id.as_str()), "{id}: a step after its end");
                steps.entry(id.as_str()).or_default().push(event);
            }
            AgentEvent::SubagentEnded { id, outcome } => {
                assert_eq!(*outcome, ot_agents::SubagentOutcome::Completed);
                ended.push(id.as_str());
            }
            AgentEvent::ToolCall { name, .. } => own_calls.push(name.as_str()),
            _ => {}
        }
    }
    started.sort();
    assert_eq!(
        started,
        [
            (alpha, Some("call_m4effqp3".to_owned())),
            (beta, Some("call_efwngjfy".to_owned())),
        ]
    );
    assert_eq!(ended.len(), 2, "{ended:?}");
    assert_eq!(own_calls, ["delegate", "delegate"]);
    for (id, word) in [(alpha, "alpha-done"), (beta, "beta-done")] {
        let timeline = &steps[id];
        assert!(
            timeline.iter().any(|e| matches!(
                e,
                AgentEvent::ToolCall { name, input, .. }
                    if name == "shell"
                        && input["command"].as_str().is_some_and(|c| c.contains(word))
            )),
            "{id}: {timeline:?}"
        );
        assert!(
            timeline.iter().any(|e| matches!(
                e,
                AgentEvent::ToolResult { output, is_error: false, .. } if output.trim() == word
            )),
            "{id}: {timeline:?}"
        );
        assert!(
            matches!(timeline.last(), Some(AgentEvent::Text(t)) if t.contains(word)),
            "{id}: {timeline:?}"
        );
        // The other child's command is not in this one's timeline.
        let other = if word == "alpha-done" {
            "beta-done"
        } else {
            "alpha-done"
        };
        assert!(!format!("{timeline:?}").contains(other), "{id}");
    }
    // The run's own end is what a decoder without children reports.
    let end = |events: &[AgentEvent]| {
        events.iter().find_map(|e| match e {
            AgentEvent::Finished {
                outcome,
                result,
                cost_usd,
                usage,
                turns,
                ..
            } => Some((outcome.clone(), result.clone(), *cost_usd, *usage, *turns)),
            _ => None,
        })
    };
    let plain = decode_with(ot_agents::goose::GooseDecoder::default());
    assert!(end(&events).is_some());
    assert_eq!(end(&events), end(&plain));
    assert!(
        plain.iter().all(|e| !matches!(
            e,
            AgentEvent::SubagentStarted { .. } | AgentEvent::Subagent { .. }
        )),
        "no store, no children"
    );
    Ok(())
}
