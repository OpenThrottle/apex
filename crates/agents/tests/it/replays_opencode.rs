//! The OpenCode driver against the recorded sessions in `fixtures/replays/opencode` (opencode 2.4.1,
//! OpenCode Zen's free `opencode/big-pickle`).

use std::path::{Path, PathBuf};

use ot_agents::opencode::events::{Line, parse_line};
use ot_agents::opencode::{CONFIG_ENV, OpencodeDriver};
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

fn decode(recording: &Recording) -> Vec<AgentEvent> {
    let mut decoder = OpencodeDriver::default().decoder();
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
        program: "/bin/sh".into(),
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
