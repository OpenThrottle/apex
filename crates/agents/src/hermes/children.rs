//! Hermes's own subagents (plan 01a29b70's follow-up), read from the thread's `state.db`.
//!
//! Hermes 1.0.7's `delegate_task` runs each task as a session of its own, and the call is
//! synchronous: the stream has the `tool_use`, then silence for as long as the children run, then
//! one `tool_result` whose `results[].subagent_id` (`sa-0-…`) is not a session id. So the stream
//! never names a child; the thread's home does (measured with `qwen3.5` on Ollama, 2026-12-23):
//!
//! - `sessions`: a child is a row with `source = 'subagent'`, `parent_session_id`, `started_at`
//!   and, once done, `ended_at` and `end_reason` (`agent_close`). Every thread has a home of
//!   its own, so the children of this run are the `subagent` rows that started after it did.
//! - `messages`: `WHERE session_id = <child> ORDER BY id`, written while the child runs: `role`,
//!   `content`, `tool_calls` (OpenAI form, `function.name` and `function.arguments` as JSON
//!   text), `tool_call_id` and `reasoning`. The first `user` row is `CONTEXT:\n…\n\nTASK:\n<goal>`.
//!
//! The file is `$HERMES_HOME/state.db`, opened read-only ([`crate::sqlite`]).

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::events::tool_output;
use crate::driver::{AgentEvent, SubagentOutcome};
use crate::sqlite::{is_id, query};
use crate::subagents::{ChildLog, ChildSource};

/// Hermes's store of one thread.
#[derive(Clone, Debug)]
pub struct HermesSessions {
    db: PathBuf,
}

impl HermesSessions {
    /// The store in the Hermes home `home` (`$HERMES_HOME`).
    #[must_use]
    pub fn new(home: &Path) -> Self {
        Self {
            db: home.join("state.db"),
        }
    }

    /// The ids of the subagent sessions that started at or after `since` (epoch seconds), oldest
    /// first. Each is checked as an id.
    #[must_use]
    pub fn started_since(&self, since: f64) -> Vec<String> {
        let since = format!("{since:.3}");
        query(
            &self.db,
            "SELECT id FROM sessions WHERE source = 'subagent' \
             AND started_at >= CAST(? AS REAL) ORDER BY started_at, id",
            &[&since],
        )
        .into_iter()
        .flatten()
        .filter_map(|row| row.into_iter().next().flatten())
        .filter(|id| is_id(id))
        .collect()
    }
}

impl ChildSource for HermesSessions {
    fn read(&mut self, id: &str) -> Option<ChildLog> {
        if !is_id(id) {
            return None;
        }
        // The rows first, then the end: a child that reads as ended has all its rows.
        let rows = query(
            &self.db,
            "SELECT role, content, tool_calls, tool_call_id, reasoning \
             FROM messages WHERE session_id = ? ORDER BY id",
            &[id],
        )?;
        let session = query(
            &self.db,
            "SELECT source, CAST(ended_at AS TEXT), end_reason FROM sessions WHERE id = ?",
            &[id],
        )?;
        let session = session.first()?;
        if session.first()?.as_deref() != Some("subagent") {
            return None;
        }
        let mut log = messages_log(&rows);
        log.ended = session
            .get(1)
            .cloned()
            .flatten()
            .map(|_| outcome_of(session.get(2).and_then(Option::as_deref)));
        Some(log)
    }
}

/// How a child whose `end_reason` is `reason` ended.
#[must_use]
pub fn outcome_of(reason: Option<&str>) -> SubagentOutcome {
    let reason = reason.unwrap_or_default().to_lowercase();
    if ["interrupt", "cancel", "stop", "abort"]
        .iter()
        .any(|w| reason.contains(w))
    {
        SubagentOutcome::Stopped
    } else if ["error", "fail", "timeout", "timed_out"]
        .iter()
        .any(|w| reason.contains(w))
    {
        SubagentOutcome::Failed {
            message: Some(format!("the subagent ended: {}", reason.replace('_', " "))),
        }
    } else {
        SubagentOutcome::Completed
    }
}

