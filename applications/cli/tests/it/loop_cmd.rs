//! `ot loop start` (OT plan 01a25c4d): the real `ot` binary against a real `otd`, whose loops run
//! the stub driver (each task waits `--stub-step-ms`, then the run settles `COMPLETED`), checking
//! the output and each exit code.

use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use ot_client::domain::{NewPlan, NewTask, Plan, PlanRun, RunStatus};
use ot_client::{Client, OtApiClient};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

use crate::bins;

/// The longest a test waits on the daemon or on `ot`. A passing test never pays it.
pub(crate) const PATIENCE: Duration = Duration::from_secs(60);

/// A running `otd` on a temporary data folder, killed when dropped.
pub(crate) struct Daemon {
    child: Child,
    pub(crate) socket: PathBuf,
    /// The line it said it was ready with.
    ready: String,
}

impl Daemon {
    /// Start `otd` in `dir`, its stub runs pausing `step_ms` per task.
    pub(crate) async fn start(dir: &Path, step_ms: u64) -> anyhow::Result<Self> {
        Self::start_with(dir, step_ms, &[]).await
    }

    /// [`Daemon::start`] with extra `otd` arguments.
    pub(crate) async fn start_with(
        dir: &Path,
        step_ms: u64,
        extra: &[&str],
    ) -> anyhow::Result<Self> {
        let socket = dir.join("otd.sock");
        // A test's webhook automation must not register at the hosted relay.
        std::fs::write(
            dir.join("webhook-relay.json"),
            r#"{"url":"http://127.0.0.1:9"}"#,
        )?;
        let mut command = Command::new(bins::otd()?);
        // A test whose chats run writes this stand-in for the agent's CLI first.
        let agent = dir.join("fake-claude");
        if agent.exists() {
            command.env("OT_CLAUDE_BIN", &agent);
        }
        // And one about usage, the transcripts to read in place of this machine's.
        let claude = dir.join("claude-config");
        if claude.exists() {
            command.env("CLAUDE_CONFIG_DIR", &claude);
        }
        let mut child = command
            // Never the real 7421: a test daemon serves no OAuth sign-in.
            .env("OTD_SIGN_IN", "off")
            // Listing linked machines imports this folder's files and deletes them: never the
            // real one.
            .env("OT_MACHINES_DIR", dir.join("machines"))
            .arg("--db")
            .arg(dir.join("otd.db"))
            .arg("--socket")
            .arg(&socket)
            .args(["--stub-step-ms", &step_ms.to_string()])
            .arg("--model-dir")
            .arg(dir.join("no-model"))
            .args(["--secrets", "memory", "--textgen", "off"])
            // Plan runs never depend on how full this machine's disk is.
            .arg("--assume-disk-room")
            .args(extra)
            .env("RUST_LOG", "warn")
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("spawning otd")?;
        let stdout = child.stdout.take().context("no stdout")?;
        let ready = tokio::time::timeout(PATIENCE, BufReader::new(stdout).lines().next_line())
            .await
            .context("otd did not get ready in time")??
            .context("otd exited before it was ready")?;
        ensure!(ready.starts_with("otd ready"), "unexpected: {ready}");
        Ok(Self {
            child,
            socket,
            ready,
        })
    }

