//! `ot loop` (OT plan 01a25c4d): start a plan's loop from a shell, exactly as the app's Start
//! does, and optionally follow its run until it settles; stop a loop; and show the active loops or
//! one plan's latest run.
//!
//! A thin client over `loop.*`, `run.*` and `output.list`, connected as a local client: the
//! daemon's own refusals (`LOOP_REFUSED`, `planBusy`, an unapproved loop-command list) come back as
//! its message and exit 1. The exit code tells a script how a wait ended (see [`EXIT_CODES`]).

use std::time::Duration;

use anyhow::Context as _;
use clap::{Args as ClapArgs, Subcommand};
use ot_client::domain::{Loop, LoopId, OutputChunk, PlanId, PlanRun, RunStatus, UnixMillis};
use ot_client::{Client, OtApiClient};

use crate::daemon::{Where, connect};
use crate::repo::rpc_error;

/// Printed by `ot loop --help`.
pub(crate) const EXIT_CODES: &str = "\
EXIT CODES
  0  done: the run settled COMPLETED (or nothing was waited on)
  1  the run settled any other way (FAILED, CANCELLED, STALE), or the command itself failed,
     a refused start included
  2  usage: the arguments were wrong
  4  timed out: the run is still going

Only `start --wait` exits 1 or 4 for a run. `stop` exits 1 when the plan has no active loop.";

/// The exit code of a run that settled other than `COMPLETED`.
const EXIT_FAILED: u8 = 1;
/// The exit code of a wait that ran out of time.
const EXIT_TIMED_OUT: u8 = 4;

/// How often a wait looks at the run.
const POLL_EVERY: Duration = Duration::from_secs(1);

/// The most output chunks one `output.list` call returns.
const OUTPUT_PAGE: i64 = 1000;

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Start a plan's loop as the app's Start does, and print the loop id, the run id and the
    /// run's status. A plan whose latest loop failed or was stopped gets a new attempt of it.
    Start(StartArgs),
    /// Stop a loop, by its id or by its plan's (that plan's active loop). The runner cancels the
    /// attempt in hand; a plan with no active loop exits 1.
    Stop(StopArgs),
    /// With no plan, the active loops in slot order: loop id, state, run status, started at and
    /// plan title. With a plan, its latest loop and run: status, branch, worktree, why it settled
    /// and its pull request.
    Status(StatusArgs),
}

#[derive(Debug, ClapArgs)]
pub(crate) struct StopArgs {
    #[command(flatten)]
    at: Where,
    /// The loop's full id, or its plan's.
    #[arg(value_parser = parse_id, value_name = "LOOP_OR_PLAN")]
    id: LoopId,
    /// Print the stopped loop as the daemon returns it, as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct StatusArgs {
    #[command(flatten)]
    at: Where,
    /// A plan's full id: show its latest loop and run instead of the active loops.
    #[arg(value_parser = parse_plan_id)]
    plan: Option<PlanId>,
    /// Print the daemon's shapes as JSON: the active loops (`loop.active`), or a plan's
    /// `{"loop", "run"}` (each `null` when it has none).
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct StartArgs {
    #[command(flatten)]
    at: Where,
    /// The plan's full id.
    #[arg(value_parser = parse_plan_id)]
    plan: PlanId,
    /// The agent driver (claude, codex, antigravity, cursor, opencode, copilot, pi, goose, cline, hermes). Default: the
    /// loop's, else the plan's.
    #[arg(long)]
    driver: Option<String>,
    /// The driver's model id. Default: the loop's, else routed per task.
    #[arg(long)]
    model: Option<String>,
    /// The driver's effort. Default: the loop's, else the driver's.
    #[arg(long)]
    effort: Option<String>,
    /// The attempt's branch. Default: one named for the plan.
    #[arg(long)]
    branch: Option<String>,
    /// Follow the run, printing the plan's new output as it arrives, until it settles; then print
    /// its status, why it settled and its pull request. The exit code says how it ended.
    #[arg(long)]
    wait: bool,
    /// How long --wait waits, in minutes; 0 looks once. Default: until the run settles.
    #[arg(long, value_name = "MINUTES", requires = "wait")]
    timeout: Option<u64>,
}

fn parse_plan_id(text: &str) -> Result<PlanId, String> {
    text.trim()
        .parse()
        .map_err(|_| format!("{text:?} is not a plan id (the plan's full UUID)"))
}

fn parse_id(text: &str) -> Result<LoopId, String> {
    text.trim()
        .parse()
        .map_err(|_| format!("{text:?} is not a loop or plan id (its full UUID)"))
}

/// Run the action; the process's exit code.
pub(crate) fn run(action: Action) -> anyhow::Result<u8> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        match action {
            Action::Start(args) => start(args).await,
            Action::Stop(args) => stop(args).await,
            Action::Status(args) => status(args).await,
        }
    })
}

