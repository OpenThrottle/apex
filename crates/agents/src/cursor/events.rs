//! A typed model of `cursor-agent --print --output-format stream-json` stdout (2026.11.22).
//!
//! One flat JSON object per line, tagged by `type`; every one carries `session_id`. Fields the loop
//! or the UI uses are typed, the rest are left out (serde ignores them). The top-level enum is
//! wrapped in [`Open`], so an event type the model does not know is kept as raw JSON.
//!
//! | `type` | `subtype` | Holds |
//! | --- | --- | --- |
//! | `system` | `init` | `session_id` (the CLI assigns it), `model`, `cwd`, `permissionMode`, `apiKeySource` |
//! | `user` | | the prompt, echoed |
//! | `thinking` | `delta`, `completed` | reasoning text; `completed` has none |
//! | `assistant` | | text; see [`Assistant::is_delta`] |
//! | `tool_call` | `started`, `completed` | `call_id` and a `tool_call` object keyed by the tool (`readToolCall`) |
//! | `result` | `success` | `is_error`, `result` (the answer, every segment glued together), `usage` |
//!
//! A failure before the run starts (an unknown model) is not an event: the CLI prints plain text
//! to stderr and exits 1.

use ot_api::domain::TokenUsage;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::Open;
use crate::claude::events::Tagged;

impl Tagged for Event {
    const FIELD: &'static str = "type";
    const TAGS: &'static [&'static str] = &[
        "system",
        "user",
        "thinking",
        "assistant",
        "tool_call",
        "result",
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
    System(System),
    User(Value),
    Thinking(Thinking),
    Assistant(Assistant),
    ToolCall(ToolCall),
    Result(ResultEvent),
}

/// `system`; only `init` is seen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct System {
    pub subtype: String,
    #[serde(default)]
    pub session_id: Option<String>,
    /// The model's display name (`Auto`, or the id passed with `--model`).
    #[serde(default)]
    pub model: Option<String>,
}

/// `thinking`: a `delta` with text, or the `completed` marker.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thinking {
    pub subtype: String,
    #[serde(default)]
    pub text: Option<String>,
}

/// `assistant`: text, streamed or consolidated.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Assistant {
    pub message: Message,
    #[serde(default)]
    pub timestamp_ms: Option<u64>,
    #[serde(default)]
    pub model_call_id: Option<String>,
}

impl Assistant {
    /// A piece of streamed text (`--stream-partial-output`): it has a `timestamp_ms` and no
    /// `model_call_id`. Everything else repeats text already streamed, as one consolidated segment:
    /// the text before a tool call (with `model_call_id`) and the final text (with neither).
    /// Without partial output the consolidated events are the only text there is.
    #[must_use]
    pub const fn is_delta(&self) -> bool {
        self.timestamp_ms.is_some() && self.model_call_id.is_none()
    }

    /// Its text blocks, joined.
    #[must_use]
    pub fn text(&self) -> String {
        self.message
            .content
            .iter()
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Message {
    #[serde(default)]
    pub content: Vec<Value>,
}

/// `tool_call`, `started` or `completed`. The tool is named by the key of `tool_call` that holds an
/// object (`readToolCall`, `editToolCall`, `shellToolCall`, …): its `args`, and on `completed` its
/// `result` (`success`, `error` or `rejected`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub subtype: String,
    pub call_id: String,
    pub tool_call: Map<String, Value>,
}

/// Keys of `tool_call` that are bookkeeping, not the tool.
const TOOL_BOOKKEEPING: &[&str] = &["toolCallId", "hookAdditionalContexts"];

impl ToolCall {
    /// The tool's key and body: the first object-valued key that is not bookkeeping.
    #[must_use]
    pub fn tool(&self) -> Option<(&str, &Map<String, Value>)> {
        self.tool_call.iter().find_map(|(key, value)| {
            if TOOL_BOOKKEEPING.contains(&key.as_str()) {
                return None;
            }
            value.as_object().map(|body| (key.as_str(), body))
        })
    }

    /// The tool's name: its key without the `ToolCall` suffix (`readToolCall` → `read`).
    #[must_use]
    pub fn name(&self) -> String {
        self.tool().map_or_else(
            || "unknown".to_owned(),
            |(key, _)| key.strip_suffix("ToolCall").unwrap_or(key).to_owned(),
        )
    }

    /// The tool's arguments.
    #[must_use]
    pub fn args(&self) -> Value {
        self.tool()
            .and_then(|(_, body)| body.get("args").cloned())
            .unwrap_or_else(|| Value::Object(Map::new()))
    }

    /// How it ended, on `completed`.
    #[must_use]
    pub fn outcome(&self) -> Option<ToolOutcome> {
        let result = self.tool()?.1.get("result")?.as_object()?;
        if let Some(success) = result.get("success") {
            return Some(ToolOutcome::Success(success.clone()));
        }
        if let Some(rejected) = result.get("rejected") {
            return Some(ToolOutcome::Rejected(rejected.clone()));
        }
        Some(ToolOutcome::Error(
            result.get("error").cloned().unwrap_or_else(|| {
                // A result kind the model does not know is not a success.
                Value::Object(result.clone())
            }),
        ))
    }
}

/// A completed tool call's result.
#[derive(Clone, Debug, PartialEq)]
pub enum ToolOutcome {
    Success(Value),
    /// The call failed while running.
    Error(Value),
    /// Refused before it ran: a shell command outside the allowlist in agent mode.
    Rejected(Value),
}

/// `result`: the run ended.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ResultEvent {
    #[serde(default)]
    pub subtype: Option<String>,
    #[serde(default)]
    pub is_error: bool,
    #[serde(default)]
    pub result: Option<String>,
    #[serde(default)]
    pub usage: Option<Usage>,
}

/// `result.usage`, summed over the run's model calls. `inputTokens` excludes the cache reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
    #[serde(default)]
    pub reasoning_tokens: u64,
}

impl From<&Usage> for TokenUsage {
    fn from(usage: &Usage) -> Self {
        Self {
            input: usage.input_tokens,
            output: usage.output_tokens,
            cache_read: usage.cache_read_tokens,
            cache_creation: usage.cache_write_tokens,
        }
    }
}
