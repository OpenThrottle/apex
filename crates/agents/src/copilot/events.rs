//! A typed model of `copilot -p --output-format json` stdout (copilot 1.0.118).
//!
//! One JSON object per line, tagged by `type`, with the payload in `data` (the terminal `result`
//! carries its fields at the top level). Fields the loop or the UI uses are typed, the rest are
//! left out (serde ignores them). The top-level enum is wrapped in [`Open`]; a type the CLI is known
//! to send that OT has no use for (MCP status, model-call bookkeeping, the echoed prompt) is
//! [`Line::Status`], so a genuinely new type still shows up as unknown.
//!
//! | `type` | holds |
//! | --- | --- |
//! | `session.start` / `session.resume` | a new or resumed session (`sessionId` on start) |
//! | `session.auto_mode_resolved` | the model `auto` picked (`chosenModel`) |
//! | `assistant.turn_start` / `assistant.turn_end` | one model call |
//! | `assistant.message_delta` | a piece of text (`deltaContent`) |
//! | `assistant.message` | a whole message (`content`, `phase`, `toolRequests`) |
//! | `assistant.reasoning` | the whole reasoning summary (`content`) |
//! | `tool.execution_start` | `toolCallId`, `toolName`, `arguments` |
//! | `tool.shell_output` | `toolCallId`, `text`: only what is new |
//! | `tool.execution_complete` | `success`, `result.content`, `error.message` and `error.code` (`denied`) |
//! | `session.error` | `errorType` and `message` (an unknown model, a quota) |
//! | `abort` | the run was cancelled (`reason`) |
//! | `result` | the end: `sessionId`, `exitCode`, `usage.premiumRequests` (session-wide) |
//!
//! Tokens are not in the stream: they are `session.usage_record` lines in the session's own
//! `events.jsonl` ([`UsageRecord`]).

use ot_api::domain::TokenUsage;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Open;
use crate::claude::events::Tagged;

impl Tagged for Event {
    const FIELD: &'static str = "type";
    const TAGS: &'static [&'static str] = &[
        "session.start",
        "session.resume",
        "session.auto_mode_resolved",
        "assistant.turn_start",
        "assistant.turn_end",
        "assistant.message_delta",
        "assistant.message",
        "assistant.reasoning",
        "tool.execution_start",
        "tool.execution_complete",
        "tool.shell_output",
        "session.error",
        "abort",
        "result",
        "subagent.started",
        "subagent.completed",
        "subagent.failed",
    ];
}

/// Types the CLI sends that carry nothing OT uses: progress pings, model-call bookkeeping, host
/// configuration (MCP servers, skills, tool lists), the echoed prompt and streamed tool-call input
/// (the whole input arrives with `tool.execution_start`).
pub const STATUS_TYPES: &[&str] = &[
    "agent.interrupted",
    "assistant.idle",
    "prompt_cache_break",
    "assistant.message_start",
    "assistant.reasoning_delta",
    "assistant.tool_call_delta",
    "commands.changed",
    "instruction.update",
    "model.call_final_result",
    "model.call_finished",
    "model.call_start",
    "prompt_cache_prefix_change",
    "session.background_tasks_changed",
    "session.custom_agents_updated",
    "session.indexed_search",
    "session.info",
    "session.mcp_server_status_changed",
    "session.mcp_server_tools_loaded",
    "session.mcp_servers_loaded",
    "session.model_change",
    "session.skills_loaded",
    "session.tools_updated",
    "session.usage_checkpoint",
    "model.call_failure",
    "subagent.configured",
    "subagent.selected",
    "user.message",
];

/// One stdout line.
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    Event(Box<Open<Event>>),
    /// A known type OT has no use for ([`STATUS_TYPES`]), by its tag.
    Status(String),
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
    let Ok(raw) = serde_json::from_str::<Value>(trimmed) else {
        return Some(Line::Noise(trimmed.to_owned()));
    };
    if let Some(tag) = raw.get("type").and_then(Value::as_str)
        && STATUS_TYPES.contains(&tag)
    {
        return Some(Line::Status(tag.to_owned()));
    }
    Some(match serde_json::from_value::<Open<Event>>(raw) {
        Ok(event) => Line::Event(Box::new(event)),
        Err(_) => Line::Noise(trimmed.to_owned()),
    })
}

