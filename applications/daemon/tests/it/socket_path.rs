//! A socket path too long for a Unix socket address stops otd before it opens or starts anything.

use std::path::Path;
use std::process::Stdio;

use crate::common::{PATIENCE, report};
use tokio::process::Command;

/// Run `otd` on `db`, with `--socket` when given, and assert that it refuses `rejected`.
async fn assert_refused(db: &Path, socket: Option<&Path>, rejected: &Path) -> anyhow::Result<()> {
    let mut otd = Command::new(env!("CARGO_BIN_EXE_otd"));
    otd.arg("--db")
        .arg(db)
        .args(["--secrets", "memory", "--textgen", "off"])
        // Never the real 7421: a test daemon serves no OAuth sign-in.
        .env("OTD_SIGN_IN", "off")
        // Whoever runs the tests may have these set.
        .env_remove("OTD_SOCKET")
        .env_remove("OTD_TCP")
        .env("RUST_LOG", "warn")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(socket) = socket {
        otd.arg("--socket").arg(socket);
    }
    let output = tokio::time::timeout(PATIENCE, otd.output()).await??;
    let report = report(&output);

    assert_eq!(output.status.code(), Some(1), "{report}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let rejected = rejected.display().to_string();
    let length = format!("it is {} bytes long and the limit is ", rejected.len());
    for part in [rejected.as_str(), &length, "--socket", "OTD_SOCKET"] {
        assert!(stderr.contains(part), "no {part:?} in {report}");
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("otd ready"), "{report}");

    // No database means no job worker and no lease; no lock means it was not even tried.
    assert!(!db.exists(), "the database was created: {report}");
    assert!(
        !db.with_file_name("otd.lock").exists(),
        "the data folder was locked: {report}"
    );
    Ok(())
}

#[tokio::test]
async fn an_over_long_socket_path_stops_otd_before_it_starts() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    // Past the limit everywhere: 104 bytes on macOS, 108 on Linux.
    let deep = dir.path().join("deep".repeat(40));

    // Given on the command line, beside a data folder that is fine.
    let socket = deep.join("otd.sock");
    assert_refused(&dir.path().join("otd.db"), Some(&socket), &socket).await?;

    // By default, next to a database in a deep data folder.
    assert_refused(&deep.join("otd.db"), None, &socket).await
}
