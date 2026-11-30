//! Activity tools: get_activity_by_date, get_last_activity.

use std::sync::Arc;

use ot_client::OtApiClient;
use ot_client::domain::{Activity, PlanId, TaskId};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::json;

use crate::state::Shared;
use crate::support::{
    Outcome, ToolDef, ToolError, ToolResult, id, non_blank, opt_id, pretty, to_json, tool, wrap,
};

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        tool::<ByDate, _, _>(
            "get_activity_by_date",
            "Fetch activity (commits, plan output chunks, tasks updated) for \"worked on / shipped \
             on X date or X days ago\" answers. Provide either date (YYYY-MM-DD, that UTC day) or \
             daysBack (1-365, the last N days up to now). Uses the work ledger (git_commit \
             artifacts), plan output, and task updated_at; apex also reports plansUpdated, \
             sessions and runs. Optional limit (at most 500) and offset page the rows of all \
             kinds together, newest first; hasNext says whether more remain. Times are Unix \
             milliseconds. Commits carry the time the ledger recorded them and no message.",
            get_activity_by_date,
        ),
        tool::<Last, _, _>(
            "get_last_activity",
            "Answer \"What was the last thing we did for <plan> or <task>?\" Returns the single \
             most recent activity: last commit (work-ledger git_commit artifact), last plan output \
             chunk, or last task update. Provide planId; optionally taskId to scope to that task.",
            get_last_activity,
        ),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ByDate {
    /// A single UTC day, YYYY-MM-DD. Give exactly one of date or daysBack.
    #[serde(default)]
    date: Option<String>,
    /// The last N days (1-365). Give exactly one of date or daysBack.
    #[serde(default)]
    days_back: Option<i64>,
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    offset: Option<i64>,
}

fn clip(text: &str, chars: usize) -> String {
    let mut clipped: String = text.chars().take(chars).collect();
    if text.chars().count() > chars {
        clipped.push('…');
    }
    clipped
}

fn lines_or_none<T>(items: &[T], line: impl Fn(&T) -> String) -> Vec<String> {
    if items.is_empty() {
        vec!["  (none)".to_owned()]
    } else {
        items.iter().map(line).collect()
    }
}

fn activity_text(activity: &Activity) -> String {
    let mut lines = vec![
        format!(
            "Activity (totalCount: {}, hasNext: {}):",
            activity.total_count, activity.has_next
        ),
        String::new(),
        format!("Commits ({}):", activity.commits.len()),
    ];
    lines.extend(lines_or_none(&activity.commits, |c| {
        let task = c
            .task_title
            .as_deref()
            .map_or_else(String::new, |title| format!(" / {title}"));
        format!(
            "  {} | {}{task} | {} {} | {}",
            c.created_at.to_iso(),
            c.plan_title,
            c.repo,
            c.sha.get(..7).unwrap_or(&c.sha),
            c.message.as_deref().unwrap_or("(no message)")
        )
    }));
    lines.push(String::new());
    lines.push(format!(
        "Plan output chunks ({}):",
        activity.output_chunks.len()
    ));
    lines.extend(lines_or_none(&activity.output_chunks, |o| {
        format!(
            "  {} | {} | {}",
            o.created_at.to_iso(),
            o.plan_title,
            clip(&o.content, 80)
        )
    }));
    lines.push(String::new());
    lines.push(format!("Tasks updated ({}):", activity.tasks_updated.len()));
    lines.extend(lines_or_none(&activity.tasks_updated, |t| {
        format!(
            "  {} | {} | {} -> {}",
            t.updated_at.to_iso(),
            t.plan_title,
            t.title,
            t.status
        )
    }));
    lines.push(String::new());
    lines.push(format!("Plans updated ({}):", activity.plans_updated.len()));
    lines.extend(lines_or_none(&activity.plans_updated, |p| {
        format!("  {} | {} -> {}", p.updated_at.to_iso(), p.title, p.status)
    }));
    lines.push(String::new());
    lines.push(format!("Work sessions ({}):", activity.sessions.len()));
    lines.extend(lines_or_none(&activity.sessions, |s| {
        format!(
            "  {} | {} / {} | {} | {}",
            s.at().to_iso(),
            s.plan_title,
            s.task_title,
            s.model.as_deref().unwrap_or("(no model)"),
            if s.ended_at.is_some() {
                "ended"
            } else {
                "open"
            }
        )
    }));
    lines.push(String::new());
    lines.push(format!("Plan runs ({}):", activity.runs.len()));
    lines.extend(lines_or_none(&activity.runs, |r| {
        format!(
            "  {} | {} | {} {} | {}",
            r.at().to_iso(),
            r.plan_title,
            r.driver,
            r.model.as_deref().unwrap_or("(no model)"),
            r.status
        )
    }));
    lines.join("\n")
}

async fn get_activity_by_date(shared: Arc<Shared>, args: ByDate) -> ToolResult {
    let date = non_blank(args.date);
    if date.is_some() == args.days_back.is_some() {
        return Err(ToolError::new(
            "Invalid arguments: provide exactly one of date (YYYY-MM-DD) or daysBack (1-365)",
        ));
    }
    let activity = shared
        .client()
        .await?
        .activity_by_date(date, args.days_back, args.limit, args.offset)
        .await?;
    Ok(Outcome::new(
        activity_text(&activity),
        wrap("activity", &activity)?,
    ))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Last {
    plan_id: String,
    #[serde(default)]
    task_id: Option<String>,
}

async fn get_last_activity(shared: Arc<Shared>, args: Last) -> ToolResult {
    let plan_id: PlanId = id("planId", &args.plan_id)?;
    let task_id: Option<TaskId> = opt_id("taskId", non_blank(args.task_id).as_deref())?;
    let last = shared
        .client()
        .await?
        .activity_last(plan_id, task_id)
        .await?;
    let text = last.as_ref().map_or_else(
        || "No activity found for this plan or task.".to_owned(),
        pretty,
    );
    Ok(Outcome::new(text, json!({ "result": to_json(&last)? })))
}
