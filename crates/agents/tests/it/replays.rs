//! The Claude driver against v1's recorded sessions in `fixtures/replays/claude`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use ot_agents::TokenUsage;
use ot_agents::claude::ClaudeDriver;
use ot_agents::claude::events::{Line, parse_line};
use ot_agents::record::{swap_args, turn_swaps};
use ot_agents::replay::Recording;
use ot_agents::testing::assert_usage_limited;
use ot_agents::{
    AgentDriver, AgentEvent, CommandSpec, Open, Outcome, PermissionDecision, PermissionMode,
    RunRequest, Session,
};
use serde_json::Value;
use uuid::Uuid;

const SESSION: &str = "00000000-0000-4000-8000-000000000001";
/// The forked session of `fork.turn-2`, as the sanitizer numbered it.
const FORKED_SESSION: &str = "00000000-0000-4000-8000-00000000000f";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/replays/claude")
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
    let mut decoder = ClaudeDriver::default().decoder();
    recording
        .stdout
        .iter()
        .flat_map(|line| decoder.decode(line))
        .collect()
}

fn is_control_request(line: &str) -> bool {
    serde_json::from_str::<Value>(line).is_ok_and(|v| v["type"] == "control_request")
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
                        "{}: unknown or mis-shaped event: {}",
                        recording.header.scenario,
                        &raw.to_string()[..raw.to_string().len().min(300)]
                    ),
                    Open::Known(event) => {
                        let nested = event.unknowns();
                        anyhow::ensure!(
                            nested.is_empty(),
                            "{}: unknown parts {nested:?}",
                            recording.header.scenario
                        );
                        lines += 1;
                    }
                },
            }
        }
    }
    assert!(lines > 200, "parsed {lines} events");
    Ok(())
}

/// Not a check: lists the fields the CLI sends that the model leaves out, so a reviewer can see
/// what typing more of it would take. `cargo nextest run -p ot-agents --no-capture -E 'test(coverage)'`
#[test]
fn field_coverage_report() -> anyhow::Result<()> {
    fn paths(value: &Value, prefix: &str, out: &mut BTreeSet<String>) {
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    let path = format!("{prefix}.{key}");
                    out.insert(path.clone());
                    paths(child, &path, out);
                }
            }
            Value::Array(items) => {
                for item in items {
                    paths(item, &format!("{prefix}[]"), out);
                }
            }
            _ => {}
        }
    }
    let mut missing: BTreeMap<String, usize> = BTreeMap::new();
    let mut total = 0;
    for recording in recordings()? {
        for line in recording
            .stdout
            .iter()
            .filter(|l| l.trim_start().starts_with('{'))
        {
            let raw: Value = serde_json::from_str(line)?;
            let Some(Line::Event(event)) = parse_line(line) else {
                continue;
            };
            let typed = serde_json::to_value(&*event)?;
            let (mut have, mut got) = (BTreeSet::new(), BTreeSet::new());
            let kind = raw
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("?")
                .to_owned();
            paths(&raw, &kind, &mut have);
            paths(&typed, &kind, &mut got);
            total += have.len();
            for path in have.difference(&got) {
                // Report the top of each untyped subtree only.
                if !missing.keys().any(|m| {
                    path.starts_with(&format!("{m}.")) || path.starts_with(&format!("{m}[]"))
                }) {
                    *missing.entry(path.clone()).or_default() += 1;
                }
            }
        }
    }
    eprintln!("{} field occurrences; untyped paths (occurrences):", total);
    for (path, count) in &missing {
        eprintln!("  {path} ({count})");
    }
    Ok(())
}

