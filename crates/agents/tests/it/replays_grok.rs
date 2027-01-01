//! The Grok driver against the recorded sessions in `fixtures/replays/grok` (grok 1.0.92, its one
//! model grok-4.7). There is no `multi-dir`: a headless grok session works only in its cwd.

use std::path::{Path, PathBuf};

use anyhow::Context as _;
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
            "multi-tool"
            | "full-access"
            | "slow-command"
            | "subagents"
            | "subagents-background" => RunRequest {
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
        program: ot_platform::shell::sh_here().into(),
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

/// Plan 01a29b70: a full-access turn that starts two subagents at once (grok 1.0.116). The
/// stream carries the children's thoughts, calls, usage and tool lists inline with nothing to
/// say whose they are; each child is read from its `updates.jsonl` and the parent's
/// `subagents/<id>/meta.json` (the fixture's `subagents-home`).
#[test]
fn a_run_keeps_each_subagents_steps_apart_and_out_of_its_own() -> anyhow::Result<()> {
    let recording = recording("subagents")?;
    let decode_with = |mut decoder: ot_agents::grok::GrokDecoder| -> Vec<AgentEvent> {
        recording
            .stdout
            .iter()
            .flat_map(|line| ot_agents::Decoder::decode(&mut decoder, line))
            .collect()
    };
    let sessions =
        ot_agents::grok::children::GrokSessions::new(&fixtures().join("subagents-home"), FIRST);
    let events = decode_with(ot_agents::grok::GrokDecoder::with_children(sessions));
    let alpha = "01a29ba8-283b-7392-953d-cc4c78676bb0";
    let beta = "01a29ba8-283c-7482-a0d1-bb9efeafc065";
    let mut started = Vec::new();
    let mut ended = Vec::new();
    let mut steps: std::collections::BTreeMap<&str, Vec<&AgentEvent>> = Default::default();
    let mut own_calls = Vec::new();
    let mut own_thinking = Vec::new();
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
                assert!(!ended.contains(&id.as_str()), "{id}: a step after its end");
                steps.entry(id.as_str()).or_default().push(event);
            }
            AgentEvent::SubagentEnded { id, outcome } => {
                assert_eq!(*outcome, ot_agents::SubagentOutcome::Completed);
                ended.push(id.as_str());
            }
            AgentEvent::ToolCall { name, .. } => own_calls.push(name.as_str()),
            AgentEvent::Thinking(text) => own_thinking.push(text.as_str()),
            _ => {}
        }
    }
    // Each is linked to its own spawn call by its prompt, while the calls still run.
    let spawn = |n: u8| Some(format!("call-438faa6b-9ce9-4e77-8cde-5291184905a1-{n}"));
    let mut sorted = started.clone();
    sorted.sort();
    assert_eq!(
        sorted,
        [
            (alpha, spawn(0), "Subagent A echo alpha"),
            (beta, spawn(1), "Subagent B echo beta"),
        ]
    );
    assert_eq!(ended.len(), 2, "{ended:?}");
    // The run's own calls are the two spawns; the children's commands are theirs.
    assert_eq!(own_calls, ["spawn_subagent", "spawn_subagent"]);
    assert!(
        own_thinking
            .iter()
            .all(|t| !t.contains("run a shell command")),
        "a child's thinking in the run's timeline: {own_thinking:?}"
    );
    for (id, word) in [(alpha, "alpha-from-A"), (beta, "beta-from-B")] {
        let timeline = &steps[id];
        assert!(
            timeline.iter().any(|e| matches!(
                e,
                AgentEvent::ToolCall { name, input, .. }
                    if name == "run_terminal_command"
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
            matches!(timeline.last(), Some(AgentEvent::Text(t)) if t == word),
            "{id}: {timeline:?}"
        );
    }
    // The run's cost and tokens are what a decoder without children reports: `end` counts the
    // children's calls in, as before.
    let end = |events: &[AgentEvent]| {
        events.iter().find_map(|e| match e {
            AgentEvent::Finished {
                outcome,
                result,
                cost_usd,
                usage,
                turns,
                ..
            } => Some(((outcome.clone(), *cost_usd, *usage, *turns), result.clone())),
            _ => None,
        })
    };
    let plain = decode_with(ot_agents::grok::GrokDecoder::default());
    let (own, result) = end(&events).ok_or_else(|| anyhow::anyhow!("no end"))?;
    let (plain_own, plain_result) = end(&plain).ok_or_else(|| anyhow::anyhow!("no end"))?;
    assert_eq!(own, plain_own);
    // The answer is the run's own: without children, the children's replies ran into it.
    assert_eq!(
        result.as_deref(),
        Some("Subagent A printed `alpha-from-A`.\n\nSubagent B printed `beta-from-B`.")
    );
    assert!(plain_result.is_some_and(|r| r.starts_with("beta-from-B")));
    // The children's tool lists do not replace the run's.
    let last_commands = events.iter().rev().find_map(|e| match e {
        AgentEvent::Commands(commands) => Some(commands.clone()),
        _ => None,
    });
    let plain_first = plain.iter().find_map(|e| match e {
        AgentEvent::Commands(commands) => Some(commands.clone()),
        _ => None,
    });
    assert_eq!(last_commands, plain_first);
    Ok(())
}

/// A `spawn_subagent` call with `background: true` (grok 1.0.116) returns at once, and the
/// child then streams between the parent's own events. The card comes with the spawn, and the
/// answer is what the parent's own record holds.
#[test]
fn a_background_subagent_is_reported_at_once_and_kept_out_of_the_answer() -> anyhow::Result<()> {
    let recording = recording("subagents-background")?;
    let sessions = ot_agents::grok::children::GrokSessions::new(
        &fixtures().join("subagents-background-home"),
        FIRST,
    );
    let mut decoder = ot_agents::grok::GrokDecoder::with_children(sessions);
    let events: Vec<AgentEvent> = recording
        .stdout
        .iter()
        .flat_map(|line| ot_agents::Decoder::decode(&mut decoder, line))
        .collect();
    let child = "00000000-0000-4000-8000-000000000003";
    let position = |found: &dyn Fn(&AgentEvent) -> bool| events.iter().position(found);

    let started = position(&|e| {
        matches!(e, AgentEvent::SubagentStarted { id, call_id: Some(call), .. }
            if id == child && call.ends_with("-0"))
    });
    let echoed = position(
        &|e| matches!(e, AgentEvent::ToolResult { output, .. } if output.trim() == "parent-busy"),
    );
    let finished_at = position(&|e| matches!(e, AgentEvent::Finished { .. }));
    assert!(
        started.is_some() && started < echoed,
        "{started:?} {echoed:?}"
    );
    assert!(echoed < finished_at);
    let ended = position(&|e| matches!(e, AgentEvent::SubagentEnded { .. }));
    assert!(ended.is_some() && ended < finished_at);

    let steps: Vec<&AgentEvent> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Subagent { id, event } if id == child => Some(&**event),
            _ => None,
        })
        .collect();
    assert!(
        steps
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolResult { output, .. }
            if output.trim() == "bg-done")),
        "{steps:?}"
    );
    assert!(matches!(steps.last(), Some(AgentEvent::Text(t)) if t == "bg-done"));

    assert_eq!(
        tools(&events),
        [
            "spawn_subagent",
            "run_terminal_command",
            "get_command_or_subagent_output"
        ]
    );
    let texts: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        texts,
        [
            "I'll start the background subagent, run `echo parent-busy` while it sleeps, then wait for both outputs.",
            "The parent command printed `parent-busy`. Waiting for the background subagent to finish.",
            "parent-busy bg-done",
        ]
    );
    assert_eq!(
        finished(&events),
        Some((&Outcome::Success, Some("parent-busy bg-done")))
    );
    let live: String = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::TextDelta(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(!live.contains("run that command"), "{live}");
    assert!(live.ends_with("parent-busy bg-done"), "{live}");
    assert!(
        events.iter().all(|e| !matches!(e, AgentEvent::Thinking(t)
            if t.contains("run a specific shell command") || t.contains("only the command's stdout"))),
        "a child's thinking in the run's timeline"
    );
    Ok(())
}