    /// A field of the ready line, such as `tcp`.
    pub(crate) fn ready(&self, name: &str) -> Option<&str> {
        self.ready
            .split_whitespace()
            .find_map(|field| field.strip_prefix(name)?.strip_prefix('='))
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    /// SIGKILL it, as a crash would end it, and wait until it has gone.
    pub(crate) async fn kill(&mut self) -> anyhow::Result<()> {
        Ok(self.child.kill().await?)
    }

    /// Wait until something else has ended it.
    pub(crate) async fn killed(&mut self) -> anyhow::Result<()> {
        tokio::time::timeout(PATIENCE, self.child.wait())
            .await
            .context("otd is still there")??;
        Ok(())
    }

    pub(crate) async fn client(&self) -> anyhow::Result<Client> {
        Ok(ot_client::connect_unix(&self.socket).await?)
    }

    /// `ot loop …` against this daemon, not yet waited on.
    fn ot(&self, args: &[&str]) -> anyhow::Result<Child> {
        Ok(Command::new(bins::ot()?)
            .arg("loop")
            .args(args)
            .env("OTD_SOCKET", &self.socket)
            .env_remove("OTD_DB")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?)
    }

    /// `ot loop …` run to its end.
    async fn run(&self, args: &[&str]) -> anyhow::Result<Output> {
        finish(self.ot(args)?).await
    }
}

async fn finish(child: Child) -> anyhow::Result<Output> {
    tokio::time::timeout(PATIENCE, child.wait_with_output())
        .await
        .context("ot did not finish in time")?
        .context("running ot")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// A plan with `tasks` tasks.
async fn plan(client: &Client, tasks: usize) -> anyhow::Result<Plan> {
    let plan = client
        .plan_create(NewPlan {
            title: "scratch".to_owned(),
            author: "tester".to_owned(),
            category: "spike".to_owned(),
            ..NewPlan::default()
        })
        .await?;
    for n in 0..tasks {
        client
            .task_create(NewTask::new(plan.id, format!("task {n}")))
            .await?;
    }
    Ok(plan)
}

/// The plan's newest run once it is in progress.
async fn in_progress(client: &Client, plan: &Plan) -> anyhow::Result<PlanRun> {
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while tokio::time::Instant::now() < deadline {
        if let Some(run) = client.run_list(plan.id).await?.into_iter().next()
            && run.status == RunStatus::InProgress
        {
            return Ok(run);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    bail!("the plan's run never got going")
}

/// The id printed after `label ` on a line of `text`.
fn printed<'a>(text: &'a str, label: &str) -> Option<&'a str> {
    text.lines()
        .find_map(|line| line.strip_prefix(label)?.strip_prefix(' '))
}

#[tokio::test]
async fn a_start_prints_its_ids_and_a_second_start_is_refused() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    // Slow enough that the first loop still holds its plan when the second start comes.
    let otd = Daemon::start(dir.path(), 60_000).await?;
    let client = otd.client().await?;
    let plan = plan(&client, 2).await?;
    let id = plan.id.to_string();

    let out = otd.run(&["start", &id, "--driver", "stub"]).await?;
    ensure!(out.status.code() == Some(0), "{out:?}");
    let text = stdout(&out);
    let run = client
        .run_list(plan.id)
        .await?
        .into_iter()
        .next()
        .context("no run")?;
    ensure!(
        printed(&text, "run") == Some(&*run.id.to_string()),
        "{text}"
    );
    ensure!(
        run.loop_id.map(|id| id.to_string()).as_deref() == printed(&text, "loop"),
        "{text}"
    );
    ensure!(printed(&text, "status").is_some(), "{text}");
    ensure!(run.driver == "stub", "{run:?}");

    let refused = otd.run(&["start", &id, "--driver", "stub"]).await?;
    ensure!(refused.status.code() == Some(1), "{refused:?}");
    let err = stderr(&refused);
    ensure!(
        err.contains(&run.loop_id.context("no loop")?.to_string()),
        "names the loop that holds the plan: {err}"
    );
    ensure!(!err.contains("ErrorObject"), "the daemon's message: {err}");
    ensure!(
        client.run_list(plan.id).await?.len() == 1,
        "the refusal started nothing"
    );
    Ok(())
}

#[tokio::test]
async fn a_wait_exits_by_how_the_run_settles() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), 300).await?;
    let client = otd.client().await?;

    // COMPLETED: 0, with the output written during the run and none from before it.
    let done = plan(&client, 6).await?;
    client
        .output_append(done.id, "from before the run".to_owned(), None, None)
        .await?;
    tokio::time::sleep(Duration::from_millis(10)).await;
    let id = done.id.to_string();
    let child = otd.ot(&["start", &id, "--driver", "stub", "--wait"])?;
    in_progress(&client, &done).await?;
    client
        .output_append(done.id, "hello from the run".to_owned(), None, None)
        .await?;
    let out = finish(child).await?;
    let text = stdout(&out);
    ensure!(out.status.code() == Some(0), "{out:?}");
    ensure!(text.contains("hello from the run"), "{text}");
    ensure!(!text.contains("from before the run"), "{text}");
    ensure!(text.lines().last() == Some("COMPLETED"), "{text}");

    // Stopped mid-run, it settles CANCELLED: 1, with the reason.
    let stopped = plan(&client, 50).await?;
    let id = stopped.id.to_string();
    let child = otd.ot(&["start", &id, "--driver", "stub", "--wait"])?;
    let run = in_progress(&client, &stopped).await?;
    client
        .loop_stop(run.loop_id.context("no loop")?, None)
        .await?;
    let out = finish(child).await?;
    let text = stdout(&out);
    ensure!(out.status.code() == Some(1), "{out:?}");
    ensure!(text.contains("\nCANCELLED\n"), "{text}");
    ensure!(text.contains("reason: "), "{text}");
    Ok(())
}