/// A top-level event, tagged by `type`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Event {
    #[serde(rename = "session.start")]
    SessionStart(Data<SessionStart>),
    #[serde(rename = "session.resume")]
    SessionResume(Data<Value>),
    #[serde(rename = "session.auto_mode_resolved")]
    AutoModeResolved(Data<AutoMode>),
    #[serde(rename = "assistant.turn_start")]
    TurnStart(Data<Value>),
    #[serde(rename = "assistant.turn_end")]
    TurnEnd(Data<Value>),
    #[serde(rename = "assistant.message_delta")]
    MessageDelta(Data<Delta>),
    #[serde(rename = "assistant.message")]
    Message(Data<Message>),
    #[serde(rename = "assistant.reasoning")]
    Reasoning(Data<Reasoning>),
    #[serde(rename = "tool.execution_start")]
    ToolStart(Data<ToolStart>),
    /// The next piece of a running shell command's output.
    #[serde(rename = "tool.shell_output")]
    ShellOutput(Data<ShellOutput>),
    #[serde(rename = "tool.execution_complete")]
    ToolComplete(Data<ToolComplete>),
    #[serde(rename = "session.error")]
    SessionError(Data<SessionError>),
    #[serde(rename = "abort")]
    Abort(Data<Value>),
    #[serde(rename = "result")]
    Result(RunResult),
    /// A subagent the agent started (OT plan 95d8cd91). Its `agentId` is a top-level key, as on
    /// every event the subagent itself causes.
    #[serde(rename = "subagent.started")]
    SubagentStarted(Data<SubagentStart>),
    #[serde(rename = "subagent.completed")]
    SubagentCompleted(Data<SubagentDone>),
    #[serde(rename = "subagent.failed")]
    SubagentFailed(Data<SubagentFailure>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentFailure {
    pub tool_call_id: String,
    #[serde(default)]
    pub error: Option<String>,
}

/// `subagent.started`. Left out: the model, the execution mode and the interaction id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentStart {
    /// The `task` call that started it.
    pub tool_call_id: String,
    #[serde(default)]
    pub agent_display_name: Option<String>,
    #[serde(default)]
    pub agent_description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentDone {
    pub tool_call_id: String,
}

/// `tool.shell_output`. Left out: the sequence number and which stream it was.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellOutput {
    pub tool_call_id: String,
    pub text: String,
}

