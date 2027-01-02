//! The OpenCode driver against the recorded sessions in `fixtures/replays/opencode` (opencode 2.4.1,
//! OpenCode Zen's free `opencode/big-pickle`).

use std::path::{Path, PathBuf};

use ot_agents::opencode::events::{Line, parse_line};
use ot_agents::opencode::{CONFIG_ENV, OpencodeDecoder, OpencodeDriver};
use ot_agents::replay::Recording;
use ot_agents::{
    AgentDriver, AgentEvent, CommandSpec, Open, Outcome, PermissionMode, RunRequest, Session,
    TokenUsage,
};
use uuid::Uuid;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/replays/opencode")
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
        recordings.len() >= 16,
        "expected every scenario, fork included"
    );
    Ok(recordings)
}

fn recording(scenario: &str) -> anyhow::Result<Recording> {
    Ok(Recording::load(
        &fixtures().join(format!("{scenario}.ndjson")),
    )?)
}

/// As a run does: each line, then what the decoder held for the end of its output.
fn decode(recording: &Recording) -> Vec<AgentEvent> {
    let mut decoder = OpencodeDriver::default().decoder();
    let mut events: Vec<AgentEvent> = recording
        .stdout
        .iter()
        .flat_map(|line| decoder.decode(line))
        .collect();
    events.extend(decoder.at_end());
    events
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
    }
    Ok(())
}

#[test]
fn argv_matches_every_recording() -> anyhow::Result<()> {
    let request = |prompt: &str| RunRequest {
        cwd: Some(PathBuf::from("<CWD>")),
        model: Some("opencode/big-pickle".to_owned()),
        ..RunRequest::new(prompt, Uuid::nil())
    };
    // The second turn resumes or forks by the id the first turn reported.
    let first = |scenario: &str| -> anyhow::Result<String> {
        session(&decode(&recording(&format!("{scenario}.turn-1"))?))
            .map(str::to_owned)
            .ok_or_else(|| anyhow::anyhow!("{scenario}: no session"))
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
            "subagents" => RunRequest {
                permission: PermissionMode::Bypass,
                model: recording.header.model.clone(),
                ..request(&prompt)
            },
            "image" => RunRequest {
                model: recording.header.model.clone(),
                images: vec![PathBuf::from("<EXTRA1>/picture.png")],
                ..request(&prompt)
            },
            "error" => RunRequest {
                model: Some("not-a-real-model".to_owned()),
                ..request(&prompt)
            },
            "resume.turn-2" => RunRequest {
                session: Session::Resume(first("resume")?),
                ..request(&prompt)
            },
            "fork.turn-2" => RunRequest {
                session: Session::Fork {
                    from: first("fork")?,
                    new: Uuid::nil(),
                },
                ..request(&prompt)
            },
            _ => request(&prompt),
        };
        assert_eq!(
            OpencodeDriver::args(&expected),
            recording.argv,
            "{}",
            recording.header.scenario
        );
    }
    Ok(())
}

