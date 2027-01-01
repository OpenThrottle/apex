//! `ot automation` on a command's runs (OT plan 735b50a9): a second `ot` against a real `otd`.

use std::process::Stdio;

use anyhow::Context as _;
use ot_client::OtApiClient as _;
use tokio::io::AsyncReadExt as _;

use crate::ask::{err, ot};
use crate::bins;
use crate::loop_cmd::PATIENCE;
use crate::step::Rig;

pub(crate) async fn said(rig: &Rig, args: &[&str]) -> anyhow::Result<String> {
    let out = ot(rig, args, &[]).await?;
    anyhow::ensure!(out.status.success(), "{args:?}: {}", err(&out));
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[tokio::test]
async fn a_log_is_followed_while_the_command_runs_and_the_run_is_managed() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let script = "echo one\n\"$OT\" step built -- echo made\nuntil [ -e go ]; do sleep 0.02; done\necho two; exit 3\n";
    let run = rig.run(script).await?;
    let id = run.id.to_string();

    let mut follow = tokio::process::Command::new(bins::ot()?)
        .args(["automation", "log", "--follow", &id])
        .env("OTD_SOCKET", rig.socket())
        .env_remove("OTD_DB")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut out = follow.stdout.take().context("no stdout")?;
    let mut seen = Vec::new();
    while !String::from_utf8_lossy(&seen).contains("made\n") {
        let read = tokio::time::timeout(PATIENCE, out.read_buf(&mut seen)).await??;
        anyhow::ensure!(read > 0, "it stopped following");
    }
    assert!(rig.now(&run).await?.status.is_open());
    std::fs::write(rig.work.join("go"), "")?;
    tokio::time::timeout(PATIENCE, out.read_to_end(&mut seen)).await??;
    assert!(follow.wait().await?.success());
    let seen = String::from_utf8_lossy(&seen).into_owned();
    assert!(seen.ends_with("two\n"), "{seen}");
    assert_eq!(said(&rig, &["automation", "log", &id]).await?, seen);

    let (ended, _) = rig.ended(&run).await?;
    assert_eq!(ended.status.as_str(), "FAILED");
    let shown = said(&rig, &["automation", "show", &id]).await?;
    assert!(shown.contains("step built: finished"), "{shown}");
    let automation = run.automation_id.to_string();
    let listed = said(&rig, &["automation", "list"]).await?;
    assert!(
        listed.contains(&automation) && listed.contains("FAILED"),
        "{listed}"
    );

    // An agent's shell may look, and change nothing.
    for args in [
        ["automation", "run", &automation],
        ["automation", "resume", &id],
        ["automation", "start-over", &id],
        ["automation", "cancel", &id],
    ] {
        let refused = ot(&rig, &args, &[("OT_CHAT_ID", "x")]).await?;
        assert_eq!(refused.status.code(), Some(1));
        assert!(err(&refused).contains("OT_CHAT_ID"), "{}", err(&refused));
    }

    // Resumed, it is the same run and skips its step.
    said(&rig, &["automation", "resume", &id]).await?;
    let (_, log) = rig.ended(&run).await?;
    assert_eq!(log.matches("two\n").count(), 2, "{log}");
    // Neither of these ends before it is cancelled.
    std::fs::remove_file(rig.work.join("go"))?;
    said(&rig, &["automation", "start-over", &id]).await?;
    said(&rig, &["automation", "run", &automation]).await?;
    for run in rig
        .client
        .automation_runs(Some(run.automation_id), None, None, None, None)
        .await?
        .items
    {
        if run.status.is_open() {
            said(&rig, &["automation", "cancel", &run.id.to_string()]).await?;
            assert_eq!(rig.ended(&run).await?.0.status.as_str(), "CANCELLED");
        }
    }
    let runs = said(&rig, &["automation", "runs", &automation, "--json"]).await?;
    let runs: Vec<serde_json::Value> = serde_json::from_str(&runs)?;
    assert_eq!(runs.len(), 3);
    Ok(())
}