/// The typed builder reproduces exactly what v1 ran for each scenario.
#[test]
fn argv_matches_every_recording() -> anyhow::Result<()> {
    let session = Uuid::parse_str(SESSION)?;
    let request = |prompt: &str| RunRequest {
        model: Some("sonnet".to_owned()),
        ..RunRequest::new(prompt, session)
    };
    for recording in recordings()? {
        // A prompting turn's prompt is its first stdin line, not an argument.
        let prompting = !recording.stdin.is_empty();
        let prompt = if prompting {
            user_prompt(&recording.stdin[0])?
        } else {
            recording.argv.last().cloned().unwrap_or_default()
        };
        let expected = match recording.header.scenario.as_str() {
            "permission-prompt-allow" | "permission-prompt-deny" | "question-supervised" => {
                RunRequest {
                    permission_prompts: true,
                    ..request(&prompt)
                }
            }
            "question-full-access" => RunRequest {
                permission: ot_api::domain::ChatAccess::FullAccess.into(),
                permission_prompts: true,
                ..request(&prompt)
            },
            "accept-edits" => RunRequest {
                permission: PermissionMode::AcceptEdits,
                ..request(&prompt)
            },
            "multi-tool" => RunRequest {
                permission: PermissionMode::Bypass,
                ..request(&prompt)
            },
            "multi-dir" => RunRequest {
                add_dirs: vec![PathBuf::from("<EXTRA1>")],
                ..request(&prompt)
            },
            "full-access" | "slow-command" | "subagents" => RunRequest {
                permission: ot_api::domain::ChatAccess::FullAccess.into(),
                ..request(&prompt)
            },
            "error" => RunRequest {
                model: Some("not-a-real-model".to_owned()),
                ..request(&prompt)
            },
            "resume.turn-2" | "compact.turn-2" | "compact.turn-3" => RunRequest {
                session: Session::Resume(SESSION.to_owned()),
                ..request(&prompt)
            },
            "fork.turn-2" => RunRequest {
                session: Session::Fork {
                    from: SESSION.to_owned(),
                    new: Uuid::parse_str(FORKED_SESSION)?,
                },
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
            "mcp-strict" => RunRequest {
                mcp: Some(ot_api::domain::McpResolution::default()),
                ..request(&prompt)
            },
            "command-allowed" => RunRequest {
                allowed_commands: vec!["touch marker.txt".to_owned()],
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
            "auto-review-prompt" => RunRequest {
                permission: PermissionMode::AcceptEdits,
                permission_prompts: true,
                ..request(&prompt)
            },
            "steer" => RunRequest {
                permission: PermissionMode::Bypass,
                permission_prompts: true,
                steerable: true,
                ..request(&prompt)
            },
            _ => request(&prompt),
        };
        // Recordings made before the flag that forwards a subagent's text lack it.
        let mut args = ClaudeDriver::args(&expected);
        swap_args(&mut args, turn_swaps("claude", &recording.header.scenario))
            .map_err(anyhow::Error::msg)?;
        if !recording
            .argv
            .iter()
            .any(|a| a == "--forward-subagent-text")
        {
            args.retain(|a| a != "--forward-subagent-text");
        }
        assert_eq!(args, recording.argv, "{}", recording.header.scenario);
    }
    Ok(())
}

fn user_prompt(line: &str) -> anyhow::Result<String> {
    let user: Value = serde_json::from_str(line)?;
    anyhow::ensure!(user["type"] == "user", "{line}");
    Ok(user["message"]["content"]
        .as_str()
        .unwrap_or_default()
        .to_owned())
}

/// The permission-prompt recordings (decision: the SDK control protocol over the child's pipes):
/// one `can_use_tool` request for Bash, one stdin answer for its request id, and the tool result.
#[test]
fn the_permission_prompt_recordings_hold_a_request_and_its_answer() -> anyhow::Result<()> {
    for (scenario, behavior, is_error) in [
        ("permission-prompt-allow", "allow", false),
        ("permission-prompt-deny", "deny", true),
    ] {
        let recording = recording(scenario)?;
        assert_eq!(
            recording.stdin.len(),
            2,
            "{scenario}: prompt, then one answer"
        );
        assert_eq!(
            user_prompt(&recording.stdin[0])?,
            "Run the shell command `echo hello > out.txt` with the Bash tool, then reply DONE."
        );
        assert!(!recording.argv.contains(&"--".to_owned()));
        let requests: Vec<Value> = recording
            .stdout
            .iter()
            .filter(|l| is_control_request(l))
            .map(|l| serde_json::from_str(l))
            .collect::<Result<_, _>>()?;
        assert_eq!(requests.len(), 1, "{scenario}");
        let request = &requests[0];
        assert_eq!(request["request"]["subtype"], "can_use_tool");
        assert_eq!(request["request"]["tool_name"], "Bash");
        let answer: Value = serde_json::from_str(&recording.stdin[1])?;
        assert_eq!(answer["type"], "control_response");
        assert_eq!(answer["response"]["request_id"], request["request_id"]);
        assert_eq!(answer["response"]["response"]["behavior"], behavior);
        if behavior == "allow" {
            assert_eq!(
                answer["response"]["response"]["updatedInput"],
                request["request"]["input"]
            );
        }
        let events = decode(&recording);
        assert!(!events.is_empty());
        let requested: Vec<&AgentEvent> = events
            .iter()
            .filter(|e| matches!(e, AgentEvent::PermissionRequested { .. }))
            .collect();
        let [
            AgentEvent::PermissionRequested {
                request_id,
                tool,
                input,
                tool_use_id,
                description,
                blocked_path,
            },
        ] = requested.as_slice()
        else {
            anyhow::bail!("{scenario}: want one PermissionRequested, got {requested:?}");
        };
        assert_eq!(tool, "Bash");
        assert_eq!(
            request_id,
            request["request_id"].as_str().unwrap_or_default()
        );
        assert_eq!(input, &request["request"]["input"]);
        assert_eq!(
            description.as_deref(),
            request["request"]["description"].as_str()
        );
        assert_eq!(
            tool_use_id.as_deref(),
            request["request"]["tool_use_id"].as_str()
        );
        assert!(
            blocked_path
                .as_deref()
                .is_some_and(|p| p.ends_with("/out.txt"))
        );
        // The driver's answer for the recorded decision is the recorded stdin line, byte for byte.
        let decision = if behavior == "allow" {
            PermissionDecision::Allow {
                input: input.clone(),
            }
        } else {
            // The recorder's own deny text; the driver's default is not what it sent.
            let sent = answer["response"]["response"]["message"].as_str();
            PermissionDecision::Deny {
                message: sent.map(str::to_owned),
            }
        };
        assert_eq!(
            ClaudeDriver::default().permission_response(request_id, &decision),
            Some(recording.stdin[1].clone()),
            "{scenario}"
        );
        let result = events.iter().find_map(|e| match e {
            AgentEvent::ToolResult { is_error, .. } => Some(*is_error),
            _ => None,
        });
        assert_eq!(result, Some(is_error), "{scenario}");
        assert_eq!(recording.exit_code, Some(0));
    }
    Ok(())
}

/// The question recordings: under full access and supervised alike, the CLI sends its
/// `AskUserQuestion` call as a `can_use_tool` request, which decodes to one `QuestionAsked` (never
/// a tool prompt), and the driver's answer is the recorded stdin line, byte for byte.
#[test]
fn a_question_is_asked_under_every_mode_and_its_answer_reaches_the_agent() -> anyhow::Result<()> {
    for scenario in ["question-full-access", "question-supervised"] {
        let recording = recording(scenario)?;
        assert_eq!(
            recording.stdin.len(),
            2,
            "{scenario}: prompt, then the answer"
        );
        let events = decode(&recording);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, AgentEvent::PermissionRequested { .. })),
            "{scenario}: a question is not a tool prompt"
        );
        let asked: Vec<&AgentEvent> = events
            .iter()
            .filter(|e| matches!(e, AgentEvent::QuestionAsked { .. }))
            .collect();
        let [
            AgentEvent::QuestionAsked {
                request_id,
                questions,
                input,
                tool_use_id,
            },
        ] = asked.as_slice()
        else {
            anyhow::bail!("{scenario}: want one QuestionAsked, got {asked:?}");
        };
        let [question] = questions.as_slice() else {
            anyhow::bail!("{scenario}: want one question, got {questions:?}");
        };
        assert!(!question.multi_select);
        let labels: Vec<&str> = question.options.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(labels.len(), 2, "{scenario}: {labels:?}");
        assert!(
            labels.iter().any(|l| l.eq_ignore_ascii_case("blue")),
            "{scenario}: {labels:?}"
        );
        assert!(tool_use_id.is_some());
        let answers = BTreeMap::from([(question.question.clone(), "blue".to_owned())]);
        assert_eq!(
            ClaudeDriver::default().question_response(request_id, input, &answers),
            Some(recording.stdin[1].clone()),
            "{scenario}"
        );
        let answered = events.iter().any(|e| {
            matches!(e, AgentEvent::ToolResult { output, is_error: false, .. }
                if output.contains("blue"))
        });
        assert!(answered, "{scenario}: the tool result carries the answer");
        assert_eq!(
            finished(&events),
            Some((&Outcome::Success, Some("BLUE"))),
            "{scenario}"
        );
        assert_eq!(recording.exit_code, Some(0));
    }
    Ok(())
}