#[test]
fn an_extra_directory_is_a_rule_and_a_note_not_an_argument() -> anyhow::Result<()> {
    // OpenCode 2 has no flag for it: the rules admit it and the prompt's prefix names it.
    let spec = OpencodeDriver::default()
        .command(&RunRequest {
            cwd: Some(PathBuf::from("<CWD>")),
            add_dirs: vec![PathBuf::from("<EXTRA1>")],
            model: Some("opencode/big-pickle".to_owned()),
            ..RunRequest::new(
                "Read extra.md from the extra directory you were given access to. Reply with its first heading only.",
                Uuid::nil(),
            )
        })
        .map_err(anyhow::Error::msg)?;
    let args: Vec<String> = spec
        .args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(args, recording("multi-dir")?.argv);
    let config = spec
        .env
        .iter()
        .find(|(k, _)| k == CONFIG_ENV)
        .map(|(_, v)| v.to_string_lossy().into_owned())
        .unwrap_or_default();
    assert!(config.contains(r#""<EXTRA1>/**":"allow""#), "{config}");
    Ok(())
}

#[test]
fn scenarios_decode_to_the_right_events() -> anyhow::Result<()> {
    for recording in recordings()? {
        let events = decode(&recording);
        let scenario = recording.header.scenario.as_str();
        // A run that got as far as a step ends exactly once; a SIGTERM before any is the runner's.
        let expected = usize::from(scenario != "interrupt");
        assert_eq!(count_finished(&events), expected, "{scenario}");
    }

    let simple = decode(&recording("simple-turn")?);
    assert!(session(&simple).is_some_and(|s| s.starts_with("ses_")));
    assert_eq!(finished(&simple), Some((&Outcome::Success, Some("pong"))));

    // Resume keeps the session; fork reports a new one that still remembers.
    let resumed = decode(&recording("resume.turn-2")?);
    assert_eq!(
        session(&resumed),
        session(&decode(&recording("resume.turn-1")?))
    );
    assert_eq!(finished(&resumed).and_then(|(_, r)| r), Some("heron"));
    let forked = decode(&recording("fork.turn-2")?);
    assert_ne!(
        session(&forked),
        session(&decode(&recording("fork.turn-1")?))
    );
    assert_eq!(finished(&forked).and_then(|(_, r)| r), Some("heron"));

    // Supervised denies the write: nothing written, the model says so.
    let denied = decode(&recording("permission-denied")?);
    assert!(!tools(&denied).contains(&"write"));
    assert_eq!(finished(&denied).and_then(|(_, r)| r), Some("denied."));
    assert_eq!(tools(&decode(&recording("accept-edits")?)), ["write"]);
    // Supervised denies the automation tools: Code Mode no longer has `automation.create`, so
    // the run cannot schedule a prompt that outlives it (plan 4d660f18).
    let automation = recording("automation-denied")?;
    assert!(
        automation
            .stdout
            .iter()
            .any(|line| line.contains("Unknown tool 'automation.create'")),
        "automation-denied"
    );
    let automation = decode(&automation);
    assert_eq!(tools(&automation), ["execute"]);
    assert_eq!(finished(&automation).and_then(|(_, r)| r), Some("denied"));
    // OpenCode 2 calls its command tool `shell` (1.x: `bash`); the `bash` permission rule still
    // governs it.
    assert!(tools(&decode(&recording("full-access")?)).contains(&"shell"));
    assert!(tools(&decode(&recording("multi-tool")?)).contains(&"shell"));
    assert_eq!(
        finished(&decode(&recording("multi-dir")?)).and_then(|(_, r)| r),
        Some("# Extra directory notes")
    );

    // An unknown model is an `error` event.
    let error = decode(&recording("error")?);
    assert!(matches!(
        finished(&error),
        Some((Outcome::Error { .. }, None))
    ));
    Ok(())
}

#[test]
fn usage_sums_the_calls_and_keeps_the_last() -> anyhow::Result<()> {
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
    let one = TokenUsage {
        input: 217,
        output: 29,
        cache_read: 7_680,
        cache_creation: 0,
    };
    assert_eq!((total, last), (Some(one), Some(one)), "one call");
    let (total, last) = usage("tool-use")?;
    assert!(total.zip(last).is_some_and(|(t, l)| t.output > l.output));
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
    ot_agents::process::run(&OpencodeDriver::default(), spec, tx, None).await?;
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
    let killed = replay_through_process("interrupt").await?;
    assert!(matches!(
        finished(&killed),
        Some((Outcome::Error { .. }, None))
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

/// Each child as `opencode session export` printed it once the run was over: the fixture's
/// `subagents-exports/<id>.json`.
#[derive(Debug)]
struct SavedExports;

impl ot_agents::subagents::ChildSource for SavedExports {
    fn read(&mut self, id: &str) -> Option<ot_agents::subagents::ChildLog> {
        let path = fixtures().join(format!("subagents-exports/{id}.json"));
        ot_agents::opencode::children::export_log(&std::fs::read_to_string(path).ok()?)
    }
}

/// Plan 01a29b70: a full-access turn that starts two background subagents (OpenCode 2.4.1).
/// The stream has each `subagent` call, naming its child session in its metadata, and the
/// `background_wait` jobs; the children's steps come from `opencode session export`.
#[test]
fn a_run_keeps_each_subagents_steps_apart_and_waits_for_them() -> anyhow::Result<()> {
    let recording = recording("subagents")?;
    let decode_with = |mut decoder: OpencodeDecoder| -> Vec<AgentEvent> {
        let mut events: Vec<AgentEvent> = recording
            .stdout
            .iter()
            .flat_map(|line| ot_agents::Decoder::decode(&mut decoder, line))
            .collect();
        events.extend(ot_agents::Decoder::at_end(&mut decoder));
        events
    };
    let events = decode_with(OpencodeDecoder::with_children(Box::new(SavedExports)));
    let alpha = "ses_d6457f712ffetkNPpdFgghE6gx";
    let beta = "ses_d6457f712ffdG2ZSsRh1ZfXgf0";
    let mut started = Vec::new();
    let mut ended = Vec::new();
    let mut steps: std::collections::BTreeMap<&str, Vec<&AgentEvent>> = Default::default();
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
                started.push((id.as_str(), call_id.is_some(), title.as_str()));
            }
            AgentEvent::Subagent { id, event } => {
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
    assert_eq!(
        started,
        [
            (alpha, true, "Run echo alpha task"),
            (beta, true, "Run echo beta task")
        ]
    );
    assert_eq!(ended.len(), 2, "{ended:?}");
    for (id, word) in [(alpha, "alpha-from-A"), (beta, "beta-from-B")] {
        let timeline = &steps[id];
        assert!(
            timeline.iter().any(|e| matches!(
                e,
                AgentEvent::ToolCall { name, input, .. }
                    if name == "shell" && input["command"].as_str().is_some_and(|c| c.contains(word))
            )),
            "{id}: {timeline:?}"
        );
        assert!(
            matches!(timeline.last(), Some(AgentEvent::Text(t)) if t == word),
            "{id}: {timeline:?}"
        );
    }
    // The run ends once, at its last `stop`, with the answer that names both.
    let finishes: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, AgentEvent::Finished { .. }))
        .collect();
    assert_eq!(finishes.len(), 1);
    let Some(AgentEvent::Finished {
        outcome: Outcome::Success,
        result: Some(result),
        cost_usd,
        usage,
        turns,
        ..
    }) = finishes.first()
    else {
        anyhow::bail!("not a success: {finishes:?}");
    };
    assert!(
        result.contains("alpha-from-A") && result.contains("beta-from-B"),
        "{result}"
    );
    assert_eq!(*turns, Some(4), "the run's own four model calls");
    assert_eq!(*cost_usd, Some(0.0));
    // The run's tokens are its own four calls', none of its children's.
    let own = |field: fn(&serde_json::Value) -> u64| -> u64 {
        recording
            .stdout
            .iter()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter(|v| v["type"] == "step_finish")
            .map(|v| field(&v["part"]["tokens"]))
            .sum()
    };
    let output = own(|t| t["output"].as_u64().unwrap_or_default());
    assert_eq!(usage.map(|u| u.output), Some(output));
    // Reading the children changes nothing of the run's own end.
    let plain = decode(&recording);
    let plain_finish: Vec<_> = plain
        .iter()
        .filter(|e| matches!(e, AgentEvent::Finished { .. }))
        .collect();
    assert_eq!(finishes, plain_finish);
    Ok(())
}

/// Plan 01a29b70: a supervised run over ACP that starts two background subagents (OpenCode
/// 2.4.1, recorded with a small client of `opencode acp`). Each child's steps come on the
/// parent's session tagged `_meta."opencode/child-session"`, and each `subagent` call names its
/// child in `rawOutput.metadata.sessionID`. The prompt ended while the children ran, so only the
/// first child's command is in it, and no end: the turn's end ends both.
#[test]
fn an_acp_run_keeps_each_subagents_steps_apart() -> anyhow::Result<()> {
    let recording = Recording::load(&fixtures().join("acp/subagents.ndjson"))?;
    let request = RunRequest {
        permission_prompts: true,
        cwd: Some(PathBuf::from(ot_platform::abs!("/tmp/w"))),
        ..RunRequest::new("start two subagents", Uuid::nil())
    };
    let driver = OpencodeDriver::default();
    let spec = driver.command(&request).map_err(anyhow::Error::msg)?;
    let mut decoder = driver.run_decoder(&request, &spec);
    let events: Vec<AgentEvent> = recording
        .stdout
        .iter()
        .flat_map(|line| decoder.decode(line))
        .collect();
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
                steps.entry(id.as_str()).or_default().push(event);
            }
            AgentEvent::ToolCall { id, .. } => own_calls.push(id.as_str()),
            _ => {}
        }
    }
    assert_eq!(
        started,
        [(
            "ses_d642e1e42ffeR2ZS0ilc26OXc8",
            Some("call_00_ydev1ara0vhp671sxxojffwn".to_owned()),
            "Subagent A echo alpha"
        )]
    );
    // The run's own calls are the two `subagent` calls; the child's command is its own.
    assert_eq!(
        own_calls,
        [
            "call_00_ydev1ara0vhp671sxxojffwn",
            "call_01_1rpnln0oqdl9pev6hebg4nle"
        ]
    );
    let alpha = &steps["ses_d642e1e42ffeR2ZS0ilc26OXc8"];
    assert!(
        alpha.iter().any(|e| matches!(
            e,
            AgentEvent::ToolResult { output, is_error: false, .. } if output.trim() == "alpha-from-A"
        )),
        "{alpha:?}"
    );
    assert!(events.iter().any(|e| matches!(
        e,
        AgentEvent::Finished {
            outcome: Outcome::Success,
            ..
        }
    )));
    Ok(())
}
