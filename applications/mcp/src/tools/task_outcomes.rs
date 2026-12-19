//! Task outcomes (plan 01a28f12): get_task_outcomes.

use std::sync::Arc;

use ot_client::OtApiClient;
use ot_client::domain::{
    DAY_MILLIS, RepositoryId, TaskOutcomeGroup, TaskOutcomeSummary, UnixMillis,
};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;

use crate::state::Shared;
use crate::support::{Outcome, ToolDef, ToolError, ToolResult, opt_id, tool, wrap};

/// The window read when none is given.
const DEFAULT_DAYS: i64 = 30;

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![tool::<Outcomes, _, _>(
        "get_task_outcomes",
        "Finished loop tasks over the last daysBack days (1-365, default 30), optionally for one \
         repositoryId: overall (totals), per model (models) and per task category (categories), \
         the task count, total and median cost in USD, median agent turns, median wall time, and \
         how each task's first pass ended at its gate (gate: passedFirstTime, passedAfterFix, \
         failed, unchecked for skipped or never checked; gateShare: the same as shares 0-1). A \
         task counts once, by the first time a run worked it, when that pass ended in the window; \
         its cost, turns and wall time include its fix turns, review rounds, race candidates and \
         final-gate fixes in that run. Cost, turns and tokens are what the agent driver reported. \
         Claude Code, Cline, Goose, Grok, OpenCode (and local models through it) and Pi report a \
         cost; Codex, Copilot, Cursor, Antigravity and Hermes report none, so their cost is \
         unknown. Every driver reports tokens when its CLI gives them. An unknown value is left \
         out of totals and medians, never counted as zero: a task with any unreported turn is \
         left out of that median and counted in tasksWithoutCost or tasksWithoutTurns, and \
         unknownCostTurns and unknownTokenTurns count the turns that reported none. A task with \
         no known model is grouped under a null key (unknown).",
        get_task_outcomes,
    )]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Outcomes {
    /// The last N days (1-365), default 30.
    #[serde(default)]
    days_back: Option<i64>,
    /// Only the tasks of this repository's plans; every repository when left out.
    #[serde(default)]
    repository_id: Option<String>,
}

fn money(value: Option<f64>) -> String {
    value.map_or_else(|| "unknown".to_owned(), |usd| format!("${usd:.2}"))
}

fn group_text(name: &str, group: &TaskOutcomeGroup) -> String {
    let turns = group
        .median_turns
        .map_or_else(|| "unknown".to_owned(), |turns| format!("{turns:.1}"));
    let wall = group.median_wall_ms.map_or_else(
        || "unknown".to_owned(),
        |ms| format!("{:.1} min", ms / 60_000.0),
    );
    let g = group.gate_share;
    format!(
        "  {name} | {} task(s) | cost {} total, {} median ({} without) | turns {turns} median \
         ({} without) | wall {wall} median | gate first {:.0}%, after fix {:.0}%, failed {:.0}%, \
         unchecked {:.0}%",
        group.tasks,
        money(group.total_cost_usd),
        money(group.median_cost_usd),
        group.tasks_without_cost,
        group.tasks_without_turns,
        g.passed_first_time * 100.0,
        g.passed_after_fix * 100.0,
        g.failed * 100.0,
        g.unchecked * 100.0,
    )
}

fn summary_text(summary: &TaskOutcomeSummary, days: i64) -> String {
    let mut lines = vec![format!(
        "{} finished task(s) in the last {days} day(s):",
        summary.totals.tasks
    )];
    lines.push(group_text("all", &summary.totals));
    for (title, groups) in [
        ("By model:", &summary.models),
        ("By category:", &summary.categories),
    ] {
        lines.push(title.to_owned());
        if groups.is_empty() {
            lines.push("  (none)".to_owned());
        }
        for group in groups {
            lines.push(group_text(group.key.as_deref().unwrap_or("unknown"), group));
        }
    }
    lines.join("\n")
}

async fn get_task_outcomes(shared: Arc<Shared>, args: Outcomes) -> ToolResult {
    let days = args.days_back.unwrap_or(DEFAULT_DAYS);
    if !(1..=365).contains(&days) {
        return Err(ToolError::new(
            "Invalid arguments: daysBack must be 1 to 365",
        ));
    }
    let repository: Option<RepositoryId> = opt_id(
        "repositoryId",
        args.repository_id
            .as_deref()
            .filter(|id| !id.trim().is_empty()),
    )?;
    let end = UnixMillis::now();
    let start = UnixMillis(end.0 - days * DAY_MILLIS);
    let summary = shared
        .client()
        .await?
        .usage_task_outcomes(Some(start), Some(end), None, repository)
        .await?;
    Ok(Outcome::new(
        summary_text(&summary, days),
        wrap("taskOutcomes", &summary)?,
    ))
}