#[test]
fn a_question_in_an_unexpected_shape_is_still_asked_as_a_prompt() {
    // No questions; and two questions with one text, whose answers would collide.
    for input in [
        r#"{"prompt":"which?"}"#,
        r#"{"questions":[{"question":"Which?","options":[]},{"question":"Which?","options":[]}]}"#,
    ] {
        let line = format!(
            r#"{{"type":"control_request","request_id":"r-9","request":{{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{input}}}}}"#
        );
        let events = ClaudeDriver::default().decoder().decode(&line);
        assert!(
            matches!(events.as_slice(), [AgentEvent::PermissionRequested { tool, .. }] if tool == "AskUserQuestion"),
            "{input}: {events:?}"
        );
    }
}

/// A headless run refused a shell command the settings do not allow, and still ended in success:
/// the recording an automation's "blocked" warning is built on. The same command named in
/// `allowed_commands` runs, with nothing denied.
#[test]
fn a_refused_command_still_ends_in_success_and_an_allowed_one_runs() -> anyhow::Result<()> {
    let denied = decode(&recording("command-denied")?);
    assert!(
        denied
            .iter()
            .any(|e| matches!(e, AgentEvent::PermissionDenied { tool, .. } if tool == "Bash")),
        "{denied:?}"
    );
    assert!(matches!(finished(&denied), Some((Outcome::Success, _))));

    let allowed = decode(&recording("command-allowed")?);
    assert!(
        allowed
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolCall { name, .. } if name == "Bash"))
    );
    assert!(
        !allowed
            .iter()
            .any(|e| matches!(e, AgentEvent::PermissionDenied { .. }))
    );
    assert!(matches!(finished(&allowed), Some((Outcome::Success, _))));
    Ok(())
}

