//! A second daemon never takes, or removes, a socket a live daemon serves.

use std::path::Path;
use std::process::Stdio;

use crate::common::{Daemon, PATIENCE, Timing, report};
use tokio::process::Command;

const TIMING: Timing = Timing {
    lease_ms: 1_000,
    stub_step_ms: 100,
};

/// Run a second `otd` on its own database, with the socket given by `--socket` or `OTD_SOCKET`.
async fn second_on(
    db_dir: &Path,
    socket: &Path,
    by_env: bool,
) -> anyhow::Result<std::process::Output> {
    let mut otd = Command::new(env!("CARGO_BIN_EXE_otd"));
    otd.arg("--db")
        .arg(db_dir.join("otd.db"))
        .args(["--secrets", "memory", "--textgen", "off"])
        .env("OTD_SIGN_IN", "off")
        .env_remove("OTD_TCP")
        .env("RUST_LOG", "warn")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if by_env {
        otd.env("OTD_SOCKET", socket);
    } else {
        otd.env_remove("OTD_SOCKET").arg("--socket").arg(socket);
    }
    Ok(tokio::time::timeout(PATIENCE, otd.output()).await??)
}

#[tokio::test]
async fn a_second_daemon_does_not_take_a_live_socket() -> anyhow::Result<()> {
    let first_dir = tempfile::tempdir()?;
    let first = Daemon::start(first_dir.path(), TIMING).await?;
    for by_env in [false, true] {
        let other = tempfile::tempdir()?;
        let output = second_on(other.path(), &first.socket, by_env).await?;
        let report = report(&output);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{report}");
        assert!(
            stderr.contains(&first.socket.display().to_string()),
            "{report}"
        );
        assert!(stderr.contains("another otd is serving"), "{report}");
        assert!(!other.path().join("otd.db").exists(), "{report}");
        // A Windows pipe is no file.
        assert!(cfg!(windows) || first.socket.exists(), "{report}");
        assert!(first.unix().await.is_ok(), "{report}");
    }
    first.kill9().await?;
    Ok(())
}

#[tokio::test]
async fn a_stale_socket_from_a_killed_daemon_is_replaced() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let first = Daemon::start(dir.path(), TIMING).await?;
    let socket = first.socket.clone();
    first.kill9().await?;
    assert!(
        cfg!(windows) || socket.exists(),
        "kill -9 leaves the socket file"
    );
    let again = Daemon::start(dir.path(), TIMING).await?;
    assert!(again.unix().await.is_ok());
    again.kill9().await?;
    Ok(())
}

// On Windows the path only names the pipe, and nothing is made there.
#[cfg(unix)]
#[tokio::test]
async fn a_regular_file_at_the_socket_path_is_not_deleted() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("not-a-socket");
    std::fs::write(&file, "precious")?;
    let output = second_on(dir.path(), &file, false).await?;
    let report = report(&output);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{report}");
    assert!(stderr.contains(&file.display().to_string()), "{report}");
    assert_eq!(std::fs::read_to_string(&file)?, "precious");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn shutdown_leaves_a_socket_another_daemon_bound() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut first = Daemon::start(dir.path(), TIMING).await?;
    let socket = first.socket.clone();
    // Another daemon replaces the file while the first still runs.
    std::fs::remove_file(&socket)?;
    let other = std::os::unix::net::UnixListener::bind(&socket)?;
    let accepting = std::thread::spawn(move || other.accept().map(|_| ()));

    // SIGTERM: the API socket now belongs to the other listener.
    let pid = first.child.id().expect("pid");
    let sent = std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()?;
    assert!(sent.success());
    let status = tokio::time::timeout(PATIENCE, first.child.wait()).await??;
    assert!(status.success(), "{status}");
    assert!(socket.exists(), "the replacement socket is kept");
    std::os::unix::net::UnixStream::connect(&socket)?;
    accepting.join().expect("accept thread")?;
    Ok(())
}
