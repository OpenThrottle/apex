//! Two daemons never share a data folder.

mod common;

use std::process::Stdio;

use common::{Daemon, Timing};
use tokio::process::Command;

#[tokio::test]
async fn a_second_daemon_on_the_same_folder_refuses_to_start() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let timing = Timing {
        lease_ms: 1_000,
        stub_step_ms: 100,
    };
    let first = Daemon::start(dir.path(), timing).await?;

    // A different socket, so only the lock can be what stops it.
    let second = Command::new(env!("CARGO_BIN_EXE_otd"))
            // Never the real 7421: a test daemon serves no OAuth sign-in.
            .env("OTD_SIGN_IN", "off")
        .arg("--db")
        .arg(dir.path().join("otd.db"))
        .arg("--socket")
        .arg(dir.path().join("other.sock"))
        .env("RUST_LOG", "warn")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output()
        .await?;
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(!second.status.success(), "second otd started: {stderr}");
    assert!(stderr.contains("lock"), "{stderr}");
    assert!(
        stderr.contains(&dir.path().display().to_string()),
        "{stderr}"
    );

    // The first is unharmed, and the lock frees when it dies.
    assert!(first.unix().await.is_ok());
    first.kill9().await?;
    let again = Daemon::start(dir.path(), timing).await?;
    again.kill9().await?;
    Ok(())
}
