//! `otd --screen-recording-status`, the child otd reads its own permission through (plan
//! 01a2b345): it answers and exits before it opens or makes anything.

use std::process::Stdio;

use crate::common::{PATIENCE, report};
use tokio::process::Command;

#[tokio::test]
async fn the_status_probe_answers_without_starting_otd() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let mut otd = Command::new(env!("CARGO_BIN_EXE_otd"));
    otd.arg(ot_permissions::PROBE_ARG)
        // Everything otd would make goes in here, so an empty folder means it made nothing.
        .env(ot_platform::HOME_VAR, home.path())
        .env("OTD_DB", home.path().join("data/otd.db"))
        .env("OTD_SOCKET", home.path().join("otd.sock"))
        .env("OTD_SIGN_IN", "off")
        .env_remove("OTD_TCP")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(PATIENCE, otd.output()).await??;
    let report = report(&output);

    assert!(output.status.success(), "{report}");
    // Only read, never asked for: which one depends on the machine.
    let expected: &[&str] = if cfg!(target_os = "macos") {
        &["granted\n", "not-granted\n"]
    } else {
        &["not-applicable\n"]
    };
    let answer = String::from_utf8(output.stdout)?;
    assert!(expected.contains(&answer.as_str()), "{report}");
    assert_eq!(std::fs::read_dir(home.path())?.count(), 0, "{report}");
    Ok(())
}
