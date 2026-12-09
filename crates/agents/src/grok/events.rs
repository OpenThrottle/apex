//! A typed model of `grok --single=… --output-format streaming-json` stdout (grok 1.0.92).
//!
//! One flat JSON object per line, tagged by `type`: grok calls it "one ACP session update per
//! line". Fields the loop or the UI uses are typed, the rest are left out (serde ignores them). The
//! top-level enum is wrapped in [`Open`], so an event type the model does not know is kept as raw
//! JSON.
//!
//! | `type` | Holds |
//! | --- | --- |
//! | `available_commands` | the host's tool and command names (before each model call) |
//! | `thought` | a reasoning delta (`data`) |
//! | `text` | an answer delta (`data`); there is no consolidated echo |
//! | `tool_call` | `toolCallId`, `toolName`, `rawInput`, `status: pending` |
//! | `tool_call_update` | `toolCallId`, `status` (`null`, `in_progress`, `completed`, `failed`), `content` |
//! | `usage` | one model call's tokens |
//! | `end` | `sessionId`, `stopReason`, the run's `usage`, `num_turns`, `total_cost_usd` |
//! | `error` | `message` (it may embed a JSON object) |

use ot_api::domain::TokenUsage;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Open;
use crate::claude::events::Tagged;

impl Tagged for Event {
    const FIELD: &'static str = "type";
    const TAGS: &'static [&'static str] = &[
        "available_commands",
        "thought",
        "text",
        "tool_call",
        "tool_call_update",
        "usage",
        "end",
        "error",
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
    AvailableCommands(Value),
    Thought(Delta),
    Text(Delta),
    ToolCall(ToolCall),
    ToolCallUpdate(ToolCallUpdate),
    Usage(UsageEvent),
    End(End),
    Error(ErrorEvent),
}

/// `thought` or `text`: a piece of streamed text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delta {
    #[serde(default)]
    pub data: String,
}

/// `tool_call`: a call starts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCall {
    pub tool_call_id: String,
    #[serde(default)]
    pub tool_name: Option<String>,
    #[serde(default)]
    pub raw_input: Value,
}

/// `tool_call_update`: a call's progress; `completed` and `failed` end it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallUpdate {
    pub tool_call_id: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub content: Value,
    #[serde(default)]
    pub raw_output: Value,
}

impl ToolCallUpdate {
    /// The text of `content` (`[{"type":"content","content":{"type":"text","text":…}}]`), joined.
    #[must_use]
    pub fn text(&self) -> String {
        self.content
            .as_array()
            .map(|blocks| {
                blocks
                    .iter()
                    .filter_map(|block| {
                        block
                            .pointer("/content/text")
                            .or_else(|| block.get("text"))
                            .and_then(Value::as_str)
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    }
}

/// `usage`: one model call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UsageEvent {
    pub usage: Usage,
}

/// Token counts in grok's (Anthropic-style) names. `input_tokens` excludes the cache reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_input_tokens: u64,
    #[serde(default)]
    pub cache_creation_input_tokens: u64,
}

impl From<&Usage> for TokenUsage {
    fn from(usage: &Usage) -> Self {
        Self {
            input: usage.input_tokens,
            output: usage.output_tokens,
            cache_read: usage.cache_read_input_tokens,
            cache_creation: usage.cache_creation_input_tokens,
        }
    }
}

/// `end`: the run is over.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct End {
    #[serde(default)]
    pub session_id: Option<String>,
    /// `end_turn`, or `cancelled` when a call needed an approval a headless run cannot give.
    #[serde(default)]
    pub stop_reason: Option<String>,
    #[serde(default)]
    pub usage: Option<Usage>,
    #[serde(default, rename = "num_turns")]
    pub num_turns: Option<u32>,
    #[serde(default, rename = "total_cost_usd")]
    pub total_cost_usd: Option<f64>,
}

/// `error`: the run failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorEvent {
    #[serde(default)]
    pub message: String,
}
