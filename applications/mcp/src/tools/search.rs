//! Search: semantic_search.

use std::sync::Arc;

use ot_client::OtApiClient;
use ot_client::domain::{SearchMode, SearchSource};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::state::Shared;
use crate::support::{Outcome, ToolDef, ToolError, ToolResult, pretty, to_json, tool};

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![tool::<Search, _, _>(
        "semantic_search",
        "Search plans, tasks, notes, chats and project context items by meaning and exact terms (hybrid). If the embedding \
         model is not available it falls back to full-text: see mode and reason. Give it a small \
         limit (3-5): each chunk carries its snippet. Optional sources limits the kinds searched \
         (plan, task, note, chat, context). Archived chats are left out unless includeArchived \
         is true; a hit on one has archived: true. Each chunk has source, id, planId, taskId, projectId, title, content (the \
         best-matching snippet) and score; a chat hit's id is the chat id (read it with get_chat), a context \
         hit's projectId is its project. Changes become searchable a moment after they are \
         written.",
        semantic_search,
    )]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Search {
    query: String,
    #[serde(default)]
    limit: Option<u32>,
    /// plan, task, note, chat and/or context.
    #[serde(default)]
    sources: Option<Vec<String>>,
    /// Include archived chats (default false).
    #[serde(default)]
    include_archived: Option<bool>,
}

async fn semantic_search(shared: Arc<Shared>, args: Search) -> ToolResult {
    if args.query.trim().is_empty() {
        return Err(ToolError::new("Invalid arguments: query must not be empty"));
    }
    if args.limit.is_some_and(|limit| !(1..=50).contains(&limit)) {
        return Err(ToolError::new("Invalid arguments: limit must be 1 to 50"));
    }
    let sources = args
        .sources
        .map(|names| {
            names
                .iter()
                .map(|name| {
                    name.trim()
                        .to_ascii_lowercase()
                        .parse::<SearchSource>()
                        .map_err(|err| ToolError::new(err.to_string()))
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?;
    let results = shared
        .client()
        .await?
        // An agent asks once and reads the answer, so it waits for the ranking by meaning.
        .search_query(
            args.query,
            Some(args.limit.unwrap_or(20)),
            sources,
            Some(true),
            args.include_archived,
        )
        .await?;
    let chunks = results
        .hits
        .iter()
        .map(|hit| {
            let mut chunk = to_json(hit)?;
            if let Value::Object(map) = &mut chunk {
                map.insert("content".to_owned(), Value::String(hit.snippet.clone()));
            }
            Ok(chunk)
        })
        .collect::<Result<Vec<_>, ToolError>>()?;
    let mode = match results.mode {
        SearchMode::Hybrid => "hybrid",
        SearchMode::Lexical => "lexical",
    };
    let fallback = results
        .reason
        .as_deref()
        .map_or_else(String::new, |reason| format!(" (full-text only: {reason})"));
    Ok(Outcome::new(
        format!(
            "{} result(s), mode {mode}{fallback}.\n{}",
            chunks.len(),
            pretty(&chunks)
        ),
        json!({ "chunks": chunks, "mode": mode, "reason": results.reason }),
    ))
}