async fn start(args: StartArgs) -> anyhow::Result<u8> {
    let client = connect(&args.at.socket()?).await?;
    let started = client
        .loop_start(
            args.plan,
            args.driver,
            args.model,
            args.effort,
            None,
            args.branch,
        )
        .await
        .map_err(rpc_error)?;
    println!("loop {}", started.looped.id);
    println!("run {}", started.run.id);
    println!("status {}", started.run.status);
    if !args.wait {
        return Ok(0);
    }
    let timeout = args
        .timeout
        .map(|minutes| Duration::from_secs(minutes * 60));
    follow(&client, &started.run, timeout, POLL_EVERY).await
}

async fn stop(args: StopArgs) -> anyhow::Result<u8> {
    let client = connect(&args.at.socket()?).await?;
    let loop_id = args.id;
    let target = if client.loop_get(loop_id).await.map_err(rpc_error)?.is_some() {
        loop_id
    } else {
        let plan = PlanId::from(args.id.as_uuid());
        let loops = client.loop_list_by_plan(plan).await.map_err(rpc_error)?;
        let Some(active) = loops.iter().find(|l| l.state.is_active()) else {
            let why = if client.plan_get(plan).await.map_err(rpc_error)?.is_none() {
                format!("no loop or plan has the id {}", args.id)
            } else {
                format!("plan {plan} has no active loop to stop")
            };
            eprintln!("{why}");
            return Ok(EXIT_FAILED);
        };
        active.id
    };
    let stopped = client.loop_stop(target, None).await.map_err(rpc_error)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&stopped)?);
    } else {
        println!("loop {} {}", stopped.id, stopped.state.as_str());
    }
    Ok(0)
}

async fn status(args: StatusArgs) -> anyhow::Result<u8> {
    let client = connect(&args.at.socket()?).await?;
    match args.plan {
        None => active(&client, args.json).await,
        Some(plan) => latest(&client, plan, args.json).await,
    }
}

/// The active loops, in the daemon's slot order.
async fn active(client: &Client, json: bool) -> anyhow::Result<u8> {
    let loops = client.loop_active().await.map_err(rpc_error)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&loops)?);
        return Ok(0);
    }
    if loops.is_empty() {
        println!("no active loops");
        return Ok(0);
    }
    for looped in &loops {
        let title = client
            .plan_get(looped.plan_id)
            .await
            .map_err(rpc_error)?
            .map_or_else(|| looped.plan_id.to_string(), |plan| plan.title);
        let runs = client.run_list(looped.plan_id).await.map_err(rpc_error)?;
        println!(
            "{}",
            active_line(looped, loop_run(&runs, looped.id), &title)
        );
    }
    Ok(0)
}

/// One active loop's line: loop id, state, run status, started at, plan title.
fn active_line(looped: &Loop, run: Option<&PlanRun>, title: &str) -> String {
    let status = run.map_or_else(|| "-".to_owned(), |run| run.status.to_string());
    let started = looped
        .started_at
        .map_or_else(|| "-".to_owned(), UnixMillis::to_iso);
    format!(
        "{}  {:<7}  {:<11}  {started}  {title}",
        looped.id,
        looped.state.as_str(),
        status
    )
}

/// The newest of `runs` (newest first) that is an attempt of `looped`.
fn loop_run(runs: &[PlanRun], looped: LoopId) -> Option<&PlanRun> {
    runs.iter().find(|run| run.loop_id == Some(looped))
}

