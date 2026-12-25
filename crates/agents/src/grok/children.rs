//! Grok's own subagents (plan 01a29b70), read from the sessions grok keeps for them.
//!
//! grok 1.0.116 runs a `spawn_subagent` call's child in a session of its own and streams the
//! child's thoughts, text, tool calls, usage and tool list into the parent's headless stream as
//! they come, with nothing saying whose they are. The parent waits on the call, so while one is
//! pending everything but its own updates is a child's: the decoder keeps that out of the run's
//! timeline and reads each child from where grok records it, under
//! `$GROK_HOME/sessions/<the folder, URL-encoded>/` (measured on 1.0.116):
//!
//! - `<parent>/subagents/<child>/meta.json`: `description`, `prompt` (the call's own
//!   `rawInput.prompt`, which links the two before the call returns), and `status`, `completed`
//!   once done.
//! - `<child>/updates.jsonl`, written as the child runs: ACP `session/update` notifications for
//!   the child's `sessionId` (`agent_thought_chunk`, `agent_message_chunk`, `tool_call`,
//!   `tool_call_update`) and `_x.ai/session/update` `turn_completed`.
//!
//! A foreground call names its child only when it completes (`rawOutput.subagent_id`).
//!
//! A `background: true` call completes at once, naming its child only in its result text, and the
//! child then streams inline between the parent's own events. The parent's `updates.jsonl` holds
//! only the parent's thoughts, messages and calls, so that is where they are told apart
//! ([`GrokSessions::said_between`]).

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::driver::{AgentEvent, SubagentOutcome};
use crate::subagents::{ChildLog, ChildSource};

/// One child grok recorded for the parent session ([`GrokSessions::children`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Meta {
    pub id: String,
    pub description: Option<String>,
    pub prompt: Option<String>,
    pub status: Option<String>,
}

/// The sessions under `$GROK_HOME/sessions` of one parent session.
#[derive(Clone, Debug)]
pub struct GrokSessions {
    sessions: PathBuf,
    parent: String,
    /// The parent's folder, once found.
    parent_dir: Option<PathBuf>,
}

/// Whether `id` can name a session folder: nothing that could leave `sessions`.
fn is_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

impl GrokSessions {
    /// The children of session `parent` under `grok_home` (`$GROK_HOME`, `~/.grok` by default).
    #[must_use]
    pub fn new(grok_home: &Path, parent: &str) -> Self {
        Self {
            sessions: grok_home.join("sessions"),
            parent: parent.to_owned(),
            parent_dir: None,
        }
    }

    /// The parent's folder: grok names the folder above it after the working directory, so it is
    /// found by the session's own id.
    fn parent_dir(&mut self) -> Option<PathBuf> {
        if let Some(dir) = &self.parent_dir {
            return Some(dir.clone());
        }
        if !is_id(&self.parent) {
            return None;
        }
        let found = std::fs::read_dir(&self.sessions)
            .ok()?
            .flatten()
            .map(|entry| entry.path().join(&self.parent))
            .find(|dir| dir.is_dir())?;
        self.parent_dir = Some(found.clone());
        Some(found)
    }

    fn meta(path: &Path) -> Option<Meta> {
        let meta: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
        let text = |key: &str| {
            meta.get(key)
                .and_then(Value::as_str)
                .filter(|t| !t.trim().is_empty())
                .map(str::to_owned)
        };
        Some(Meta {
            id: text("subagent_id").or_else(|| text("child_session_id"))?,
            description: text("description"),
            prompt: text("prompt"),
            status: text("status"),
        })
    }

