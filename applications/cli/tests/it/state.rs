//! `ot state` (OT plan 01a2cfe3): the real `ot` in scripts a real `otd` runs, and by hand.

use std::path::Path;
use std::process::Stdio;

use anyhow::ensure;
use ot_client::OtApiClient as _;
use ot_client::domain::{AutomationId, AutomationRun};
use serde_json::json;
use tokio::io::AsyncWriteExt as _;

use crate::ask::{err, ot};
use crate::automation_runs::said;
use crate::bins;
use crate::step::{Rig, read};

/// All that is hard to carry: quotes, newlines at the end, what a shell expands, no ASCII.
const ODD: &str = "-n 'it''s' \"$HOME\" `x` \\n\tnaïve 日本 🦀\r\n\n";

pub(crate) fn git(dir: &Path, args: &[&str]) -> anyhow::Result<()> {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(dir)
        .output()?;
    ensure!(out.status.success(), "{args:?}: {}", err(&out));
    Ok(())
}

/// `ot state …` with `input` on its standard input.
async fn piped(rig: &Rig, args: &[&str], input: &[u8]) -> anyhow::Result<std::process::Output> {
    let mut child = tokio::process::Command::new(bins::ot()?)
        .args(args)
        .env_remove("OT_CHAT_ID")
        .env_remove("OT_RUN_ID")
        .env_remove("OT_COMMAND_RUN_ID")
        .env_remove("OTD_DB")
        .env("OTD_SOCKET", rig.socket())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        // It may stop reading early, which closes the pipe.
        let _ = stdin.write_all(input).await;
    }
    Ok(child.wait_with_output().await?)
}

async fn run_now(rig: &Rig, id: AutomationId) -> anyhow::Result<(AutomationRun, String)> {
    let run = rig.client.automation_run_now(id, None).await?.run;
    rig.ended(&run).await
}

#[tokio::test]
async fn a_run_in_a_new_worktree_reads_what_the_last_one_set() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let script = format!(
        "OT='{}'\npwd\n\"$OT\" state get cursor; echo \"get $?\"\n\
         n=$(\"$OT\" state get cursor --default 0)\n\
         \"$OT\" state set cursor $((n + 1))\n",
        bins::ot()?.display()
    );
    std::fs::write(rig.work.join("count.sh"), script)?;
    git(&rig.work, &["init", "-q", "-b", "main"])?;
    git(&rig.work, &["add", "-A"])?;
    git(&rig.work, &["commit", "-q", "-m", "first"])?;
    let every_day = json!({"kind": "interval", "every": 23, "unit": "hours"});
    let automation = rig.automation("Counts", "sh count.sh", &every_day).await?;
    let mut automation = serde_json::to_value(automation)?;
    let repository = automation["workspace"]["repositoryId"].clone();
    automation["workspace"] = json!({
        "kind": "newWorktree", "repositoryId": repository, "baseBranch": "main",
    });
    let automation = serde_json::from_value(automation)?;
    let id = rig
        .client
        .automation_create(automation)
        .await?
        .automation
        .id;

    let (first, first_log) = run_now(&rig, id).await?;
    assert_eq!(first.status.as_str(), "COMPLETED", "{first_log}");
    assert!(first_log.contains("\nget 1\n"), "{first_log}");
    let (second, second_log) = run_now(&rig, id).await?;
    assert_eq!(second.status.as_str(), "COMPLETED", "{second_log}");
    assert!(second_log.contains("\n1get 0\n"), "{second_log}");
    assert_ne!(first_log.lines().next(), second_log.lines().next());
    assert_ne!(first.checkout_path, second.checkout_path);
    let by_hand = ["state", "get", "cursor", "--automation", "counts"];
    assert_eq!(said(&rig, &by_hand).await?, "2");
    Ok(())
}

