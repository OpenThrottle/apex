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
    let spec = spec(
        &ot_platform::shell::sh_here().to_string_lossy(),
        vec!["-c".into(), script.into()],
    );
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

/// Plan 01a29b70's follow-up: a turn whose one `delegate_task` call runs two subagents at once
/// (hermes 1.0.7, on Ollama's `qwen3.5:latest`). The stream never names the children: they are
/// the `subagent` sessions in the thread's `state.db` (the fixture's `subagents-home`, opened
/// read-only). Each keeps its own timeline, out of the run's, and the run's tokens are a
/// decoder's without children.
#[test]
fn a_run_keeps_each_subagents_steps_apart_and_out_of_its_own() -> anyhow::Result<()> {
    let recording = recording("subagents")?;
    let home = fixtures().join("subagents-home");
    let decode_with = |mut decoder: ot_agents::hermes::HermesDecoder| -> Vec<AgentEvent> {
        recording
            .stdout
            .iter()
            .flat_map(|line| ot_agents::Decoder::decode(&mut decoder, line))
            .collect()
    };
    let events = decode_with(ot_agents::hermes::HermesDecoder::with_children_since(
        Some(&home),
        0.0,
    ));
    let (alpha, beta) = ("20261223_161712_faef58", "20261223_161712_6cfd7f");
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
    let call = Some("call_2gk2zs79".to_owned());
    assert_eq!(started, [(beta, call.clone()), (alpha, call)]);
    assert_eq!(ended.len(), 2, "{ended:?}");
    assert_eq!(own_calls, ["delegate_task"]);
    for (id, word) in [(alpha, "alpha-done"), (beta, "beta-done")] {
        let timeline = &steps[id];
        assert!(
            timeline.iter().any(|e| matches!(
                e,
                AgentEvent::ToolCall { name, input, .. }
                    if name == "terminal"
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
        let other = if word == "alpha-done" {
            "beta-done"
        } else {
            "alpha-done"
        };
        assert!(!format!("{timeline:?}").contains(other), "{id}");
    }
    // The children's steps come before the call's own result, which ends the wait.
    let result_at = events
        .iter()
        .position(|e| matches!(e, AgentEvent::ToolResult { id, .. } if id == "call_2gk2zs79"));
    let last_child = events.iter().rposition(|e| {
        matches!(
            e,
            AgentEvent::Subagent { .. } | AgentEvent::SubagentEnded { .. }
        )
    });
    assert!(last_child < result_at, "{last_child:?} {result_at:?}");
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
    let plain = decode_with(ot_agents::hermes::HermesDecoder::default());
    assert!(end(&events).is_some());
    assert_eq!(end(&events), end(&plain));
    assert!(
        plain.iter().all(|e| !matches!(
            e,
            AgentEvent::SubagentStarted { .. } | AgentEvent::Subagent { .. }
        )),
        "no store, no children"
    );
    // A run that started after the children did finds none of them.
    let later = decode_with(ot_agents::hermes::HermesDecoder::with_children_since(
        Some(&home),
        f64::MAX,
    ));
    assert!(
        later
            .iter()
            .all(|e| !matches!(e, AgentEvent::SubagentStarted { .. })),
        "an earlier turn's children are not this run's"
    );
    Ok(())
}
