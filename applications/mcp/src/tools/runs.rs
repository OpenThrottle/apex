//! Plan-run tools: register_plan_run, settle_plan_run, register_plan_run_worktree_checkout,
//! get_plan_runs.

use std::sync::Arc;

use ot_client::OtApiClient;
use ot_client::domain::{
    LoopListSource, PlanId, PlanRun, ResolvedLoopCommands, ResolvedLoopList, RunId, RunStatus,
};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::json;

use crate::state::Shared;
use crate::support::{
    Outcome, ToolDef, ToolError, ToolResult, id, is_not_found, non_blank, plan_id, pretty, to_json,
    tool,
};

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        tool::<RegisterRun, _, _>(
            "register_plan_run",
            "Open a plan_runs row for the interactive loop you are about to drive, so the run is \
             attributable: which agent, which model, which branch, when it started. Call it once \
             at loop setup and carry the returned run id for the rest of the run. Pass the model \
             you are actually running as - or omit it if you cannot determine one, since null is \
             a legible answer and a plausible-looking guess is not. driver is detected from the \
             launching harness and only used if detection finds nothing; do not declare it \
             otherwise. Best-effort: if this fails, say so and keep working. This MCP server \
             keeps the run alive with a background heartbeat while it is running, and otd \
             settles a run whose heartbeat stops (the agent died) STALE. IMPORTANT: call \
             settle_plan_run on every exit path - COMPLETED when the PR opens, CANCELLED on a \
             deliberate stop, FAILED when you give up.",
            register_plan_run,
        ),
        tool::<SettleRun, _, _>(
            "settle_plan_run",
            "Close the plan_runs row opened by register_plan_run. status is COMPLETED (the work \
             shipped), CANCELLED (a deliberate stop) or FAILED (you gave up or crashed out). Call \
             this on EVERY exit path: an unsettled run sits IN_PROGRESS, reads as live, and holds \
             its worktree marked busy until otd's stale sweep settles it. Settling an \
             already-settled or unknown run is a safe no-op, and the reply says nothing changed. \
             On COMPLETED, also pass headSha (the branch head you pushed) and prNumber (the PR \
             you opened): otd records the work-ledger git_commit and pull_request artifacts for \
             you, resolving the repo from the run's checkout, so there is no separate ledger \
             ritual to remember after the merge. Omit both on any exit that opened no PR. One \
             exception to the no-op: a FAILED run whose work was recovered by hand may be settled \
             COMPLETED with headSha and prNumber; otd records the ledger artifacts, keeps the \
             original failure reason, and marks its chain entry and loop DONE.",
            settle_plan_run,
        ),
        tool::<WorktreeCheckout, _, _>(
            "register_plan_run_worktree_checkout",
            "Tell a registered plan run which worktree it is running in, by absolute path, so its \
             checkout points at that worktree. That is what lets the worktree read as busy while \
             the loop is live and what settle/PR attribution uses. Call it once, after the \
             worktree exists. Best-effort by design: when the path is not inside a registered \
             checkout the run records the path but has no checkoutId, and is otherwise unchanged.",
            register_plan_run_worktree_checkout,
        ),
        tool::<ListRuns, _, _>(
            "get_plan_runs",
            "List the plan runs recorded for a plan, newest first: status, agent driver, model, \
             branch, timings, and the worktree it ran in. Use it to attribute an executed plan \
             to the agent and model that ran it, and - during a loop - to poll cancelRequestedAt \
             at task boundaries, which is the ONLY way a Kill reaches an interactive run.",
            get_plan_runs,
        ),
        tool::<LoopCommandsArgs, _, _>(
            "get_loop_commands",
            "The loop's setup, validation and final command lists for a plan, resolved the way \
             otd's own runner resolves them: each list's commands in order, where they came from \
             (plan, setting, file or none), whether they are approved, and the timeout in whole \
             minutes for each command. Read-only. worktreePath defaults to the worktree of the \
             plan's latest unsettled run (see register_plan_run_worktree_checkout); with no such \
             run, pass it. {taskStartSha} is left as written in the commands: replace it with \
             the commit HEAD pointed at when the task started. Run only approved lists. A list \
             from the repository's .openthrottle/ot-loop.json that the user has not approved \
             comes back with approved false and the refusal names where to approve it. \
             skipValidationBeforeFinal true means: on the plan's last open task, skip the \
             validation list when the final list is approved and not empty.",
            get_loop_commands,
        ),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RegisterRun {
    plan_id: String,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    driver: Option<String>,
}