#[tokio::test]
async fn resume_and_start_over_keep_the_state_and_no_other_automation_sees_it() -> anyhow::Result<()>
{
    let rig = Rig::start().await?;
    let counts = "n=$(\"$OT\" state get n --default 0)\n\"$OT\" state set n \"$((n + 1))\"\n\
                  echo \"was $n\"\n\"$OT\" state get n --automation x; echo \"named $?\"\nexit 3\n";
    let run = rig.run(counts).await?;
    let (_, log) = rig.ended(&run).await?;
    assert!(log.contains("was 0") && log.contains("named 125"), "{log}");
    let id = run.id.to_string();
    said(&rig, &["automation", "resume", &id]).await?;
    let (_, log) = rig.ended(&run).await?;
    assert!(log.contains("was 1"), "{log}");
    said(&rig, &["automation", "start-over", &id]).await?;
    let runs = rig
        .client
        .automation_runs(Some(run.automation_id), None, None, None, None)
        .await?;
    let (_, log) = rig.ended(&runs.items[0]).await?;
    assert!(log.contains("was 2"), "{log}");

    let other = rig.completed("\"$OT\" state get n; echo \"other $?\"\n");
    assert_eq!(other.await?, "other 1\n");

    // What is left of a script after its run changes nothing.
    let late = [("OT_COMMAND_RUN_ID", id.as_str())];
    let late = ot(&rig, &["state", "set", "n", "late"], &late).await?;
    assert_eq!(late.status.code(), Some(125));
    assert!(err(&late).contains("not running"), "{}", err(&late));
    let name = run.automation_id.to_string();
    let by_hand = ["state", "get", "n", "--automation", &name];
    assert_eq!(said(&rig, &by_hand).await?, "3");
    rig.client.automation_delete(run.automation_id).await?;
    let gone = ot(&rig, &by_hand, &[]).await?;
    assert_eq!(gone.status.code(), Some(125));
    assert!(
        err(&gone).contains("automation not found"),
        "{}",
        err(&gone)
    );
    Ok(())
}

#[tokio::test]
async fn a_value_comes_back_byte_for_byte_and_a_refusal_changes_nothing() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    std::fs::write(rig.work.join("odd"), ODD)?;
    rig.completed(
        "set -e\nodd=$(cat odd; echo .); odd=${odd%.}\n\
         \"$OT\" state set arg \"$odd\"; \"$OT\" state get arg > arg\n\
         \"$OT\" state set piped - < odd; \"$OT\" state get piped > piped\n\
         \"$OT\" state get none --default \"$odd\" > default\n\
         \"$OT\" state set gone --5; \"$OT\" state get gone > dashes; \"$OT\" state delete gone\n",
    )
    .await?;
    for name in ["arg", "piped", "default"] {
        assert_eq!(read(&rig.work, name)?, ODD.as_bytes(), "{name}");
    }
    assert_eq!(read(&rig.work, "dashes")?, b"--5");

    let named = ["--automation", "s1"];
    let state = |args: &[&'static str]| [&["state"][..], args, &named].concat();
    let listed = said(&rig, &state(&["list"])).await?;
    let lines: Vec<Vec<&str>> = listed.lines().map(|l| l.split('\t').collect()).collect();
    let size = ODD.len().to_string();
    assert_eq!(lines.len(), 2, "{listed}");
    for (line, key) in lines.iter().zip(["arg", "piped"]) {
        assert_eq!(line[..2], [key, size.as_str()], "{listed}");
    }

    let large = vec![b'x'; 64 * 1024 + 1];
    for (args, input, why) in [
        (&["set", "arg", "-"][..], &large[..], "at most 64 KB"),
        (&["set", "arg", "-"], b"\xff", "UTF-8"),
        (&["set", "a key", "-"], b"x", "1 to 100 letters"),
        (&["get", "a key"], b"", "1 to 100 letters"),
    ] {
        let out = piped(&rig, &state(args), input).await?;
        assert_eq!(out.status.code(), Some(125), "{args:?}");
        assert!(err(&out).contains(why), "{}", err(&out));
        assert!(out.stdout.is_empty());
    }
    let most = piped(&rig, &state(&["set", "most", "-"]), &large[1..]).await?;
    assert!(most.status.success(), "{}", err(&most));
    assert_eq!(said(&rig, &state(&["get", "arg"])).await?, ODD);

    let missing = ot(&rig, &state(&["get", "gone"]), &[]).await?;
    assert_eq!(missing.status.code(), Some(1));
    assert!(missing.stdout.is_empty() && missing.stderr.is_empty());
    for name in ["OT_CHAT_ID", "OT_RUN_ID"] {
        let agent = ot(&rig, &state(&["get", "arg"]), &[(name, "x")]).await?;
        assert_eq!(agent.status.code(), Some(125));
        assert!(agent.stdout.is_empty() && err(&agent).contains(name));
    }
    Ok(())
}

#[test]
fn without_otd_or_an_automation_it_fails_as_itself() -> anyhow::Result<()> {
    let ot = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_ot"))
            .args(["state", "get", "k", "--default", "x"])
            .args(args)
            .env_remove("OT_COMMAND_RUN_ID")
            .env_remove("OT_CHAT_ID")
            .env_remove("OT_RUN_ID")
            .env("OTD_SOCKET", "/nonexistent/otd.sock")
            .output()
    };
    for (args, why) in [
        (&[][..], "--automation"),
        (&["--automation", "x"], "connecting to otd"),
    ] {
        let out = ot(args)?;
        assert_eq!(out.status.code(), Some(125), "{out:?}");
        assert!(out.stdout.is_empty() && err(&out).contains(why), "{out:?}");
    }
    Ok(())
}
