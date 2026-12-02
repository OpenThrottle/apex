//! Chat tools: get_chat, which resolves the chat links users paste into a composer.

use std::sync::Arc;

use ot_client::OtApiClient;
use ot_client::domain::ChatId;
use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::state::Shared;
use crate::support::{Outcome, ToolDef, ToolError, ToolResult, id, to_json, tool};

/// What a chat link starts with (`ot_app_core::chat_ref::CHAT_LINK_PREFIX`; this binary does not
/// depend on app-core).
const CHAT_LINK_PREFIX: &str = "openthrottle://chat/";

/// The most turns `get_chat` returns.
const MAX_TURNS: u32 = 20;

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![tool::<Get, _, _>(
        "get_chat",
        "Fetch an OpenThrottle chat by id or by its link (openthrottle://chat/<uuid>, as pasted \
         into a prompt). Returns its title, driver and settings, and its latest turns (up to \
         `turns`, default 5, at most 20): each turn's prompt and the agent's reply text.",
        get_chat,
    )]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Get {
    /// The chat's UUID or its openthrottle://chat/<uuid> link.
    id: String,
    #[serde(default)]
    turns: Option<u32>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TurnSummary {
    prompt: String,
    status: String,
    reply: String,
}

/// The id in a chat link, or the argument as it is.
fn chat_id(arg: &str) -> Result<ChatId, ToolError> {
    let arg = arg.trim();
    let bare = arg
        .get(..CHAT_LINK_PREFIX.len())
        .filter(|prefix| prefix.eq_ignore_ascii_case(CHAT_LINK_PREFIX))
        .map_or(arg, |_| arg[CHAT_LINK_PREFIX.len()..].trim_end_matches('/'));
    id("id", bare)
}

async fn get_chat(shared: Arc<Shared>, args: Get) -> ToolResult {
    let chat_id = chat_id(&args.id)?;
    let client = shared.client().await?;
    let item = client
        .chat_get(chat_id)
        .await?
        .ok_or_else(|| ToolError::new(format!("chat not found: {chat_id}")))?;
    let limit = args.turns.unwrap_or(5).clamp(1, MAX_TURNS);
    let page = client.chat_turns(chat_id, None, Some(limit)).await?;
    let turns: Vec<TurnSummary> = page
        .turns
        .iter()
        .map(|turn| TurnSummary {
            prompt: turn.turn.prompt.clone(),
            status: serde_json::to_value(turn.turn.status)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default(),
            reply: turn
                .events
                .iter()
                .filter(|event| event.kind == "text")
                .filter_map(|event| event.payload.get("text").and_then(|t| t.as_str()))
                .collect::<Vec<_>>()
                .join("\n\n"),
        })
        .collect();
    let chat = &item.chat;
    let mut text = format!(
        "Chat: {} ({})\nDriver: {}{}\n",
        chat.title,
        chat.id,
        chat.driver,
        chat.model
            .as_deref()
            .map(|m| format!(" · {m}"))
            .unwrap_or_default(),
    );
    if page.earlier.is_some() {
        text.push_str("(earlier turns omitted)\n");
    }
    for (n, turn) in turns.iter().enumerate() {
        text.push_str(&format!(
            "\n## Turn {} ({})\n\nUser:\n{}\n\nAgent:\n{}\n",
            n + 1,
            turn.status,
            turn.prompt,
            if turn.reply.is_empty() {
                "(no reply text)"
            } else {
                &turn.reply
            },
        ));
    }
    Ok(Outcome::new(
        text,
        json!({
            "chat": to_json(chat)?,
            "running": item.running,
            "turns": to_json(&turns)?,
            "hasEarlierTurns": page.earlier.is_some(),
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::chat_id;

    #[test]
    fn takes_an_id_or_a_link() {
        let id = "01a2344c-9c46-7d8e-8b63-3a266532109f";
        let want = chat_id(id).ok();
        assert!(want.is_some());
        assert_eq!(chat_id(&format!("openthrottle://chat/{id}")).ok(), want);
        assert_eq!(chat_id(&format!(" OpenThrottle://chat/{id}/ ")).ok(), want);
        assert!(chat_id("openthrottle://chat/nope").is_err());
    }
}
