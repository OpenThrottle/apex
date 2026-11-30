//! Plan-output tools: append_plan_output, get_plan_output, delete_plan_output.

use std::sync::Arc;

use ot_client::OtApiClient;
use ot_client::domain::{OutputChunk, PlanId, TaskId};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::json;

use crate::state::Shared;
use crate::support::{Outcome, ToolDef, ToolError, ToolResult, id, opt_id, pretty, to_json, tool};

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        tool::<Append, _, _>(
            "append_plan_output",
            "Append a chunk of streaming output (e.g. agent iteration log) to a plan. Requires \
             planId and content; optional iteration number and taskId (attribute the chunk to the \
             task you are actively working, for task-scoped output).",
            append_plan_output,
        ),
        tool::<Get, _, _>(
            "get_plan_output",
            "Fetch streaming output chunks for a plan, in stream order (oldest first). Pass \
             taskId to return only the narration attributed to that task; omit it for the whole \
             plan stream. limit (default and hard cap 1000) and offset page the result.",
            get_plan_output,
        ),
        tool::<Delete, _, _>(
            "delete_plan_output",
            "Delete plan output stream chunks. With chunkId, delete that single chunk (it must \
             belong to planId). Without chunkId, clear all chunks for planId, optionally scoped \
             to taskId. Returns the number of chunks deleted. Use to remove stale or incorrect \
             output (e.g. when resetting a plan back to PENDING).",
            delete_plan_output,
        ),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Append {
    plan_id: String,
    content: String,
    #[serde(default)]
    iteration: Option<i64>,
    #[serde(default)]
    task_id: Option<String>,
}

async fn append_plan_output(shared: Arc<Shared>, args: Append) -> ToolResult {
    let plan_id: PlanId = id("planId", &args.plan_id)?;
    let task_id: Option<TaskId> = opt_id("taskId", args.task_id.as_deref())?;
    if args.content.is_empty() {
        return Err(ToolError::new(
            "Invalid arguments: content must not be empty",
        ));
    }
    let chunk = shared
        .client()
        .await?
        .output_append(plan_id, args.content, task_id, args.iteration)
        .await?;
    Ok(Outcome::new(
        format!(
            "Appended output chunk to plan {plan_id}.\n{}",
            pretty(&chunk)
        ),
        json!({ "chunk": to_json(&chunk)? }),
    ))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Get {
    plan_id: String,
    #[serde(default)]
    task_id: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    offset: Option<i64>,
}

const PAGE: usize = 1000;

async fn get_plan_output(shared: Arc<Shared>, args: Get) -> ToolResult {
    let plan_id: PlanId = id("planId", &args.plan_id)?;
    let task_id: Option<TaskId> = opt_id("taskId", args.task_id.as_deref())?;
    let offset = usize::try_from(args.offset.unwrap_or(0).max(0)).unwrap_or(0);
    let limit = args
        .limit
        .filter(|limit| *limit > 0)
        .map_or(PAGE, |n| usize::try_from(n).unwrap_or(PAGE))
        .min(PAGE);
    let client = shared.client().await?;
    // The daemon pages by cursor (the last id seen); v1 paged by offset, so skip that many.
    let mut chunks: Vec<OutputChunk> = Vec::new();
    let mut skipped = 0;
    let mut after = 0;
    'pages: loop {
        let page = client
            .output_list(
                plan_id,
                Some(after),
                task_id,
                Some(i64::try_from(PAGE).unwrap_or(1000)),
            )
            .await?;
        let full = page.len() >= PAGE;
        for chunk in page {
            after = chunk.id;
            if skipped < offset {
                skipped += 1;
            } else {
                chunks.push(chunk);
                if chunks.len() >= limit {
                    break 'pages;
                }
            }
        }
        if !full {
            break;
        }
    }
    let text = if chunks.is_empty() {
        match task_id {
            Some(task) => format!("No output chunks attributed to task {task} on this plan."),
            None => "No output chunks for this plan.".to_owned(),
        }
    } else {
        pretty(&chunks)
    };
    Ok(Outcome::new(text, json!({ "chunks": to_json(&chunks)? })))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Delete {
    plan_id: String,
    #[serde(default)]
    chunk_id: Option<String>,
    #[serde(default)]
    task_id: Option<String>,
}

async fn delete_plan_output(shared: Arc<Shared>, args: Delete) -> ToolResult {
    let plan_id: PlanId = id("planId", &args.plan_id)?;
    let task_id: Option<TaskId> = opt_id("taskId", args.task_id.as_deref())?;
    let chunk_id =
        match args.chunk_id.as_deref() {
            Some(chunk) => Some(chunk.trim().parse::<i64>().map_err(|_| {
                ToolError::new(format!("chunkId must be a chunk id, got {chunk:?}"))
            })?),
            None => None,
        };
    let deleted = shared
        .client()
        .await?
        .output_delete(plan_id, chunk_id, task_id)
        .await?;
    let scope = match (chunk_id, task_id) {
        (Some(chunk), _) => format!("chunk {chunk} (plan {plan_id})"),
        (None, Some(task)) => format!("task {task} on plan {plan_id}"),
        (None, None) => format!("plan {plan_id}"),
    };
    Ok(Outcome::new(
        format!("Deleted {deleted} plan output chunk(s) for {scope}."),
        json!({ "deletedCount": deleted }),
    ))
}
