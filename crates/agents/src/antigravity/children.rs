//! Antigravity's own subagents (plan 01a29b70), read from their transcripts.
//!
//! `agy -p --output-format stream-json` shows a subagent only as an `invoke_subagent` step
//! (`step_type: "subagent"`), which is `DONE` within seconds while the child runs on: its
//! `subagent_info.subagents[]` carry the `role`, the `initial_prompt` and, once `DONE`, the child's
//! `conversation_id`. The child writes its steps as it goes (measured on 1.6.1: 1 → 12 lines over
//! 50 s) to `~/.gemini/antigravity-cli/brain/<conversation>/.system_generated/logs/transcript.jsonl`
//! (the step's `log_uri`), one step a line:
//!
//! - `PLANNER_RESPONSE`: the model's `content` (text) and its `tool_calls[{name, args}]`, each
//!   argument a JSON-encoded string.
//! - `GENERIC` from the `MODEL`: a call's result, as text, with `exit_code` for a command. It
//!   names no call: it answers the oldest call still unanswered.
//! - `SYSTEM_MESSAGE`: the prompt, and the notices the CLI sends it (a background task done).
//!
//! The transcript records no end: the child hands its answer back with a `send_message` call
//! and goes idle, and a later message may wake it. So a child stays open, and the turn's end
//! ends it.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::driver::AgentEvent;
use crate::subagents::{ChildLog, ChildSource};

/// Reads children from `<brain>/<conversation>/.system_generated/logs/transcript.jsonl`.
#[derive(Debug)]
pub struct Transcripts {
    /// `~/.gemini/antigravity-cli/brain`.
    pub brain: PathBuf,
}

impl Transcripts {
    /// The transcripts under the Gemini home `gemini` (`~/.gemini`).
    #[must_use]
    pub fn new(gemini: &Path) -> Self {
        Self {
            brain: gemini.join("antigravity-cli").join("brain"),
        }
    }
}

impl ChildSource for Transcripts {
    fn read(&mut self, id: &str) -> Option<ChildLog> {
        // A conversation id names a folder: nothing that could leave the brain.
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return None;
        }
        let path = self
            .brain
            .join(id)
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl");
        Some(transcript_log(&std::fs::read_to_string(path).ok()?))
    }
}

/// A call's arguments as given: each value is JSON-encoded text (`"\"echo one\""`, `"10000"`).
fn decoded_args(args: Option<&Value>) -> Value {
    let Some(Value::Object(args)) = args else {
        return args.cloned().unwrap_or(Value::Null);
    };
    let decoded: Map<String, Value> = args
        .iter()
        .map(|(key, value)| {
            let value = match value {
                Value::String(text) => serde_json::from_str(text).unwrap_or(value.clone()),
                other => other.clone(),
            };
            (key.clone(), value)
        })
        .collect();
    Value::Object(decoded)
}

/// The steps of a transcript (`text`), whole lines only.
#[must_use]
pub fn transcript_log(text: &str) -> ChildLog {
    let mut log = ChildLog::default();
    let mut unanswered: VecDeque<String> = VecDeque::new();
    for line in text.lines() {
        let Ok(step) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let index = step
            .get("step_index")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        match step.get("type").and_then(Value::as_str) {
            Some("PLANNER_RESPONSE") => {
                if let Some(content) = step
                    .get("content")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                {
                    log.steps.push(AgentEvent::Text(content.to_owned()));
                }
                for (n, call) in step
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .enumerate()
                {
                    let id = format!("{index}.{n}");
                    unanswered.push_back(id.clone());
                    log.steps.push(AgentEvent::ToolCall {
                        id,
                        name: call
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown")
                            .to_owned(),
                        input: decoded_args(call.get("args")),
                    });
                }
            }
            Some("GENERIC") if step.get("source").and_then(Value::as_str) == Some("MODEL") => {
                let Some(id) = unanswered.pop_front() else {
                    continue;
                };
                let failed = step
                    .get("exit_code")
                    .and_then(Value::as_i64)
                    .is_some_and(|code| code != 0)
                    || matches!(
                        step.get("status").and_then(Value::as_str),
                        Some("ERROR" | "FAILED")
                    );
                log.steps.push(AgentEvent::ToolResult {
                    id,
                    output: step
                        .get("content")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    is_error: failed,
                });
            }
            _ => {}
        }
    }
    log
}