/// The agent harness that launched this process, from the environment it sets.
fn detected_driver() -> Option<&'static str> {
    let set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    if set("CLAUDECODE") || set("CLAUDE_CODE_ENTRYPOINT") {
        Some("claude")
    } else if set("CODEX_SANDBOX") || set("CODEX_HOME") || set("CODEX_THREAD_ID") {
        Some("codex")
    } else if set("GEMINI_CLI") {
        Some("gemini")
    } else {
        None
    }
}

async fn register_plan_run(shared: Arc<Shared>, args: RegisterRun) -> ToolResult {
    let plan_id: PlanId = id("planId", &args.plan_id)?;
    let driver = detected_driver()
        .map(str::to_owned)
        .or_else(|| non_blank(args.driver))
        .ok_or_else(|| {
            ToolError::new(
                "Could not determine the driver: nothing was detected from the launching \
                 harness and none was declared. Pass driver explicitly.",
            )
        })?;
    let run = shared
        .client()
        .await?
        .run_register(
            plan_id,
            non_blank(args.model),
            non_blank(args.branch),
            Some(driver),
        )
        .await?;
    shared.start_heartbeat(run.id);
    let text = [
        format!("Plan run registered. Run id: {}", run.id),
        "Carry this id and settle it when the loop stops.".to_owned(),
        String::new(),
        format!(
            "driver: {}  model: {}  branch: {}",
            run.driver,
            run.model.as_deref().unwrap_or("(none declared)"),
            run.branch.as_deref().unwrap_or("(none)")
        ),
    ]
    .join("\n");
    Ok(Outcome::new(text, json!({ "run": to_json(&run)? })))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SettleRun {
    plan_run_id: String,
    status: String,
    #[serde(default)]
    head_sha: Option<String>,
    #[serde(default)]
    pr_number: Option<i64>,
}

async fn settle_plan_run(shared: Arc<Shared>, args: SettleRun) -> ToolResult {
    let run_id: RunId = id("planRunId", &args.plan_run_id)?;
    let status: RunStatus = args
        .status
        .trim()
        .to_ascii_uppercase()
        .parse()
        .map_err(|_| {
            ToolError::new(format!(
                "unknown run status {:?}; use COMPLETED, CANCELLED or FAILED",
                args.status
            ))
        })?;
    shared.stop_heartbeat(run_id);
    let settled = shared
        .client()
        .await?
        .run_settle(
            run_id,
            status,
            non_blank(args.head_sha),
            args.pr_number,
            None,
        )
        .await;
    match settled {
        Ok(settled) => {
            let run = &settled.run;
            let text = if !settled.changed {
                format!(
                    "Plan run {} was already {}; nothing changed.",
                    run.id, run.status
                )
            } else if run.recovered_at.is_some() {
                format!(
                    "Recovered plan run {} as {} with PR #{}; its original failure is kept.",
                    run.id,
                    run.status,
                    run.pr_number.unwrap_or_default()
                )
            } else {
                format!("Settled plan run {} as {}.", run.id, run.status)
            };
            Ok(Outcome::new(
                text,
                json!({ "run": to_json(run)?, "changed": settled.changed }),
            ))
        }
        // A soft no-op: the loop and a backstop can both try to settle one run.
        Err(err) if is_not_found(&err) => Ok(Outcome::new(
            format!("No plan run {run_id} to settle (never existed). Nothing to do."),
            json!({ "run": null }),
        )),
        Err(err) => Err(err.into()),
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorktreeCheckout {
    plan_run_id: String,
    filesystem_path: String,
}

async fn register_plan_run_worktree_checkout(
    shared: Arc<Shared>,
    args: WorktreeCheckout,
) -> ToolResult {
    let run_id: RunId = id("planRunId", &args.plan_run_id)?;
    let path = args.filesystem_path.trim();
    if path.is_empty() {
        return Err(ToolError::new("filesystemPath must be an absolute path"));
    }
    let result = shared
        .client()
        .await?
        .run_set_checkout(run_id, path.to_owned())
        .await;
    let run = match result {
        Ok(run) => run,
        Err(err) if is_not_found(&err) => {
            return Ok(Outcome::new(
                format!("No plan run {run_id} found; no checkout was linked."),
                json!({ "run": null }),
            ));
        }
        Err(err) => return Err(err.into()),
    };
    let text = if run.checkout_id.is_some() {
        format!("Plan run {} is linked to the checkout at {path}.", run.id)
    } else {
        format!(
            "Plan run {} has no registered checkout linked. {path} is not inside a registered \
             checkout, so only the path was recorded - a soft failure; the run is otherwise \
             unaffected.",
            run.id
        )
    };
    Ok(Outcome::new(text, json!({ "run": to_json(&run)? })))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListRuns {
    plan_id: String,
    #[serde(default)]
    limit: Option<i64>,
}

async fn get_plan_runs(shared: Arc<Shared>, args: ListRuns) -> ToolResult {
    let client = shared.client().await?;
    let plan_id = plan_id(&client, "planId", &args.plan_id).await?;
    let mut runs: Vec<PlanRun> = client.run_list(plan_id).await?;
    if let Some(limit) = args.limit.filter(|limit| *limit > 0) {
        runs.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    }
    let cancelled: Vec<String> = runs
        .iter()
        .filter(|run| run.cancel_requested_at.is_some())
        .map(|run| run.id.to_string())
        .collect();
    let note = if cancelled.is_empty() {
        String::new()
    } else {
        format!(
            "\n\nCancel requested on {}. If one of these is your run, stop and settle it \
             CANCELLED.",
            cancelled.join(", ")
        )
    };
    Ok(Outcome::new(
        format!(
            "{} plan run(s) on plan {plan_id}, newest first.{note}\n{}",
            runs.len(),
            pretty(&runs)
        ),
        json!({ "runs": to_json(&runs)? }),
    ))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LoopCommandsArgs {
    plan_id: String,
    #[serde(default)]
    worktree_path: Option<String>,
}

fn describe_list(list: &ResolvedLoopList) -> String {
    let source = match list.source {
        LoopListSource::Plan => "plan",
        LoopListSource::Setting => "setting",
        LoopListSource::File => "file",
        LoopListSource::None => return format!("{}: none configured", list.kind),
    };
    let state = if list.approved {
        "approved"
    } else {
        "NOT APPROVED, do not run"
    };
    let mut lines = vec![format!(
        "{}: source {source}, {state}, {} min per command",
        list.kind, list.timeout_minutes
    )];
    lines.extend(list.commands.iter().map(|command| format!("  {command}")));
    lines.join("\n")
}

fn describe_commands(resolved: &ResolvedLoopCommands) -> String {
    let mut lines = vec![format!(
        "Loop commands for plan {} in {}:",
        resolved.plan_id, resolved.worktree_path
    )];
    for list in [
        &resolved.setup,
        &resolved.validation,
        &resolved.final_validation,
    ] {
        lines.push(describe_list(list));
    }
    if resolved.skip_validation_before_final {
        lines.push(
            "skipValidationBeforeFinal: on the plan's last open task, skip the validation list \
             when the final list is approved and not empty"
                .to_owned(),
        );
    }
    if let Some(refusal) = &resolved.refusal {
        lines.push(format!("Refused: {refusal}"));
    }
    lines.join("\n")
}

async fn get_loop_commands(shared: Arc<Shared>, args: LoopCommandsArgs) -> ToolResult {
    let plan_id: PlanId = id("planId", &args.plan_id)?;
    let resolved = shared
        .client()
        .await?
        .loop_commands_resolve(plan_id, non_blank(args.worktree_path))
        .await?;
    Ok(Outcome::new(
        describe_commands(&resolved),
        to_json(&resolved)?,
    ))
}
