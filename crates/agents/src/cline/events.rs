//! A typed model of `cline --json` stdout (Cline 3.0.76).
//!
//! One JSON object per line, tagged by `type`. Fields the loop or the UI uses are typed, the rest
//! are left out (serde ignores them). The tagged enums are wrapped in [`Open`], so an event the
//! model does not know is kept as raw JSON.
//!
//! | `type` | Holds |
//! | --- | --- |
//! | `agent_event` | a step of the run, in `event` ([`Step`]) |
//! | `run_result` | the run is over: why, its text, tokens and cost |
//! | `run_abort_requested`, `run_aborted` | a SIGTERM arrived, and the run ended for it |
//! | `hook_event`, `team_event`, `team_restored`, `run_start`, `error`, `warning` | notices |
//!
//! No event carries the session's id.

use ot_api::domain::TokenUsage;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Open;
use crate::claude::events::Tagged;

impl Tagged for Event {
    const FIELD: &'static str = "type";
    const TAGS: &'static [&'static str] = &[
        "agent_event",
        "run_result",
        "run_start",
        "run_abort_requested",
        "run_aborted",
        "hook_event",
        "team_event",
        "team_restored",
        "error",
        "warning",
    ];
}

impl Tagged for Step {
    const FIELD: &'static str = "type";
    const TAGS: &'static [&'static str] = &[
        "iteration_start",
        "iteration_end",
        "content_start",
        "content_update",
        "content_end",
        "usage",
        "notice",
        "done",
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
    AgentEvent { event: Open<Step> },
    RunResult(RunResult),
    RunStart,
    RunAbortRequested,
    RunAborted,
    HookEvent,
    TeamEvent,
    TeamRestored,
    Error,
    Warning,
}

/// A step of the run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Step {
    /// A model call begins.
    IterationStart,
    IterationEnd,
    /// A streamed piece of text or reasoning, or a tool call.
    ContentStart(Content),
    /// A running tool's output so far.
    ContentUpdate(Content),
    /// A whole text or reasoning block, or a tool's result.
    ContentEnd(Content),
    /// The tokens of one model call.
    Usage(Usage),
    Notice,
    Done,
    Error {
        #[serde(default)]
        recoverable: bool,
        /// Cline's own judgement of the error: `context_window_exceeded` for a full context
        /// (3.0.77's classifier), `unknown` for the rest.
        #[serde(
            default,
            rename = "errorClass",
            skip_serializing_if = "Option::is_none"
        )]
        error_class: Option<String>,
    },
}

/// What a content step is about: `text`, `reasoning`, `tool` or `media`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Content {
    pub content_type: String,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub reasoning: Option<String>,
    #[serde(default)]
    pub tool_name: Option<String>,
    #[serde(default)]
    pub tool_call_id: Option<String>,
    #[serde(default)]
    pub input: Value,
    #[serde(default)]
    pub output: Value,
    #[serde(default)]
    pub error: Option<Value>,
}

/// The last word on a run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunResult {
    /// `completed`, `error`, `aborted`, `max_iterations` or `mistake_limit`.
    pub finish_reason: String,
    #[serde(default)]
    pub iterations: Option<u32>,
    #[serde(default)]
    pub usage: Usage,
    /// The final text, or the error's.
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub model: Option<Model>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Model {
    #[serde(default)]
    pub info: Option<ModelInfo>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    #[serde(default)]
    pub context_window: Option<u64>,
}

/// Tokens, and their cost in dollars. `input_tokens` includes the cached ones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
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
    /// 0 when Cline knows no price.
    #[serde(default)]
    pub total_cost: Option<f64>,
}

impl Usage {
    /// The tokens, `None` when there are none.
    #[must_use]
    pub fn tokens(&self) -> Option<TokenUsage> {
        (self.input_tokens > 0 || self.output_tokens > 0).then(|| TokenUsage {
            input: self
                .input_tokens
                .saturating_sub(self.cache_read_tokens)
                .saturating_sub(self.cache_write_tokens),
            output: self.output_tokens,
            cache_read: self.cache_read_tokens,
            cache_creation: self.cache_write_tokens,
        })
    }

    /// The cost, `None` when it is unknown.
    #[must_use]
    pub fn cost(&self) -> Option<f64> {
        self.total_cost.filter(|cost| *cost > 0.0)
    }
}

/// A tool's result as text, and whether it failed. Cline's own tools answer `{query, result,
/// success}`, or a list of those; an MCP tool `{content: [{type: "text", text}]}`.
#[must_use]
pub fn tool_output(content: &Content) -> (String, bool) {
    if let Some(error) = content.error.as_ref().filter(|e| !e.is_null()) {
        return (text_of(error), true);
    }
    let failed = |value: &Value| value["success"] == Value::Bool(false);
    let is_error = match &content.output {
        Value::Array(items) => !items.is_empty() && items.iter().all(failed),
        output => failed(output) || output["isError"] == Value::Bool(true),
    };
    (text_of(&content.output), is_error)
}

fn text_of(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Array(items) => items.iter().map(text_of).collect::<Vec<_>>().join("\n"),
        Value::Object(fields) => {
            // A failed tool's `result` is empty and its `error` says why.
            let field = ["error", "result", "content", "text", "message"]
                .iter()
                .filter_map(|key| fields.get(*key))
                .find(|value| !matches!(value, Value::Null) && *value != "");
            match field {
                Some(value) => text_of(value),
                None if fields.contains_key("result") => String::new(),
                None => value.to_string(),
            }
        }
        other => other.to_string(),
    }
}
