//! What the session drawer reads about a chat (OT plan 180bae08): usage, cost and tool activity.

use ot_api::domain::{ChatAgentEvent, ChatId, ChatTurnId, TokenUsage, UnixMillis};

use crate::{Store, StoreError};

/// The last model call's usage, from the latest `finished` event that carried it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChatUsageRow {
    pub usage: TokenUsage,
    /// The context window that event reported.
    pub context_window: Option<u64>,
}

/// A tool call of a turn that has not returned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatToolCallRow {
    pub id: String,
    pub name: String,
    pub started_at: UnixMillis,
}

/// The activity of a chat's latest started turn, from [`Store::chat_session_rows`].
#[derive(Clone, Debug, PartialEq)]
pub struct ChatSessionRows {
    pub usage: Option<ChatUsageRow>,
    /// The cost of the latest settled turn, when it reported one.
    pub last_turn_cost: Option<f64>,
    /// The sum of the turns' costs; none when no turn reported one.
    pub total_cost: Option<f64>,
    /// A turn is `RUNNING`.
    pub running: bool,
    /// Turns that are `QUEUED`.
    pub queued_turns: u32,
    /// Tool calls of the running turn with no result yet; empty when no turn runs.
    pub in_flight: Vec<ChatToolCallRow>,
    /// Tool results in the running turn, or in the last started turn when none runs.
    pub finished_tool_calls: u32,
}

impl Store {
    /// Read what the session drawer needs about a chat in a few small queries, all in one read
    /// transaction: a turn that settles between two of them must not show as finished with its
    /// cost still missing.
    pub async fn chat_session_rows(&self, chat_id: ChatId) -> Result<ChatSessionRows, StoreError> {
        let chat = chat_id.to_string();
        let mut tx = self.pool.begin().await?;
        let payload = sqlx::query_scalar!(
            r#"SELECT payload AS "payload!" FROM chat_events
               WHERE chat_id = ?1 AND kind = 'finished'
                 AND json_extract(payload, '$.lastCallUsage') IS NOT NULL
               ORDER BY id DESC LIMIT 1"#,
            chat,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let usage = match payload {
            Some(payload) => match serde_json::from_str(&payload).map_err(StoreError::corrupt)? {
                ChatAgentEvent::Finished {
                    last_call_usage: Some(usage),
                    context_window,
                    ..
                } => Some(ChatUsageRow {
                    usage,
                    context_window,
                }),
                _ => None,
            },
            None => None,
        };
        let last_turn_cost = sqlx::query_scalar!(
            r#"SELECT cost_usd FROM chat_turns
               WHERE chat_id = ?1 AND finished_at IS NOT NULL
               ORDER BY seq DESC LIMIT 1"#,
            chat,
        )
        .fetch_optional(&mut *tx)
        .await?
        .flatten();
        let totals = sqlx::query!(
            r#"SELECT SUM(cost_usd) AS "total: f64",
                      COALESCE(SUM(status = 'QUEUED'), 0) AS "queued!: i64"
               FROM chat_turns WHERE chat_id = ?1"#,
            chat,
        )
        .fetch_one(&mut *tx)
        .await?;
        let latest = sqlx::query!(
            r#"SELECT id AS "id!", status AS "status!" FROM chat_turns
               WHERE chat_id = ?1 AND started_at IS NOT NULL
               ORDER BY seq DESC LIMIT 1"#,
            chat,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let mut rows = ChatSessionRows {
            usage,
            last_turn_cost,
            total_cost: totals.total,
            running: false,
            queued_turns: u32::try_from(totals.queued).map_err(StoreError::corrupt)?,
            in_flight: Vec::new(),
            finished_tool_calls: 0,
        };
        let Some(latest) = latest else {
            tx.commit().await?;
            return Ok(rows);
        };
        rows.running = latest.status == "RUNNING";
        let turn_id: ChatTurnId = latest.id.parse().map_err(StoreError::corrupt)?;
        let turn = turn_id.to_string();
        // Only the ids and names: a tool result's payload can be large, and this runs on every
        // tool event of the running turn (plan f7745a8b).
        let events = sqlx::query!(
            r#"SELECT kind AS "kind!", at AS "at!",
                      json_extract(payload, '$.id') AS "call_id: String",
                      json_extract(payload, '$.name') AS "name: String"
               FROM chat_events
               WHERE chat_id = ?1 AND turn_id = ?2 AND kind IN ('toolCall', 'toolResult')
               ORDER BY id"#,
            chat,
            turn,
        )
        .fetch_all(&mut *tx)
        .await?;
        let mut open: Vec<ChatToolCallRow> = Vec::new();
        for event in events {
            let id = event.call_id.unwrap_or_default();
            if event.kind == "toolCall" {
                open.push(ChatToolCallRow {
                    id,
                    name: event.name.unwrap_or_default(),
                    started_at: UnixMillis(event.at),
                });
            } else {
                rows.finished_tool_calls = rows.finished_tool_calls.saturating_add(1);
                open.retain(|call| call.id != id);
            }
        }
        if rows.running {
            rows.in_flight = open;
        }
        tx.commit().await?;
        Ok(rows)
    }
}
