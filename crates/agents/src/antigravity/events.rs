//! A typed model of `agy -p … --output-format stream-json` stdout (agy 1.5.21).
//!
//! One JSON object per line, each `{"event": "<name>", "<name>": {…}}`: a discriminator plus a
//! payload under the same key (`init` also repeats `conversation_id` at the top level). The
//! official stream is one `init`, then `step_update`s, then exactly one `result`.
//!
//! There are no message or tool events. A `step_update` is one *step* of the conversation, tagged
//! by `step_type`: the echoed prompt (`user_input`), a model call (`agent_response`, whose
//! `text_delta`s are deltas, not cumulative), a tool call (`tool`, `ACTIVE` then `DONE` or `ERROR`)
//! and a few bookkeeping steps. A step's `step_index` is the identity of its `ACTIVE`/`DONE` pair.
//!
//! Fields the loop or the UI uses are typed; the rest are left out (serde ignores them). Every
//! tagged enum, and every enum-valued field, is wrapped in [`Open`], so an event, step type or
//! state the model does not know is kept as raw JSON.

use ot_api::domain::TokenUsage;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Open;
use crate::claude::events::Tagged;

impl Tagged for Event {
    const FIELD: &'static str = "event";
    const TAGS: &'static [&'static str] = &["init", "step_update", "result"];
}

impl Tagged for Step {
    const FIELD: &'static str = "step_type";
    const TAGS: &'static [&'static str] = &[
        "user_input",
        "agent_response",
        "tool",
        "system_message",
        "error_message",
        "subagent",
    ];
}

/// One stdout line.
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    Event(Box<Open<Event>>),
    /// Not a JSON object: a warning, a log line or the OAuth prompt printed into stdout.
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

/// A top-level event, tagged by `event`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// The first event: the conversation the CLI assigned, which a later turn resumes by.
    Init {
        conversation_id: String,
        #[serde(default)]
        init: InitInfo,
    },
    StepUpdate {
        step_update: Open<Step>,
    },
    /// The last event: the turn's outcome, its complete answer and its usage.
    Result {
        result: ResultInfo,
    },
}

impl Event {
    /// The step of this event when the model does not know it, as raw JSON.
    #[must_use]
    pub fn unknown_step(&self) -> Option<&Value> {
        match self {
            Self::StepUpdate {
                step_update: Open::Unknown(raw),
            } => Some(raw),
            _ => None,
        }
    }
}

/// `init.init`. 1.5.21 reports no model (1.1 did).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct InitInfo {
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    /// The agent's tool names.
    #[serde(default)]
    pub tools: Vec<String>,
    /// `request-review`, or `always-proceed` under `--dangerously-skip-permissions`.
    #[serde(default)]
    pub permission_mode: Option<String>,
}

/// How far a step got.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum State {
    Active,
    Done,
    Error,
}

impl State {
    /// `DONE` or `ERROR`: the step is over.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Error)
    }
}

/// A step, tagged by `step_type`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "step_type", rename_all = "snake_case")]
pub enum Step {
    /// The echo of our own prompt: no text.
    UserInput(Bookkeeping),
    /// One model call. Its `text_delta`s are the answer so far; the terminal step carries the
    /// call's `usage` (and often a last `"\n"` delta).
    AgentResponse(AgentResponse),
    Tool(ToolStep),
    /// Injected by the CLI (on a resumed conversation: the history marker).
    SystemMessage(Bookkeeping),
    /// A transient problem the CLI recovered from, or the start of a failure; the turn's end is
    /// the `result`.
    ErrorMessage(ErrorMessage),
    /// `invoke_subagent` (1.6.1): the subagents it started. Each runs on its own once the step
    /// is `DONE` (within seconds), and the `DONE` step names its conversation; the `ACTIVE` one
    /// may not ([`super::children`]).
    Subagent(SubagentStep),
}

/// A `subagent` step.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubagentStep {
    #[serde(default)]
    pub conversation_id: String,
    pub step_index: u64,
    pub state: Open<State>,
    #[serde(default)]
    pub tool_name: Option<String>,
    #[serde(default)]
    pub subagent_info: SubagentInfo,
    #[serde(default)]
    pub duration_seconds: Option<f64>,
}

/// `subagent_info`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SubagentInfo {
    #[serde(default)]
    pub subagents: Vec<SubagentEntry>,
}

