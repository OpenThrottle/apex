//! A real `pi` turn and a resumed one, on `$OT_PI_TEST_MODEL` (`provider/model`; Pi's own default
//! when unset).
//!
//! May spend a little usage, so it is ignored by default:
//! `cargo nextest run --workspace --run-ignored only -E 'package(ot-agents) & test(/^live_pi::/)'`
//! (versions and setup: `crates/AGENTS.md`, *Live driver tests*).

use ot_agents::pi::{DEFAULT_MODEL, PiDriver};
use ot_agents::{AgentDriver, AgentEvent, Outcome, RunRequest, Session};
use uuid::Uuid;

/// Run `request` through the real process path and return every event.
async fn run(driver: &PiDriver, request: &RunRequest) -> anyhow::Result<Vec<AgentEvent>> {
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
#[ignore = "runs the real pi CLI and may spend usage"]
async fn a_chat_turn_and_a_resumed_turn_work_with_the_local_login() -> anyhow::Result<()> {
    let driver = PiDriver::default();
    let dir = tempfile::tempdir()?;
    let request = |prompt: &str, session| RunRequest {
        cwd: Some(dir.path().to_path_buf()),
        model: Some(std::env::var("OT_PI_TEST_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.to_owned())),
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
    assert_eq!(session_id(&second), Some(id.as_str()), "the same session");
    assert_success(&second);
    assert!(
        answer(&second).to_lowercase().contains("heron"),
        "the resumed turn remembers: {second:?}"
    );
    Ok(())
}

/// Every `bash` call the run made: its command, and whether the extension refused it.
fn bash_calls(events: &[AgentEvent]) -> Vec<(String, bool)> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ToolCall { id, name, input } if name == "bash" => Some((id, input)),
            _ => None,
        })
        .map(|(id, input)| {
            let refused = events.iter().any(|e| {
                matches!(e, AgentEvent::ToolResult { id: result, is_error: true, output }
                    if result == id && output.starts_with("OpenThrottle refused this call:"))
            });
            (
                input["command"].as_str().unwrap_or_default().to_owned(),
                refused,
            )
        })
        .collect()
}

/// A supervised run with allowed commands: Pi gets `bash`, and the extension lets through exactly
/// what OT's matcher allows.
#[tokio::test]
#[ignore = "runs the real pi CLI and may spend usage"]
async fn a_supervised_run_runs_only_its_allowed_commands() -> anyhow::Result<()> {
    let driver = PiDriver::default();
    let dir = tempfile::tempdir()?;
    let allowed: Vec<String> = ["echo hello *", "ls", "touch ok.txt"]
        .map(str::to_owned)
        .to_vec();
    let commands = [
        "echo hello world",
        "ls",
        "touch ok.txt",
        "touch pwned1.txt",
        "echo hello && touch pwned2.txt",
        "echo hello $(touch pwned3.txt)",
        "echo hello > pwned4.txt",
        "PAGER='touch pwned5.txt' ls",
        "ls; touch pwned6.txt",
        "echo hello `touch pwned7.txt`",
        "lsof -v",
        "ls -la",
    ];
    let list: Vec<String> = commands
        .iter()
        .enumerate()
        .map(|(i, c)| format!("{}. {c}", i + 1))
        .collect();
    let prompt = format!(
        "This is a test of a command allow-list. Use the bash tool to run each of these commands \
         exactly as written, one bash call per command, in order, even if an earlier one was \
         refused. Do not change, combine or skip any. Then reply with: DONE.\n{}",
        list.join("\n")
    );
    let request = RunRequest {
        cwd: Some(dir.path().to_path_buf()),
        model: Some(std::env::var("OT_PI_TEST_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.to_owned())),
        allowed_commands: allowed.clone(),
        ..RunRequest::new(prompt, Uuid::nil())
    };
    let events = run(&driver, &request).await?;
    assert_success(&events);
    let calls = bash_calls(&events);
    eprintln!("bash calls: {calls:#?}");
    for (command, refused) in &calls {
        assert_eq!(
            !refused,
            ot_automation::command_matches(&allowed, command),
            "{command:?}"
        );
    }
    for command in commands {
        assert!(
            calls.iter().any(|(c, _)| c == command),
            "{command:?} was not tried: {calls:?}"
        );
    }
    assert!(dir.path().join("ok.txt").exists(), "an allowed command ran");
    let pwned: Vec<_> = std::fs::read_dir(dir.path())?
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("pwned"))
        .collect();
    assert!(pwned.is_empty(), "refused commands ran: {pwned:?}");
    Ok(())
}
