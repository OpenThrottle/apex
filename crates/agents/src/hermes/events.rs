//! A typed model of `hermes chat --format stream-json` stdout (Hermes 1.0.2).
//!
//! One JSON object per line, tagged by `type`: `system` first, then `text` pieces, `tool_use` and
//! `tool_result`, and one `result` at the end. The tagged enum is wrapped in [`Open`], so an event
//! the model does not know is kept as raw JSON. Reasoning is not in the stream.

use ot_api::domain::TokenUsage;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Open;
use crate::claude::events::Tagged;

impl Tagged for Event {
    const FIELD: &'static str = "type";
    const TAGS: &'static [&'static str] = &["system", "text", "tool_use", "tool_result", "result"];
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
    Some(match serde_json::from_str::<Open<Event>>(trimmed) {
        Ok(event) if trimmed.starts_with('{') => Line::Event(Box::new(event)),
        _ => Line::Noise(trimmed.to_owned()),
    })
}

/// An event, tagged by `type`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// The run begins. Its session is not known yet.
    System {
        /// What `--model` said; empty without it.
        #[serde(default)]
        model: String,
    },
    /// A piece of the model's text.
    Text {
        text: String,
    },
    ToolUse {
        name: String,
        #[serde(default)]
        tool_call_id: Option<String>,
        #[serde(default)]
        input: Value,
    },
    ToolResult {
        name: String,
        #[serde(default)]
        tool_call_id: Option<String>,
        /// At most 5000 characters, then `...`.
        #[serde(default)]
        output: String,
        #[serde(default)]
        is_error: bool,
    },
    Result(RunResult),
}

/// The last word on a run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunResult {
    /// 0 for a turn that completed, 130 for one that was stopped.
    pub exit_code: i32,
    /// The answer, or what Hermes says of a failure.
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub tokens: Tokens,
    /// Some of the text was not streamed: [`Self::text`] is all of it.
    #[serde(default)]
    pub replay_gap: bool,
}

/// The turn's tokens. `input` includes the cached ones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub output: u64,
    #[serde(default)]
    pub cache_read: u64,
    #[serde(default)]
    pub cache_write: u64,
}

impl Tokens {
    /// The tokens as OT counts them, `None` when there are none.
    #[must_use]
    pub fn usage(&self) -> Option<TokenUsage> {
        (self.input > 0 || self.output > 0).then(|| TokenUsage {
            input: self
                .input
                .saturating_sub(self.cache_read)
                .saturating_sub(self.cache_write),
            output: self.output,
            cache_read: self.cache_read,
            cache_creation: self.cache_write,
        })
    }
}

/// What a tool said: Hermes' tools answer a JSON object, with the part worth reading in one field.
#[must_use]
pub fn tool_output(output: &str) -> String {
    let Ok(Value::Object(fields)) = serde_json::from_str::<Value>(output) else {
        return output.to_owned();
    };
    ["error", "output", "content", "result"]
        .iter()
        .filter_map(|key| fields.get(*key)?.as_str())
        .find(|text| !text.is_empty())
        .unwrap_or(output)
        .to_owned()
}
