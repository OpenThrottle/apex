//! The Antigravity driver against the recorded sessions in `fixtures/replays/antigravity` (agy
//! 1.5.21, recorded by apex).

use std::path::{Path, PathBuf};

use ot_agents::antigravity::AntigravityDriver;
use ot_agents::antigravity::events::{Line, parse_line};
use ot_agents::record::{swap_args, turn_swaps};
use ot_agents::replay::Recording;
use ot_agents::{
    AgentDriver, AgentEvent, CommandSpec, Open, Outcome, PermissionMode, RunRequest, Session,
    TokenUsage,
};
use uuid::Uuid;

const SESSION: &str = "00000000-0000-4000-8000-000000000001";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/replays/antigravity")
}

fn recordings() -> anyhow::Result<Vec<Recording>> {
    let mut paths: Vec<_> = std::fs::read_dir(fixtures())?
        .map(|e| e.map(|e| e.path()))
        .collect::<Result<_, _>>()?;
    paths.sort();
    let recordings: Vec<Recording> = paths
        .iter()
        .filter(|p| p.extension().is_some_and(|e| e == "ndjson"))
        // The steered turn is over ACP, not this headless protocol: `replays_steer` reads it.
        .filter(|p| p.file_stem().is_none_or(|stem| stem != "steer"))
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
    let mut decoder = AntigravityDriver::default().decoder();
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

fn usage_of(events: &[AgentEvent]) -> Option<(Option<TokenUsage>, Option<TokenUsage>)> {
    events.iter().find_map(|e| match e {
        AgentEvent::Finished {
            usage,
            last_call_usage,
            ..
        } => Some((*usage, *last_call_usage)),
        _ => None,
    })
}

fn text_of(events: &[AgentEvent]) -> String {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn every_recorded_line_parses_with_nothing_unknown() -> anyhow::Result<()> {
    let mut lines = 0;
    for recording in recordings()? {
        for line in &recording.stdout {
            match parse_line(line) {
                None => {}
                Some(Line::Noise(text)) => {
                    anyhow::bail!("{}: not an event: {text}", recording.header.scenario)
                }
                Some(Line::Event(event)) => match *event {
                    Open::Unknown(raw) => anyhow::bail!(
                        "{}: unknown or mis-shaped event: {raw}",
                        recording.header.scenario
                    ),
                    Open::Known(event) => {
                        if let Some(unknown) = event.unknown_step() {
                            anyhow::bail!(
                                "{}: unknown or mis-shaped step: {unknown}",
                                recording.header.scenario
                            );
                        }
                        lines += 1;
                    }
                },
            }
        }
    }
    assert!(lines > 50, "parsed {lines} events");
    Ok(())
}

#[test]
fn argv_matches_every_recording() -> anyhow::Result<()> {
    let driver = AntigravityDriver {
        program: "agy".into(),
    };
    let request = |prompt: &str| RunRequest {
        cwd: Some(PathBuf::from("<CWD>")),
        ..RunRequest::new(prompt, Uuid::parse_str(SESSION).unwrap_or_default())
    };
    for recording in recordings()? {
        let prompt = recording.argv.get(1).cloned().unwrap_or_default();
        let expected = match recording.header.scenario.as_str() {
            "accept-edits" => RunRequest {
                permission: PermissionMode::AcceptEdits,
                ..request(&prompt)
            },
            "multi-tool" | "full-access" | "slow-command" | "subagents" => RunRequest {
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
            // The recording holds the prompt after the prefix; the request has it before.
            "system-prompt" => RunRequest {
                append_system_prompt: Some("You are terse. Always answer in uppercase.".to_owned()),
                ..request("Say hello.")
            },
            "thinking" => RunRequest {
                effort: Some("xhigh".to_owned()),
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
            "steer" => RunRequest {
                permission_prompts: true,
                steerable: true,
                ..request(&prompt)
            },
            _ => request(&prompt),
        };
        let spec = driver.command(&expected).map_err(anyhow::Error::msg)?;
        let mut args: Vec<String> = spec
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        swap_args(
            &mut args,
            turn_swaps("antigravity", &recording.header.scenario),
        )
        .map_err(anyhow::Error::msg)?;
        assert_eq!(args, recording.argv, "{}", recording.header.scenario);
        assert_eq!(spec.cwd.as_deref(), Some(Path::new("<CWD>")));
    }
    Ok(())
}

#[test]
fn scenarios_decode_to_the_right_events() -> anyhow::Result<()> {
    let simple = decode(&recording("simple-turn")?);
    assert!(
        matches!(&simple[0], AgentEvent::SessionStarted { session_id, .. } if session_id == SESSION)
    );
    assert!(simple.contains(&AgentEvent::Text("pong".to_owned())));
    assert!(simple.contains(&AgentEvent::TextDelta("pong".to_owned())));
    assert_eq!(finished(&simple), Some((&Outcome::Success, Some("pong"))));

    // A rejected model: no conversation, the result is the error, and it is the only end.
    let error = decode(&recording("error")?);
    assert_eq!(count_finished(&error), 1);
    assert!(
        matches!(finished(&error), Some((Outcome::Error { message }, None)) if message.contains("not-a-real-model"))
    );

    let tools = decode(&recording("tool-use")?);
    let call = tools.iter().find_map(|e| match e {
        AgentEvent::ToolCall { id, name, input } => Some((id.clone(), name.clone(), input.clone())),
        _ => None,
    });
    let (id, name, input) = call.ok_or_else(|| anyhow::anyhow!("no tool call"))?;
    assert_eq!(name, "read_file");
    assert!(
        input["Path"]
            .as_str()
            .is_some_and(|p| p.ends_with("notes.md"))
    );
    assert!(tools.iter().any(|e| matches!(
        e,
        AgentEvent::ToolResult { id: r, is_error: false, output } if *r == id && output.contains("bytes")
    )));
    assert_eq!(
        finished(&tools),
        Some((&Outcome::Success, Some("# Replay fixture notes")))
    );

    // A shell command and a read, in one turn, with full access.
    let multi_tool = decode(&recording("multi-tool")?);
    assert!(multi_tool.iter().any(
        |e| matches!(e, AgentEvent::ToolResult { output, .. } if output.contains("notes.md"))
    ));
    assert!(
        multi_tool
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolCall { name, .. } if name == "run_command"))
    );
    assert_eq!(finished(&multi_tool), Some((&Outcome::Success, Some("1"))));

    // Default mode refuses the write: an error result, one PermissionDenied, and a turn that ends
    // `SUCCESS` with no answer.
    let denied = decode(&recording("permission-denied")?);
    assert!(denied.iter().any(|e| matches!(
        e,
        AgentEvent::ToolResult { is_error: true, output, .. } if output.contains("permission check failed")
    )));
    let denials: Vec<_> = denied
        .iter()
        .filter(|e| matches!(e, AgentEvent::PermissionDenied { .. }))
        .collect();
    assert_eq!(denials.len(), 1);
    assert!(matches!(
        denials[0],
        AgentEvent::PermissionDenied { tool, .. } if tool == "write_file"
    ));
    assert_eq!(finished(&denied), Some((&Outcome::Success, None)));
    assert_eq!(text_of(&denied), "");

    let accept = decode(&recording("accept-edits")?);
    assert!(accept.iter().any(
        |e| matches!(e, AgentEvent::ToolCall { name, input, .. } if name == "write_file" && input["Path"].as_str().is_some_and(|p| p.ends_with("out.txt")))
    ));
    assert!(
        !accept
            .iter()
            .any(|e| matches!(e, AgentEvent::PermissionDenied { .. }))
    );
    assert_eq!(finished(&accept), Some((&Outcome::Success, Some("done"))));

    // An extra directory is readable.
    let dir = decode(&recording("multi-dir")?);
    assert!(dir.iter().any(|e| matches!(
        e,
        AgentEvent::ToolCall { input, .. } if input["Path"].as_str().is_some_and(|p| p.starts_with("<EXTRA1>"))
    )));
    assert_eq!(
        finished(&dir),
        Some((&Outcome::Success, Some("# Extra directory notes")))
    );

    let full = decode(&recording("full-access")?);
    assert!(full.iter().any(|e| matches!(
        e,
        AgentEvent::ToolResult { is_error: false, output, .. } if output.contains("hello")
    )));
    assert_eq!(finished(&full), Some((&Outcome::Success, Some("done"))));

    // The system prompt rides in the prompt, not the stream.
    let persona = decode(&recording("system-prompt")?);
    assert_eq!(finished(&persona).and_then(|f| f.1), Some("HELLO."));

    // Thinking is not in the stream, only its token count (inside the output count).
    let thinking = decode(&recording("thinking")?);
    assert!(
        !thinking
            .iter()
            .any(|e| matches!(e, AgentEvent::Thinking(_)))
    );
    assert_eq!(finished(&thinking).and_then(|f| f.1), Some("1289"));

    let first = decode(&recording("resume.turn-1")?);
    let resumed = decode(&recording("resume.turn-2")?);
    assert_eq!(
        first[0], resumed[0],
        "the resumed turn reports the same conversation"
    );
    assert_eq!(finished(&resumed).and_then(|f| f.1), Some("heron"));
    // The history marker of a resumed conversation is kept, not shown.
    assert!(
        resumed
            .iter()
            .any(|e| matches!(e, AgentEvent::Other { kind, .. } if kind == "step/system_message"))
    );

    // SIGTERM: agy still writes a result, `ERROR` "interrupted", with the text so far.
    let interrupted = decode(&recording("interrupt")?);
    assert_eq!(count_finished(&interrupted), 1);
    assert!(
        matches!(finished(&interrupted), Some((Outcome::Error { message }, None)) if message == "interrupted")
    );
    assert!(text_of(&interrupted).starts_with("1\n2\n3"));

    for recording in recordings()? {
        let events = decode(&recording);
        assert!(
            count_finished(&events) <= 1,
            "{}",
            recording.header.scenario
        );
        for event in events {
            if let AgentEvent::Other { kind, .. } = &event {
                assert!(
                    !kind.starts_with("unknown")
                        && !kind.starts_with("malformed")
                        && kind != "noise",
                    "{}: {event:?}",
                    recording.header.scenario
                );
            }
        }
    }
    Ok(())
}

#[test]
fn a_finished_turn_reports_the_turn_usage_and_the_last_calls() -> anyhow::Result<()> {
    // simple-turn: one model call, so the turn's usage is the last call's.
    let (usage, last) = usage_of(&decode(&recording("simple-turn")?))
        .ok_or_else(|| anyhow::anyhow!("no finish"))?;
    let expected = TokenUsage {
        input: 10_099,
        output: 23,
        cache_read: 0,
        cache_creation: 0,
    };
    assert_eq!(usage, Some(expected));
    assert_eq!(last, Some(expected));

    // tool-use: two calls. The turn sums them; the last call is the one after the tool, whose
    // prompt is its uncached input plus what it read from the cache.
    let (usage, last) =
        usage_of(&decode(&recording("tool-use")?)).ok_or_else(|| anyhow::anyhow!("no finish"))?;
    assert_eq!(
        usage,
        Some(TokenUsage {
            input: 12_397,
            output: 221,
            cache_read: 8_048,
            cache_creation: 0
        })
    );
    assert_eq!(
        last,
        Some(TokenUsage {
            input: 2_300,
            output: 87,
            cache_read: 8_048,
            cache_creation: 0
        })
    );
    assert_eq!(last.map(|u| u.prompt_tokens()), Some(2_300 + 8_048));

    // A run that never reached a model reports none.
    assert_eq!(
        usage_of(&decode(&recording("error")?)),
        Some((None, None)),
        "a rejected model has no usage"
    );
    Ok(())
}

/// The real process path, with `sh` replaying a recording's stdout and exit code.
async fn replay_through_process(scenario: &str) -> anyhow::Result<Vec<AgentEvent>> {
    let recording = recording(scenario)?;
    let dir = std::env::temp_dir().join(format!("ot-agents-agy-{}", Uuid::now_v7()));
    std::fs::create_dir_all(&dir)?;
    let stdout = dir.join("stdout");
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
    ot_agents::process::run(&AntigravityDriver::default(), spec, tx, None).await?;
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    std::fs::remove_dir_all(&dir)?;
    Ok(events)
}

#[tokio::test]
async fn a_process_run_ends_with_exactly_one_finished() -> anyhow::Result<()> {
    for scenario in ["simple-turn", "error", "tool-use", "interrupt"] {
        let done = replay_through_process(scenario).await?;
        assert_eq!(count_finished(&done), 1, "{scenario}");
    }
    let done = replay_through_process("simple-turn").await?;
    assert_eq!(finished(&done), Some((&Outcome::Success, Some("pong"))));

    // A non-zero exit after the result is still the result's outcome, not a second end.
    let rejected = replay_through_process("error").await?;
    assert!(matches!(
        finished(&rejected),
        Some((Outcome::Error { message }, None)) if message.contains("invalid model selection")
    ));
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

/// Plan 01a29b70: a full-access turn that starts two subagents (agy 1.6.1). The stream shows
/// each `invoke_subagent` step and the child's conversation; its steps come from the child's
/// `transcript.jsonl` (the fixture's `subagents-home`, a Gemini home).
#[test]
fn a_run_keeps_each_subagents_steps_apart_and_its_own_cost() -> anyhow::Result<()> {
    let recording = recording("subagents")?;
    let decode_with = |mut decoder: ot_agents::antigravity::AntigravityDecoder| {
        recording
            .stdout
            .iter()
            .flat_map(|line| ot_agents::Decoder::decode(&mut decoder, line))
            .collect::<Vec<AgentEvent>>()
    };
    let events = decode_with(ot_agents::antigravity::AntigravityDecoder::with_children(
        Some(fixtures().join("subagents-home")),
    ));
    let alpha = "a6459954-e859-4c03-8c3e-42512e8bb2df";
    let beta = "f8fecc08-d26e-4384-b8e1-e23572d7e0d1";
    let mut started = Vec::new();
    let mut steps: std::collections::BTreeMap<&str, Vec<&AgentEvent>> = Default::default();
    let mut own_calls = Vec::new();
    for event in &events {
        match event {
            AgentEvent::SubagentStarted {
                id,
                call_id,
                title,
                prompt,
                ..
            } => {
                assert!(prompt.as_deref().is_some_and(|p| p.contains("echo")));
                started.push((id.as_str(), call_id.clone(), title.as_str()));
            }
            AgentEvent::Subagent { id, event } => {
                assert!(
                    started.iter().any(|(s, _, _)| s == id),
                    "{id}: a step before its start"
                );
                steps.entry(id.as_str()).or_default().push(event);
            }
            AgentEvent::ToolCall { id, name, .. } => own_calls.push((id.as_str(), name.as_str())),
            _ => {}
        }
    }
    assert_eq!(
        started,
        [
            (alpha, Some("2".to_owned()), "Subagent A"),
            (beta, Some("3".to_owned()), "Subagent B"),
        ]
    );
    // Each starts under its `invoke_subagent` call, which is in the run's timeline.
    assert_eq!(
        own_calls,
        [("2", "invoke_subagent"), ("3", "invoke_subagent")]
    );
    // The transcript records no end: the turn's end ends them.
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AgentEvent::SubagentEnded { .. }))
    );
    for (id, word) in [(alpha, "alpha-from-A"), (beta, "beta-from-B")] {
        let timeline = &steps[id];
        assert!(
            timeline.iter().any(|e| matches!(
                e,
                AgentEvent::ToolCall { name, input, .. }
                    if name == "run_command"
                        && input["CommandLine"].as_str().is_some_and(|c| c.contains(word))
            )),
            "{id}: {timeline:?}"
        );
        assert!(
            timeline.iter().any(|e| matches!(
                e,
                AgentEvent::ToolResult { output, is_error: false, .. } if output.contains(word)
            )),
            "{id}: {timeline:?}"
        );
        let other = if id == alpha {
            "beta-from"
        } else {
            "alpha-from"
        };
        assert!(
            !format!("{timeline:?}").contains(other),
            "{id} holds the other's steps"
        );
    }
    // The run's end, its tokens among them, is what a decoder without children reports.
    let end = |events: &[AgentEvent]| {
        events
            .iter()
            .find(|e| matches!(e, AgentEvent::Finished { .. }))
            .cloned()
    };
    let plain = decode_with(ot_agents::antigravity::AntigravityDecoder::with_children(
        None,
    ));
    assert_eq!(end(&events), end(&plain));
    assert!(end(&events).is_some());
    Ok(())
}

