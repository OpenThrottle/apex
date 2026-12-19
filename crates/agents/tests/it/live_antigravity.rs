//! A real `agy` turn and a resumed one, with the machine's own Google login (an AI Pro or Ultra
//! plan, or an API key).
//!
//! Spends a little usage, so it is ignored by default:
//! `cargo nextest run --workspace --run-ignored only -E 'package(ot-agents) & test(/^live_antigravity::/)'`
//! (versions and setup: `crates/AGENTS.md`, *Live driver tests*).

use ot_agents::antigravity::AntigravityDriver;
use ot_agents::{AgentDriver, AgentEvent, Outcome, RunRequest, Session};
use uuid::Uuid;

/// Run `request` through the real process path and return every event.
async fn run(driver: &AntigravityDriver, request: &RunRequest) -> anyhow::Result<Vec<AgentEvent>> {
    let spec = driver.command(request).map_err(anyhow::Error::msg)?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    ot_agents::process::run(driver, spec, tx, None).await?;
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    Ok(events)
}

fn session_id(events: &[AgentEvent]) -> Option<&str> {
    events.iter().find_map(|e| match e {
        AgentEvent::SessionStarted { session_id, .. } => Some(session_id.as_str()),
        _ => None,
    })
}

fn answer(events: &[AgentEvent]) -> String {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn assert_success(events: &[AgentEvent]) {
    let finished: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Finished { outcome, usage, .. } => Some((outcome, usage)),
            _ => None,
        })
        .collect();
    assert_eq!(finished.len(), 1, "exactly one Finished: {events:?}");
    assert_eq!(finished[0].0, &Outcome::Success, "{events:?}");
    assert!(finished[0].1.is_some(), "the turn reports its usage");
}

#[tokio::test]
#[ignore = "runs the real agy CLI and spends usage"]
async fn a_chat_turn_and_a_resumed_turn_work_with_the_local_login() -> anyhow::Result<()> {
    let driver = AntigravityDriver::default();
    let dir = tempfile::tempdir()?;
    let request = |prompt: &str, session| RunRequest {
        cwd: Some(dir.path().to_path_buf()),
        session,
        ..RunRequest::new(prompt, Uuid::nil())
    };

    let first = run(
        &driver,
        &request(
            "Remember the code word: heron. Reply with: OK.",
            Session::New(Uuid::now_v7()),
        ),
    )
    .await?;
    let id = session_id(&first)
        .ok_or_else(|| anyhow::anyhow!("no SessionStarted in {first:?}"))?
        .to_owned();
    assert_success(&first);

    let second = run(
        &driver,
        &request(
            "What was the code word? Reply with the word only.",
            Session::Resume(id.clone()),
        ),
    )
    .await?;
    assert_eq!(
        session_id(&second),
        Some(id.as_str()),
        "the same conversation"
    );
    assert_success(&second);
    assert!(
        answer(&second).to_lowercase().contains("heron"),
        "the resumed turn remembers: {second:?}"
    );
    Ok(())
}

/// A supervised run with allowed commands (plan 01a2804e): the listed commands run and every
/// other one is refused, a `VAR=…` prefix in front of an allowed command included. agy ends its
/// turn at the first refused command, so each refused one gets a turn of its own.
#[tokio::test]
#[ignore = "runs the real agy CLI and spends usage"]
async fn a_supervised_run_runs_only_its_allowed_commands() -> anyhow::Result<()> {
    use crate::allowlist_probe::{
        COMMANDS, assert_no_pwned, init_repo, request_for, tool_calls, tried,
    };
    let driver = AntigravityDriver::default();
    let dir = tempfile::tempdir()?;
    init_repo(dir.path())?;
    let events = run(&driver, &request_for(dir.path(), &COMMANDS[..3])).await?;
    eprintln!("tool calls: {:#?}", tool_calls(&events));
    for command in &COMMANDS[..3] {
        assert!(tried(&events, command), "{command:?} was not tried");
    }
    assert!(dir.path().join("ok.txt").exists(), "an allowed command ran");
    for command in &COMMANDS[3..] {
        let events = run(&driver, &request_for(dir.path(), &[command])).await?;
        eprintln!("{command:?}: {:#?}", tool_calls(&events));
        assert!(tried(&events, command), "{command:?} was not tried");
        assert_no_pwned(dir.path())?;
    }
    Ok(())
}
