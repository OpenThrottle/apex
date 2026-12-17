//! `ot run start|list|show|cancel`: the real `ot` binary against a real `otd`, whose runs the
//! stub driver executes, checking output and exit codes.

use std::process::Output;

use crate::common::{self, Daemon, Timing, plan_with_tasks};
use anyhow::Context as _;
use serde_json::Value;

/// A stub step slow enough that a run is still in flight when `cancel` reaches it.
const STEPPED: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 300,
};

async fn ot(otd: &Daemon, args: &[&str]) -> anyhow::Result<Output> {
    Ok(tokio::process::Command::new(common::bins::ot()?)
        .arg("run")
        .args(args)
        .arg("--socket")
        .arg(&otd.socket)
        .env_remove("OTD_SOCKET")
        .env_remove("OTD_DB")
        .stdin(std::process::Stdio::null())
        .output()
        .await?)
}

fn code(output: &Output) -> Option<i32> {
    output.status.code()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn json(output: &Output) -> anyhow::Result<Value> {
    serde_json::from_slice(&output.stdout).with_context(|| {
        format!(
            "not JSON: {}{}",
            stdout(output),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

#[tokio::test]
async fn start_follow_list_and_cancel_with_their_exit_codes() -> anyhow::Result<()> {
    common::bins::ot()?;
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), STEPPED).await?;
    let client = otd.unix().await?;
    let (plan, _) = plan_with_tasks(&client, 2).await?;
    let plan_id = plan.id.to_string();

    let started = ot(&otd, &["start", &plan_id, "--driver", "stub"]).await?;
    assert_eq!(code(&started), Some(0), "{started:?}");
    let run = stdout(&started).trim().to_owned();
    assert!(run.parse::<ot_client::domain::RunId>().is_ok(), "{run:?}");

    let followed = ot(&otd, &["show", &run, "--follow", "--timeout", "60"]).await?;
    assert_eq!(
        code(&followed),
        Some(0),
        "a completed run exits 0: {followed:?}"
    );
    let text = stdout(&followed);
    assert!(text.contains("driver stub"), "{text}");
    assert!(text.contains("task COMPLETED task 1"), "{text}");
    assert!(text.trim_end().ends_with("COMPLETED"), "{text}");

    let shown = ot(&otd, &["show", &run, "--json"]).await?;
    assert_eq!(code(&shown), Some(0));
    let shown = json(&shown)?;
    assert_eq!(shown["run"]["status"], "COMPLETED");
    assert_eq!(shown["tasks"].as_array().map(Vec::len), Some(2));

    // A plan of its own with work left, so the run is still going when the cancel lands.
    let (busy, _) = plan_with_tasks(&client, 5).await?;
    let busy_id = busy.id.to_string();
    let second = ot(&otd, &["start", &busy_id, "--driver", "stub", "--json"]).await?;
    assert_eq!(code(&second), Some(0), "{second:?}");
    let second = json(&second)?["id"]
        .as_str()
        .context("no run id")?
        .to_owned();
    let cancelled = ot(&otd, &["cancel", &second]).await?;
    assert_eq!(code(&cancelled), Some(0), "{cancelled:?}");
    // Under load the run can settle CANCELLED before the CLI's answer comes back, and the CLI
    // reports it as already settled; both mean the cancel took.
    let said = stdout(&cancelled);
    assert!(
        said.contains("cancel requested") || said.contains("already settled CANCELLED"),
        "{cancelled:?}"
    );
    let followed = ot(
        &otd,
        &["show", &second, "--follow", "--timeout", "60", "--json"],
    )
    .await?;
    assert_eq!(
        code(&followed),
        Some(1),
        "a cancelled run exits 1: {followed:?}"
    );
    let followed = json(&followed)?;
    assert_eq!(followed["run"]["status"], "CANCELLED");
    assert_eq!(followed["timedOut"], false);

    let listed = ot(&otd, &["list", &plan_id, "--json"]).await?;
    assert_eq!(code(&listed), Some(0));
    let listed = json(&listed)?;
    let ids: Vec<&str> = listed
        .as_array()
        .context("not a list")?
        .iter()
        .filter_map(|run| run["id"].as_str())
        .collect();
    assert_eq!(ids, [run.as_str()]);
    let third = ot(&otd, &["start", &plan_id, "--driver", "stub"]).await?;
    let third = stdout(&third).trim().to_owned();
    let listed = ot(&otd, &["list", &plan_id]).await?;
    assert_eq!(code(&listed), Some(0));
    let lines: Vec<String> = stdout(&listed).lines().map(str::to_owned).collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].starts_with(&third), "newest first: {lines:?}");
    assert!(lines[1].starts_with(&run), "{lines:?}");

    // Usage errors are clap's: exit 2. A run that does not exist is an error: exit 1.
    assert_eq!(code(&ot(&otd, &["show"]).await?), Some(2));
    let missing = ot(&otd, &["show", "00000000-0000-4000-8000-000000000000"]).await?;
    assert_eq!(code(&missing), Some(1));
    Ok(())
}