/// Each allowed command is its own `--allowedTools` value, after the MCP rules (one joined value),
/// whatever it holds: a space, a comma or a quote reaches the CLI as it was typed.
#[test]
fn allowed_commands_are_separate_arguments() {
    let request = RunRequest {
        allowed_commands: vec![
            "pnpm run social:x-post *".to_owned(),
            "echo a, b \"c\"".to_owned(),
        ],
        ..RunRequest::new("hi", Uuid::nil())
    };
    let args = ClaudeDriver::args(&request);
    let at = args
        .iter()
        .position(|a| a == "--allowedTools")
        .expect("the flag");
    assert_eq!(
        args[at + 1..at + 3],
        ["Bash(pnpm run social:x-post *)", "Bash(echo a, b \"c\")"]
    );
    assert_eq!(args[at + 3], "--", "the prompt is after `--`");
    assert!(
        !ClaudeDriver::args(&RunRequest::new("hi", Uuid::nil()))
            .contains(&"--allowedTools".to_owned())
    );
    assert!(ClaudeDriver::default().capabilities().allowed_commands);
}

#[test]
fn a_bad_effort_is_refused_not_passed_through() {
    let request = RunRequest {
        effort: Some("ludicrous".to_owned()),
        ..RunRequest::new("hi", Uuid::nil())
    };
    assert!(ClaudeDriver::default().command(&request).is_err());
}

fn finished(events: &[AgentEvent]) -> Option<(&Outcome, Option<&str>)> {
    events.iter().find_map(|e| match e {
        AgentEvent::Finished {
            outcome, result, ..
        } => Some((outcome, result.as_deref())),
        _ => None,
    })
}

