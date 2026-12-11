//! A typed model of `goose run --output-format stream-json` stdout (Goose 1.63.0).
//!
//! One JSON object per line, tagged by `type`. Fields the loop or the UI uses are typed, the rest
//! are left out (serde ignores them). The tagged enums are wrapped in [`Open`], so an event or a
//! content block the model does not know is kept as raw JSON.
//!
//! | `type` | Holds |
//! | --- | --- |
//! | `message` | a message, or a piece of one: a streamed answer is many, all of one `id` |
//! | `notification` | an MCP server's log line or progress |
//! | `error` | the run failed; the last event |
//! | `complete` | the run is over; tokens and cost, summed over the whole *session* |
//!
//! No event carries the session's id.

use ot_api::domain::TokenUsage;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Open;
use crate::claude::events::Tagged;

impl Tagged for Event {
    const FIELD: &'static str = "type";
    const TAGS: &'static [&'static str] = &["message", "notification", "error", "complete"];
}

impl Tagged for Block {
    const FIELD: &'static str = "type";
    const TAGS: &'static [&'static str] = &[
        "text",
        "thinking",
        "redactedThinking",
        "toolRequest",
        "toolResponse",
        "error",
        "systemNotification",
    ];
}

/// One stdout line.
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    Event(Box<Open<Event>>),
    /// Not a JSON object: a notice printed into stdout.
    Noise(String),
}

/// Parse one stdout line. `None` for a blank line.
#[must_use]
pub fn parse_line(line: &str) -> Option<Line> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    if !trimmed.starts_with('{') {
        return Some(Line::Noise(trimmed.to_owned()));
    }
    Some(match serde_json::from_str::<Open<Event>>(trimmed) {
        Ok(event) => Line::Event(Box::new(event)),
        Err(_) => Line::Noise(trimmed.to_owned()),
    })
}

/// A top-level event, tagged by `type`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Message { message: Message },
    Notification,
    Error { error: String },
    Complete(Complete),
}

/// A message: `assistant`, or `user` for a tool's result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    #[serde(default)]
    pub id: Option<String>,
    pub role: String,
    #[serde(default)]
    pub content: Vec<Open<Block>>,
    #[serde(default)]
    pub metadata: Metadata,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Metadata {
    /// Which model answered; on an assistant message.
    #[serde(default)]
    pub inference: Option<Inference>,
    /// The model stopped at its output token limit.
    #[serde(default)]
    pub output_token_limit_reached: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Inference {
    pub requested_model: String,
    #[serde(default)]
    pub resolved_model: Option<String>,
}

/// A part of a message, tagged by `type`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Block {
    Text {
        text: String,
    },
    Thinking {
        thinking: String,
    },
    RedactedThinking,
    ToolRequest {
        id: String,
        tool_call: Value,
    },
    ToolResponse {
        id: String,
        tool_result: Value,
    },
    /// The model call failed; an `error` event follows.
    Error {
        kind: String,
        message: String,
    },
    /// A notice for people: a compaction, or a provider whose credits ran out.
    SystemNotification {
        notification_type: String,
        msg: String,
    },
}

/// The name and arguments of a [`Block::ToolRequest`]'s `toolCall`; `None` when the model's call
/// could not be read.
#[must_use]
pub fn tool_call(call: &Value) -> Option<(&str, Value)> {
    let call = call.get("value")?;
    Some((
        call.get("name")?.as_str()?,
        call.get("arguments").cloned().unwrap_or(Value::Null),
    ))
}

/// The text of a [`Block::ToolResponse`]'s `toolResult`, and whether the call failed.
#[must_use]
pub fn tool_result(result: &Value) -> (String, bool) {
    let Some(value) = result.get("value") else {
        let error = match result.get("error") {
            Some(Value::String(text)) => text.clone(),
            Some(error) => error.to_string(),
            None => String::new(),
        };
        return (error, true);
    };
    let text = value
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    let failed = value
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    (text, failed)
}

/// `complete`: the session's tokens and cost so far. `input_tokens` includes the cached ones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Complete {
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub output_tokens: Option<u64>,
    #[serde(default)]
    pub cache_read_input_tokens: Option<u64>,
    #[serde(default)]
    pub cache_write_input_tokens: Option<u64>,
    /// In US dollars; absent when Goose knows no price for the model.
    #[serde(default)]
    pub cost_usd: Option<f64>,
}

impl Complete {
    /// The tokens, with the cached input apart; `None` when Goose counted none.
    #[must_use]
    pub fn usage(&self) -> Option<TokenUsage> {
        let (input, output) = (self.input_tokens, self.output_tokens);
        if input.is_none() && output.is_none() {
            return None;
        }
        let cache_read = self.cache_read_input_tokens.unwrap_or(0);
        let cache_creation = self.cache_write_input_tokens.unwrap_or(0);
        Some(TokenUsage {
            input: input
                .unwrap_or(0)
                .saturating_sub(cache_read)
                .saturating_sub(cache_creation),
            output: output.unwrap_or(0),
            cache_read,
            cache_creation,
        })
    }
}
