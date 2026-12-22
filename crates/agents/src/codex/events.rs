//! A typed model of `codex exec --json` stdout (codex-cli 0.172).
//!
//! One JSON object per line, tagged by a dotted `type` (`thread.started`, `item.completed`, …).
//! Unlike Claude's stream there is no envelope and no partial text: every item arrives whole, an
//! `item.started` opens a tool and an `item.completed` finishes it. Fields the loop or the UI uses
//! are typed; the rest are left out (serde ignores them). Every tagged enum is wrapped in
//! [`Open`], so an event or item kind the model does not know is kept as raw JSON.

use std::collections::BTreeMap;

use ot_api::domain::TokenUsage;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Open;
use crate::claude::events::Tagged;

impl Tagged for ThreadEvent {
    const FIELD: &'static str = "type";
    const TAGS: &'static [&'static str] = &[
        "thread.started",
        "turn.started",
        "turn.completed",
        "turn.failed",
        "item.started",
        "item.updated",
        "item.completed",
        "error",
    ];
}

impl Tagged for Item {
    const FIELD: &'static str = "type";
    const TAGS: &'static [&'static str] = &[
        "agent_message",
        "reasoning",
        "command_execution",
        "file_change",
        "mcp_tool_call",
        "web_search",
        "todo_list",
        "collab_tool_call",
        "error",
    ];
}

/// One stdout line.
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    Event(Box<Open<ThreadEvent>>),
    /// Not a JSON object: a warning or log line printed into stdout.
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
    Some(match serde_json::from_str::<Open<ThreadEvent>>(trimmed) {
        Ok(event) => Line::Event(Box::new(event)),
        Err(_) => Line::Noise(trimmed.to_owned()),
    })
}

/// A top-level event, tagged by `type`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ThreadEvent {
    /// The first event: the id the CLI assigned, which a later turn resumes by.
    #[serde(rename = "thread.started")]
    ThreadStarted { thread_id: String },
    #[serde(rename = "turn.started")]
    TurnStarted {},
    /// The turn ended well; `usage` is summed over its model calls.
    #[serde(rename = "turn.completed")]
    TurnCompleted { usage: Usage },
    #[serde(rename = "turn.failed")]
    TurnFailed { error: ErrorInfo },
    #[serde(rename = "item.started")]
    ItemStarted { item: Open<Item> },
    #[serde(rename = "item.updated")]
    ItemUpdated { item: Open<Item> },
    #[serde(rename = "item.completed")]
    ItemCompleted { item: Open<Item> },
    /// A stream error: terminal (`turn.failed` follows with the same text), except the
    /// "Reconnecting… n/m" notices of a retry.
    #[serde(rename = "error")]
    Error(ErrorInfo),
}

impl ThreadEvent {
    /// The items of this event the model does not know, as raw JSON.
    #[must_use]
    pub fn unknown_items(&self) -> Vec<&Value> {
        match self {
            Self::ItemStarted { item }
            | Self::ItemUpdated { item }
            | Self::ItemCompleted { item } => match item {
                Open::Unknown(raw) => vec![raw],
                Open::Known(_) => Vec::new(),
            },
            _ => Vec::new(),
        }
    }
}

/// An error's text, and whatever else the CLI attached to it (kept: a usage limit may carry more).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ErrorInfo {
    #[serde(default)]
    pub message: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// `turn.completed.usage`. OpenAI counts: `input_tokens` includes the cached ones, and
/// `output_tokens` includes the reasoning ones.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    #[serde(default)]
    pub cached_input_tokens: u64,
    #[serde(default)]
    pub cache_write_input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub reasoning_output_tokens: u64,
}

impl From<&Usage> for TokenUsage {
    /// Claude's split: `input` is what was not served from or written to the cache.
    fn from(usage: &Usage) -> Self {
        Self {
            input: usage
                .input_tokens
                .saturating_sub(usage.cached_input_tokens)
                .saturating_sub(usage.cache_write_input_tokens),
            output: usage.output_tokens,
            cache_read: usage.cached_input_tokens,
            cache_creation: usage.cache_write_input_tokens,
        }
    }
}

/// A thread item, tagged by `type`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Item {
    /// Assistant text, whole.
    AgentMessage(AgentMessage),
    /// Reasoning summary text (off unless the config asks for summaries).
    Reasoning(AgentMessage),
    CommandExecution(CommandExecution),
    FileChange(FileChange),
    McpToolCall(McpToolCall),
    WebSearch(WebSearch),
    TodoList(TodoList),
    /// A call of Codex's own subagent tools (`spawn_agent`, `wait`, …): see
    /// [`super::children`].
    CollabToolCall(CollabToolCall),
    /// A non-fatal warning (an unknown model's metadata, say), not the end of the run.
    Error(ItemError),
}

impl Item {
    /// The item's id (`item_3`).
    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Self::AgentMessage(i) | Self::Reasoning(i) => &i.id,
            Self::CommandExecution(i) => &i.id,
            Self::FileChange(i) => &i.id,
            Self::McpToolCall(i) => &i.id,
            Self::WebSearch(i) => &i.id,
            Self::TodoList(i) => &i.id,
            Self::CollabToolCall(i) => &i.id,
            Self::Error(i) => &i.id,
        }
    }
}

/// How far an item got.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    InProgress,
    Completed,
    Failed,
    /// Not run: the approval policy or sandbox refused it.
    Declined,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentMessage {
    pub id: String,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CommandExecution {
    pub id: String,
    pub command: String,
    #[serde(default)]
    pub aggregated_output: String,
    /// `null` until the command ends.
    #[serde(default)]
    pub exit_code: Option<i64>,
    pub status: Open<Status>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FileChange {
    pub id: String,
    #[serde(default)]
    pub changes: Vec<FileUpdate>,
    pub status: Open<Status>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FileUpdate {
    pub path: String,
    /// `add`, `update` or `delete`; kept as text, kinds get added.
    pub kind: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct McpToolCall {
    pub id: String,
    pub server: String,
    pub tool: String,
    #[serde(default)]
    pub arguments: Value,
    /// `{content: [...], structured_content}` once it ends well.
    #[serde(default)]
    pub result: Option<Value>,
    #[serde(default)]
    pub error: Option<Value>,
    pub status: Open<Status>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WebSearch {
    pub id: String,
    #[serde(default)]
    pub query: String,
}

/// `collab_tool_call` (0.177.3): `spawn_agent` names the threads it started in
/// `receiver_thread_ids`; its `prompt` is `null` there.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CollabToolCall {
    pub id: String,
    #[serde(default)]
    pub tool: String,
    #[serde(default)]
    pub receiver_thread_ids: Vec<String>,
    #[serde(default)]
    pub prompt: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TodoList {
    pub id: String,
    #[serde(default)]
    pub items: Vec<TodoItem>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TodoItem {
    pub text: String,
    #[serde(default)]
    pub completed: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ItemError {
    pub id: String,
    #[serde(default)]
    pub message: String,
}