#[test]
fn scenarios_decode_to_the_right_events() -> anyhow::Result<()> {
    let simple = decode(&recording("simple-turn")?);
    assert!(
        matches!(&simple[0], AgentEvent::SessionStarted { session_id, .. } if session_id == SESSION)
    );
    assert!(simple.iter().any(|e| matches!(e, AgentEvent::TextDelta(_))));
    assert_eq!(finished(&simple), Some((&Outcome::Success, Some("pong"))));

    let error = decode(&recording("error")?);
    assert!(
        matches!(finished(&error), Some((Outcome::Error { .. }, _))),
        "an is_error result is an error, whatever its subtype"
    );

    let tools = decode(&recording("tool-use")?);
    let call = tools.iter().find_map(|e| match e {
        AgentEvent::ToolCall { id, name, .. } => Some((id.clone(), name.clone())),
        _ => None,
    });
    let (id, name) = call.ok_or_else(|| anyhow::anyhow!("no tool call"))?;
    assert_eq!(name, "Read");
    assert!(
        tools
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolResult { id: r, .. } if *r == id))
    );

    let denied = decode(&recording("permission-denied")?);
    assert!(
        denied
            .iter()
            .any(|e| matches!(e, AgentEvent::PermissionDenied { tool, .. } if tool == "Write"))
    );

    // Thinking text is not streamed (blocks arrive empty); only token estimates are.
    let thinking = decode(&recording("thinking")?);
    assert!(
        !thinking
            .iter()
            .any(|e| matches!(e, AgentEvent::Thinking(_)))
    );
    assert!(thinking.iter().any(
        |e| matches!(e, AgentEvent::Other { raw, .. } if raw["subtype"] == "thinking_tokens")
    ));

    // An extra directory is readable: the Read of a file there succeeds and the reply is its
    // heading.
    let multi = decode(&recording("multi-dir")?);
    assert!(multi.iter().any(
        |e| matches!(e, AgentEvent::ToolResult { is_error: false, output, .. } if output.contains("Extra directory notes"))
    ));
    assert!(
        !multi
            .iter()
            .any(|e| matches!(e, AgentEvent::PermissionDenied { .. }))
    );
    assert_eq!(finished(&multi).map(|f| f.0), Some(&Outcome::Success));

    // Full access: the shell write runs with no denial.
    let full = decode(&recording("full-access")?);
    assert!(
        full.iter()
            .any(|e| matches!(e, AgentEvent::ToolCall { name, .. } if name == "Bash"))
    );
    assert!(
        !full
            .iter()
            .any(|e| matches!(e, AgentEvent::PermissionDenied { .. }))
    );
    assert_eq!(finished(&full).map(|f| f.0), Some(&Outcome::Success));

    let resumed = decode(&recording("resume.turn-2")?);
    assert_eq!(finished(&resumed).and_then(|f| f.1), Some("heron"));

    // A fork starts a session of its own, and still remembers the source's conversation.
    let forked = decode(&recording("fork.turn-2")?);
    assert!(
        matches!(&forked[0], AgentEvent::SessionStarted { session_id, .. } if session_id == FORKED_SESSION)
    );
    assert_eq!(finished(&forked).and_then(|f| f.1), Some("heron"));

    let interrupted = decode(&recording("interrupt")?);
    assert_eq!(
        finished(&interrupted),
        None,
        "killed mid-run: no result event"
    );

    // Nothing in any scenario fell through as unknown.
    for recording in recordings()? {
        for event in decode(&recording) {
            if let AgentEvent::Other { kind, .. } = &event {
                assert!(
                    !kind.starts_with("unknown") && kind != "noise",
                    "{}: {event:?}",
                    recording.header.scenario
                );
            }
        }
    }
    Ok(())
}

#[test]
fn a_usage_limit_carries_the_reset_from_the_earlier_rate_limit_event() {
    let lines = [
        r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1794117000,"rateLimitType":"five_hour"},"session_id":"s"}"#,
        r#"{"type":"result","subtype":"success","is_error":true,"api_error_status":429,"result":"limit","session_id":"s"}"#,
    ];
    let limit = assert_usage_limited(&mut *ClaudeDriver::default().decoder(), &lines);
    assert_eq!(
        (limit.window.as_deref(), limit.resets_at),
        (Some("five_hour"), Some(1_794_117_000))
    );
}

#[test]
fn a_usage_limit_without_a_rate_limit_event_has_no_reset() {
    let lines = [
        r#"{"type":"result","subtype":"success","is_error":true,"api_error_status":429,"result":"limit","session_id":"s"}"#,
    ];
    let limit = assert_usage_limited(&mut *ClaudeDriver::default().decoder(), &lines);
    assert_eq!((limit.window, limit.resets_at), (None, None));
}

