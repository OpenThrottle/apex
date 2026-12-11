//! Skill usage (plan 01a25698): get_skill_usage.

use std::sync::Arc;

use ot_client::domain::{DAY_MILLIS, SkillOutcomeCounts, UnixMillis};
use ot_client::{OtApiClient, SKILL_USAGE_DEFAULT_DAYS, SkillUsageSummary};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;

use crate::state::Shared;
use crate::support::{Outcome, ToolDef, ToolError, ToolResult, non_blank, tool, wrap};

/// The agents skill usage is read for.
const AGENTS: [&str; 2] = ["claude", "codex"];

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![tool::<Usage, _, _>(
        "get_skill_usage",
        "Per agent skill: how often it was called and how the calls ended, over the last daysBack \
         days (1-365, default 30), read from the Claude Code and Codex transcripts on this \
         machine. Optional agent (claude or codex) counts that agent's calls only. Each skill has \
         calls, outcomes (success, error, abandoned, and none for a call that reported no \
         outcome), paths (tool: the agent called it; command: the user typed it; subagent: \
         inside a subagent), sessions, lastCalledAt (Unix milliseconds) and agents (the same calls \
         and outcomes for each agent); most called first. \
         An outcome shows after the next transcript scan.",
        get_skill_usage,
    )]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Usage {
    /// The last N days (1-365), default 30.
    #[serde(default)]
    days_back: Option<i64>,
    /// claude or codex; every agent when left out.
    #[serde(default)]
    agent: Option<String>,
}

fn outcomes_text(o: SkillOutcomeCounts) -> String {
    format!(
        "success {}, error {}, abandoned {}, no outcome {}",
        o.success, o.error, o.abandoned, o.none
    )
}

fn summary_text(summary: &SkillUsageSummary, days: i64) -> String {
    let agent = summary
        .agent
        .as_deref()
        .map_or_else(String::new, |agent| format!(" by {agent}"));
    let mut lines = vec![format!(
        "{} skill call(s){agent} in the last {days} day(s), {} skill(s):",
        summary.calls,
        summary.skills.len()
    )];
    if summary.skills.is_empty() {
        lines.push("  (none)".to_owned());
    }
    for skill in &summary.skills {
        let p = skill.paths;
        lines.push(format!(
            "  {} | {} call(s) | {} | tool {}, command {}, subagent {} | last {}",
            skill.skill,
            skill.calls,
            outcomes_text(skill.outcomes),
            p.tool,
            p.command,
            p.subagent,
            skill.last_called_at.to_iso(),
        ));
        for usage in &skill.agents {
            lines.push(format!(
                "    {} | {} call(s) | {}",
                usage.agent,
                usage.calls,
                outcomes_text(usage.outcomes),
            ));
        }
    }
    lines.push(summary.last_scanned_at.map_or_else(
        || "Transcripts have not been scanned yet.".to_owned(),
        |at| format!("Transcripts last scanned {}.", at.to_iso()),
    ));
    lines.join("\n")
}

async fn get_skill_usage(shared: Arc<Shared>, args: Usage) -> ToolResult {
    let days = args
        .days_back
        .unwrap_or_else(|| i64::from(SKILL_USAGE_DEFAULT_DAYS));
    if !(1..=365).contains(&days) {
        return Err(ToolError::new(
            "Invalid arguments: daysBack must be 1 to 365",
        ));
    }
    let agent = non_blank(args.agent).map(|agent| agent.trim().to_ascii_lowercase());
    if let Some(agent) = &agent
        && !AGENTS.contains(&agent.as_str())
    {
        return Err(ToolError::new(format!(
            "Invalid arguments: agent must be one of {}",
            AGENTS.join(", ")
        )));
    }
    let end = UnixMillis::now();
    let start = UnixMillis(end.0 - days * DAY_MILLIS);
    let summary = shared
        .client()
        .await?
        .usage_skills(Some(start), Some(end), agent, None, None, None)
        .await?;
    Ok(Outcome::new(
        summary_text(&summary, days),
        wrap("skillUsage", &summary)?,
    ))
}
