//! `ot environment`: the real `ot` against a real `otd`, linked to a second one and unlinked.

use std::path::Path;
use std::process::{Output, Stdio};

use anyhow::{Context, ensure};
use ot_client::domain::DevicePreset;
use ot_client::{Client, OtApiClient};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;

use crate::bins;
use crate::loop_cmd::{Daemon, PATIENCE};

/// An `otd` another can link: it serves phones on a loopback port.
async fn reachable(dir: &Path) -> anyhow::Result<Daemon> {
    Daemon::start_with(dir, 20, &["--tcp", "127.0.0.1:0"]).await
}

/// `ot` with nothing of the caller's daemon or home in its environment.
fn command(home: &Path, daemon: &Daemon, args: &[&str]) -> anyhow::Result<Command> {
    let mut command = Command::new(bins::ot()?);
    command
        .args(args)
        .env("HOME", home)
        .env("OTD_SOCKET", &daemon.socket)
        .env_remove("OTD_DB")
        .env("OT_CALL_TIMEOUT_MS", "60000")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    Ok(command)
}

async fn ot(home: &Path, daemon: &Daemon, args: &[&str]) -> anyhow::Result<Output> {
    tokio::time::timeout(PATIENCE, command(home, daemon, args)?.output())
        .await
        .context("ot did not end")?
        .context("running ot")
}

/// The standard output of an `ot` that must succeed.
async fn ok(home: &Path, daemon: &Daemon, args: &[&str]) -> anyhow::Result<String> {
    let output = ot(home, daemon, args).await?;
    ensure!(
        output.status.success(),
        "ot {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

async fn client(daemon: &Daemon) -> anyhow::Result<Client> {
    Ok(ot_client::connect_unix(&daemon.socket).await?)
}

#[tokio::test]
async fn name_changes_what_environment_get_returns_and_reset_restores_it() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let daemon = Daemon::start(dir.path(), 20).await?;
    let local = client(&daemon).await?;
    let before = local.environment_get().await?;

    let home = dir.path();
    ok(home, &daemon, &["environment", "name", "Big Box"]).await?;
    assert_eq!(local.environment_get().await?.name, "Big Box");
    let shown: Value =
        serde_json::from_str(&ok(home, &daemon, &["environment", "show", "--json"]).await?)?;
    assert_eq!(
        shown,
        json!({ "name": "Big Box", "hostName": before.host_name })
    );

    ok(home, &daemon, &["environment", "name", "--reset"]).await?;
    assert_eq!(local.environment_get().await?.name, before.host_name);
    let neither = ot(home, &daemon, &["environment", "name"]).await?;
    assert!(!neither.status.success());
    Ok(())
}

#[tokio::test]
async fn link_by_code_rename_and_unlink_without_printing_a_credential() -> anyhow::Result<()> {
    let (here_dir, there_dir) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let here = Daemon::start(here_dir.path(), 20).await?;
    let there = reachable(there_dir.path()).await?;
    let address = there.ready("tcp").context("no tcp address")?.to_owned();
    let home = here_dir.path();

    let code = ok(there_dir.path(), &there, &["pair", "--payload-only"]).await?;
    let code = code.trim();
    let secret = ot_client::PairingPayload::parse(code)?.secret;

    let mut printed = String::new();
    // A code given as the address is refused without being repeated.
    let mistaken = ot(home, &here, &["environment", "link", code, "--request"]).await?;
    assert!(!mistaken.status.success());
    printed.push_str(&String::from_utf8_lossy(&mistaken.stderr));

    printed.push_str(
        &ok(
            home,
            &here,
            &[
                "environment",
                "link",
                &address,
                "--code",
                code,
                "--name",
                "studio",
                "--json",
            ],
        )
        .await?,
    );
    let local = client(&here).await?;
    assert_eq!(local.machines_list().await?[0].name, "studio");
    let token = local.machines_credentials("studio".to_owned()).await?.token;

    for args in [
        &["environment", "list"][..],
        &["environment", "list", "--json"],
        &["environment", "rename", "studio", "attic", "--json"],
    ] {
        printed.push_str(&ok(home, &here, args).await?);
    }

    // Nobody can be asked, so nothing happens without --yes.
    let unasked = ot(home, &here, &["environment", "unlink", "attic"]).await?;
    assert!(!unasked.status.success());
    assert!(String::from_utf8_lossy(&unasked.stderr).contains("--yes"));
    assert_eq!(local.machines_list().await?.len(), 1);

    let unlinked = ok(
        home,
        &here,
        &["environment", "unlink", "attic", "--yes", "--json"],
    )
    .await?;
    assert_eq!(
        serde_json::from_str::<Value>(&unlinked)?,
        json!({ "name": "attic", "revoked": true })
    );
    printed.push_str(&unlinked);
    assert!(local.machines_list().await?.is_empty());
    assert!(client(&there).await?.device_list().await?.is_empty());

    assert!(!printed.contains(&token), "{printed}");
    assert!(!printed.contains(&secret), "{printed}");
    Ok(())
}

#[tokio::test]
async fn link_by_request_waits_for_approval() -> anyhow::Result<()> {
    let (here_dir, there_dir) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let here = Daemon::start(here_dir.path(), 20).await?;
    let there = reachable(there_dir.path()).await?;
    let address = there.ready("tcp").context("no tcp address")?.to_owned();

    let mut waiting = command(
        here_dir.path(),
        &here,
        &["environment", "link", &address, "--request", "--json"],
    )?
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()?;
    let mut errors = BufReader::new(waiting.stderr.take().context("no stderr")?).lines();
    let asking = tokio::time::timeout(PATIENCE, errors.next_line())
        .await??
        .context("ot said nothing")?;
    let code = asking
        .split_once("approve the code ")
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .context("no code")?
        .to_owned();
    client(&there)
        .await?
        .pairing_approve(code, Some(DevicePreset::Standard.scopes()))
        .await?;

    let mut out = String::new();
    let mut stdout = waiting.stdout.take().context("no stdout")?;
    tokio::time::timeout(PATIENCE, stdout.read_to_string(&mut out)).await??;
    assert!(waiting.wait().await?.success(), "{out}");
    let machine: Value = serde_json::from_str(&out)?;
    let local = client(&here).await?;
    assert_eq!(machine["name"], json!(local.machines_list().await?[0].name));
    assert!(machine.get("token").is_none(), "{out}");
    Ok(())
}
