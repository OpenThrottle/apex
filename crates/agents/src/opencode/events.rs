//! A typed model of `opencode run --format json` stdout (opencode 1.19.6).
//!
//! One JSON object per line, tagged by `type`; each carries the session id (`sessionID`, minted by
//! the CLI as `ses_…`) and, except `error`, a `part`. There is no terminal event: the last
//! `step_finish` whose reason is not `tool-calls` ends the run. Fields the loop or the UI uses are
//! typed, the rest are left out (serde ignores them). The top-level enum is wrapped in [`Open`].
//!
//! | `type` | `part` holds |
//! | --- | --- |
//! | `step_start` | the start of one model call |
//! | `text` | `id` and the part's whole `text` (a snapshot, not a delta) |
//! | `tool_use` | `tool`, `callID` (OpenCode 2: `id`) and `state` (`status`: `pending`, `running`, `completed`, `error`; `input`, `output`, `error`) |
//! | `step_finish` | `reason` (`tool-calls` or `stop`), the call's `tokens` and `cost` |
//! | `error` | (no part) `error.name` and `error.data.message` |

use ot_api::domain::TokenUsage;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Open;
use crate::claude::events::Tagged;

impl Tagged for Event {
    const FIELD: &'static str = "type";
    const TAGS: &'static [&'static str] = &[
        "step_start",
        "text",
        "tool_use",
        "step_finish",
        "background_wait",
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
    StepStart(Envelope<Value>),
    Text(Envelope<TextPart>),
    ToolUse(Envelope<ToolPart>),
    StepFinish(Envelope<StepFinish>),
    /// The run waits on background jobs, its own subagents among them (2.4.1): sent after a
    /// `step_finish` of `stop`, so that `stop` did not end the run.
    BackgroundWait(BackgroundWait),
    Error(ErrorEvent),
}

/// `background_wait`: the jobs still running.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BackgroundWait {
    #[serde(default, rename = "sessionID")]
    pub session_id: Option<String>,
    #[serde(default)]
    pub jobs: Vec<BackgroundJob>,
}

/// One job of a [`BackgroundWait`]: a subagent's is its session (`kind: "subagent"`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundJob {
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub title: Option<String>,
}

impl Event {
    /// The session id the event carries.
    #[must_use]
    pub fn session_id(&self) -> Option<&str> {
        match self {
            Self::StepStart(e) => e.session_id.as_deref(),
            Self::Text(e) => e.session_id.as_deref(),
            Self::ToolUse(e) => e.session_id.as_deref(),
            Self::StepFinish(e) => e.session_id.as_deref(),
            Self::BackgroundWait(e) => e.session_id.as_deref(),
            Self::Error(e) => e.session_id.as_deref(),
        }
    }
}

/// The fields every event but `error` shares.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Envelope<P> {
    #[serde(default, rename = "sessionID")]
    pub session_id: Option<String>,
    pub part: P,
}

/// `text`: the whole text of one part so far.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextPart {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub text: String,
}

/// `tool_use`: one state of one tool call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolPart {
    pub tool: String,
    /// The call's id in OpenCode 1 (`callID`); OpenCode 2 has none and names the call in `id`.
    #[serde(rename = "callID", default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    /// The part's id in OpenCode 1 (`prt_…`), the call's id in OpenCode 2 (`call_…`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub state: ToolState,
}

impl ToolPart {
    /// What names this call across its states: `callID`, else `id`.
    #[must_use]
    pub fn call(&self) -> String {
        self.call_id
            .clone()
            .or_else(|| self.id.clone())
            .unwrap_or_default()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolState {
    pub status: String,
    #[serde(default)]
    pub input: Value,
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default)]
    pub error: Option<Value>,
    /// The tool's own details: a `subagent` call's `metadata.sessionID` is its child's session.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub metadata: Value,
}

impl ToolState {
    /// The child session of a `subagent` call, as its metadata names it.
    #[must_use]
    pub fn subagent_session(&self) -> Option<&str> {
        ["/metadata/sessionID", "/sessionID"]
            .iter()
            .find_map(|at| self.metadata.pointer(at))
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
    }
}

/// `step_finish`: one model call ended.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StepFinish {
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub tokens: Option<Tokens>,
    #[serde(default)]
    pub cost: Option<f64>,
}

/// One call's tokens. `input` excludes the cache.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub output: u64,
    #[serde(default)]
    pub reasoning: u64,
    #[serde(default)]
    pub cache: Cache,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cache {
    #[serde(default)]
    pub read: u64,
    #[serde(default)]
    pub write: u64,
}

impl From<&Tokens> for TokenUsage {
    fn from(tokens: &Tokens) -> Self {
        Self {
            input: tokens.input,
            output: tokens.output.saturating_add(tokens.reasoning),
            cache_read: tokens.cache.read,
            cache_creation: tokens.cache.write,
        }
    }
}

/// `error`: the run failed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ErrorEvent {
    #[serde(default, rename = "sessionID")]
    pub session_id: Option<String>,
    #[serde(default)]
    pub error: Value,
}

impl ErrorEvent {
    /// The error's text: `error.data.message`, else `error.message`, else `error.name`.
    #[must_use]
    pub fn message(&self) -> String {
        ["/data/message", "/message", "/name"]
            .iter()
            .find_map(|at| self.error.pointer(at).and_then(Value::as_str))
            .filter(|text| !text.trim().is_empty())
            .unwrap_or("opencode reported an error")
            .to_owned()
    }
}