#[test]
fn what_the_model_does_not_know_is_kept() {
    let mut decoder = ClaudeDriver::default().decoder();
    let novel = [
        r#"{"type":"brand_new_event","payload":{"x":1}}"#,
        r#"{"type":"system","subtype":"compaction","session_id":"s"}"#,
        r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"hologram","data":"…"},{"type":"text","text":"hi"}]},"session_id":"s"}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"citations_delta","citation":{}}},"session_id":"s"}"#,
        r#"{"type":"rate_limit_event","rate_limit_info":{"status":"throttled"},"session_id":"s"}"#,
        "plugin printed this",
    ];
    let events: Vec<_> = novel.iter().flat_map(|l| decoder.decode(l)).collect();
    let kinds: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Other { kind, .. } => Some(kind.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "unknown/event",
            "unknown/system",
            "unknown/content_block",
            "unknown/delta",
            "unknown/rate_limit_status",
            "noise"
        ]
    );
    assert!(
        events.contains(&AgentEvent::Text("hi".to_owned())),
        "known blocks beside an unknown one still decode"
    );
    let AgentEvent::Other { raw, .. } = &events[0] else {
        panic!()
    };
    assert_eq!(raw["payload"]["x"], 1, "the raw JSON is kept whole");
}

/// A type the model knows whose payload does not fit is a shape error, not a new type.
#[test]
fn a_known_type_with_the_wrong_shape_is_malformed_not_unknown() {
    let mut decoder = ClaudeDriver::default().decoder();
    let broken = [
        r#"{"type":"result","subtype":"success","is_error":"nope","session_id":"s"}"#,
        r#"{"type":"system","subtype":"init","session_id":5}"#,
        r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":5}]},"session_id":"s"}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":5}},"session_id":"s"}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_stop","index":"zero"},"session_id":"s"}"#,
        // For contrast, a type the model has never heard of.
        r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"citations_delta"}},"session_id":"s"}"#,
    ];
    let events: Vec<_> = broken.iter().flat_map(|l| decoder.decode(l)).collect();
    let kinds: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Other { kind, .. } => Some(kind.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "malformed/result",
            "malformed/init",
            "malformed/text",
            "malformed/text_delta",
            "malformed/content_block_stop",
            "unknown/delta"
        ]
    );
    let AgentEvent::Other { raw, .. } = &events[0] else {
        panic!()
    };
    assert_eq!(raw["is_error"], "nope", "the raw JSON is kept whole");
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AgentEvent::Finished { .. })),
        "a malformed result must not pass for a finished run"
    );
}