#[tokio::test]
async fn a_wait_that_runs_out_of_time_exits_four() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), 60_000).await?;
    let client = otd.client().await?;
    let plan = plan(&client, 2).await?;
    let id = plan.id.to_string();

    let out = otd
        .run(&["start", &id, "--driver", "stub", "--wait", "--timeout", "0"])
        .await?;
    let text = stdout(&out);
    ensure!(out.status.code() == Some(4), "{out:?}");
    ensure!(text.contains("TIMED OUT"), "{text}");
    let run = client
        .run_list(plan.id)
        .await?
        .into_iter()
        .next()
        .context("no run")?;
    ensure!(!run.status.is_settled(), "still going: {run:?}");
    Ok(())
}

#[tokio::test]
async fn bad_arguments_exit_two() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let socket = dir.path().join("nobody.sock");
    for args in [
        &["loop", "start", "01a25c4d"][..],
        &[
            "loop",
            "start",
            "01a25c4d-9c46-7d8e-8b63-3a266532109f",
            "--timeout",
            "1",
        ][..],
    ] {
        let out = std::process::Command::new(bins::ot()?)
            .args(args)
            .env("OTD_SOCKET", &socket)
            .output()?;
        ensure!(out.status.code() == Some(2), "{args:?}: {out:?}");
    }
    // A daemon that is not there is a failed command, not a usage error.
    let out = std::process::Command::new(bins::ot()?)
        .args(["loop", "start", "01a25c4d-9c46-7d8e-8b63-3a266532109f"])
        .env("OTD_SOCKET", &socket)
        .output()?;
    ensure!(out.status.code() == Some(1), "{out:?}");
    Ok(())
}

#[tokio::test]
async fn a_stop_takes_a_loop_id_or_a_plan_id() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), 60_000).await?;
    let client = otd.client().await?;

    // By the loop's id.
    let by_loop = plan(&client, 2).await?;
    let started = client
        .loop_start(by_loop.id, Some("stub".to_owned()), None, None, None, None)
        .await?;
    let loop_id = started.looped.id.to_string();
    let out = otd.run(&["stop", &loop_id]).await?;
    ensure!(out.status.code() == Some(0), "{out:?}");
    ensure!(
        stdout(&out).contains(&format!("{loop_id} STOPPED")),
        "{out:?}"
    );
    let looped = client.loop_get(started.looped.id).await?.context("gone")?;
    ensure!(looped.state.as_str() == "STOPPED", "{looped:?}");

    // By the plan's id, as JSON: the daemon's loop.
    let by_plan = plan(&client, 2).await?;
    let started = client
        .loop_start(by_plan.id, Some("stub".to_owned()), None, None, None, None)
        .await?;
    let id = by_plan.id.to_string();
    let out = otd.run(&["stop", &id, "--json"]).await?;
    ensure!(out.status.code() == Some(0), "{out:?}");
    let stopped: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    ensure!(
        stopped["id"] == started.looped.id.to_string() && stopped["state"] == "STOPPED",
        "{stopped}"
    );

    // Nothing active on the plan any more: a message and 1.
    let out = otd.run(&["stop", &id]).await?;
    ensure!(out.status.code() == Some(1), "{out:?}");
    ensure!(stderr(&out).contains("no active loop"), "{out:?}");

    // An id that is neither.
    let out = otd
        .run(&["stop", "01a25c4d-9c46-7d8e-8b63-3a266532109f"])
        .await?;
    ensure!(out.status.code() == Some(1), "{out:?}");
    ensure!(stderr(&out).contains("no loop or plan"), "{out:?}");
    Ok(())
}

