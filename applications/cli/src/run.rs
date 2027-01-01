//! `ot run start|list|show|cancel` (follow-up of plan 01a23011): start a plan run, list a plan's
//! runs, show one with its plan's task statuses (and with `--follow` wait for it to settle), and
//! ask one to stop, from a shell.
//!
//! `ot run subject|tag` are about an automation's command run instead: `run_labels`.
//!
//! Thin clients over `run.*`, `task.listByPlan` and `task.subscribeStatus`, connected as
//! `ot thread` is. The exit code tells a script how a follow ended (see [`EXIT_CODES`]).

use std::time::Duration;

use anyhow::Context as _;
use clap::{Args as ClapArgs, Subcommand};
use ot_client::domain::{PlanId, PlanRun, RunId, RunStatus, Task, TaskId, UnixMillis};
use ot_client::{Client, OtApiClient};
use serde_json::{Value, json};

use crate::daemon::{Where, connect};
use crate::repo::rpc_error;
use crate::run_labels;
use crate::thread::print_json;

/// Printed by `ot run --help`.
pub(crate) const EXIT_CODES: &str = "\
EXIT CODES
  0  done: the run settled COMPLETED (or nothing was waited on)
  1  the run settled any other way (FAILED, CANCELLED, STALE), or the command itself failed
  2  usage: the arguments were wrong
  4  timed out: the run is still going

Only `show --follow` exits 1 or 4 for a run.

`subject` and `tag` are for a script an automation runs: they change that automation run
(OT_COMMAND_RUN_ID), not a plan run. Agents may use neither.";

/// The exit code of a run that settled other than `COMPLETED`.
const EXIT_FAILED: u8 = 1;
/// The exit code of a follow that ran out of time.
const EXIT_TIMED_OUT: u8 = 4;

/// How often a follow reads the run back: settling is not on the task status stream.
const POLL_EVERY: Duration = Duration::from_secs(1);

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Start a run of a whole plan on the daemon's job runner and print its id. There is no
    /// per-task run: it works the plan's tasks in order.
    Start(StartArgs),
    /// A plan's runs, newest first: id, status, driver, model, branch, started and settled.
    List(ListArgs),
    /// A run: status, driver and model, branch, pull request and its plan's task statuses. With
    /// --follow, print task status changes until it settles; the exit code says how it ended.
    Show(ShowArgs),
    /// Ask a run to stop. The request is durable; the executor sees it at its next boundary and
    /// settles the run CANCELLED, so the run may still be going when this returns.
    Cancel(CancelArgs),
    /// In a script an automation runs: say what that automation run is about. It acts on the command
    /// run it is called in, not on a plan run; anywhere else it does nothing and exits 0.
    Subject(run_labels::SubjectArgs),
    /// In a script an automation runs: add tags to that automation run, or take them off with
    /// --remove. It acts on the command run it is called in, not on a plan run; anywhere else it
    /// does nothing and exits 0.
    Tag(run_labels::TagArgs),
}

#[derive(Debug, ClapArgs)]
pub(crate) struct StartArgs {
    #[command(flatten)]
    at: Where,
    /// The plan's full id.
    #[arg(value_parser = parse_plan_id)]
    plan: PlanId,
    /// The agent driver (claude, codex, ..., or stub). Default: the plan's run config, else
    /// claude.
    #[arg(long)]
    driver: Option<String>,
    /// The driver's model id. Default: the plan's run config, else routed per task.
    #[arg(long)]
    model: Option<String>,
    /// The run's branch. Default: one named for the plan.
    #[arg(long)]
    branch: Option<String>,
    /// The run as the daemon returns it, as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ListArgs {
    #[command(flatten)]
    at: Where,
    /// The plan's full id.
    #[arg(value_parser = parse_plan_id)]
    plan: PlanId,
    /// The runs as the daemon returns them, as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ShowArgs {
    #[command(flatten)]
    at: Where,
    /// The run's full id.
    #[arg(value_parser = parse_run_id)]
    run: RunId,
    /// Print the plan's task status changes as they happen until the run settles, then how it
    /// ended. The exit code says which.
    #[arg(long)]
    follow: bool,
    /// How long --follow waits, in seconds; 0 looks once. Default: until the run settles.
    #[arg(long, value_name = "SECS", requires = "follow")]
    timeout: Option<u64>,
    /// `{"run", "tasks"}` as JSON; with --follow, only once it ends, with `"timedOut"`.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct CancelArgs {
    #[command(flatten)]
    at: Where,
    /// The run's full id.
    #[arg(value_parser = parse_run_id)]
    run: RunId,
    /// The run as the daemon returns it, as JSON.
    #[arg(long)]
    json: bool,
}

fn parse_plan_id(text: &str) -> Result<PlanId, String> {
    text.trim()
        .parse()
        .map_err(|_| format!("{text:?} is not a plan id (the plan's full UUID)"))
}

