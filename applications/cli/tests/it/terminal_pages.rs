//! `ot terminal open-url` when otd does not answer (OT plan 01a2bf4e): the computer's opener, here a
//! stand-in, gets the page, and never the launcher's own `BROWSER`.

use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use tokio::process::Command;

use crate::bins;

const PATIENCE: Duration = Duration::from_secs(60);

/// Run the command with an opener that appends its address and `BROWSER` to `dir/opened`, and return
/// what it printed on stderr and what the opener was given.
async fn open(dir: &Path, socket: &Path, url: &str) -> anyhow::Result<(String, String)> {
    let opened = dir.join("opened");
    let _ = std::fs::remove_file(&opened);
    let opener = dir.join("opener");
    std::fs::write(
        &opener,
        format!(
            "#!/bin/sh\necho \"$1 BROWSER=${{BROWSER-unset}}\" > '{0}.part'\nmv '{0}.part' '{0}'\n",
            opened.display()
        ),
    )?;
    ot_platform::files::set_mode(&opener, 0o755)?;
    let out = Command::new(bins::ot()?)
        .args(["terminal", "open-url", "--socket"])
        .arg(socket)
        .args(["--", url])
        .env("OT_TERMINAL_ID", "a-terminal")
        .env("OT_HOST_OPENER", &opener)
        .env("BROWSER", "/the/launcher")
        .env_remove("OT_CALL_TIMEOUT_MS")
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(PATIENCE, out)
        .await
        .context("ot did not finish in time")??;
    ensure!(out.status.success(), "{out:?}");
    ensure!(out.stdout.is_empty(), "{out:?}");
    let deadline = Instant::now() + PATIENCE;
    while !opened.exists() {
        ensure!(Instant::now() < deadline, "the opener was never run");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok((
        String::from_utf8_lossy(&out.stderr).into_owned(),
        std::fs::read_to_string(opened)?,
    ))
}

#[tokio::test]
async fn a_page_goes_to_the_computer_when_otd_does_not_answer() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let url = "https://a.example/login?code=1&x=2";
    let gone = dir.path().join("gone.sock");
    let (printed, opened) = open(dir.path(), &gone, url).await?;
    assert_eq!(printed, format!("Opening {url}\n"));
    assert_eq!(opened, format!("{url} BROWSER=unset\n"));

    // It takes the connection and never says a word. Windows' pipe needs `ot-platform` to serve it.
    #[cfg(unix)]
    {
        let mute = dir.path().join("mute.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&mute)?;
        let (printed, opened) = open(dir.path(), &mute, url).await?;
        assert_eq!(printed, format!("Opening {url}\n"));
        assert_eq!(opened, format!("{url} BROWSER=unset\n"));
    }
    Ok(())
}