/// Plan 01a29b70: a supervised run over ACP that starts two subagents (agy 1.6.1, recorded with
/// a small client of `agy acp`). Nothing is tagged: each child's calls carry ids of
/// `<its conversation>:call_…`, and its `invoke_subagent` call is the one whose prompt is the one
/// in the child's transcript (the fixture's `acp/subagents-home`).
#[test]
fn an_acp_run_keeps_each_subagents_calls_apart() -> anyhow::Result<()> {
    let recording = Recording::load(&fixtures().join("acp/subagents.ndjson"))?;
    let request = RunRequest {
        permission_prompts: true,
        cwd: Some(PathBuf::from(ot_platform::abs!("/tmp/w"))),
        ..RunRequest::new("start two subagents", Uuid::nil())
    };
    let run = ot_agents::acp::AcpRun::from_request(&request).map_err(anyhow::Error::msg)?;
    let mut decoder = ot_agents::antigravity::AntigravityDriver::acp_decoder(
        run,
        Some(fixtures().join("acp/subagents-home")),
    );
    let events: Vec<AgentEvent> = recording
        .stdout
        .iter()
        .flat_map(|line| ot_agents::Decoder::decode(&mut decoder, line))
        .collect();
    let alpha = "4b4132dc-8c24-4184-b1f8-c3e1371f99b0";
    let beta = "e5ce2699-9eff-451f-bc70-4084e9e586e2";
    let mut started = Vec::new();
    let mut steps: std::collections::BTreeMap<&str, Vec<&AgentEvent>> = Default::default();
    let mut own_calls = Vec::new();
    for event in &events {
        match event {
            AgentEvent::SubagentStarted {
                id,
                call_id,
                title,
                prompt,
                ..
            } => {
                assert!(prompt.as_deref().is_some_and(|p| p.contains("echo")));
                started.push((id.as_str(), call_id.clone(), title.as_str()));
            }
            AgentEvent::Subagent { id, event } => steps.entry(id.as_str()).or_default().push(event),
            AgentEvent::ToolCall { id, .. } => own_calls.push(id.as_str()),
            _ => {}
        }
    }
    let mut sorted = started.clone();
    sorted.sort();
    assert_eq!(
        sorted,
        [
            (
                alpha,
                Some("call_12377456733713467511".to_owned()),
                "Subagent A Runner"
            ),
            (
                beta,
                Some("call_12377456733713466954".to_owned()),
                "Subagent B Runner"
            ),
        ]
    );
    assert_eq!(
        own_calls,
        ["call_12377456733713467511", "call_12377456733713466954"]
    );
    for (id, word) in [(alpha, "alpha-from-A"), (beta, "beta-from-B")] {
        let timeline = &steps[id];
        assert!(
            timeline.iter().any(|e| matches!(
                e,
                AgentEvent::ToolResult { output, is_error: false, .. } if output.contains(word)
            )),
            "{id}: {timeline:?}"
        );
    }
    // Their permission requests still reach the app.
    let asked = events
        .iter()
        .filter(|e| matches!(e, AgentEvent::PermissionRequested { .. }))
        .count();
    assert_eq!(asked, 2);
    Ok(())
}
