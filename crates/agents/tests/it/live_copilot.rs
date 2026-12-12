//! A real `copilot` turn and a resumed one, with the local `copilot login` (the environment a run
//! gets leaves `GH_TOKEN` and `GITHUB_TOKEN` behind), and the access modes on a real write.
//!
//! Spends a little usage, so it is ignored by default:
//! `cargo nextest run --workspace --run-ignored only -E 'package(ot-agents) & test(/^live_copilot::/)'`
//! (versions and setup: `crates/AGENTS.md`, *Live driver tests*).

use ot_agents::copilot::CopilotDriver;
use ot_agents::{AgentDriver, AgentEvent, Outcome, PermissionMode, RunRequest, Session};
use uuid::Uuid;

/// Run `request` through the real process path and return every event.
async fn run(driver: &CopilotDriver, request: &RunRequest) -> anyhow::Result<Vec<AgentEvent>> {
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
    assert!(
        finished[0].1.is_some_and(|u| u.output > 0),
        "the turn's tokens are read from the session log: {events:?}"
    );
}

#[tokio::test]
#[ignore = "runs the real copilot CLI and spends usage"]
async fn a_chat_turn_and_a_resumed_turn_work_with_the_local_login() -> anyhow::Result<()> {
    let driver = CopilotDriver::default();
    let dir = tempfile::tempdir()?;
    let request = |prompt: &str, session| RunRequest {
        cwd: Some(dir.path().to_path_buf()),
        session,
        ..RunRequest::new(prompt, Uuid::nil())
    };

    let asked = Uuid::now_v7();
    let first = run(
        &driver,
        &request(
            "Remember the code word: heron. Reply with: OK.",
            Session::New(asked),
        ),
    )
    .await?;
    let id = session_id(&first)
        .ok_or_else(|| anyhow::anyhow!("no SessionStarted in {first:?}"))?
        .to_owned();
    assert_eq!(id, asked.to_string(), "the session is the id OT asked for");
    assert_success(&first);

    let second = run(
        &driver,
        &request(
            "What was the code word? Reply with the word only.",
            Session::Resume(id.clone()),
        ),
    )
    .await?;
    assert_success(&second);
    assert!(
        answer(&second).to_lowercase().contains("heron"),
        "the resumed turn remembers: {second:?}"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "runs the real copilot CLI and spends usage"]
async fn supervised_denies_a_write_that_accept_edits_makes() -> anyhow::Result<()> {
    let driver = CopilotDriver::default();
    let prompt = "Use your file edit tool to create out.txt containing exactly: hello. Do not ask. \
                  Then reply with: done.";
    for (permission, writes) in [
        (PermissionMode::Default, false),
        (PermissionMode::AcceptEdits, true),
    ] {
        let dir = tempfile::tempdir()?;
        let events = run(
            &driver,
            &RunRequest {
                cwd: Some(dir.path().to_path_buf()),
                permission,
                ..RunRequest::new(prompt, Uuid::now_v7())
            },
        )
        .await?;
        let denied = events
            .iter()
            .any(|e| matches!(e, AgentEvent::PermissionDenied { .. }));
        assert_eq!(
            dir.path().join("out.txt").exists(),
            writes,
            "{permission:?}: {events:?}"
        );
        assert_eq!(denied, !writes, "{permission:?}: {events:?}");
    }
    Ok(())
}