/// The `data` every event but `result` carries.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Data<T> {
    pub data: T,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStart {
    pub session_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoMode {
    #[serde(default)]
    pub chosen_model: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Delta {
    #[serde(default)]
    pub delta_content: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub model: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reasoning {
    #[serde(default)]
    pub content: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolStart {
    pub tool_call_id: String,
    pub tool_name: String,
    /// An object for a function tool, a string for a free-form one (`apply_patch`).
    #[serde(default)]
    pub arguments: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolComplete {
    pub tool_call_id: String,
    #[serde(default)]
    pub success: bool,
    #[serde(default)]
    pub result: Option<ToolOutput>,
    #[serde(default)]
    pub error: Option<ToolError>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutput {
    #[serde(default)]
    pub content: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolError {
    #[serde(default)]
    pub message: String,
    /// `denied` when no rule approved the request; `failure` otherwise.
    #[serde(default)]
    pub code: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionError {
    #[serde(default)]
    pub error_type: Option<String>,
    #[serde(default)]
    pub message: String,
}

/// `result`: the run ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunResult {
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub exit_code: Option<i64>,
}

/// One model call's `session.usage_record` in the session's `events.jsonl`. Only the token counts
/// are read; the record also holds request ids and AI-credit prices.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageRecord {
    /// Every prompt token, the cache's included.
    #[serde(default)]
    pub input_tokens: u64,
    /// Every generated token, reasoning included.
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
    /// The model's prompt limit.
    #[serde(default)]
    pub max_prompt_tokens: Option<u64>,
}

impl From<&UsageRecord> for TokenUsage {
    fn from(record: &UsageRecord) -> Self {
        Self {
            input: record
                .input_tokens
                .saturating_sub(record.cache_read_tokens)
                .saturating_sub(record.cache_write_tokens),
            output: record.output_tokens,
            cache_read: record.cache_read_tokens,
            cache_creation: record.cache_write_tokens,
        }
    }
}

/// What a session's `events.jsonl` says of subagent `agent`: the `task` call of its
/// `subagent.started` (its `agentId` a top-level key, as in the `-p` stream), and its
/// `subagent.completed` or `.failed` once it has ended. Copilot writes the start before the
/// subagent's first step and the end before the call returns (measured on 1.0.129, plan
/// 01a29b70), so a run over ACP, whose stream tags each step but never names the call, reads
/// the link from here while it runs.
#[must_use]
pub fn subagent_record(events_jsonl: &str, agent: &str) -> Option<crate::acp::SubagentRecord> {
    let mut record: Option<crate::acp::SubagentRecord> = None;
    for line in events_jsonl.lines() {
        if !line.contains(agent) {
            continue;
        }
        let Ok(raw) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if raw.get("agentId").and_then(Value::as_str) != Some(agent) {
            continue;
        }
        let text = |key: &str| {
            raw.pointer(&format!("/data/{key}"))
                .and_then(Value::as_str)
                .filter(|t| !t.trim().is_empty())
                .map(str::to_owned)
        };
        match raw.get("type").and_then(Value::as_str) {
            Some("subagent.started") => {
                if let Some(call_id) = text("toolCallId") {
                    record = Some(crate::acp::SubagentRecord {
                        call_id,
                        title: text("agentDescription").or_else(|| text("agentDisplayName")),
                        ended: None,
                    });
                }
            }
            Some("subagent.completed") => {
                if let Some(record) = &mut record {
                    record.ended = Some(crate::SubagentOutcome::Completed);
                }
            }
            Some("subagent.failed") => {
                if let Some(record) = &mut record {
                    record.ended = Some(crate::SubagentOutcome::Failed {
                        message: text("error"),
                    });
                }
            }
            _ => {}
        }
    }
    record
}

/// The usage records of the last run in a session's `events.jsonl`: every `session.usage_record`
/// after its last `session.start` or `session.resume`.
#[must_use]
pub fn last_run_usage(events_jsonl: &str) -> Vec<UsageRecord> {
    let mut records = Vec::new();
    for line in events_jsonl.lines() {
        let Ok(raw) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match raw.get("type").and_then(Value::as_str) {
            Some("session.start" | "session.resume") => records.clear(),
            Some("session.usage_record") => {
                if let Some(record) = raw
                    .pointer("/data/usage")
                    .and_then(|u| UsageRecord::deserialize(u).ok())
                {
                    records.push(record);
                }
            }
            _ => {}
        }
    }
    records
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subagent_record_links_its_call_and_says_how_it_ended() {
        let log = [
            r#"{"type":"subagent.started","data":{"toolCallId":"call_a","agentDisplayName":"a-agent","agentDescription":"Do A"},"agentId":"a"}"#,
            r#"{"type":"subagent.started","data":{"toolCallId":"call_b","agentDisplayName":"b-agent"},"agentId":"b"}"#,
            r#"{"type":"tool.execution_start","data":{"toolCallId":"call_x"},"agentId":"a"}"#,
            r#"{"type":"subagent.failed","data":{"toolCallId":"call_b","error":"no model"},"agentId":"b"}"#,
        ]
        .join("\n");
        let a = subagent_record(&log, "a");
        assert_eq!(
            a,
            Some(crate::acp::SubagentRecord {
                call_id: "call_a".to_owned(),
                title: Some("Do A".to_owned()),
                ended: None,
            })
        );
        let b = subagent_record(&log, "b");
        assert_eq!(b.as_ref().and_then(|b| b.title.as_deref()), Some("b-agent"));
        assert_eq!(
            b.and_then(|b| b.ended),
            Some(crate::SubagentOutcome::Failed {
                message: Some("no model".to_owned())
            })
        );
        assert_eq!(subagent_record(&log, "c"), None);
    }
}