#[tokio::test]
async fn a_status_lists_the_active_loops_or_shows_a_plans_latest_run() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), 60_000).await?;
    let client = otd.client().await?;

    let out = otd.run(&["status"]).await?;
    ensure!(out.status.code() == Some(0), "{out:?}");
    ensure!(stdout(&out).contains("no active loops"), "{out:?}");

    let running = plan(&client, 2).await?;
    let started = client
        .loop_start(
            running.id,
            Some("stub".to_owned()),
            None,
            None,
            None,
            Some("ot/status-test".to_owned()),
        )
        .await?;
    in_progress(&client, &running).await?;

    // The active loops: one line each, with the plan's title and the run's status.
    let out = otd.run(&["status"]).await?;
    ensure!(out.status.code() == Some(0), "{out:?}");
    let text = stdout(&out);
    let line = text
        .lines()
        .find(|line| line.starts_with(&started.looped.id.to_string()))
        .context(text.clone())?;
    ensure!(line.contains("RUNNING"), "{line}");
    ensure!(line.contains("IN_PROGRESS"), "{line}");
    ensure!(line.ends_with("scratch"), "{line}");

    // As JSON: `loop.active` unchanged.
    let out = otd.run(&["status", "--json"]).await?;
    let loops: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    let want = serde_json::to_value(client.loop_active().await?)?;
    ensure!(loops.as_array().map(Vec::len) == Some(1), "{loops}");
    ensure!(
        loops[0]["id"] == want[0]["id"] && loops[0]["planId"] == want[0]["planId"],
        "{loops}"
    );

    // One plan: its latest loop and run.
    let id = running.id.to_string();
    let out = otd.run(&["status", &id]).await?;
    ensure!(out.status.code() == Some(0), "{out:?}");
    let text = stdout(&out);
    ensure!(
        printed(&text, "run") == Some(&*started.run.id.to_string()),
        "{text}"
    );
    ensure!(printed(&text, "status") == Some("IN_PROGRESS"), "{text}");
    ensure!(printed(&text, "branch") == Some("ot/status-test"), "{text}");

    // Stopped, it shows why it settled; as JSON, the daemon's loop and run.
    client.loop_stop(started.looped.id, None).await?;
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while !client
        .run_get(started.run.id)
        .await?
        .is_some_and(|run| run.status.is_settled())
    {
        ensure!(tokio::time::Instant::now() < deadline, "never settled");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let out = otd.run(&["status", &id]).await?;
    let text = stdout(&out);
    ensure!(printed(&text, "status") == Some("CANCELLED"), "{text}");
    ensure!(printed(&text, "reason").is_some(), "{text}");
    let out = otd.run(&["status", &id, "--json"]).await?;
    let shape: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    let run = serde_json::to_value(client.run_get(started.run.id).await?)?;
    ensure!(shape["run"] == run, "{shape}");
    ensure!(shape["loop"]["state"] == "STOPPED", "{shape}");

    // A plan that never ran.
    let idle = plan(&client, 1).await?;
    let out = otd.run(&["status", &idle.id.to_string()]).await?;
    ensure!(out.status.code() == Some(0), "{out:?}");
    ensure!(stdout(&out).contains("never run"), "{out:?}");
    Ok(())
}