fn parse_run_id(text: &str) -> Result<RunId, String> {
    text.trim()
        .parse()
        .map_err(|_| format!("{text:?} is not a run id (the run's full UUID)"))
}

/// Run the action; the process's exit code.
pub(crate) fn run(action: Action) -> anyhow::Result<u8> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        match action {
            Action::Start(args) => start(args).await,
            Action::List(args) => list(&args).await,
            Action::Show(args) => show(&args).await,
            Action::Cancel(args) => cancel(&args).await,
            Action::Subject(args) => run_labels::subject(args).await,
            Action::Tag(args) => run_labels::tag(args).await,
        }
    })
}

async fn start(args: StartArgs) -> anyhow::Result<u8> {
    let client = connect(&args.at.socket()?).await?;
    let run = client
        .run_start(args.plan, args.model, args.branch, args.driver)
        .await
        .map_err(rpc_error)?;
    if args.json {
        print_json(&serde_json::to_value(&run)?)?;
    } else {
        println!("{}", run.id);
    }
    Ok(0)
}

async fn list(args: &ListArgs) -> anyhow::Result<u8> {
    let client = connect(&args.at.socket()?).await?;
    let runs = client.run_list(args.plan).await.map_err(rpc_error)?;
    if args.json {
        print_json(&serde_json::to_value(&runs)?)?;
        return Ok(0);
    }
    if runs.is_empty() {
        if client
            .plan_get(args.plan)
            .await
            .map_err(rpc_error)?
            .is_none()
        {
            eprintln!("plan not found: {}", args.plan);
            return Ok(EXIT_FAILED);
        }
        println!("No runs.");
    }
    for run in &runs {
        println!("{}", list_line(run));
    }
    Ok(0)
}

/// One run's line: id, status, driver, model, branch, started and settled.
fn list_line(run: &PlanRun) -> String {
    let dash = || "-".to_owned();
    format!(
        "{}  {:<11}  {}  {}  {}  {}  {}",
        run.id,
        run.status.as_str(),
        run.driver,
        run.model.clone().unwrap_or_else(dash),
        run.branch.clone().unwrap_or_else(dash),
        run.created_at.to_iso(),
        run.settled_at.map_or_else(dash, UnixMillis::to_iso),
    )
}

async fn get_run(client: &Client, id: RunId) -> anyhow::Result<PlanRun> {
    client
        .run_get(id)
        .await
        .map_err(rpc_error)?
        .with_context(|| format!("run not found: {id}"))
}

async fn show(args: &ShowArgs) -> anyhow::Result<u8> {
    let client = connect(&args.at.socket()?).await?;
    if args.follow {
        return follow(&client, args).await;
    }
    let run = get_run(&client, args.run).await?;
    let tasks = client
        .task_list_by_plan(run.plan_id)
        .await
        .map_err(rpc_error)?;
    if args.json {
        print_json(&shown(&run, &tasks, None))?;
    } else {
        print!("{}", show_text(&run, &tasks));
    }
    Ok(0)
}

/// `{"run", "tasks"}`, plus `"timedOut"` when a follow ended.
fn shown(run: &PlanRun, tasks: &[Task], timed_out: Option<bool>) -> Value {
    let tasks: Vec<Value> = tasks
        .iter()
        .map(|task| json!({ "id": task.id, "title": task.title, "status": task.status }))
        .collect();
    let mut out = json!({ "run": run, "tasks": tasks });
    if let (Some(timed_out), Value::Object(out)) = (timed_out, &mut out) {
        out.insert("timedOut".to_owned(), Value::Bool(timed_out));
    }
    out
}

/// A run as `label value` lines, the empty ones left out, then its plan's tasks.
fn show_text(run: &PlanRun, tasks: &[Task]) -> String {
    let mut lines: Vec<(&str, String)> = vec![
        ("run", run.id.to_string()),
        ("plan", run.plan_id.to_string()),
        ("status", run.status.to_string()),
        (
            "driver",
            match &run.model {
                Some(model) => format!("{} ({model})", run.driver),
                None => run.driver.clone(),
            },
        ),
    ];
    lines.extend(run.branch.clone().map(|b| ("branch", b)));
    lines.extend(run.checkout.clone().map(|c| ("worktree", c)));
    lines.push(("started", run.created_at.to_iso()));
    lines.extend(run.settled_at.map(|at| ("settled", at.to_iso())));
    if run.cancel_requested_at.is_some() && !run.status.is_settled() {
        lines.push(("cancel", "requested".to_owned()));
    }
    lines.extend(
        run.settled_reason
            .clone()
            .filter(|r| !r.trim().is_empty())
            .map(|r| ("reason", r)),
    );
    match (&run.pr_url, run.pr_number) {
        (Some(url), _) => lines.push(("pr", url.clone())),
        (None, Some(number)) => lines.push(("pr", format!("#{number}"))),
        (None, None) => {}
    }
    let mut text: String = lines
        .into_iter()
        .map(|(label, value)| format!("{label} {value}\n"))
        .collect();
    if !tasks.is_empty() {
        text.push_str("tasks\n");
        for task in tasks {
            text.push_str(&format!("  {:<11}  {}\n", task.status.as_str(), task.title));
        }
    }
    text
}

