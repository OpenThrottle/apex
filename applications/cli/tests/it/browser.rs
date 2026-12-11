//! `ot browser status --repo` (OT plan 01a2631d): the real `ot` binary against a real `otd`,
//! reading a repository's `.openthrottle/browser.json` and its approval.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, ensure};
use ot_client::OtApiClient;
use ot_client::domain::{CheckoutKind, NewCheckout, NewRepository};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use crate::bins;

/// The longest a test waits on the daemon or on `ot`. A passing test never pays it.
const PATIENCE: Duration = Duration::from_secs(60);

fn git(repo: &Path, args: &[&str]) -> anyhow::Result<()> {
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .stdout(Stdio::null())
        .status()?;
    ensure!(status.success(), "git {args:?} failed");
    Ok(())
}

async fn status(socket: &Path, repo: &Path) -> anyhow::Result<String> {
    let child = Command::new(bins::ot()?)
        .args(["browser", "status", "--repo"])
        .arg(repo)
        .env("OTD_SOCKET", socket)
        .env_remove("OTD_DB")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let out = tokio::time::timeout(PATIENCE, child.wait_with_output())
        .await
        .context("ot did not finish in time")??;
    ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[tokio::test]
async fn status_prints_a_repositorys_sites_and_their_approval() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo)?;
    git(&repo, &["init", "-q"])?;
    let socket = dir.path().join("otd.sock");
    let mut otd = Command::new(bins::otd()?)
        // Never the real 7421: a test daemon serves no OAuth sign-in.
        .env("OTD_SIGN_IN", "off")
        .arg("--db")
        .arg(dir.path().join("otd.db"))
        .arg("--socket")
        .arg(&socket)
        .arg("--model-dir")
        .arg(dir.path().join("no-model"))
        .args(["--secrets", "memory", "--textgen", "off"])
        .env("RUST_LOG", "warn")
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("spawning otd")?;
    let stdout = otd.stdout.take().context("no stdout")?;
    let ready = tokio::time::timeout(PATIENCE, BufReader::new(stdout).lines().next_line())
        .await
        .context("otd did not get ready in time")??
        .context("otd exited before it was ready")?;
    ensure!(ready.starts_with("otd ready"), "unexpected: {ready}");
    let client = ot_client::connect_unix(&socket).await?;
    let repository = client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    client
        .checkout_register(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: repo.display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;

    let none = status(&socket, &repo).await?;
    assert!(
        none.contains("do not get the browser (.openthrottle/browser.json turns it on)"),
        "{none}"
    );

    std::fs::create_dir(repo.join(".openthrottle"))?;
    std::fs::write(
        repo.join(".openthrottle/browser.json"),
        r#"{ "sites": ["claude.ai"] }"#,
    )?;
    let waiting = status(&socket, &repo).await?;
    assert!(
        waiting.contains("Repository:     not approved"),
        "{waiting}"
    );
    assert!(waiting.contains("  claude.ai\n"), "{waiting}");

    let hash = client
        .browser_sites(repository.id)
        .await?
        .list
        .context("no list")?
        .hash;
    client.browser_approve_sites(repository.id, hash).await?;
    let approved = status(&socket, &repo).await?;
    assert!(
        approved.contains("Repository:     approved\n  claude.ai\n"),
        "{approved}"
    );
    Ok(())
}
