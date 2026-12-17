//! The `visuals` table (plan 01a2344c): the HTML of visual replies whose local images ot-mcp
//! inlined, keyed by its SHA-256, so the chat can draw it after the files are gone.

use ot_api::domain::UnixMillis;

use crate::{Store, StoreError};

impl Store {
    /// Keep `html` as visual `id` (the SHA-256 of `html`, in hex). The same id again keeps the
    /// first row: the same id is the same HTML. Whether a row was added.
    pub async fn insert_visual(
        &self,
        id: &str,
        html: &str,
        created_at: UnixMillis,
    ) -> Result<bool, StoreError> {
        let done = sqlx::query!(
            "INSERT INTO visuals (id, html, created_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (id) DO NOTHING",
            id,
            html,
            created_at.0,
        )
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    /// The HTML of visual `id`, if it was kept.
    pub async fn get_visual(&self, id: &str) -> Result<Option<String>, StoreError> {
        Ok(
            sqlx::query_scalar!("SELECT html FROM visuals WHERE id = ?1", id)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// Up to `limit` visual tool calls (`show_visual`, from any MCP server) of chat events above
    /// `after`, oldest first, each with its `toolResult` once there is one. The caller still
    /// checks the name with `is_visual_tool`.
    pub async fn visual_tool_calls_after(
        &self,
        after: i64,
        limit: i64,
    ) -> Result<Vec<VisualCall>, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT c.id AS "event_id!", c.chat_id AS "chat_id!", c.payload AS "call!",
                      (SELECT r.payload FROM chat_events r
                        WHERE r.chat_id = c.chat_id AND r.kind = 'toolResult'
                          AND json_extract(r.payload, '$.id') = json_extract(c.payload, '$.id')
                        ORDER BY r.id DESC LIMIT 1) AS "result: String"
               FROM chat_events c
               WHERE c.kind = 'toolCall' AND c.id > ?1
                 AND json_extract(c.payload, '$.name') LIKE '%show_visual'
               ORDER BY c.id
               LIMIT ?2"#,
            after,
            limit,
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| to_call(row.event_id, row.chat_id, &row.call, row.result.as_deref()))
            .collect())
    }

    /// The visual tool call `call_id` of chat `chat_id` (its latest, were an id reused), with its
    /// result.
    pub async fn visual_tool_call(
        &self,
        chat_id: &str,
        call_id: &str,
    ) -> Result<Option<VisualCall>, StoreError> {
        let row = sqlx::query!(
            r#"SELECT c.id AS "event_id!", c.chat_id AS "chat_id!", c.payload AS "call!",
                      (SELECT r.payload FROM chat_events r
                        WHERE r.chat_id = c.chat_id AND r.kind = 'toolResult'
                          AND json_extract(r.payload, '$.id') = ?2
                        ORDER BY r.id DESC LIMIT 1) AS "result: String"
               FROM chat_events c
               WHERE c.chat_id = ?1 AND c.kind = 'toolCall'
                 AND json_extract(c.payload, '$.id') = ?2
               ORDER BY c.id DESC
               LIMIT 1"#,
            chat_id,
            call_id,
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| to_call(row.event_id, row.chat_id, &row.call, row.result.as_deref())))
    }
}

/// A `show_visual` tool call as the chat recorded it.
#[derive(Clone, Debug, PartialEq)]
pub struct VisualCall {
    /// The `toolCall` event's id.
    pub event_id: i64,
    pub chat_id: String,
    pub call_id: String,
    /// The tool's name, such as `mcp__openthrottle__show_visual`.
    pub name: String,
    /// What the agent passed in.
    pub input: serde_json::Value,
    /// The result's text, once the call has one.
    pub output: Option<String>,
    /// Whether the result was an error.
    pub is_error: bool,
}

fn to_call(event_id: i64, chat_id: String, call: &str, result: Option<&str>) -> VisualCall {
    let call: serde_json::Value = serde_json::from_str(call).unwrap_or_default();
    let result: Option<serde_json::Value> = result.and_then(|text| serde_json::from_str(text).ok());
    let text = |value: &serde_json::Value, key: &str| {
        value
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    VisualCall {
        event_id,
        chat_id,
        call_id: text(&call, "id").unwrap_or_default(),
        name: text(&call, "name").unwrap_or_default(),
        input: call.get("input").cloned().unwrap_or_default(),
        output: result.as_ref().and_then(|r| text(r, "output")),
        is_error: result
            .as_ref()
            .and_then(|r| r.get("isError"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
    }
}
