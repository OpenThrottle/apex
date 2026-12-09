//! `ot hook <event>` from outside an OT Loop run: it drains the payload, prints nothing and allows
//! the event, so an agent session that is not a run is never disturbed.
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