/// One subagent a `subagent` step started.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SubagentEntry {
    #[serde(default)]
    pub type_name: Option<String>,
    /// The name the parent gave it ("Subagent A").
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub initial_prompt: Option<String>,
    /// Its own conversation, once it has one.
    #[serde(default)]
    pub conversation_id: Option<String>,
    #[serde(default)]
    pub log_uri: Option<String>,
}

impl Step {
    /// The step's index.
    #[must_use]
    pub const fn index(&self) -> u64 {
        match self {
            Self::UserInput(s) | Self::SystemMessage(s) => s.step_index,
            Self::AgentResponse(s) => s.step_index,
            Self::Tool(s) => s.step_index,
            Self::ErrorMessage(s) => s.step_index,
            Self::Subagent(s) => s.step_index,
        }
    }
}

/// A step with nothing the model reads.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bookkeeping {
    #[serde(default)]
    pub conversation_id: String,
    pub step_index: u64,
    pub state: Open<State>,
    #[serde(default)]
    pub duration_seconds: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentResponse {
    #[serde(default)]
    pub conversation_id: String,
    pub step_index: u64,
    pub state: Open<State>,
    /// New text since the last event of this step.
    #[serde(default)]
    pub text_delta: Option<String>,
    #[serde(default)]
    pub duration_seconds: Option<f64>,
    /// This model call's tokens, on the terminal step.
    #[serde(default)]
    pub usage: Option<Usage>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolStep {
    #[serde(default)]
    pub conversation_id: String,
    pub step_index: u64,
    pub state: Open<State>,
    #[serde(default)]
    pub tool_name: Option<String>,
    #[serde(default)]
    pub tool_info: Option<ToolInfo>,
    #[serde(default)]
    pub duration_seconds: Option<f64>,
}

/// `tool_info`: the tool's name again, its arguments one level down, and, on a terminal step, its
/// output or its error.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolInfo {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub parameters: Value,
    /// Usually a string: a shell transcript, or `3 lines, 87 bytes` for a read (the contents go
    /// to the model, not the stream). Missing on some `DONE` steps (a write, a refused call).
    #[serde(default)]
    pub output: Option<Value>,
    #[serde(default)]
    pub error: Option<ToolError>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolError {
    /// `TOOL_ERROR`.
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ErrorMessage {
    #[serde(default)]
    pub conversation_id: String,
    pub step_index: u64,
    pub state: Open<State>,
    #[serde(default)]
    pub duration_seconds: Option<f64>,
    /// The text, when the CLI gives one (1.5.21's carried none in the runs recorded).
    #[serde(default, alias = "text", alias = "error")]
    pub message: Option<Value>,
}

/// `result.status`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Status {
    Success,
    Error,
}

/// `result.result`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ResultInfo {
    /// Empty when the run never started a conversation (a rejected model).
    #[serde(default)]
    pub conversation_id: String,
    pub status: Open<Status>,
    /// The complete answer text: the `text_delta`s joined.
    #[serde(default)]
    pub response: String,
    #[serde(default)]
    pub error: Option<String>,
    /// `error`, `interrupted`, …
    #[serde(default)]
    pub finished_reason: Option<String>,
    #[serde(default)]
    pub duration_seconds: Option<f64>,
    /// The conversation's turn count so far, not this turn's model calls.
    #[serde(default)]
    pub num_turns: Option<u32>,
    /// The turn's tokens, summed over its model calls.
    #[serde(default)]
    pub usage: Option<Usage>,
    /// What headless mode refused: `[{action: "write_file", display_name: "Edit"}]`. A refusal
    /// still ends `SUCCESS`, often with no answer.
    #[serde(default)]
    pub denied_actions: Vec<DeniedAction>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeniedAction {
    pub action: String,
    #[serde(default)]
    pub display_name: Option<String>,
}

/// Token counts. `input_tokens` leaves out the cache reads (the next call's prompt is
/// `input_tokens + cache_read_tokens`), `output_tokens` includes the thinking ones, and
/// `total_tokens` is `input + output`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub thinking_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
}

impl From<&Usage> for TokenUsage {
    fn from(usage: &Usage) -> Self {
        Self {
            input: usage.input_tokens,
            output: usage.output_tokens,
            cache_read: usage.cache_read_tokens,
            cache_creation: 0,
        }
    }
}