/// Follow a run until it settles or the timeout passes: print the plan's task status changes as
/// they arrive, then how it ended; the exit code says which.
async fn follow(client: &Client, args: &ShowArgs) -> anyhow::Result<u8> {
    let run = get_run(client, args.run).await?;
    // Subscribe before reading anything back, so no change falls between the two.
    let mut changes = client
        .task_subscribe_status(Some(run.plan_id), None)
        .await
        .map_err(rpc_error)?;
    let mut tasks = client
        .task_list_by_plan(run.plan_id)
        .await
        .map_err(rpc_error)?;
    if !args.json {
        print!("{}", show_text(&run, &tasks));
    }
    let deadline = args
        .timeout
        .map(|secs| tokio::time::Instant::now() + Duration::from_secs(secs));
    let mut tick = tokio::time::interval(POLL_EVERY);
    let mut stream_open = true;
    loop {
        tokio::select! {
            change = changes.next(), if stream_open => match change {
                Some(Ok(change)) => {
                    if let Some(task) = tasks.iter_mut().find(|t| t.id == change.task_id) {
                        task.status = change.status;
                    }
                    if !args.json {
                        println!("task {} {}", change.status.as_str(), title(&tasks, change.task_id));
                    }
                }
                // A closed or broken stream leaves the run read back on the tick.
                Some(Err(_)) | None => stream_open = false,
            },
            _ = tick.tick() => {
                let now = get_run(client, run.id).await?;
                if now.status.is_settled() {
                    // The statuses the run settled with, whatever the stream delivered.
                    let tasks = client
                        .task_list_by_plan(now.plan_id)
                        .await
                        .map_err(rpc_error)?;
                    if args.json {
                        print_json(&shown(&now, &tasks, Some(false)))?;
                    } else {
                        report(&now);
                    }
                    return Ok(settled_code(now.status));
                }
                if deadline.is_some_and(|deadline| tokio::time::Instant::now() >= deadline) {
                    if args.json {
                        print_json(&shown(&now, &tasks, Some(true)))?;
                    } else {
                        println!("TIMED OUT: run {} is still {}", now.id, now.status);
                    }
                    return Ok(EXIT_TIMED_OUT);
                }
            }
        }
    }
}

/// A task's title, or its id when it is not one the follow knows.
fn title(tasks: &[Task], id: TaskId) -> String {
    tasks
        .iter()
        .find(|task| task.id == id)
        .map_or_else(|| id.to_string(), |task| task.title.clone())
}

/// The exit code a settled run's status gives.
const fn settled_code(status: RunStatus) -> u8 {
    match status {
        RunStatus::Completed => 0,
        _ => EXIT_FAILED,
    }
}

/// Print how a settled run ended: its status, why, and its pull request.
fn report(run: &PlanRun) {
    println!("{}", run.status);
    if let Some(reason) = run
        .settled_reason
        .as_deref()
        .filter(|r| !r.trim().is_empty())
    {
        println!("reason: {reason}");
    }
    match (&run.pr_url, run.pr_number) {
        (Some(url), _) => println!("pr: {url}"),
        (None, Some(number)) => println!("pr: #{number}"),
        (None, None) => {}
    }
}

async fn cancel(args: &CancelArgs) -> anyhow::Result<u8> {
    let client = connect(&args.at.socket()?).await?;
    let run = client
        .run_request_cancel(args.run)
        .await
        .map_err(rpc_error)?;
    if args.json {
        print_json(&serde_json::to_value(&run)?)?;
    } else if run.status.is_settled() {
        println!("run {} already settled {}", run.id, run.status);
    } else {
        println!(
            "cancel requested: run {} is {}; it stops at its next step (`ot run show {} --follow` \
             waits for it)",
            run.id, run.status, run.id
        );
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_completed_run_exits_zero() {
        for status in RunStatus::ALL.into_iter().filter(|s| s.is_settled()) {
            let want = if status == RunStatus::Completed {
                0
            } else {
                EXIT_FAILED
            };
            assert_eq!(settled_code(status), want, "{status}");
        }
    }

    #[test]
    fn ids_are_full_uuids() {
        assert!(parse_run_id("01a25c4d-9c46-7d8e-8b63-3a266532109f").is_ok());
        assert!(parse_run_id("01a25c4d").is_err());
        assert!(parse_plan_id("nope").is_err());
    }
}
