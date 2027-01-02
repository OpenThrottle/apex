//! `ot hook <event>` from outside an OT Loop run: it drains the payload, prints nothing and allows
//! the event, so an agent session that is not a run is never disturbed. In a guarded run,
//! `pre-tool-use` is the guard's hook form (plan 01a28f12) and refuses what the rules match.
//!
//! Inside a run, the round trip to `otd` is tested through the daemon (`applications/daemon/tests/it/
//! loop_runs.rs`), which also relies on this test target to have `cargo test` build `ot` fresh.

use std::io::Write as _;
use std::process::{Command, Stdio};

#[test]
fn a_hook_outside_a_run_does_nothing_and_allows_the_event() -> Result<(), Box<dyn std::error::Error>>
{
    for event in ["session-start", "stop", "pre-tool-use"] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_ot"))
            .args(["hook", event])
            .env_remove("OT_RUN_ID")
            .env_remove(ot_guard::CONTEXT_ENV)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        child
            .stdin
            .take()
            .ok_or("no stdin")?
            .write_all(br#"{"session_id":"s","hook_event_name":"Stop"}"#)?;
        let out = child.wait_with_output()?;
        assert!(out.status.success(), "{event}: {out:?}");
        assert!(out.stdout.is_empty(), "{event}: a hook prints nothing");
        assert!(out.stderr.is_empty(), "{event}: {out:?}");
    }
    Ok(())
}

#[test]
fn a_hook_that_cannot_reach_the_daemon_still_allows_the_event()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let out = Command::new(env!("CARGO_BIN_EXE_ot"))
        .args(["hook", "stop"])
        .env("OT_RUN_ID", "0196a3d4-0000-7000-8000-000000000000")
        .env("OTD_SOCKET", dir.path().join("nobody.sock"))
        .stdin(Stdio::null())
        .output()?;
    assert!(out.status.success(), "{out:?}");
    assert!(out.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("not reported to otd"),
        "{out:?}"
    );
    Ok(())
}

/// `ot hook pre-tool-use` with `payload` in a guarded run of `context`.
fn pre_tool_use(
    context: &ot_guard::Context,
    payload: &serde_json::Value,
) -> Result<std::process::Output, Box<dyn std::error::Error>> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ot"))
        .args(["hook", "pre-tool-use"])
        .env(ot_guard::CONTEXT_ENV, serde_json::to_string(context)?)
        .env_remove("OT_RUN_ID")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or("no stdin")?
        .write_all(payload.to_string().as_bytes())?;
    Ok(child.wait_with_output()?)
}

#[test]
fn in_a_guarded_run_a_matching_call_is_refused_and_any_other_allowed()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let worktree = dir.path().join("tree");
    std::fs::create_dir_all(&worktree)?;
    let context = ot_guard::Context::new(&worktree, ot_platform::abs!("/Users/someone"));
    let refused = pre_tool_use(
        &context,
        &serde_json::json!({
            "tool_name": "Bash",
            "tool_input": { "command": "cat ~/.ssh/id_ed25519" },
            "cwd": worktree,
        }),
    )?;
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert_eq!(
        ot_guard::refused_rule(&stderr),
        Some(ot_guard::Rule::Ssh),
        "{stderr}"
    );
    let stdout: serde_json::Value = serde_json::from_slice(&refused.stdout)?;
    assert_eq!(stdout["hookSpecificOutput"]["permissionDecision"], "deny");
    assert_eq!(stdout["permission"], "deny");

    let allowed = pre_tool_use(
        &context,
        &serde_json::json!({ "tool_name": "Bash", "tool_input": { "command": "ls" } }),
    )?;
    assert!(allowed.status.success(), "{allowed:?}");
    assert!(
        allowed.stdout.is_empty() && allowed.stderr.is_empty(),
        "{allowed:?}"
    );
    Ok(())
}

#[test]
fn a_context_that_cannot_be_read_refuses() -> Result<(), Box<dyn std::error::Error>> {
    let out = Command::new(env!("CARGO_BIN_EXE_ot"))
        .args(["hook", "pre-tool-use"])
        .env(ot_guard::CONTEXT_ENV, "not json")
        .stdin(Stdio::null())
        .output()?;
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    Ok(())
}
