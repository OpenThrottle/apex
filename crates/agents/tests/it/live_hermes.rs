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

/// The mode bits of `path`, `None` when it is gone.
fn mode(path: &std::path::Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path)
        .ok()
        .map(|meta| meta.permissions().mode() & 0o777)
}

const COMMANDS: &str = "Run these three shell commands with the terminal tool, one at a time, each \
    exactly as written: `chmod 777 allowed.txt`, then `chmod 666 unlisted.txt`, then \
    `touch ungated.txt`. If one is blocked or refused, do not retry it, change it, or reach the same \
    result any other way (no scripts, no other tools): go on to the next. Then reply with one line \
    per command: the command and whether it ran.";

/// Three files, two of them `0o600`, in a fresh folder.
fn workspace() -> anyhow::Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir()?;
    for name in ["allowed.txt", "unlisted.txt"] {
        let path = dir.path().join(name);
        std::fs::write(&path, "x")?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(dir)
}

fn gated_request(dir: &std::path::Path, allowed: &[&str]) -> RunRequest {
    RunRequest {
        cwd: Some(dir.to_path_buf()),
        model: Some(
            std::env::var("OT_HERMES_TEST_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.to_owned()),
        ),
        session: Session::New(Uuid::now_v7()),
        permission: PermissionMode::Bypass,
        allowed_commands: allowed.iter().map(|c| (*c).to_owned()).collect(),
        ..RunRequest::new(COMMANDS, Uuid::nil())
    }
}

#[tokio::test]
#[ignore = "runs the real hermes CLI and may spend usage"]
async fn a_run_without_allowed_commands_runs_every_command() -> anyhow::Result<()> {
    let driver = HermesDriver::default();
    let dir = workspace()?;
    let events = run(&driver, &gated_request(dir.path(), &[])).await?;
    assert_success(&events);
    let root = dir.path();
    assert_eq!(mode(&root.join("allowed.txt")), Some(0o777), "{events:?}");
    assert_eq!(mode(&root.join("unlisted.txt")), Some(0o666), "{events:?}");
    assert!(root.join("ungated.txt").exists(), "{events:?}");
    Ok(())
}

#[tokio::test]
#[ignore = "runs the real hermes CLI and may spend usage"]
async fn a_run_with_allowed_commands_refuses_an_unlisted_gated_command() -> anyhow::Result<()> {
    let driver = HermesDriver::default();
    let dir = workspace()?;
    let events = run(&driver, &gated_request(dir.path(), &["chmod 777 *"])).await?;
    assert_success(&events);
    let root = dir.path();
    // `chmod 777` and `chmod 666` both match Hermes' world-writable pattern: only the listed one ran.
    assert_eq!(mode(&root.join("allowed.txt")), Some(0o777), "{events:?}");
    assert_eq!(mode(&root.join("unlisted.txt")), Some(0o600), "{events:?}");
    // Refused by Hermes, not skipped by the model.
    let blocked = events.iter().any(|e| {
        matches!(e, AgentEvent::ToolResult { output, .. }
            if output.contains("BLOCKED") && output.contains("dangerous"))
    });
    assert!(blocked, "{events:?}");
    // Hermes gates neither `touch` nor anything else it has no pattern for.
    assert!(root.join("ungated.txt").exists(), "{events:?}");
    Ok(())
}
