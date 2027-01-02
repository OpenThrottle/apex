//! The Codex driver against the recorded sessions in `fixtures/replays/codex` (codex-cli 0.172.0;
//! `multi-tool` is v1's, from 0.167.0, because the host's `ls -la` output carries a user name).

use std::path::{Path, PathBuf};

use ot_agents::codex::CodexDriver;
use ot_agents::codex::events::{Line, parse_line};
use ot_agents::record::{swap_args, turn_swaps};
use ot_agents::replay::Recording;
use ot_agents::{
    AgentDriver, AgentEvent, CommandSpec, Open, Outcome, PermissionMode, RunRequest, Session,
    TokenUsage,
};
use uuid::Uuid;

const SESSION: &str = "00000000-0000-4000-8000-000000000001";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/replays/codex")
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
    let mut decoder = CodexDriver::default().decoder();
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
                        let unknown = event.unknown_items();
                        anyhow::ensure!(
                            unknown.is_empty(),
                            "{}: unknown items {unknown:?}",
                            recording.header.scenario
                        );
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
    let session = Uuid::parse_str(SESSION)?;
    let request = |prompt: &str| RunRequest::new(prompt, session);
    for recording in recordings()? {
        let prompt = recording.argv.last().cloned().unwrap_or_default();
        let expected = match recording.header.scenario.as_str() {
            "accept-edits" => RunRequest {
                permission: PermissionMode::AcceptEdits,
                ..request(&prompt)
            },
            "multi-tool" | "full-access" | "slow-command" | "subagents" => RunRequest {
                permission: PermissionMode::Bypass,
                ..request(&prompt)
            },
            "nested-subagents" | "slow-subagent" | "subagent-message" => RunRequest {
                permission: PermissionMode::Bypass,
                model: Some("gpt-6-luna".to_owned()),
                effort: Some("medium".to_owned()),
                ..request(&prompt)
            },
            "multi-dir" => RunRequest {
                add_dirs: vec![PathBuf::from("<EXTRA1>")],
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
            "fork.turn-2" => RunRequest {
                session: Session::Fork {
                    from: SESSION.to_owned(),
                    new: session,
                },
                ..request(&prompt)
            },
            "question.turn-1" => RunRequest {
                permission: PermissionMode::Bypass,
                ..request(&prompt)
            },
            "question.turn-2" => RunRequest {
                permission: PermissionMode::Bypass,
                session: Session::Resume(SESSION.to_owned()),
                ..request(&prompt)
            },
            "system-prompt" => RunRequest {
                append_system_prompt: Some("You are terse. Always answer in uppercase.".to_owned()),
                ..request(&prompt)
            },
            "thinking" => RunRequest {
                effort: Some("max".to_owned()),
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
        let mut args = CodexDriver::args(&expected);
        swap_args(&mut args, turn_swaps("codex", &recording.header.scenario))
            .map_err(anyhow::Error::msg)?;
        assert_eq!(args, recording.argv, "{}", recording.header.scenario);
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
    assert_eq!(finished(&simple), Some((&Outcome::Success, Some("pong"))));

    // The CLI's warning item is not the run's end; the stream error and turn.failed are one.
    let error = decode(&recording("error")?);
    assert_eq!(count_finished(&error), 1);
    assert!(
        matches!(finished(&error), Some((Outcome::Error { message }, None)) if message.contains("not supported"))
    );
    assert!(
        error
            .iter()
            .any(|e| matches!(e, AgentEvent::Other { kind, .. } if kind == "item/error"))
    );

    let tools = decode(&recording("tool-use")?);
    let call = tools.iter().find_map(|e| match e {
        AgentEvent::ToolCall { id, name, input } => Some((id.clone(), name.clone(), input.clone())),
        _ => None,
    });
    let (id, name, input) = call.ok_or_else(|| anyhow::anyhow!("no tool call"))?;
    assert_eq!(name, "command_execution");
    assert!(
        input["command"]
            .as_str()
            .is_some_and(|c| c.contains("notes.md"))
    );
    assert!(tools.iter().any(|e| matches!(
        e,
        AgentEvent::ToolResult { id: r, is_error: false, output } if *r == id && output.contains("# Replay fixture notes")
    )));
    assert_eq!(
        finished(&tools),
        Some((&Outcome::Success, Some("# Replay fixture notes")))
    );

    let multi_tool = decode(&recording("multi-tool")?);
    assert!(multi_tool.iter().any(
        |e| matches!(e, AgentEvent::ToolResult { output, .. } if output.contains("notes.md"))
    ));
    assert_eq!(finished(&multi_tool), Some((&Outcome::Success, Some("1"))));

    // Read-only: codex does not report a refusal as an item here; the model answers "denied".
    let denied = decode(&recording("permission-denied")?);
    assert_eq!(finished(&denied), Some((&Outcome::Success, Some("denied"))));

    let accept = decode(&recording("accept-edits")?);
    assert!(accept.iter().any(
        |e| matches!(e, AgentEvent::ToolCall { input, .. } if input["command"].as_str().is_some_and(|c| c.contains("out.txt")))
    ));
    assert!(
        !accept
            .iter()
            .any(|e| matches!(e, AgentEvent::PermissionDenied { .. }))
    );
    assert_eq!(finished(&accept).map(|f| f.0), Some(&Outcome::Success));

    // An extra directory is readable: the shell read of a file there succeeds.
    let dir = decode(&recording("multi-dir")?);
    assert!(dir.iter().any(
        |e| matches!(e, AgentEvent::ToolResult { is_error: false, output, .. } if output.contains("Extra directory notes"))
    ));
    assert_eq!(
        finished(&dir),
        Some((&Outcome::Success, Some("# Extra directory notes")))
    );

    let full = decode(&recording("full-access")?);
    assert!(full.iter().any(|e| matches!(
        e,
        AgentEvent::ToolResult {
            is_error: false,
            ..
        }
    )));
    assert_eq!(finished(&full).map(|f| f.0), Some(&Outcome::Success));

    // The system prompt rides in the argv, not the stream.
    let persona = decode(&recording("system-prompt")?);
    assert_eq!(finished(&persona).and_then(|f| f.1), Some("HELLO!"));

    // Thinking is not in the stream (no reasoning item without summaries), only its token count.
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
        "the resumed turn reports the same thread"
    );
    assert_eq!(finished(&resumed).and_then(|f| f.1), Some("heron"));

    // A fork reports a thread of its own and still remembers the source's context.
    let source = decode(&recording("fork.turn-1")?);
    let forked = decode(&recording("fork.turn-2")?);
    assert_ne!(source[0], forked[0], "the fork reports a new thread");
    assert_eq!(finished(&forked).and_then(|f| f.1), Some("heron"));

    let interrupted = decode(&recording("interrupt")?);
    assert_eq!(finished(&interrupted), None, "killed mid-run: no result");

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
fn a_finished_turn_splits_cached_input_and_keeps_the_last_call_only_without_tools()
-> anyhow::Result<()> {
    // simple-turn: input 14200 of which 10752 cached, output 5.
    let (usage, last) = usage_of(&decode(&recording("simple-turn")?))
        .ok_or_else(|| anyhow::anyhow!("no finish"))?;
    let expected = TokenUsage {
        input: 14_200 - 10_752,
        output: 5,
        cache_read: 10_752,
        cache_creation: 0,
    };
    assert_eq!(usage, Some(expected));
    assert_eq!(
        last,
        Some(expected),
        "one model call: its usage is the last call's"
    );
    assert_eq!(expected.prompt_tokens(), 14_200);

    // A turn that ran a command made two calls: no last call to report.
    let (usage, last) =
        usage_of(&decode(&recording("tool-use")?)).ok_or_else(|| anyhow::anyhow!("no finish"))?;
    assert!(usage.is_some());
    assert_eq!(last, None);

    // Reasoning tokens are part of the output count.
    let (usage, _) =
        usage_of(&decode(&recording("thinking")?)).ok_or_else(|| anyhow::anyhow!("no finish"))?;
    assert_eq!(usage.map(|u| u.output), Some(805));

    assert_eq!(usage_of(&decode(&recording("interrupt")?)), None);
    Ok(())
}

/// The real process path, with `sh` replaying a recording's stdout and exit code.
async fn replay_through_process(scenario: &str) -> anyhow::Result<Vec<AgentEvent>> {
    let recording = recording(scenario)?;
    let dir = std::env::temp_dir().join(format!("ot-agents-codex-{}", Uuid::now_v7()));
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
    ot_agents::process::run(&CodexDriver::default(), spec, tx, None).await?;
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    std::fs::remove_dir_all(&dir)?;
    Ok(events)
}

#[tokio::test]
async fn a_process_run_ends_with_exactly_one_finished() -> anyhow::Result<()> {
    for scenario in ["simple-turn", "error", "tool-use"] {
        let done = replay_through_process(scenario).await?;
        assert_eq!(count_finished(&done), 1, "{scenario}");
    }
    let done = replay_through_process("simple-turn").await?;
    assert_eq!(finished(&done), Some((&Outcome::Success, Some("pong"))));

    // Killed with SIGTERM before any answer: the runner supplies the outcome.
    let killed = replay_through_process("interrupt").await?;
    assert_eq!(count_finished(&killed), 1);
    assert!(
        matches!(finished(&killed), Some((Outcome::Error { message }, None)) if message.contains("143"))
    );
    Ok(())
}

/// Codex has no question tool in `exec --json`: under full access the agent asks in its answer
/// text and ends the turn (nothing answers for the user), and the user's reply, a resumed turn,
/// reaches the agent.
#[test]
fn a_question_under_full_access_ends_the_turn_and_the_reply_resumes_it() -> anyhow::Result<()> {
    let asked = decode(&recording("question.turn-1")?);
    let answered = decode(&recording("question.turn-2")?);
    assert!(
        !asked.iter().any(|e| matches!(
            e,
            AgentEvent::PermissionRequested { .. } | AgentEvent::QuestionAsked { .. }
        )),
        "{asked:?}"
    );
    let question = asked.iter().rev().find_map(|e| match e {
        AgentEvent::Text(text) => Some(text.to_lowercase()),
        _ => None,
    });
    assert!(
        question
            .as_deref()
            .is_some_and(|q| q.contains('?') && q.contains("blue")),
        "{question:?}"
    );
    assert_eq!(count_finished(&asked), 1);
    assert_eq!(asked[0], answered[0], "the reply resumes the same thread");
    assert_eq!(finished(&answered).and_then(|f| f.1), Some("BLUE"));
    Ok(())
}

/// Codex compacts only in its TUI, so `chat.compact` falls back to summarise-and-reseed: the
/// driver says so, and a turn's answer comes back whole, as `Finished`'s result, to seed from.
#[test]
fn codex_cannot_compact_natively_and_reports_the_answer_to_reseed_from() -> anyhow::Result<()> {
    assert!(!CodexDriver::default().capabilities().native_compact);
    let turn = decode(&recording("resume.turn-1")?);
    assert!(
        matches!(finished(&turn), Some((Outcome::Success, Some(answer))) if !answer.trim().is_empty())
    );
    Ok(())
}

/// Plan 01a29b70: a full-access turn that starts two subagents at once (codex-cli 0.177.3). The
/// stream shows only `spawn_agent` and `wait`; each child's steps and end come from its own
/// rollout, the fixture's `subagents-home/sessions/…`, cut to the lines the reader needs.
#[test]
fn a_run_keeps_each_subagents_steps_apart_and_its_own_cost() -> anyhow::Result<()> {
    let recording = recording("subagents")?;
    let mut decoder =
        ot_agents::codex::CodexDecoder::with_children(Some(fixtures().join("subagents-home")));
    let events: Vec<AgentEvent> = recording
        .stdout
        .iter()
        .flat_map(|line| ot_agents::Decoder::decode(&mut decoder, line))
        .collect();
    let mut started = Vec::new();
    let mut ended = Vec::new();
    let mut steps: std::collections::BTreeMap<&str, Vec<&AgentEvent>> = Default::default();
    for event in &events {
        match event {
            AgentEvent::SubagentStarted {
                id, call_id, title, ..
            } => {
                assert!(!ended.contains(&id.as_str()), "{id} started after it ended");
                started.push((id.as_str(), call_id.clone(), title.as_str()));
            }
            AgentEvent::Subagent { id, event } => {
                assert!(
                    started.iter().any(|(s, _, _)| s == id),
                    "{id}: a step before its start"
                );
                assert!(!ended.contains(&id.as_str()), "{id}: a step after its end");
                steps.entry(id.as_str()).or_default().push(event);
            }
            AgentEvent::SubagentEnded { id, outcome } => {
                assert_eq!(*outcome, ot_agents::SubagentOutcome::Completed);
                ended.push(id.as_str());
            }
            _ => {}
        }
    }
    let alpha = "01a29bb1-73e8-7573-888b-e3dfb7e78e24";
    let beta = "01a29bb1-7cc0-7fe0-98db-565422eb6895";
    assert_eq!(
        started,
        [
            (alpha, Some("item_1".to_owned()), "subagent a"),
            (beta, Some("item_2".to_owned()), "subagent b"),
        ]
    );
    assert_eq!(ended.len(), 2, "{ended:?}");
    // Each child's own command and answer, and nothing of the parent's copied history.
    for (id, word) in [(alpha, "alpha-from-A"), (beta, "beta-from-B")] {
        let timeline = &steps[id];
        let command = timeline.iter().find_map(|e| match e {
            AgentEvent::ToolCall { input, .. } => {
                input.get("command").and_then(serde_json::Value::as_str)
            }
            _ => None,
        });
        assert!(
            command.is_some_and(|c| c.contains(word) && c.starts_with("/bin/zsh -lc '")),
            "{id}: {command:?}"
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
        let other = if id == alpha { "beta" } else { "alpha" };
        assert!(
            !format!("{timeline:?}").contains(other),
            "{id} holds the other's steps"
        );
    }
    // The run's own events, its cost among them, are what a decoder without children reports.
    let own: Vec<&AgentEvent> = events
        .iter()
        .filter(|e| {
            !matches!(
                e,
                AgentEvent::SubagentStarted { .. }
                    | AgentEvent::Subagent { .. }
                    | AgentEvent::SubagentEnded { .. }
            )
        })
        .collect();
    let mut plain = ot_agents::codex::CodexDecoder::with_children(None);
    let without: Vec<AgentEvent> = recording
        .stdout
        .iter()
        .flat_map(|line| ot_agents::Decoder::decode(&mut plain, line))
        .collect();
    assert_eq!(own, without.iter().collect::<Vec<_>>());
    assert_eq!(
        finished(&events).and_then(|f| f.1),
        Some("alpha-from-A\nbeta-from-B")
    );
    Ok(())
}

/// Plan 01a2a64a: a child's command is a running step before it ends. The child's rollout is
/// read twice: cut before its `CommandExecution`, as it was for the 25 s the command ran and the
/// run's stream was silent, then whole.
#[test]
fn a_childs_command_shows_while_it_runs() -> anyhow::Result<()> {
    const BETA: &str = "01a2be43-8ee6-7ff0-88e4-4030a1eccdc5";
    let day = "sessions/2026/12/28";
    let name = format!("rollout-2026-12-28T12-07-08-{BETA}.jsonl");
    let whole =
        std::fs::read_to_string(fixtures().join("slow-subagent-home").join(day).join(&name))?;
    let cut = whole
        .find("\"type\":\"CommandExecution\"")
        .and_then(|at| whole[..at].rfind('\n'))
        .ok_or_else(|| anyhow::anyhow!("no CommandExecution line"))?;
    let home = tempfile::tempdir()?;
    std::fs::create_dir_all(home.path().join(day))?;
    let rollout = home.path().join(day).join(&name);
    std::fs::write(&rollout, &whole[..=cut])?;

    let recording = recording("slow-subagent")?;
    // The stream up to the `wait` it blocks in while beta's command runs.
    let waits = recording
        .stdout
        .iter()
        .enumerate()
        .filter(|(_, line)| line.contains("item.started") && line.contains("\"tool\":\"wait\""))
        .map(|(at, _)| at)
        .next_back()
        .ok_or_else(|| anyhow::anyhow!("no wait"))?;
    let (before, after) = recording.stdout.split_at(waits + 1);
    let mut decoder =
        ot_agents::codex::CodexDecoder::with_children(Some(home.path().to_path_buf()));
    let steps = |events: Vec<AgentEvent>| -> Vec<AgentEvent> {
        events
            .into_iter()
            .filter_map(|e| match e {
                AgentEvent::Subagent { id, event } if id == BETA => Some(*event),
                _ => None,
            })
            .collect()
    };
    let call = AgentEvent::ToolCall {
        id: "call_6e8bb894e10b448cabeaa8bff0360af1".to_owned(),
        name: "command_execution".to_owned(),
        input: serde_json::json!({ "command": "sleep 25; echo beta-done" }),
    };
    let running = steps(
        before
            .iter()
            .flat_map(|line| ot_agents::Decoder::decode(&mut decoder, line))
            .collect(),
    );
    assert_eq!(running.last(), Some(&call), "{running:?}");

    std::fs::write(&rollout, &whole)?;
    // With no line from the run, the idle poll alone brings the rest.
    std::thread::sleep(std::time::Duration::from_millis(800));
    let done = steps(ot_agents::Decoder::idle(&mut decoder));
    assert_eq!(
        done,
        [
            AgentEvent::ToolResult {
                id: "call_6e8bb894e10b448cabeaa8bff0360af1".to_owned(),
                output: "beta-done\n".to_owned(),
                is_error: false,
            },
            AgentEvent::Text("beta-done".to_owned()),
        ]
    );
    let rest = steps(
        after
            .iter()
            .flat_map(|line| ot_agents::Decoder::decode(&mut decoder, line))
            .collect(),
    );
    assert!(rest.is_empty(), "reported twice: {rest:?}");
    Ok(())
}

/// The tool calls and results of child `id` when `name` is replayed over its own rollouts.
fn child_tool_steps(name: &str, id: &str) -> anyhow::Result<Vec<AgentEvent>> {
    let home = fixtures().join(format!("{name}-home"));
    let mut decoder = ot_agents::codex::CodexDecoder::with_children(Some(home));
    Ok(recording(name)?
        .stdout
        .iter()
        .flat_map(|line| ot_agents::Decoder::decode(&mut decoder, line))
        .filter_map(|e| match e {
            AgentEvent::Subagent { id: child, event } if child == id => Some(*event),
            _ => None,
        })
        .filter(|e| {
            matches!(
                e,
                AgentEvent::ToolCall { .. } | AgentEvent::ToolResult { .. }
            )
        })
        .collect())
}

/// Plan 01a2a64a: a child's own `spawn_agent`, `wait_agent` and `send_message` are steps, each
/// followed by its result. The whole list is compared, so neither the parent's `spawn_agent` in
/// the child's copied history (`call_a460…`) nor an encrypted `message` can be in it.
#[test]
fn a_childs_collaboration_calls_are_steps() -> anyhow::Result<()> {
    let pair = |id: &str, name: &str, input: serde_json::Value, output: &str| {
        [
            AgentEvent::ToolCall {
                id: id.to_owned(),
                name: name.to_owned(),
                input,
            },
            AgentEvent::ToolResult {
                id: id.to_owned(),
                output: output.to_owned(),
                is_error: false,
            },
        ]
    };
    assert_eq!(
        child_tool_steps("nested-subagents", "01a2be44-5713-71f0-b28c-4069e8a2b883")?,
        [
            pair(
                "call_1a0bafd5815a49909445eef84a3d00ce",
                "spawn_agent",
                serde_json::json!({ "task_name": "inner", "fork_turns": "none" }),
                r#"{"task_name":"/root/outer/inner"}"#,
            ),
            pair(
                "call_dfe7079a0ed546a6956d17b97740b523",
                "wait_agent",
                serde_json::json!({ "timeout_ms": 30000 }),
                r#"{"message":"Wait completed.","timed_out":false}"#,
            ),
        ]
        .concat()
    );
    // The nested run's child sent no message; this one did.
    assert_eq!(
        child_tool_steps("subagent-message", "01a2be44-553a-7a70-8ccf-f23487db653d")?,
        pair(
            "call_c6e4fc180a0149819cca27a4f653e412",
            "send_message",
            serde_json::json!({ "target": "/root" }),
            "",
        )
    );
    Ok(())
}

/// Plan 01a2a64a: a subagent that a child started is read from the child's rollout and goes under
/// it, on the `spawn_agent` call that started it.
#[test]
fn a_childs_own_subagent_goes_under_it() -> anyhow::Result<()> {
    let home = fixtures().join("nested-subagents-home");
    let mut decoder = ot_agents::codex::CodexDecoder::with_children(Some(home));
    let events: Vec<AgentEvent> = recording("nested-subagents")?
        .stdout
        .iter()
        .flat_map(|line| ot_agents::Decoder::decode(&mut decoder, line))
        .collect();
    let outer = "01a2be44-5713-71f0-b28c-4069e8a2b883";
    let inner = "01a2be44-6598-7612-b50a-b8c58adfd306";
    let spawn = "call_1a0bafd5815a49909445eef84a3d00ce";
    let story: Vec<String> = events
        .iter()
        .filter_map(|e| {
            let name = |id: &str| match id {
                _ if id == outer => "outer".to_owned(),
                _ if id == inner => "inner".to_owned(),
                other => other.to_owned(),
            };
            Some(match e {
                AgentEvent::SubagentStarted {
                    id,
                    parent,
                    call_id,
                    title,
                    ..
                } => format!(
                    "{} starts under {} by {}, titled {title}",
                    name(id),
                    parent.as_deref().map_or("the run".to_owned(), name),
                    call_id.as_deref().unwrap_or("nothing"),
                ),
                AgentEvent::Subagent { id, event } => match &**event {
                    AgentEvent::ToolCall { name: tool, .. } => format!("{} calls {tool}", name(id)),
                    AgentEvent::ToolResult { is_error, .. } => {
                        format!("{} has a result, error: {is_error}", name(id))
                    }
                    AgentEvent::Text(text) => format!("{} says {text}", name(id)),
                    other => format!("{} {other:?}", name(id)),
                },
                AgentEvent::SubagentEnded { id, outcome } => format!("{} {outcome:?}", name(id)),
                _ => return None,
            })
        })
        .collect();
    assert_eq!(
        story,
        [
            "outer starts under the run by item_0, titled outer".to_owned(),
            "outer calls spawn_agent".to_owned(),
            format!("inner starts under outer by {spawn}, titled inner"),
            "inner calls command_execution".to_owned(),
            "inner has a result, error: false".to_owned(),
            "inner says nested-done".to_owned(),
            "inner Completed".to_owned(),
            "outer has a result, error: false".to_owned(),
            "outer calls wait_agent".to_owned(),
            "outer has a result, error: false".to_owned(),
            "outer says The nested subagent returned `nested-done`, through two levels.".to_owned(),
            "outer Completed".to_owned(),
        ]
    );
    Ok(())
}