/// The real process path, with `sh` replaying a recording's stdout and exit code.
async fn replay_through_process(scenario: &str) -> anyhow::Result<Vec<AgentEvent>> {
    let recording = recording(scenario)?;
    let dir = tempfile_dir()?;
    let stdout = dir.join("stdout");
    std::fs::write(&stdout, recording.stdout.join("\n"))?;
    let script = format!(
        "cat '{}'; exit {}",
        stdout.display(),
        recording.exit_code.unwrap_or(1)
    );
    let spec = CommandSpec {
        program: ot_platform::shell::sh_here().into(),
        args: vec!["-c".into(), script.into()],
        cwd: None,
        env: Vec::new(),
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    ot_agents::process::run(&ClaudeDriver::default(), spec, tx, None).await?;
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    std::fs::remove_dir_all(&dir)?;
    Ok(events)
}

fn tempfile_dir() -> anyhow::Result<PathBuf> {
    let dir = std::env::temp_dir().join(format!("ot-agents-{}", Uuid::now_v7()));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

#[tokio::test]
async fn a_process_run_ends_with_exactly_one_finished() -> anyhow::Result<()> {
    let done = replay_through_process("simple-turn").await?;
    assert_eq!(
        done.iter()
            .filter(|e| matches!(e, AgentEvent::Finished { .. }))
            .count(),
        1
    );
    assert_eq!(finished(&done), Some((&Outcome::Success, Some("pong"))));

    // Killed with SIGTERM mid-run (exit 143): no result event, so the runner supplies the outcome.
    let killed = replay_through_process("interrupt").await?;
    assert_eq!(
        killed
            .iter()
            .filter(|e| matches!(e, AgentEvent::Finished { .. }))
            .count(),
        1
    );
    assert!(
        matches!(finished(&killed), Some((Outcome::Error { message }, None)) if message.contains("143"))
    );
    Ok(())
}

fn finished_numbers(
    events: &[AgentEvent],
) -> Option<(Option<TokenUsage>, Option<TokenUsage>, Option<u64>)> {
    events.iter().find_map(|e| match e {
        AgentEvent::Finished {
            usage,
            last_call_usage,
            context_window,
            ..
        } => Some((*usage, *last_call_usage, *context_window)),
        _ => None,
    })
}

#[test]
fn a_finished_turn_carries_usage_the_last_call_and_the_window() -> anyhow::Result<()> {
    let simple = finished_numbers(&decode(&recording("simple-turn")?)).expect("finished");
    let one_call = TokenUsage {
        input: 2,
        output: 1,
        cache_read: 24_747,
        cache_creation: 14_983,
    };
    assert_eq!(
        simple,
        (
            Some(TokenUsage {
                output: 4,
                ..one_call
            }),
            Some(one_call),
            Some(1_000_000)
        )
    );

    // Three calls: the summed usage counts the context three times, the last call's does not.
    let (summed, last, window) =
        finished_numbers(&decode(&recording("multi-tool")?)).expect("finished");
    let summed = summed.expect("summed usage");
    let last = last.expect("last call");
    assert_eq!(
        last,
        TokenUsage {
            input: 2,
            output: 3,
            cache_read: 39_922,
            cache_creation: 147
        }
    );
    assert_eq!(last.prompt_tokens(), 40_071);
    assert_eq!(summed.cache_read, 104_415);
    assert!(summed.prompt_tokens() > last.prompt_tokens());
    assert_eq!(window, Some(1_000_000));
    Ok(())
}

#[test]
fn a_run_with_no_result_has_no_numbers() -> anyhow::Result<()> {
    let events = decode(&recording("simple-turn")?);
    assert!(finished_numbers(&events[..events.len() - 1]).is_none());
    Ok(())
}

#[test]
fn a_prompting_run_sends_its_prompt_on_stdin_and_a_plan_run_does_not() {
    let driver = ClaudeDriver::default();
    let mut request = RunRequest::new("-hi \"there\"", Uuid::nil());
    assert!(driver.stdin_prelude(&request).is_empty());
    request.permission_prompts = true;
    assert_eq!(
        driver.stdin_prelude(&request),
        [ClaudeDriver::user_message("-hi \"there\"")]
    );
}

#[test]
fn a_control_request_of_another_subtype_stays_other() {
    let line = r#"{"type":"control_request","request_id":"r","request":{"subtype":"hook_callback","x":1}}"#;
    let events = ClaudeDriver::default().decoder().decode(line);
    assert!(
        matches!(&events[..], [AgentEvent::Other { kind, .. }] if kind == "unknown/control_request"),
        "{events:?}"
    );
    let malformed =
        r#"{"type":"control_request","request_id":"r","request":{"subtype":"can_use_tool"}}"#;
    let events = ClaudeDriver::default().decoder().decode(malformed);
    assert!(
        matches!(&events[..], [AgentEvent::Other { kind, .. }] if kind == "malformed/can_use_tool"),
        "{events:?}"
    );
}

/// `/compact` in print mode: the CLI compacts natively, reports the context before and after, and
/// writes the summary as a synthetic message; the run succeeds and the session goes on under the
/// same id, which the next turn resumes and still remembers.
#[test]
fn a_native_compaction_decodes_to_compacted_with_its_summary() -> anyhow::Result<()> {
    assert!(ClaudeDriver::default().capabilities().native_compact);
    let compact = decode(&recording("compact.turn-2")?);
    assert!(compact.iter().any(
        |e| matches!(e, AgentEvent::SessionStarted { session_id, .. } if session_id == SESSION)
    ));
    let compacted: Vec<_> = compact
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Compacted {
                summary,
                pre_tokens,
                post_tokens,
            } => Some((summary.clone(), *pre_tokens, *post_tokens)),
            _ => None,
        })
        .collect();
    assert_eq!(compacted.len(), 1, "{compact:?}");
    let (summary, pre, post) = compacted[0].clone();
    let summary = summary.ok_or_else(|| anyhow::anyhow!("no summary"))?;
    assert!(summary.contains("heron"), "{summary}");
    assert!(
        !summary.starts_with("This session is being continued"),
        "{summary}"
    );
    assert!(pre.zip(post).is_some_and(|(pre, post)| pre > post));
    // The summary is not shown as the person's or the agent's text.
    assert!(!compact.iter().any(|e| matches!(e, AgentEvent::Text(_))));
    assert!(matches!(
        compact.last(),
        Some(AgentEvent::Finished {
            outcome: Outcome::Success,
            ..
        })
    ));
    let after = decode(&recording("compact.turn-3")?);
    assert!(after.contains(&AgentEvent::Text("heron".to_owned())));
    Ok(())
}

