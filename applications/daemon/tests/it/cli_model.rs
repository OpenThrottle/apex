//! `ot model status|fetch|cancel`: run through the real `ot` binary against a real `otd` with an
//! empty model folder. The files' SHA-256s are compiled into `otd`, so a fixture cannot serve a
//! model that verifies; these tests cover status, the already-present answer and a download that
//! fails, with the daemon's reason on stderr and a non-zero exit.

use crate::common;
use std::path::Path;

use crate::common::{Daemon, Timing};
use anyhow::ensure;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

/// An HTTP server that answers every request `404 Not Found`; its base URL.
async fn not_found_server() -> anyhow::Result<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buffer = [0_u8; 2048];
                let _ = stream.read(&mut buffer).await;
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                    )
                    .await;
            });
        }
    });
    Ok(url)
}

async fn ot(daemon: &Daemon, args: &[&str]) -> anyhow::Result<std::process::Output> {
    Ok(tokio::process::Command::new(common::bins::ot()?)
        .arg("model")
        .args(args)
        .arg("--socket")
        .arg(&daemon.socket)
        .env_remove("OTD_SOCKET")
        .env_remove("OTD_DB")
        .stdin(std::process::Stdio::null())
        .output()
        .await?)
}

fn err(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

async fn daemon(dir: &Path, model_url: &str) -> anyhow::Result<Daemon> {
    let model = dir.join("model");
    let model = model.to_string_lossy().into_owned();
    Daemon::start_with(
        dir,
        FAST,
        &["--model-dir", &model, "--model-url", model_url],
    )
    .await
}

#[tokio::test]
async fn status_of_an_empty_folder_says_missing_and_prints_json() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let url = not_found_server().await?;
    let otd = daemon(dir.path(), &url).await?;

    let human = ot(&otd, &["status"]).await?;
    ensure!(human.status.success(), "{}", err(&human));
    let text = String::from_utf8_lossy(&human.stdout).into_owned();
    ensure!(
        text.contains("missing") && text.contains("ot model fetch"),
        "{text}"
    );

    let json = ot(&otd, &["status", "--json"]).await?;
    ensure!(json.status.success(), "{}", err(&json));
    let status: serde_json::Value = serde_json::from_slice(&json.stdout)?;
    ensure!(status["present"] == false, "{status}");
    ensure!(status["fetching"] == false, "{status}");
    ensure!(status["state"] == "idle", "{status}");
    ensure!(
        status["dir"].as_str().is_some_and(|d| d.ends_with("model")),
        "{status}"
    );
    Ok(())
}

#[tokio::test]
async fn a_failed_fetch_exits_non_zero_with_the_reason_and_nothing_on_stdout() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let url = not_found_server().await?;
    let otd = daemon(dir.path(), &url).await?;

    let fetched = ot(&otd, &["fetch", "--json"]).await?;
    ensure!(!fetched.status.success(), "fetch of a 404 source succeeded");
    ensure!(
        err(&fetched).contains("model download failed:"),
        "{}",
        err(&fetched)
    );
    ensure!(fetched.stdout.is_empty(), "{:?}", fetched.stdout);

    // The daemon remembers why.
    let status = ot(&otd, &["status", "--json"]).await?;
    let status: serde_json::Value = serde_json::from_slice(&status.stdout)?;
    ensure!(status["state"] == "failed", "{status}");
    ensure!(status["present"] == false, "{status}");
    Ok(())
}

#[tokio::test]
async fn cancel_with_no_download_running_says_so() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let url = not_found_server().await?;
    let otd = daemon(dir.path(), &url).await?;
    let cancelled = ot(&otd, &["cancel"]).await?;
    ensure!(cancelled.status.success(), "{}", err(&cancelled));
    ensure!(
        String::from_utf8_lossy(&cancelled.stdout).contains("no download is running"),
        "{:?}",
        cancelled.stdout
    );
    Ok(())
}