    /// Every child grok has recorded for the parent so far.
    pub fn children(&mut self) -> Vec<Meta> {
        let Some(dir) = self.parent_dir() else {
            return Vec::new();
        };
        let mut metas: Vec<Meta> = std::fs::read_dir(dir.join("subagents"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| Self::meta(&entry.path().join("meta.json")))
            .collect();
        metas.sort_by(|a, b| a.id.cmp(&b.id));
        metas
    }

    /// Whether the parent's own record holds its tool call `call`.
    pub fn parents_call(&mut self, call: &str) -> bool {
        self.parent_dir()
            .and_then(|dir| std::fs::read_to_string(dir.join("updates.jsonl")).ok())
            .is_some_and(|text| {
                steps(&text, &self.parent, false)
                    .steps
                    .iter()
                    .any(|step| matches!(step, AgentEvent::ToolCall { id, .. } if id == call))
            })
    }

    /// Whether a recorded child made the tool call `call`.
    pub fn childs_call(&mut self, call: &str) -> bool {
        self.children().into_iter().any(|meta| {
            self.read(&meta.id).is_some_and(|log| {
                log.steps
                    .iter()
                    .any(|step| matches!(step, AgentEvent::ToolCall { id, .. } if id == call))
            })
        })
    }

    /// The parent's own thoughts and messages after its call `after`, up to its call `until`
    /// (`None`: the turn's end). `None` while its record does not hold them yet.
    pub fn said_between(&mut self, after: &str, until: Option<&str>) -> Option<Vec<AgentEvent>> {
        let text = std::fs::read_to_string(self.parent_dir()?.join("updates.jsonl")).ok()?;
        let steps = steps(&text, &self.parent, true).steps;
        let call_at = |call: &str| {
            steps
                .iter()
                .position(|s| matches!(s, AgentEvent::ToolCall { id, .. } if id == call))
        };
        let from = call_at(after)? + 1;
        let to = until.and_then(call_at);
        let said: Vec<AgentEvent> = steps[from..to.unwrap_or(steps.len()).max(from)]
            .iter()
            .filter(|s| matches!(s, AgentEvent::Thinking(_) | AgentEvent::Text(_)))
            .cloned()
            .collect();
        let whole = match until {
            Some(_) => to.is_some(),
            None => text
                .lines()
                .last()
                .is_some_and(|line| line.contains("\"turn_completed\"")),
        };
        (whole || said.iter().any(|s| matches!(s, AgentEvent::Text(_)))).then_some(said)
    }
}

impl ChildSource for GrokSessions {
    fn read(&mut self, id: &str) -> Option<ChildLog> {
        if !is_id(id) {
            return None;
        }
        let parent = self.parent_dir()?;
        let updates = parent.parent()?.join(id).join("updates.jsonl");
        let mut log = updates_log(&std::fs::read_to_string(updates).ok()?, id);
        if let Some(meta) = Self::meta(&parent.join("subagents").join(id).join("meta.json")) {
            log.title = meta.description;
            log.prompt = meta.prompt;
            log.ended = meta.status.as_deref().and_then(outcome_of);
        }
        Some(log)
    }
}

/// How a child whose `meta.json` says `status` ended; `None` while it runs.
#[must_use]
pub fn outcome_of(status: &str) -> Option<SubagentOutcome> {
    match status {
        "completed" | "succeeded" => Some(SubagentOutcome::Completed),
        "cancelled" | "canceled" | "killed" | "stopped" | "interrupted" => {
            Some(SubagentOutcome::Stopped)
        }
        "failed" | "error" | "errored" | "timed_out" => Some(SubagentOutcome::Failed {
            message: Some(format!("the subagent {}", status.replace('_', " "))),
        }),
        _ => None,
    }
}

fn content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|block| {
                block
                    .pointer("/content/text")
                    .or_else(|| block.get("text"))
                    .and_then(Value::as_str)
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some(block) => block
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        None => String::new(),
    }
}

/// Child `id`'s steps in its `updates.jsonl` (`text`). Streamed text and thinking are reported
/// whole, once the next step or the end of its turn closes them, so a step never changes.
#[must_use]
pub fn updates_log(text: &str, id: &str) -> ChildLog {
    steps(text, id, false)
}