/// A child's log from its `messages` rows (`role`, `content`, `tool_calls`, `tool_call_id`,
/// `reasoning`), in order.
#[must_use]
pub fn messages_log(rows: &[Vec<Option<String>>]) -> ChildLog {
    let mut log = ChildLog::default();
    for row in rows {
        let field = |i: usize| {
            row.get(i)
                .and_then(Option::as_deref)
                .filter(|t| !t.trim().is_empty())
        };
        match field(0) {
            Some("user") => {
                if log.prompt.is_none()
                    && let Some(content) = field(1)
                {
                    let goal = content
                        .split_once("TASK:\n")
                        .map_or(content, |(_, goal)| goal)
                        .trim();
                    log.prompt = Some(goal.to_owned());
                    log.title = goal.lines().next().map(|l| l.chars().take(80).collect());
                }
            }
            Some("assistant") => {
                if let Some(thinking) = field(4) {
                    log.steps
                        .push(AgentEvent::Thinking(thinking.trim().to_owned()));
                }
                if let Some(text) = field(1) {
                    log.steps.push(AgentEvent::Text(text.trim().to_owned()));
                }
                let calls = field(2)
                    .and_then(|calls| serde_json::from_str::<Value>(calls).ok())
                    .and_then(|calls| calls.as_array().cloned())
                    .unwrap_or_default();
                for call in calls {
                    let function = call.get("function").unwrap_or(&Value::Null);
                    let name = function.get("name").and_then(Value::as_str);
                    let arguments = function.get("arguments");
                    let input = match arguments {
                        Some(Value::String(text)) => serde_json::from_str(text)
                            .unwrap_or_else(|_| Value::String(text.clone())),
                        Some(other) => other.clone(),
                        None => Value::Null,
                    };
                    log.steps.push(AgentEvent::ToolCall {
                        id: call
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        name: name.unwrap_or("unknown").to_owned(),
                        input,
                    });
                }
            }
            Some("tool") => {
                let content = field(1).unwrap_or_default();
                let failed = serde_json::from_str::<Value>(content)
                    .ok()
                    .and_then(|v| v.get("error").cloned())
                    .is_some_and(|e| !e.is_null() && e.as_str() != Some(""));
                log.steps.push(AgentEvent::ToolResult {
                    id: field(3).unwrap_or_default().to_owned(),
                    output: tool_output(content),
                    is_error: failed,
                });
            }
            _ => {}
        }
    }
    log
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(cols: [Option<&str>; 5]) -> Vec<Option<String>> {
        cols.iter().map(|c| c.map(str::to_owned)).collect()
    }

    #[test]
    fn a_child_log_has_its_prompt_calls_results_and_answer() {
        let rows = [
            row([
                Some("user"),
                Some("CONTEXT:\nc\n\nTASK:\nRun `echo b`.\nThen stop."),
                None,
                None,
                None,
            ]),
            row([
                Some("assistant"),
                None,
                Some(
                    r#"[{"id":"c1","function":{"name":"terminal","arguments":"{\"command\":\"echo b\"}"}}]"#,
                ),
                None,
                Some("hm"),
            ]),
            row([
                Some("tool"),
                Some(r#"{"output":"b","exit_code":0,"error":null}"#),
                None,
                Some("c1"),
                None,
            ]),
            row([Some("assistant"), Some("b printed"), None, None, None]),
        ];
        let log = messages_log(&rows);
        assert_eq!(log.prompt.as_deref(), Some("Run `echo b`.\nThen stop."));
        assert_eq!(log.title.as_deref(), Some("Run `echo b`."));
        assert_eq!(
            log.steps,
            [
                AgentEvent::Thinking("hm".to_owned()),
                AgentEvent::ToolCall {
                    id: "c1".to_owned(),
                    name: "terminal".to_owned(),
                    input: serde_json::json!({"command": "echo b"}),
                },
                AgentEvent::ToolResult {
                    id: "c1".to_owned(),
                    output: "b".to_owned(),
                    is_error: false,
                },
                AgentEvent::Text("b printed".to_owned()),
            ]
        );
    }

    #[test]
    fn an_end_reason_says_how_the_child_ended() {
        assert_eq!(outcome_of(Some("agent_close")), SubagentOutcome::Completed);
        assert_eq!(outcome_of(Some("interrupted")), SubagentOutcome::Stopped);
        assert!(matches!(
            outcome_of(Some("error")),
            SubagentOutcome::Failed { .. }
        ));
    }

    #[test]
    fn an_unsafe_id_reads_nothing() {
        let mut sessions = HermesSessions::new(Path::new("/nonexistent"));
        assert_eq!(sessions.read("a' OR '1'='1"), None);
        assert!(sessions.started_since(0.0).is_empty());
    }
}
