//! Chat tools: list_chats, and get_chat, which resolves the chat links users paste into a
//! composer.

use std::sync::Arc;

use std::collections::HashMap;

use ot_client::domain::{Chat, ChatId, ChatListItem, ChatListView, SearchSource};
use ot_client::{Cursor, OtApiClient, chat_page_limit};
use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::state::Shared;
use crate::support::{Outcome, ToolDef, ToolError, ToolResult, id, to_json, tool};

/// What a chat link starts with (`ot_app_core::chat_ref::CHAT_LINK_PREFIX`; this binary does not
/// depend on app-core).
pub(super) const CHAT_LINK_PREFIX: &str = "openthrottle://chat/";

/// The most turns `get_chat` returns.
const MAX_TURNS: u32 = 20;

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        tool::<List, _, _>(
            "list_chats",
            "List OpenThrottle chats, pinned first then the most recently active. `view` picks the \
             list: active (the default), snoozed (out of the active list until a time or an event, \
             soonest wake first), settled (chats put aside, still searchable) or archived \
             (out of lists and search). Each chat has id, \
             title, link (openthrottle://chat/<uuid>), pinned, snoozed, snoozedUntil (null when it \
             has no wake time), settled, archived, running, group (name), \
             updatedAt, driver and model. `limit` defaults to 50 (1 to 200); pass a page's \
             `nextCursor` back as `cursor` for the next page. With `query` the chats are searched \
             by meaning and exact terms instead, best first, each with a snippet, and `cursor` \
             is ignored. Read one with get_chat.",
            list_chats,
        ),
        tool::<Get, _, _>(
            "get_chat",
            "Fetch an OpenThrottle chat by id or by its link (openthrottle://chat/<uuid>, as \
             pasted into a prompt). Returns its title, driver and settings, and its latest turns \
             (up to `turns`, default 5, at most 20): each turn's prompt and the agent's reply \
             text.",
            get_chat,
        ),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct List {
    /// Which chats: active (default), snoozed, settled or archived.
    #[serde(default)]
    view: Option<View>,
    /// Deprecated: `true` is `view: "archived"`. `view` wins when both are given.
    #[serde(default)]
    archived: Option<bool>,
    /// Page size, 1 to 200 (default 50).
    #[serde(default)]
    limit: Option<u32>,
    /// A previous page's nextCursor.
    #[serde(default)]
    cursor: Option<String>,
    /// Search chats for this text instead of listing; ignores cursor.
    #[serde(default)]
    query: Option<String>,
}

/// The list `list_chats` reads.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
enum View {
    Active,
    Snoozed,
    Settled,
    Archived,
}

impl List {
    /// The list asked for: `view`, else the deprecated `archived: true`.
    fn wanted(&self) -> Option<View> {
        self.view
            .or_else(|| (self.archived == Some(true)).then_some(View::Archived))
    }
}

impl From<View> for ChatListView {
    fn from(view: View) -> Self {
        match view {
            View::Active => Self::Active,
            View::Snoozed => Self::Snoozed,
            View::Settled => Self::Settled,
            View::Archived => Self::Archived,
        }
    }
}

/// The list a chat belongs to (a deleted chat belongs to none).
fn view_of(chat: &Chat) -> ChatListView {
    if chat.archived_at.is_some() {
        ChatListView::Archived
    } else if chat.settled_at.is_some() {
        ChatListView::Settled
    } else if chat.snoozed_at.is_some() {
        ChatListView::Snoozed
    } else {
        ChatListView::Active
    }
}

/// One chat as `list_chats` shows it.
fn summary(item: &ChatListItem, groups: &HashMap<String, String>) -> Value {
    let chat = &item.chat;
    json!({
        "id": chat.id,
        "title": chat.title,
        "link": format!("{CHAT_LINK_PREFIX}{}", chat.id),
        "pinned": chat.pinned,
        "snoozed": chat.snoozed_at.is_some(),
        "snoozedUntil": chat.snoozed_until,
        "settled": chat.settled_at.is_some(),
        "archived": chat.archived_at.is_some(),
        "running": item.running,
        "group": chat.group_id.and_then(|id| groups.get(&id.to_string())),
        "updatedAt": chat.updated_at,
        "driver": chat.driver,
        "model": chat.model,
    })
}

