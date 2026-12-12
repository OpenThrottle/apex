//! A real `hermes` turn and a resumed one, on `$OT_HERMES_TEST_MODEL` (`provider/model`; the default
//! when unset).
//!
//! macOS only: the driver starts Hermes under `sandbox-exec`. May spend a little usage, so it is
//! ignored by default:
//! `cargo nextest run --workspace --run-ignored only -E 'package(ot-agents) & test(/^live_hermes::/)'`
//! (versions and setup: `crates/AGENTS.md`, *Live driver tests*).

use ot_agents::hermes::{DEFAULT_MODEL, HermesDriver};
use ot_agents::{AgentDriver, AgentEvent, Outcome, PermissionMode, RunRequest, Session};
use uuid::Uuid;

/// Run `request` through the real process path and return every event.
async fn run(driver: &HermesDriver, request: &RunRequest) -> anyhow::Result<Vec<AgentEvent>> {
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
#[ignore = "runs the real hermes CLI and may spend usage"]
async fn a_chat_turn_and_a_resumed_turn_work_with_the_local_login() -> anyhow::Result<()> {
    let driver = HermesDriver::default();
    let dir = tempfile::tempdir()?;
    let request = |prompt: &str, session| RunRequest {
        cwd: Some(dir.path().to_path_buf()),
        model: Some(
            std::env::var("OT_HERMES_TEST_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.to_owned()),
        ),
        session,
        permission: PermissionMode::Bypass,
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
    assert_eq!(session_id(&second), Some(id.as_str()), "the same session");
    assert_success(&second);
    assert!(
        answer(&second).to_lowercase().contains("heron"),
        "the resumed turn remembers: {second:?}"
    );
    Ok(())
}