/// A plan's latest loop and run.
async fn latest(client: &Client, plan: PlanId, json: bool) -> anyhow::Result<u8> {
    let looped = client
        .loop_list_by_plan(plan)
        .await
        .map_err(rpc_error)?
        .into_iter()
        .next();
    let run = client
        .run_list(plan)
        .await
        .map_err(rpc_error)?
        .into_iter()
        .next();
    if json {
        let shape = serde_json::json!({ "loop": looped, "run": run });
        println!("{}", serde_json::to_string_pretty(&shape)?);
        return Ok(0);
    }
    if looped.is_none() && run.is_none() {
        if client.plan_get(plan).await.map_err(rpc_error)?.is_none() {
            eprintln!("plan not found: {plan}");
            return Ok(EXIT_FAILED);
        }
        println!("plan {plan} has never run");
        return Ok(0);
    }
    print!("{}", latest_text(looped.as_ref(), run.as_ref()));
    Ok(0)
}

/// A plan's latest loop and run as `label value` lines, the empty ones left out.
fn latest_text(looped: Option<&Loop>, run: Option<&PlanRun>) -> String {
    let mut lines: Vec<(&str, String)> = Vec::new();
    if let Some(looped) = looped {
        lines.push(("loop", format!("{} {}", looped.id, looped.state.as_str())));
    }
    if let Some(run) = run {
        lines.push(("run", run.id.to_string()));
        lines.push(("status", run.status.to_string()));
        lines.extend(run.branch.clone().map(|b| ("branch", b)));
        lines.extend(run.checkout.clone().map(|c| ("worktree", c)));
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
    }
    lines
        .into_iter()
        .map(|(label, value)| format!("{label} {value}\n"))
        .collect()
}

/// Follow `run` until it settles or `timeout` passes, printing the plan's output written since
/// the run was created; print how it ended and return the exit code.
async fn follow(
    client: &Client,
    run: &PlanRun,
    timeout: Option<Duration>,
    every: Duration,
) -> anyhow::Result<u8> {
    let deadline = timeout.map(|timeout| tokio::time::Instant::now() + timeout);
    let mut output = OutputCursor::new(run.plan_id, run.created_at);
    loop {
        // The run first, then the output: what the run wrote before it settled is all printed.
        let now = client
            .run_get(run.id)
            .await
            .map_err(rpc_error)?
            .with_context(|| format!("run not found: {}", run.id))?;
        output.print_new(client).await?;
        if now.status.is_settled() {
            report(&now);
            return Ok(settled_code(now.status));
        }
        if deadline.is_some_and(|deadline| tokio::time::Instant::now() + every > deadline) {
            println!("TIMED OUT: run {} is still {}", now.id, now.status);
            return Ok(EXIT_TIMED_OUT);
        }
        tokio::time::sleep(every).await;
    }
}

/// Where a wait is in the plan's output: the last chunk printed, and the run's start, before
/// which nothing is this run's.
struct OutputCursor {
    plan: PlanId,
    since: UnixMillis,
    after: Option<i64>,
}

impl OutputCursor {
    const fn new(plan: PlanId, since: UnixMillis) -> Self {
        Self {
            plan,
            since,
            after: None,
        }
    }

    /// Print every chunk written since the last call, page by page.
    async fn print_new(&mut self, client: &Client) -> anyhow::Result<()> {
        loop {
            let page = client
                .output_list(self.plan, self.after, None, Some(OUTPUT_PAGE))
                .await
                .map_err(rpc_error)?;
            for chunk in &page {
                if chunk.created_at >= self.since {
                    print_chunk(chunk);
                }
            }
            match page.last() {
                Some(last) => self.after = Some(last.id),
                None => return Ok(()),
            }
            if i64::try_from(page.len()).unwrap_or(i64::MAX) < OUTPUT_PAGE {
                return Ok(());
            }
        }
    }
}

fn print_chunk(chunk: &OutputChunk) {
    let content = chunk.content.trim_end_matches('\n');
    if !content.is_empty() {
        println!("{content}");
    }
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
    fn a_plan_is_its_full_uuid() {
        assert!(parse_plan_id("01a25c4d-9c46-7d8e-8b63-3a266532109f").is_ok());
        assert!(parse_plan_id("01a25c4d").is_err());
    }
}