/// [`updates_log`]; with `close`, what is still streaming at the end is a step too.
fn steps(text: &str, id: &str, close: bool) -> ChildLog {
    let mut log = ChildLog::default();
    let mut thought = String::new();
    let mut said = String::new();
    let flush = |steps: &mut Vec<AgentEvent>, thought: &mut String, said: &mut String| {
        let thinking = std::mem::take(thought);
        if !thinking.trim().is_empty() {
            steps.push(AgentEvent::Thinking(thinking.trim().to_owned()));
        }
        let text = std::mem::take(said);
        if !text.trim().is_empty() {
            steps.push(AgentEvent::Text(text.trim().to_owned()));
        }
    };
    for line in text.lines() {
        let Ok(raw) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let params = raw.get("params").unwrap_or(&Value::Null);
        if params.get("sessionId").and_then(Value::as_str) != Some(id) {
            continue;
        }
        let update = params.get("update").unwrap_or(&Value::Null);
        let kind = update.get("sessionUpdate").and_then(Value::as_str);
        match kind {
            Some("agent_thought_chunk") => {
                if !said.is_empty() {
                    flush(&mut log.steps, &mut thought, &mut said);
                }
                thought.push_str(&content_text(update.get("content")));
            }
            Some("agent_message_chunk") => {
                if !thought.is_empty() {
                    flush(&mut log.steps, &mut thought, &mut said);
                }
                said.push_str(&content_text(update.get("content")));
            }
            Some("tool_call") => {
                flush(&mut log.steps, &mut thought, &mut said);
                let name = update
                    .pointer("/_meta/x.ai~1tool/name")
                    .or_else(|| update.get("title"))
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                log.steps.push(AgentEvent::ToolCall {
                    id: update
                        .get("toolCallId")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    name: name.to_owned(),
                    input: update.get("rawInput").cloned().unwrap_or(Value::Null),
                });
            }
            Some("tool_call_update") => {
                let status = update.get("status").and_then(Value::as_str);
                if matches!(status, Some("completed" | "failed")) {
                    flush(&mut log.steps, &mut thought, &mut said);
                    log.steps.push(AgentEvent::ToolResult {
                        id: update
                            .get("toolCallId")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        output: content_text(update.get("content")),
                        is_error: status == Some("failed"),
                    });
                }
            }
            Some("turn_completed") => flush(&mut log.steps, &mut thought, &mut said),
            _ => {}
        }
    }
    if close {
        flush(&mut log.steps, &mut thought, &mut said);
    }
    log
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streamed_text_is_reported_whole_once_closed() {
        let updates = [
            r#"{"method":"session/update","params":{"sessionId":"kid","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"hmm"}}}}"#,
            r#"{"method":"session/update","params":{"sessionId":"kid","update":{"sessionUpdate":"tool_call","toolCallId":"c1","title":"run_terminal_command","rawInput":{"command":"echo a"},"_meta":{"x.ai/tool":{"name":"run_terminal_command"}}}}}"#,
            r#"{"method":"session/update","params":{"sessionId":"other","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"not mine"}}}}"#,
            r#"{"method":"session/update","params":{"sessionId":"kid","update":{"sessionUpdate":"tool_call_update","toolCallId":"c1","status":"completed","content":[{"type":"content","content":{"type":"text","text":"a\n"}}]}}}"#,
            r#"{"method":"session/update","params":{"sessionId":"kid","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"a"}}}}"#,
        ];
        let open = updates_log(&updates.join("\n"), "kid");
        assert_eq!(open.steps.len(), 3, "the text is still streaming: {open:?}");
        let done = format!(
            "{}\n{}",
            updates.join("\n"),
            r#"{"method":"_x.ai/session/update","params":{"sessionId":"kid","update":{"sessionUpdate":"turn_completed"}}}"#
        );
        let log = updates_log(&done, "kid");
        assert_eq!(
            log.steps.first(),
            Some(&AgentEvent::Thinking("hmm".to_owned()))
        );
        assert_eq!(log.steps.last(), Some(&AgentEvent::Text("a".to_owned())));
        assert!(!format!("{log:?}").contains("not mine"));
    }

    #[test]
    fn a_session_id_that_could_leave_the_sessions_folder_is_not_read() {
        let mut sessions = GrokSessions::new(Path::new("/nonexistent"), "../x");
        assert!(sessions.children().is_empty());
        assert_eq!(sessions.read("../../etc"), None);
    }
}
