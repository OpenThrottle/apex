//! A real `codex` turn and a resumed one, with the machine's own ChatGPT-plan (or API-key) login.
//!
//! Spends a little usage, so it is ignored by default:
//! `cargo nextest run --workspace --run-ignored only -E 'package(ot-agents) & test(/^live_codex::/)'`
//! (versions and setup: `crates/AGENTS.md`, *Live driver tests*).

use ot_agents::codex::CodexDriver;
use ot_agents::{
    AgentDriver, AgentEvent, LimitsAnswer, Outcome, PermissionMode, RunRequest, Session,
};
use ot_api::domain::LimitsGap;
use uuid::Uuid;

/// Run `request` through the real process path and return every event.
async fn run(driver: &CodexDriver, request: &RunRequest) -> anyhow::Result<Vec<AgentEvent>> {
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
#[ignore = "runs the real codex CLI and spends usage"]
async fn a_chat_turn_and_a_resumed_turn_work_with_the_local_login() -> anyhow::Result<()> {
    let driver = CodexDriver::default();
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
    assert_eq!(session_id(&second), Some(id.as_str()), "the same thread");
    assert_success(&second);
    assert!(
        answer(&second).to_lowercase().contains("heron"),
        "the resumed turn remembers: {second:?}"
    );
    Ok(())
}

/// A cancelled turn must not pin the old sandbox on the next one (OT task 01a231b9-0324): a
/// read-only turn is cancelled mid-run through the real process path (SIGTERM to its group, as a
/// chat cancel does), and a full-access resume of the same thread then writes a file. With the
/// SIGKILL-only stop the resumed turn still reported a read-only filesystem.
#[tokio::test]
#[ignore = "runs the real codex CLI and spends usage"]
async fn a_full_access_resume_after_a_cancel_can_write() -> anyhow::Result<()> {
    let driver = CodexDriver::default();
    let dir = tempfile::tempdir()?;
    let request = |prompt: &str, session, permission| RunRequest {
        cwd: Some(dir.path().to_path_buf()),
        session,
        permission,
        ..RunRequest::new(prompt, Uuid::nil())
    };

    let first = run(
        &driver,
        &request(
            "Reply with: OK.",
            Session::New(Uuid::now_v7()),
            PermissionMode::Default,
        ),
    )
    .await?;
    assert_success(&first);
    let id = session_id(&first)
        .ok_or_else(|| anyhow::anyhow!("no SessionStarted in {first:?}"))?
        .to_owned();

    // Cancel the second turn once it has started: dropping the run is what a cancel does.
    let spec = driver
        .command(&request(
            "Count from 1 to 500, one number per line, with no other text.",
            Session::Resume(id.clone()),
            PermissionMode::Default,
        ))
        .map_err(anyhow::Error::msg)?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    {
        let cancelled = ot_agents::process::run(&driver, spec, tx, None);
        tokio::pin!(cancelled);
        tokio::select! {
            _ = &mut cancelled => anyhow::bail!("the turn ended before it could be cancelled"),
            started = rx.recv() => anyhow::ensure!(started.is_some(), "no event before the cancel"),
        }
    }
    // Let the stop finish (SIGTERM, then the grace) before the next turn resumes the thread.
    tokio::time::sleep(ot_agents::process::STOP_GRACE + std::time::Duration::from_secs(1)).await;

    let third = run(
        &driver,
        &request(
            "Use a shell command to create out.txt containing exactly: hello. Then reply with: done.",
            Session::Resume(id),
            PermissionMode::Bypass,
        ),
    )
    .await?;
    assert_success(&third);
    let written = std::fs::read_to_string(dir.path().join("out.txt")).unwrap_or_default();
    assert_eq!(
        written.trim(),
        "hello",
        "the resumed turn could write: {third:?}"
    );
    Ok(())
}

/// What is left of the plan, read with no model turn. Nothing of the account is printed.
#[tokio::test]
#[ignore = "asks the real codex CLI for its login's limits"]
async fn the_limits_are_read_with_the_local_login() -> anyhow::Result<()> {
    let answer = ot_agents::Drivers::standard().limits("codex").await;
    match answer {
        Some(LimitsAnswer::Read { reading, .. }) => {
            anyhow::ensure!(!reading.windows.is_empty(), "no window: {reading:?}");
            println!("{reading:?}");
        }
        Some(LimitsAnswer::NotAsked(LimitsGap::ApiKey)) => {}
        Some(LimitsAnswer::Failed { message, .. }) => anyhow::bail!(message),
        other => anyhow::bail!("codex was not asked: {other:?}"),
    }
    Ok(())
}