/// A line of the text summary.
fn line(chat: &Value) -> String {
    let flag = |key: &str, label: &str| {
        if chat[key].as_bool().unwrap_or(false) {
            format!(" [{label}]")
        } else {
            String::new()
        }
    };
    format!(
        "- {}{}{}{}{}{}{} {}{}",
        chat["title"].as_str().unwrap_or_default(),
        flag("pinned", "pinned"),
        flag("snoozed", "snoozed"),
        flag("settled", "settled"),
        flag("archived", "archived"),
        flag("running", "running"),
        chat["group"]
            .as_str()
            .map(|group| format!(" [group: {group}]"))
            .unwrap_or_default(),
        chat["link"].as_str().unwrap_or_default(),
        chat["snippet"]
            .as_str()
            .filter(|snippet| !snippet.is_empty())
            .map(|snippet| format!("\n    {}", snippet.replace('\n', " ")))
            .unwrap_or_default(),
    )
}

async fn list_chats(shared: Arc<Shared>, args: List) -> ToolResult {
    let client = shared.client().await?;
    let groups: HashMap<String, String> = client
        .chat_groups()
        .await?
        .into_iter()
        .map(|group| (group.id.to_string(), group.name))
        .collect();
    let query = args
        .query
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty());
    let (chats, next) = if let Some(query) = query {
        let limit = chat_page_limit(args.limit);
        let results = client
            .search_query(
                query.to_owned(),
                Some(limit),
                Some(vec![SearchSource::Chat]),
                Some(true),
            )
            .await?;
        let mut chats = Vec::new();
        for hit in &results.hits {
            let Ok(chat_id) = hit.id.parse::<ChatId>() else {
                continue;
            };
            let Some(item) = client.chat_get(chat_id).await? else {
                continue;
            };
            if item.chat.deleted_at.is_some()
                || view_of(&item.chat) != ChatListView::from(args.wanted().unwrap_or(View::Active))
            {
                continue;
            }
            let mut chat = summary(&item, &groups);
            if let Value::Object(map) = &mut chat {
                map.insert("snippet".to_owned(), Value::String(hit.snippet.clone()));
                map.insert("score".to_owned(), to_json(&hit.score)?);
            }
            chats.push(chat);
        }
        (chats, None)
    } else {
        let wanted = args.wanted().map(ChatListView::from);
        let after: Option<Cursor> = args
            .cursor
            .filter(|cursor| !cursor.trim().is_empty())
            .map(|cursor| serde_json::from_value(Value::String(cursor)))
            .transpose()?;
        let page = client
            .chat_list(after, args.limit, wanted, None, None, None, None, None)
            .await?;
        let chats = page
            .items
            .iter()
            .map(|item| summary(item, &groups))
            .collect();
        (chats, page.next)
    };
    let mut text = if chats.is_empty() {
        "No chats found.".to_owned()
    } else {
        format!(
            "{} chat(s):\n{}",
            chats.len(),
            chats.iter().map(line).collect::<Vec<_>>().join("\n")
        )
    };
    let next_cursor = next.as_ref().map(to_json).transpose()?;
    if let Some(cursor) = next_cursor.as_ref().and_then(Value::as_str) {
        text.push_str(&format!(
            "\nMore: pass cursor {cursor:?} for the next page."
        ));
    }
    Ok(Outcome::new(
        text,
        json!({ "chats": chats, "nextCursor": next_cursor }),
    ))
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
pub(super) fn chat_id(arg: &str) -> Result<ChatId, ToolError> {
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
            reply: ot_client::reply_text(turn),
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
