//! A typed model of Claude Code's `--output-format stream-json --verbose` stdout.
//!
//! Fields the loop or the UI uses are typed; the rest are left out (serde ignores them), and the
//! replay tests report which fields that is. Every enum is wrapped in [`Open`], so an event type,
//! content block, delta or status the model does not know is kept as raw JSON.

use std::collections::BTreeMap;

use ot_api::domain::TokenUsage;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Open;

/// A tagged enum of the model: which field carries the tag and which tags the model types.
///
/// [`Open`] cannot tell a tag the model does not know from a known tag whose payload does not fit
/// (a field of the wrong type, a missing one): both come back as `Unknown`. This trait lets the
/// decoder tell them apart, so a shape error is reported as one.
pub trait Tagged: DeserializeOwned {
    /// The JSON field holding the tag (`type` or `subtype`).
    const FIELD: &'static str;
    /// Every tag the model has a variant for.
    const TAGS: &'static [&'static str];
}

impl Tagged for StreamJson {
    const FIELD: &'static str = "type";
    const TAGS: &'static [&'static str] = &[
        "system",
        "assistant",
        "user",
        "stream_event",
        "result",
        "rate_limit_event",
        "control_request",
    ];
}

impl Tagged for ControlRequestBody {
    const FIELD: &'static str = "subtype";
    const TAGS: &'static [&'static str] = &["can_use_tool"];
}

impl Tagged for System {
    const FIELD: &'static str = "subtype";
    const TAGS: &'static [&'static str] = &[
        "init",
        "status",
        "thinking_tokens",
        "permission_denied",
        "task_summary",
        "post_turn_summary",
        "compact_boundary",
        "permission_check_status",
    ];
}

impl Tagged for ContentBlock {
    const FIELD: &'static str = "type";
    const TAGS: &'static [&'static str] = &["text", "thinking", "tool_use", "tool_result"];
}

impl Tagged for ApiStreamEvent {
    const FIELD: &'static str = "type";
    const TAGS: &'static [&'static str] = &[
        "message_start",
        "content_block_start",
        "content_block_delta",
        "content_block_stop",
        "message_delta",
        "message_stop",
    ];
}

impl Tagged for Delta {
    const FIELD: &'static str = "type";
    const TAGS: &'static [&'static str] = &[
        "text_delta",
        "input_json_delta",
        "thinking_delta",
        "signature_delta",
    ];
}

/// Why `raw` is `Unknown` for `T`: `Some((tag, error))` when the model knows its tag but its
/// shape does not fit (the strict parse failed), `None` when the tag itself is new.
#[must_use]
pub fn shape_error<T: Tagged>(raw: &Value) -> Option<(String, serde_json::Error)> {
    let tag = raw.get(T::FIELD)?.as_str()?;
    if !T::TAGS.contains(&tag) {
        return None;
    }
    // The strict parse again, for its error. Succeeding here would mean `Open` and `T` disagree.
    T::deserialize(raw)
        .err()
        .map(|error| (tag.to_owned(), error))
}

/// One stdout line.
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    Event(Box<Open<StreamJson>>),
    /// Not a JSON object: hook or plugin output printed into the stream.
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
    Some(match serde_json::from_str::<Open<StreamJson>>(trimmed) {
        Ok(event) => Line::Event(Box::new(event)),
        Err(_) => Line::Noise(trimmed.to_owned()),
    })
}

/// A top-level event, tagged by `type`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamJson {
    System(Open<System>),
    Assistant(MessageEvent),
    User(MessageEvent),
    StreamEvent(StreamEventEnvelope),
    Result(ResultEvent),
    RateLimitEvent(RateLimitEvent),
    /// The CLI asking the host something (the SDK control protocol, over the pipes).
    ControlRequest(ControlRequest),
    /// What the CLI is doing with a message that came with a `uuid`.
    CommandLifecycle(CommandLifecycle),
}

/// `type: command_lifecycle`: `state` is `queued`, `started`, `completed`, or how the message was
/// dropped.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CommandLifecycle {
    pub command_uuid: String,
    pub state: String,
    pub session_id: String,
}

/// `type: control_request`: the CLI waits for a `control_response` carrying `request_id`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ControlRequest {
    pub request_id: String,
    pub request: Open<ControlRequestBody>,
}

/// What a control request asks, tagged by `subtype`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "subtype", rename_all = "snake_case")]
pub enum ControlRequestBody {
    CanUseTool(CanUseTool),
}

/// May the CLI run this tool call? Left out: `display_name`, `permission_suggestions` (the host
/// offers no allow-always).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CanUseTool {
    pub tool_name: String,
    pub input: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_path: Option<String>,
}

