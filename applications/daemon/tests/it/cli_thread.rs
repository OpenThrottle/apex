//! `ot thread list|read|start|send|wait` (plan 01a23a7f): the real `ot` binary against a real
//! `otd`, whose agent CLI is a stand-in, checking output and exit codes.

use crate::common;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crate::common::{Daemon, Timing};
use anyhow::{Context, ensure};
use ot_client::OtApiClient;
use ot_client::domain::{CheckoutKind, NewCheckout, NewRepository};
use serde_json::Value;

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

/// A git repository with one commit, registered with its folder as the checkout.
async fn registered_repo(otd: &Daemon, parent: &Path) -> anyhow::Result<PathBuf> {
    let dir = parent.join("work");
    std::fs::create_dir_all(&dir)?;
    let dir = std::fs::canonicalize(&dir)?;
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["commit", "-q", "--allow-empty", "-m", "a"][..],
    ] {
        let out = Command::new("git")
            .arg("-C")
            .arg(&dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .output()?;
        ensure!(out.status.success(), "git {args:?}: {out:?}");
    }
    let client = otd.unix().await?;
    let repo = client
        .repository_register(NewRepository {
            name: "work".to_owned(),
            default_branch: Some("main".to_owned()),
            ..NewRepository::default()
        })
        .await?;
    client
        .checkout_register(NewCheckout {
            repository_id: repo.id,
            kind: CheckoutKind::Primary,
            path: dir.to_string_lossy().into_owned(),
            branch: Some("main".to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    Ok(dir)
}

/// A stand-in agent CLI that answers a version probe and otherwise runs for `seconds`.
fn slow_agent(dir: &Path, seconds: u32) -> anyhow::Result<PathBuf> {
    let path = dir.join("slow-claude");
    std::fs::write(
        &path,
        format!(
            "#!/bin/sh\ncase \"$*\" in *--version*) echo '2.0.0 (Claude Code)';; *) sleep {seconds};; esac\n"
        ),
    )?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    Ok(path)
}

async fn ot(otd: &Daemon, cwd: &Path, args: &[&str]) -> anyhow::Result<Output> {
    Ok(tokio::process::Command::new(common::bins::ot()?)
        .arg("thread")
        .args(args)
        .arg("--socket")
        .arg(&otd.socket)
        .current_dir(cwd)
        .env_remove("OTD_SOCKET")
        .env_remove("OTD_DB")
        .stdin(std::process::Stdio::null())
        .output()
        .await?)
}

fn code(output: &Output) -> Option<i32> {
    output.status.code()
}

fn json(output: &Output) -> anyhow::Result<Value> {
    serde_json::from_slice(&output.stdout).with_context(|| {
        format!(
            "not JSON: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

#[tokio::test]
async fn start_send_wait_read_and_list_with_their_exit_codes() -> anyhow::Result<()> {
    common::bins::ot()?;
    let dir = tempfile::tempdir()?;
    // The agent fails at once, so every turn settles FAILED.
    let otd = Daemon::start_with_env(
        dir.path(),
        FAST,
        &[],
        &[("OT_CLAUDE_BIN", Path::new("/usr/bin/false"))],
    )
    .await?;
    let work = registered_repo(&otd, dir.path()).await?;

    let started = ot(
        &otd,
        &work,
        &[
            "start",
            "Fix the build",
            "--wait",
            "--timeout",
            "60",
            "--json",
        ],
    )
    .await?;
    assert_eq!(
        code(&started),
        Some(1),
        "a failed turn exits 1: {started:?}"
    );
    let started = json(&started)?;
    assert_eq!(started["state"], "settled");
    assert_eq!(started["status"], "FAILED");
    let chat = started["chatId"].as_str().context("no chatId")?.to_owned();
    let link = format!("openthrottle://chat/{chat}");

    let listed = ot(&otd, &work, &["list", "--json"]).await?;
    assert_eq!(code(&listed), Some(0));
    assert_eq!(json(&listed)?["chats"][0]["id"], chat.as_str());

    let read = ot(&otd, &work, &["read", &link, "--json"]).await?;
    assert_eq!(code(&read), Some(0));
    let read = json(&read)?;
    assert_eq!(read["turns"].as_array().map(Vec::len), Some(1));
    assert_eq!(read["turns"][0]["prompt"], "Fix the build");

    let looked = ot(&otd, &work, &["wait", &chat, "--timeout", "0"]).await?;
    assert_eq!(code(&looked), Some(1));
    assert!(String::from_utf8_lossy(&looked.stdout).starts_with("FAILED"));

    let sent = ot(&otd, &work, &["send", &chat, "Try again", "--json"]).await?;
    assert_eq!(code(&sent), Some(0), "a send without --wait exits 0");
    let turn = json(&sent)?["turnId"]
        .as_str()
        .context("no turnId")?
        .to_owned();
    let waited = ot(
        &otd,
        &work,
        &["wait", &chat, "--turn", &turn, "--timeout", "60", "--json"],
    )
    .await?;
    assert_eq!(code(&waited), Some(1));
    assert_eq!(json(&waited)?["turnId"], turn.as_str());

    let client = otd.unix().await?;
    client.chat_snooze(chat.parse()?, None, None).await?;
    let snoozed = ot(&otd, &work, &["list", "--snoozed", "--json"]).await?;
    assert_eq!(code(&snoozed), Some(0));
    let snoozed = json(&snoozed)?;
    assert_eq!(snoozed["chats"][0]["id"], chat.as_str());
    assert_eq!(snoozed["chats"][0]["snoozed"], true);
    let active = json(&ot(&otd, &work, &["list", "--json"]).await?)?;
    assert_eq!(active["chats"].as_array().map(Vec::len), Some(0));
    client.chat_wake(chat.parse()?, None).await?;

    // Usage errors are clap's: exit 2.
    let usage = ot(&otd, &work, &["wait"]).await?;
    assert_eq!(code(&usage), Some(2));
    // A chat that does not exist is an error: exit 1.
    let missing = ot(
        &otd,
        &work,
        &["wait", "00000000-0000-4000-8000-000000000000"],
    )
    .await?;
    assert_eq!(code(&missing), Some(1));
    // Outside any registered checkout, start says how to fix it.
    let elsewhere = ot(&otd, dir.path(), &["start", "hi"]).await?;
    assert_eq!(code(&elsewhere), Some(1));
    assert!(String::from_utf8_lossy(&elsewhere.stderr).contains("ot repo add"));
    Ok(())
}

#[tokio::test]
async fn a_wait_on_a_running_turn_times_out_with_exit_4() -> anyhow::Result<()> {
    common::bins::ot()?;
    let dir = tempfile::tempdir()?;
    let agent = slow_agent(dir.path(), 60)?;
    let otd = Daemon::start_with_env(dir.path(), FAST, &[], &[("OT_CLAUDE_BIN", &agent)]).await?;
    let work = registered_repo(&otd, dir.path()).await?;

    let started = ot(&otd, &work, &["start", "Take your time", "--json"]).await?;
    assert_eq!(code(&started), Some(0));
    let chat = json(&started)?["chatId"]
        .as_str()
        .context("no chatId")?
        .to_owned();
    let waited = ot(&otd, &work, &["wait", &chat, "--timeout", "2", "--json"]).await?;
    assert_eq!(code(&waited), Some(4), "{waited:?}");
    assert_eq!(json(&waited)?["state"], "timedOut");
    otd.unix().await?.chat_cancel(chat.parse()?).await?;
    Ok(())
}
