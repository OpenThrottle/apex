//! The Cursor driver against the recorded sessions in `fixtures/replays/cursor` (cursor-agent
//! 2026.11.22). There is no `fork` recording: cursor-agent cannot fork a chat.

use std::path::{Path, PathBuf};

use ot_agents::cursor::CursorDriver;
use ot_agents::cursor::events::{Line, parse_line};
use ot_agents::record::{swap_args, turn_swaps};
use ot_agents::replay::Recording;
use ot_agents::{
    AgentDriver, AgentEvent, CommandSpec, Open, Outcome, PermissionMode, RunRequest, Session,
    TokenUsage,
};
use uuid::Uuid;

const SESSION: &str = "00000000-0000-4000-8000-000000000001";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/replays/cursor")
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
    anyhow::ensure!(
        recordings.len() >= 13,
        "expected the 11 v1 scenarios and the chat ones"
    );
    Ok(recordings)
}

fn recording(scenario: &str) -> anyhow::Result<Recording> {
    Ok(Recording::load(
        &fixtures().join(format!("{scenario}.ndjson")),
    )?)
}

fn decode(recording: &Recording) -> Vec<AgentEvent> {
    decode_lines(&recording.stdout)
}

fn decode_lines(lines: &[String]) -> Vec<AgentEvent> {
    let mut decoder = CursorDriver::default().decoder();
    lines.iter().flat_map(|line| decoder.decode(line)).collect()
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

fn texts(events: &[AgentEvent]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn deltas(events: &[AgentEvent]) -> String {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::TextDelta(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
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
    let session = Uuid::parse_str(SESSION)?;
    let request = |prompt: &str| RunRequest {
        cwd: Some(PathBuf::from("<CWD>")),
        ..RunRequest::new(prompt, session)
    };
    for recording in recordings()? {
        let prompt = recording.argv.last().cloned().unwrap_or_default();
        let expected = match recording.header.scenario.as_str() {
            "accept-edits" => RunRequest {
                permission: PermissionMode::AcceptEdits,
                ..request(&prompt)
            },
            "multi-tool" | "full-access" | "slow-command" => RunRequest {
                permission: PermissionMode::Bypass,
                ..request(&prompt)
            },
            "multi-dir" => RunRequest {
                add_dirs: vec![PathBuf::from("<EXTRA1>")],
                ..request(&prompt)
            },
            // The staged picture's folder is the last `--add-dir`.
            "image" => RunRequest {
                add_dirs: recording
                    .argv
                    .iter()
                    .zip(recording.argv.iter().skip(1))
                    .filter(|(flag, dir)| *flag == "--add-dir" && *dir != "<CWD>")
                    .map(|(_, dir)| PathBuf::from(dir))
                    .collect(),
                ..request(&prompt)
            },
            "error" => RunRequest {
                model: Some("not-a-real-model".to_owned()),
                ..request(&prompt)
            },
            "resume.turn-2" => RunRequest {
                session: Session::Resume(SESSION.to_owned()),
                ..request(&prompt)
            },
            // The Auto live tests: accept-edits with the scenario's swap (plan 01a29438).
            "auto-review.turn-1" => RunRequest {
                permission: PermissionMode::AcceptEdits,
                ..request(&prompt)
            },
            "auto-review.turn-2" => RunRequest {
                permission: PermissionMode::AcceptEdits,
                session: Session::Resume(SESSION.to_owned()),
                ..request(&prompt)
            },
            _ => request(&prompt),
        };
        let mut args = CursorDriver::args(&expected);
        swap_args(&mut args, turn_swaps("cursor", &recording.header.scenario))
            .map_err(anyhow::Error::msg)?;
        assert_eq!(args, recording.argv, "{}", recording.header.scenario);
    }
    // The system prompt is a prefix: the recorded prompt is the adapted one.
    let adapted = RunRequest {
        append_system_prompt: Some("You are terse. Always answer in uppercase.".to_owned()),
        ..request("Say hello.")
    };
    let spec = CursorDriver::default()
        .command(&adapted)
        .map_err(anyhow::Error::msg)?;
    let args: Vec<String> = spec
        .args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(args, recording("system-prompt")?.argv);
    Ok(())
}

#[test]
fn scenarios_decode_to_the_right_events() -> anyhow::Result<()> {
    for recording in recordings()? {
        let events = decode(&recording);
        let scenario = recording.header.scenario.as_str();
        // The CLI assigns the chat id, and every run that started reports it first.
        if scenario != "error" {
            assert!(
                matches!(events.first(), Some(AgentEvent::SessionStarted { session_id, .. }) if session_id == SESSION),
                "{scenario}"
            );
        }
        // A run that reached its `result` ends exactly once; the others are left to the runner.
        let expected = usize::from(!matches!(scenario, "error" | "interrupt"));
        assert_eq!(count_finished(&events), expected, "{scenario}");
    }

    // The streamed text is the answer, and the final consolidated segment repeats it once.
    let simple = decode(&recording("simple-turn")?);
    assert_eq!(deltas(&simple), "pong");
    assert_eq!(texts(&simple), ["pong"]);
    assert_eq!(finished(&simple), Some((&Outcome::Success, Some("pong"))));

    let resumed = decode(&recording("resume.turn-2")?);
    assert_eq!(finished(&resumed).and_then(|(_, r)| r), Some("heron"));

    // Supervised is read-only: the model declines the write and nothing is denied by a tool.
    let denied = decode(&recording("permission-denied")?);
    assert!(tools(&denied).is_empty());
    assert_eq!(finished(&denied).and_then(|(_, r)| r), Some("denied."));

    // Accept-edits writes; full access runs the shell.
    let edits = decode(&recording("accept-edits")?);
    assert_eq!(tools(&edits), ["edit"]);
    // The answer is the last segment, not the narration glued before it in `result.result`.
    assert_eq!(finished(&edits).and_then(|(_, r)| r), Some("done"));
    assert_eq!(tools(&decode(&recording("full-access")?)), ["shell"]);
    assert!(tools(&decode(&recording("multi-tool")?)).contains(&"shell"));
    let read = decode(&recording("tool-use")?);
    assert_eq!(tools(&read).last(), Some(&"read"));
    assert!(read.iter().any(|e| matches!(
        e,
        AgentEvent::ToolResult { output, is_error: false, .. } if output.starts_with("# Replay fixture notes")
    )));

    // Thinking arrives in deltas and is sent whole when it completes.
    let thinking = decode(&recording("thinking")?);
    assert!(
        thinking
            .iter()
            .any(|e| matches!(e, AgentEvent::Thinking(t) if !t.is_empty()))
    );
    assert_eq!(finished(&thinking).and_then(|(_, r)| r), Some("1289"));
    Ok(())
}

#[test]
fn a_rejected_shell_command_is_a_permission_denial() {
    // Agent mode without `--force` (accept-edits), measured on 2026.11.22: the shell command is
    // refused before it runs.
    let line = r#"{"type":"tool_call","subtype":"completed","call_id":"call-1","tool_call":{"shellToolCall":{"args":{"command":"touch ran.txt"},"result":{"rejected":{"command":"touch ran.txt","reason":"","isReadonly":false}}},"toolCallId":"call-1"},"session_id":"s"}"#;
    let events = decode_lines(&[line.to_owned()]);
    assert!(matches!(
        &events[..],
        [
            AgentEvent::ToolCall { name, .. },
            AgentEvent::ToolResult { is_error: true, .. },
            AgentEvent::PermissionDenied { tool, .. },
        ] if name == "shell" && tool == "shell"
    ));
}

#[test]
fn usage_keeps_the_cache_apart_and_the_last_call_only_without_tools() -> anyhow::Result<()> {
    let usage = |scenario: &str| -> anyhow::Result<(Option<TokenUsage>, Option<TokenUsage>)> {
        decode(&recording(scenario)?)
            .into_iter()
            .find_map(|e| match e {
                AgentEvent::Finished {
                    usage,
                    last_call_usage,
                    ..
                } => Some((usage, last_call_usage)),
                _ => None,
            })
            .ok_or_else(|| anyhow::anyhow!("{scenario}: no finish"))
    };
    let (total, last) = usage("simple-turn")?;
    let expected = TokenUsage {
        input: 10_515,
        output: 27,
        cache_read: 4_224,
        cache_creation: 0,
    };
    assert_eq!(total, Some(expected));
    assert_eq!(
        last,
        Some(expected),
        "one model call: its usage is the last call's"
    );
    let (total, last) = usage("tool-use")?;
    assert!(total.is_some());
    assert_eq!(last, None, "a tool call means more than one model call");
    Ok(())
}

/// The real process path, with `sh` replaying a recording's stdout, stderr and exit code.
async fn replay_through_process(scenario: &str) -> anyhow::Result<Vec<AgentEvent>> {
    let recording = recording(scenario)?;
    let dir = tempfile::tempdir()?;
    let stdout = dir.path().join("stdout");
    let stderr = dir.path().join("stderr");
    std::fs::write(&stdout, recording.stdout.join("\n"))?;
    std::fs::write(&stderr, &recording.stderr)?;
    let script = format!(
        "cat '{}'; cat '{}' >&2; exit {}",
        stdout.display(),
        stderr.display(),
        recording.exit_code.unwrap_or(143)
    );
    let spec = CommandSpec {
        program: ot_platform::shell::sh_here().into(),
        args: vec!["-c".into(), script.into()],
        cwd: None,
        env: Vec::new(),
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    ot_agents::process::run(&CursorDriver::default(), spec, tx, None).await?;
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
    // An unknown model is refused on stderr with exit 1: the runner reports that text.
    let error = replay_through_process("error").await?;
    assert!(matches!(
        finished(&error),
        Some((Outcome::Error { message }, None)) if message.contains("Cannot use this model")
    ));
    // SIGTERM mid-answer: exit 143 and no result.
    let killed = replay_through_process("interrupt").await?;
    assert!(
        matches!(finished(&killed), Some((Outcome::Error { message }, None)) if message.contains("143"))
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
