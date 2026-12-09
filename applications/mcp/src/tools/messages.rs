//! Plan-inbox tools: post_plan_message, claim_plan_messages.

use std::sync::Arc;

use ot_client::OtApiClient;
use ot_client::domain::{MessageKind, PlanId, PlanMessage, RunId, TaskId};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::json;

use crate::state::Shared;
use crate::support::{Outcome, ToolDef, ToolError, ToolResult, id, opt_id, to_json, tool, wrap};

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        tool::<Post, _, _>(
            "post_plan_message",
            "Post a message to a plan's inbox. STEER overrides the task description where they \
             conflict; QUEUE adds a requirement. Both stay PENDING until a run claims them at its \
             next task boundary, or the plan's next run does. A body of exactly `/rebase` (either \
             kind) asks the runner itself to fetch and rebase the run's branch onto its base \
             branch at that boundary, instead of telling the agent. FEEDBACK (v1's post-run reflection) \
             is not recorded by apex. author and taskId are accepted for v1 compatibility as \
             context only and are not stored.",
            post_plan_message,
        ),
        tool::<Claim, _, _>(
            "claim_plan_messages",
            "Claim a plan's pending STEER/QUEUE messages at a task boundary: after the cancel \
             poll, before the next task starts. Claiming is delivery - each message is marked \
             DELIVERED to your planRunId and taskId exactly once. Returns STEERs (overrides) \
             before QUEUEs (extra requirements); acknowledge each in append_plan_output.",
            claim_plan_messages,
        ),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Post {
    plan_id: String,
    /// STEER or QUEUE.
    kind: String,
    body: String,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    task_id: Option<String>,
}

async fn post_plan_message(shared: Arc<Shared>, args: Post) -> ToolResult {
    let plan_id: PlanId = id("planId", &args.plan_id)?;
    let _ = (args.author, args.task_id);
    let kind: MessageKind = match args.kind.trim().to_ascii_uppercase().as_str() {
        "STEER" => MessageKind::Steer,
        "QUEUE" => MessageKind::Queue,
        "FEEDBACK" => {
            return Err(ToolError::new(
                "FEEDBACK messages are not recorded by apex; use STEER or QUEUE",
            ));
        }
        other => {
            return Err(ToolError::new(format!(
                "unknown kind {other:?}; use STEER or QUEUE"
            )));
        }
    };
    let message = shared
        .client()
        .await?
        .message_post(plan_id, kind, args.body)
        .await?;
    Ok(Outcome::new(
        format!(
            "Posted {} message {} to plan {} ({}).",
            message.kind, message.id, message.plan_id, message.status
        ),
        wrap("message", &message)?,
    ))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Claim {
    plan_id: String,
    #[serde(default)]
    plan_run_id: Option<String>,
    #[serde(default)]
    task_id: Option<String>,
}

fn format_delivered(messages: &[PlanMessage]) -> String {
    messages
        .iter()
        .map(|message| {
            format!(
                "[{}] (message {})\n{}",
                message.kind, message.id, message.body
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

async fn claim_plan_messages(shared: Arc<Shared>, args: Claim) -> ToolResult {
    let plan_id: PlanId = id("planId", &args.plan_id)?;
    let run_id: Option<RunId> = opt_id("planRunId", args.plan_run_id.as_deref())?;
    let task_id: Option<TaskId> = opt_id("taskId", args.task_id.as_deref())?;
    let messages = shared
        .client()
        .await?
        .message_claim(plan_id, run_id, task_id)
        .await?;
    let text = if messages.is_empty() {
        format!("No pending inbox messages for plan {plan_id}.")
    } else {
        format!(
            "Delivered {} inbox message(s):\n\n{}",
            messages.len(),
            format_delivered(&messages)
        )
    };
    Ok(Outcome::new(
        text,
        json!({ "claim": { "messages": to_json(&messages)? } }),
    ))
}