/// A subagent's id, title and the steps it ran, from a decoded run.
fn subagent_steps(events: &[AgentEvent]) -> BTreeMap<String, (String, Vec<&AgentEvent>)> {
    let mut by_id: BTreeMap<String, (String, Vec<&AgentEvent>)> = BTreeMap::new();
    for event in events {
        match event {
            AgentEvent::SubagentStarted { id, title, .. } => {
                by_id.insert(id.clone(), (title.clone(), Vec::new()));
            }
            AgentEvent::Subagent { id, event } => {
                by_id
                    .get_mut(id)
                    .unwrap_or_else(|| panic!("a step of {id}, which never started"))
                    .1
                    .push(event);
            }
            _ => {}
        }
    }
    by_id
}

/// OT plan 95d8cd91: a turn that starts two subagents at once. Each one starts under its own `Agent`
/// call, runs its own steps and ends; none of its steps is the parent's.
#[test]
fn two_subagents_keep_separate_timelines() -> anyhow::Result<()> {
    let events = decode(&recording("subagents")?);
    let steps = subagent_steps(&events);
    assert_eq!(steps.len(), 2, "{steps:?}");
    let titles: BTreeSet<&str> = steps.values().map(|(title, _)| title.as_str()).collect();
    assert_eq!(titles.len(), 2, "each has its own title: {titles:?}");
    for (id, (title, own)) in &steps {
        // Its own Bash call and its answer, and nothing of the other's.
        let calls: Vec<&str> = own
            .iter()
            .filter_map(|e| match e {
                AgentEvent::ToolCall { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            !calls.is_empty() && calls.iter().all(|c| *c == "Bash"),
            "{title}: {calls:?}"
        );
        assert!(
            own.iter()
                .any(|e| matches!(e, AgentEvent::ToolResult { .. })),
            "{title}"
        );
        assert!(
            own.iter().any(|e| matches!(e, AgentEvent::Text(_))),
            "{title}: its text"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                AgentEvent::SubagentStarted { id: i, call_id: Some(call), parent: None, .. }
                    if i == id && call == id
            )),
            "{title}: starts under its Agent call"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                AgentEvent::SubagentEnded { id: i, outcome: ot_agents::SubagentOutcome::Completed }
                    if i == id
            )),
            "{title}: ends"
        );
    }
    // The parent's own timeline holds its two Agent calls and its answer, no Bash.
    let own_calls: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ToolCall { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(own_calls, ["Agent", "Agent"]);
    let (outcome, _) = finished(&events).ok_or_else(|| anyhow::anyhow!("no result"))?;
    assert_eq!(outcome, &Outcome::Success);
    Ok(())
}

/// A subagent started by another goes under it, and a background command is not a subagent.
#[test]
fn a_nested_subagent_names_its_parent() {
    let lines = [
        r#"{"type":"system","subtype":"task_started","task_id":"a","tool_use_id":"call-a","description":"outer","task_type":"local_agent","subagent_type":"general-purpose","session_id":"s"}"#,
        r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"call-b","name":"Agent","input":{}}]},"parent_tool_use_id":"call-a","session_id":"s"}"#,
        r#"{"type":"system","subtype":"task_started","task_id":"b","tool_use_id":"call-b","description":"inner","task_type":"local_agent","session_id":"s"}"#,
        r#"{"type":"system","subtype":"task_started","task_id":"c","tool_use_id":"call-c","description":"sleep","task_type":"local_bash","session_id":"s"}"#,
    ];
    let mut decoder = ClaudeDriver::default().decoder();
    let events: Vec<AgentEvent> = lines.iter().flat_map(|l| decoder.decode(l)).collect();
    let starts: Vec<(&str, Option<&str>)> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::SubagentStarted { id, parent, .. } => {
                Some((id.as_str(), parent.as_deref()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(starts, [("call-a", None), ("call-b", Some("call-a"))]);
}