/// The prompt a child was given: its transcript's first `SYSTEM_MESSAGE`, which carries the
/// parent's message after `content=`.
#[must_use]
pub fn transcript_prompt(text: &str) -> Option<String> {
    let first = text.lines().find_map(|line| {
        let step = serde_json::from_str::<Value>(line).ok()?;
        (step.get("type").and_then(Value::as_str) == Some("SYSTEM_MESSAGE"))
            .then(|| step.get("content")?.as_str().map(str::to_owned))
            .flatten()
    })?;
    let body = first.split_once("content=")?.1;
    let body = body.split("</SYSTEM_MESSAGE>").next().unwrap_or(body);
    Some(body.trim().to_owned()).filter(|p| !p.is_empty())
}

/// agy's subagents over ACP (1.6.1, plan 01a29b70). Nothing is tagged: each call a child makes
/// has an id of `<its conversation>:call_…`, and the `invoke_subagent` call names no child, so
/// the call that started one is the one whose `rawInput.Prompt` is the prompt in the child's
/// transcript ([`transcript_prompt`]). The child's text is not on the stream, and nothing
/// records its end: the turn's end ends it.
#[derive(Debug)]
pub struct AcpChildren {
    pub transcripts: Transcripts,
}

impl AcpChildren {
    fn transcript(&self, agent: &str) -> Option<String> {
        if !is_conversation(agent) {
            return None;
        }
        let path = self
            .transcripts
            .brain
            .join(agent)
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl");
        std::fs::read_to_string(path).ok()
    }
}

/// Whether `id` is a conversation id (a UUID): what prefixes a child's call ids.
fn is_conversation(id: &str) -> bool {
    id.len() == 36 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

impl crate::acp::SubagentRecords for AcpChildren {
    fn meta_key(&self) -> &'static str {
        "antigravity"
    }

    fn record(&self, _session: &str, _agent: &str) -> Option<crate::acp::SubagentRecord> {
        None
    }

    fn agent_of(&self, value: &Value) -> Option<String> {
        let id = value.get("toolCallId")?.as_str()?;
        let (conversation, _) = id.split_once(':')?;
        is_conversation(conversation).then(|| conversation.to_owned())
    }

    fn started(&self, call: &Value, agent: &str) -> bool {
        let Some(asked) = call.pointer("/rawInput/Prompt").and_then(Value::as_str) else {
            return false;
        };
        self.transcript(agent)
            .and_then(|text| transcript_prompt(&text))
            .is_some_and(|prompt| prompt.trim() == asked.trim())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_result_answers_the_oldest_call_and_arguments_are_decoded() {
        let transcript = [
            r#"{"step_index":0,"source":"SYSTEM","type":"SYSTEM_MESSAGE","content":"the prompt"}"#,
            r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","tool_calls":[{"name":"run_command","args":{"CommandLine":"\"echo one\"","WaitMsBeforeAsync":"10000"}}]}"#,
            r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","exit_code":0,"content":"one"}"#,
            r#"{"step_index":3,"source":"MODEL","type":"PLANNER_RESPONSE","content":"done"}"#,
        ];
        let log = transcript_log(&transcript.join("\n"));
        assert_eq!(
            log.steps,
            [
                AgentEvent::ToolCall {
                    id: "1.0".to_owned(),
                    name: "run_command".to_owned(),
                    input: serde_json::json!({ "CommandLine": "echo one", "WaitMsBeforeAsync": 10000 }),
                },
                AgentEvent::ToolResult {
                    id: "1.0".to_owned(),
                    output: "one".to_owned(),
                    is_error: false,
                },
                AgentEvent::Text("done".to_owned()),
            ]
        );
        assert_eq!(log.ended, None);
    }

    #[test]
    fn a_conversation_id_that_could_leave_the_brain_is_not_read() {
        let mut transcripts = Transcripts::new(Path::new("/nonexistent"));
        assert_eq!(transcripts.read("../../etc"), None);
    }
}
