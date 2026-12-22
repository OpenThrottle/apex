//! A typed model of `pi --mode json` stdout (Pi 1.9.1; Pi's own reference is its `docs/json.md`).
//!
//! One JSON object per line, tagged by `type`. Fields the loop or the UI uses are typed, the rest
//! are left out (serde ignores them). The top-level enum is wrapped in [`Open`], so an event type
//! the model does not know is kept as raw JSON.
//!
//! | `type` | Holds |
//! | --- | --- |
//! | `session` | first line: the session `id` |
//! | `message_update` | a streamed piece (`assistantMessageEvent`: `text_delta`, `thinking_delta`, …) |
//! | `message_end` | a whole message; an `assistant` one carries `usage`, `stopReason` and `errorMessage` |
//! | `tool_execution_start`, `tool_execution_end` | a tool call and its result |
//! | `agent_end` | one low-level run ended; a retry or a compaction may follow |
//! | `agent_settled` | the run is over |

use ot_api::domain::TokenUsage;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Open;
use crate::claude::events::Tagged;

impl Tagged for Event {
    const FIELD: &'static str = "type";
    const TAGS: &'static [&'static str] = &[
        "session",
        "agent_start",
        "agent_end",
        "agent_settled",
        "turn_start",
        "turn_end",
        "message_start",
        "message_update",
        "message_end",
        "tool_execution_start",
        "tool_execution_update",
        "tool_execution_end",
        "queue_update",
        "entry_appended",
        "session_info_changed",
        "thinking_level_changed",
        "compaction_start",
        "compaction_end",
        "auto_retry_start",
        "auto_retry_end",
        "summarization_retry_scheduled",
        "summarization_retry_attempt_start",
        "summarization_retry_finished",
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
    Session(SessionHeader),
    AgentStart,
    /// `messages` repeats the run's messages, so it is not modelled.
    AgentEnd,
    AgentSettled(AgentSettled),
    TurnStart,
    /// Repeats the turn's messages, so it is not modelled.
    TurnEnd,
    MessageStart,
    MessageUpdate(MessageUpdate),
    MessageEnd(MessageEnd),
    ToolExecutionStart(ToolStart),
    ToolExecutionUpdate(ToolUpdate),
    ToolExecutionEnd(ToolEnd),
    QueueUpdate,
    EntryAppended,
    SessionInfoChanged,
    ThinkingLevelChanged,
    CompactionStart,
    CompactionEnd(CompactionEnd),
    AutoRetryStart,
    AutoRetryEnd,
    SummarizationRetryScheduled,
    SummarizationRetryAttemptStart,
    SummarizationRetryFinished,
}

/// `session`: the first line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHeader {
    pub id: String,
}

/// `compaction_end`: Pi compacted the session, for `reason` (`overflow` after the provider
/// refused a full context, `length` after a cut-off reply, or ahead of time). `will_retry` false
/// with an `error_message` means it gave up (pi 1.10.0, `agent-session.js` `_checkCompaction`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionEnd {
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub will_retry: bool,
    #[serde(default)]
    pub error_message: Option<String>,
}

/// `agent_settled`: nothing more will happen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSettled {
    #[serde(default)]
    pub aborted: bool,
}

/// `message_update`: a streamed piece of an assistant message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageUpdate {
    pub assistant_message_event: Piece,
}

/// What a `message_update` carries. The whole text follows in `message_end`, so only a text
/// delta's `delta` is read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Piece {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub delta: Option<String>,
}

/// `message_end`: a whole message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MessageEnd {
    pub message: Message,
}

/// A message: `system`, `user`, `assistant` or `toolResult` by `role`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub role: String,
    /// Content blocks, or plain text for some roles.
    #[serde(default)]
    pub content: Value,
    /// Why an assistant message ended: `stop`, `toolUse`, `length`, `error` or `aborted`.
    #[serde(default)]
    pub stop_reason: Option<String>,
    #[serde(default)]
    pub error_message: Option<String>,
    #[serde(default)]
    pub usage: Option<Usage>,
}

impl Message {
    /// The message's `(type, text)` blocks: `text` and `thinking`, in order.
    pub fn blocks(&self) -> impl Iterator<Item = (&str, &str)> {
        self.content
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|block| {
                let kind = block.get("type")?.as_str()?;
                Some((kind, block.get(kind)?.as_str()?))
            })
    }
}

/// One model call's tokens. `input` excludes the cache reads and writes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub output: u64,
    #[serde(default)]
    pub cache_read: u64,
    #[serde(default)]
    pub cache_write: u64,
    #[serde(default)]
    pub cost: Option<Cost>,
}

/// What one model call cost, in US dollars.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Cost {
    #[serde(default)]
    pub total: f64,
}

impl From<&Usage> for TokenUsage {
    fn from(usage: &Usage) -> Self {
        Self {
            input: usage.input,
            output: usage.output,
            cache_read: usage.cache_read,
            cache_creation: usage.cache_write,
        }
    }
}

/// `tool_execution_start`: a call starts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolStart {
    pub tool_call_id: String,
    pub tool_name: String,
    #[serde(default)]
    pub args: Value,
}

/// The text of a tool result's `content` (`[{"type":"text","text":…}]`), joined.
fn content_text(result: &Value) -> String {
    result
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `tool_execution_update`: a running call's output so far, whole each time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolUpdate {
    pub tool_call_id: String,
    pub tool_name: String,
    #[serde(default)]
    pub partial_result: Value,
}

impl ToolUpdate {
    /// The text of `partialResult.content`, joined.
    #[must_use]
    pub fn text(&self) -> String {
        content_text(&self.partial_result)
    }
}

/// `tool_execution_end`: a call's result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolEnd {
    pub tool_call_id: String,
    pub tool_name: String,
    #[serde(default)]
    pub result: Value,
    #[serde(default)]
    pub is_error: bool,
}

impl ToolEnd {
    /// The text of `result.content` (`[{"type":"text","text":…}]`), joined.
    #[must_use]
    pub fn text(&self) -> String {
        content_text(&self.result)
    }
}