/// `type: system`, tagged by `subtype`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "subtype", rename_all = "snake_case")]
pub enum System {
    Init(Init),
    Status(Status),
    ThinkingTokens(ThinkingTokens),
    PermissionDenied(PermissionDenied),
    /// Claude Code 2.1.332: a one-line progress note while a tool runs.
    TaskSummary(TaskSummary),
    /// Claude Code 2.1.332: a status line after a turn ends.
    PostTurnSummary(PostTurnSummary),
    /// Claude Code 2.1.332: `/compact` replaced the conversation so far with a summary. The summary
    /// follows as a synthetic `user` message.
    CompactBoundary(CompactBoundary),
    /// Claude Code 2.1.353, in auto mode: the classifier is judging a tool call (`checking`), then
    /// has judged it (`done`). Its verdict is not here: a denial is in the `result`'s
    /// `permission_denials` and the tool's error (OT plan 01a29438).
    PermissionCheckStatus(PermissionCheckStatus),
    /// Claude Code 2.1.3xx: a task began; a subagent the agent started is one with a `tool_use_id`
    /// (the `Agent` call that started it) and `task_type: local_agent` (OT plan 95d8cd91).
    TaskStarted(TaskStarted),
    /// A task's progress line and counters.
    TaskProgress(TaskProgress),
    /// A task's state changed (`patch`).
    TaskUpdated(TaskUpdated),
    /// A task ended.
    TaskNotification(TaskNotification),
    /// The set of background tasks changed.
    BackgroundTasksChanged(BackgroundTasksChanged),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PermissionCheckStatus {
    pub tool_use_id: String,
    /// `checking` or `done`.
    pub status: String,
    pub session_id: String,
}

/// `task_started`. Left out: `run_id`, `spawn_depth`, `is_backgrounded`, `accepts_messages`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaskStarted {
    pub task_id: String,
    /// The tool call that started the task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_type: Option<String>,
    /// `local_agent` for a subagent; a background command is another type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    pub session_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaskProgress {
    pub task_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
    pub session_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaskUpdated {
    pub task_id: String,
    pub session_id: String,
}

/// `task_notification`: how a task ended. `status` is `completed`, `failed`, `stopped` …
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaskNotification {
    pub task_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub session_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BackgroundTasksChanged {
    pub session_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompactBoundary {
    pub compact_metadata: CompactMetadata,
    pub session_id: String,
}

/// Left out: `cumulative_dropped_tokens`, `duration_ms`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompactMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_tokens: Option<u64>,
    /// `manual` for `/compact`, `auto` when the CLI compacted on its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaskSummary {
    /// `null` on some (the closing summary of a write).
    pub detail: Option<String>,
    pub session_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PostTurnSummary {
    pub status_category: Option<String>,
    pub status_detail: Option<String>,
    pub session_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Init {
    pub session_id: String,
    pub model: String,
    pub cwd: String,
    #[serde(rename = "permissionMode")]
    pub permission_mode: String,
    pub claude_code_version: String,
    #[serde(
        rename = "apiKeySource",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub api_key_source: Option<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// The `/` commands' names. Kept as sent: a recording redacts the list to a string.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub slash_commands: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Status {
    /// `requesting`, `compacting` …; `null` on the status that reports a compaction's result.
    pub status: Option<String>,
    /// `success` once a compaction finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact_result: Option<String>,
    pub session_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThinkingTokens {
    pub estimated_tokens: u64,
    pub estimated_tokens_delta: u64,
    pub session_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PermissionDenied {
    pub tool_name: String,
    pub tool_use_id: String,
    pub message: String,
    pub session_id: String,
}

/// `assistant` and `user`: one whole message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MessageEvent {
    pub message: Message,
    pub session_id: String,
    #[serde(default)]
    pub parent_tool_use_id: Option<String>,
    /// The subagent's own description, on a message a subagent wrote (`--forward-subagent-text`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_description: Option<String>,
    /// Set on an assistant message the CLI wrote itself to report a failure (`model_not_found`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// A `user` message the CLI wrote, not the person: the summary after a `compact_boundary`.
    #[serde(
        default,
        rename = "isSynthetic",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub is_synthetic: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub role: String,
    pub content: Content,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}

/// A message's content: blocks, or plain text.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Content {
    Blocks(Vec<Open<ContentBlock>>),
    Text(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    Thinking {
        thinking: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        /// A string, or blocks for rich results.
        content: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        is_error: Option<bool>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_creation_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_input_tokens: Option<u64>,
}

impl From<&Usage> for TokenUsage {
    fn from(usage: &Usage) -> Self {
        Self {
            input: usage.input_tokens,
            output: usage.output_tokens,
            cache_read: usage.cache_read_input_tokens.unwrap_or(0),
            cache_creation: usage.cache_creation_input_tokens.unwrap_or(0),
        }
    }
}

/// `stream_event`: a raw Messages API streaming event (with `--include-partial-messages`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StreamEventEnvelope {
    pub event: Open<ApiStreamEvent>,
    pub session_id: String,
    #[serde(default)]
    pub parent_tool_use_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ApiStreamEvent {
    MessageStart {
        message: Message,
    },
    ContentBlockStart {
        index: u32,
        content_block: Open<ContentBlock>,
    },
    ContentBlockDelta {
        index: u32,
        delta: Open<Delta>,
    },
    ContentBlockStop {
        index: u32,
    },
    MessageDelta {
        delta: MessageDeltaBody,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
    },
    MessageStop,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Delta {
    TextDelta { text: String },
    InputJsonDelta { partial_json: String },
    ThinkingDelta { thinking: String },
    SignatureDelta { signature: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MessageDeltaBody {
    #[serde(default)]
    pub stop_reason: Option<String>,
}

/// `result`: the run's terminal event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ResultEvent {
    /// `success` even for some failures; read `is_error`.
    pub subtype: String,
    pub is_error: bool,
    #[serde(default)]
    pub result: Option<String>,
    pub session_id: String,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub num_turns: Option<u32>,
    #[serde(default)]
    pub total_cost_usd: Option<f64>,
    /// 429 marks a usage limit, whatever `result` says.
    #[serde(default)]
    pub api_error_status: Option<u16>,
    #[serde(default)]
    pub stop_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// Per model: the run's usage and the model's context window.
    #[serde(
        rename = "modelUsage",
        default,
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub model_usage: BTreeMap<String, ModelUsage>,
}

/// One entry of a result's `modelUsage`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelUsage {
    #[serde(
        rename = "contextWindow",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub context_window: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RateLimitEvent {
    pub rate_limit_info: RateLimitInfo,
    pub session_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RateLimitInfo {
    pub status: Open<LimitStatus>,
    #[serde(rename = "resetsAt", default)]
    pub resets_at: Option<i64>,
    #[serde(rename = "rateLimitType", default)]
    pub rate_limit_type: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitStatus {
    Allowed,
    AllowedWarning,
    Rejected,
}

impl StreamJson {
    /// Every nested value this model kept as unknown: blocks, deltas, statuses.
    #[must_use]
    pub fn unknowns(&self) -> Vec<&Value> {
        let mut found = Vec::new();
        match self {
            Self::System(Open::Unknown(raw)) => found.push(raw),
            Self::System(Open::Known(_)) | Self::Result(_) | Self::CommandLifecycle(_) => {}
            Self::ControlRequest(request) => {
                if let Open::Unknown(raw) = &request.request {
                    found.push(raw);
                }
            }
            Self::Assistant(event) | Self::User(event) => {
                found.extend(unknown_blocks(&event.message.content))
            }
            Self::StreamEvent(envelope) => match &envelope.event {
                Open::Unknown(raw) => found.push(raw),
                Open::Known(ApiStreamEvent::MessageStart { message }) => {
                    found.extend(unknown_blocks(&message.content))
                }
                Open::Known(ApiStreamEvent::ContentBlockStart {
                    content_block: Open::Unknown(raw),
                    ..
                })
                | Open::Known(ApiStreamEvent::ContentBlockDelta {
                    delta: Open::Unknown(raw),
                    ..
                }) => found.push(raw),
                Open::Known(_) => {}
            },
            Self::RateLimitEvent(event) => {
                if let Open::Unknown(raw) = &event.rate_limit_info.status {
                    found.push(raw);
                }
            }
        }
        found
    }
}

fn unknown_blocks(content: &Content) -> Vec<&Value> {
    match content {
        Content::Blocks(blocks) => blocks
            .iter()
            .filter_map(|block| match block {
                Open::Unknown(raw) => Some(raw),
                Open::Known(_) => None,
            })
            .collect(),
        Content::Text(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Each `TAGS` entry must be a variant serde knows: a missing field is a shape error, never
    /// an "unknown variant".
    fn tags_are_variants<T: Tagged>() {
        for tag in T::TAGS {
            if let Err(error) = T::deserialize(&json!({ T::FIELD: tag })) {
                assert!(
                    !error.to_string().contains("unknown variant"),
                    "{tag} is not a variant: {error}"
                );
            }
        }
        let novel = T::deserialize(&json!({ T::FIELD: "never_heard_of_it" }));
        assert!(novel.is_err());
    }

    #[test]
    fn the_tag_lists_match_the_enums() {
        tags_are_variants::<StreamJson>();
        tags_are_variants::<System>();
        tags_are_variants::<ContentBlock>();
        tags_are_variants::<ApiStreamEvent>();
        tags_are_variants::<Delta>();
    }

    #[test]
    fn a_new_tag_is_not_a_shape_error() {
        assert!(shape_error::<Delta>(&json!({"type": "citations_delta"})).is_none());
        assert!(shape_error::<Delta>(&json!({"no": "tag"})).is_none());
    }

    #[test]
    fn a_known_tag_with_the_wrong_shape_is_one() {
        let (tag, error) = shape_error::<Delta>(&json!({"type": "text_delta", "text": 5}))
            .expect("known tag, bad payload");
        assert_eq!(tag, "text_delta");
        assert!(error.to_string().contains("string"), "{error}");
    }
}