/// grok can print a call before the record of whoever made it holds it (seen live on 1.0.116:
/// the child's `sleep 20`). The call waits, so the child's is never taken as the run's and its
/// text never ends a segment of the run's.
#[test]
fn a_childs_record_that_lags_does_not_let_its_call_or_text_in() -> anyhow::Result<()> {
    let recording = recording("subagents-background")?;
    let home = tempfile::tempdir()?;
    let folder = Path::new("sessions/%3CCWD%3E");
    let child = "00000000-0000-4000-8000-000000000003";
    for file in [
        format!("{FIRST}/updates.jsonl"),
        format!("{FIRST}/subagents/{child}/meta.json"),
        format!("{child}/updates.jsonl"),
    ] {
        let to = home.path().join(folder).join(&file);
        std::fs::create_dir_all(to.parent().context("a parent folder")?)?;
        let from = fixtures()
            .join("subagents-background-home")
            .join(folder)
            .join(&file);
        std::fs::copy(from, to)?;
    }
    let record = home.path().join(folder).join(child).join("updates.jsonl");
    let whole = std::fs::read_to_string(&record)?;
    // The child's record as it stood before its own call.
    let lagging: String = whole
        .lines()
        .take_while(|line| !line.contains("\"tool_call\""))
        .map(|line| format!("{line}\n"))
        .collect();
    assert!(lagging.len() < whole.len());
    std::fs::write(&record, &lagging)?;

    let sessions = ot_agents::grok::children::GrokSessions::new(home.path(), FIRST);
    let mut decoder = ot_agents::grok::GrokDecoder::with_children(sessions);
    let mut events = Vec::new();
    for line in &recording.stdout {
        events.extend(ot_agents::Decoder::decode(&mut decoder, line));
        if line.contains("\"tool_call\"") && line.contains("sleep 20; echo bg-done") {
            // The record catches up while the stream is silent.
            std::fs::write(&record, &whole)?;
            events.extend(ot_agents::Decoder::idle(&mut decoder));
        }
    }
    assert_eq!(
        tools(&events),
        [
            "spawn_subagent",
            "run_terminal_command",
            "get_command_or_subagent_output"
        ]
    );
    let texts: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        texts,
        [
            "I'll start the background subagent, run `echo parent-busy` while it sleeps, then wait for both outputs.",
            "The parent command printed `parent-busy`. Waiting for the background subagent to finish.",
            "parent-busy bg-done",
        ]
    );
    Ok(())
}
