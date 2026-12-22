//! Codex's own subagents (plan 01a29b70), read from their rollout files.
//!
//! `codex exec --json` shows a subagent only as a `collab_tool_call` item: `spawn_agent` names
//! the new thread in `receiver_thread_ids`, and `wait` blocks on it, with no step, text or end
//! (`prompt` is `null`). Each child writes its own rollout as it runs (measured on 0.177.3),
//! `$CODEX_HOME/sessions/YYYY/MM/DD/rollout-<time>-<thread id>.jsonl`:
//!
//! - `session_meta` with the child's `id`, its `agent_path` (`/root/<task name>`) and
//!   `subagent_history_start_ordinal`: the lines before that ordinal are the parent's history,
//!   copied in, and are skipped.
//! - `event_msg` `item_completed`, carrying the child's `thread_id`: `AgentMessage`, `Reasoning`,
//!   `CommandExecution` (with its output and exit code) and `McpToolCall`, each whole.
//! - `event_msg` `task_complete` once it is done (`turn_aborted` when stopped, `error` when it
//!   failed).
//!
//! The task's prompt is encrypted in the rollout, so a child has none to show.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::driver::{AgentEvent, SubagentOutcome};
use crate::subagents::{ChildLog, ChildSource};

/// Reads children from `$CODEX_HOME/sessions`.
#[derive(Debug)]
pub struct Rollouts {
    sessions: PathBuf,
    /// Each child's rollout, once found.
    found: HashMap<String, PathBuf>,
}

impl Rollouts {
    /// The children under `codex_home` (`$CODEX_HOME`, `~/.codex` by default).
    #[must_use]
    pub fn new(codex_home: &Path) -> Self {
        Self {
            sessions: codex_home.join("sessions"),
            found: HashMap::new(),
        }
    }

    /// The rollout of thread `id`: looked for in the latest few day folders only, since a
    /// child's is written the day the run starts it (a run that crosses midnight is the next).
    fn find(&mut self, id: &str) -> Option<PathBuf> {
        if let Some(path) = self.found.get(id) {
            return Some(path.clone());
        }
        let suffix = format!("-{id}.jsonl");
        let newest = |dir: &Path, take: usize| -> Vec<PathBuf> {
            let mut names: Vec<PathBuf> = std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            names.sort();
            names.into_iter().rev().take(take).collect()
        };
        let mut days = Vec::new();
        for year in newest(&self.sessions, 2) {
            for month in newest(&year, 2) {
                days.extend(newest(&month, 3));
            }
        }
        days.sort();
        for day in days.iter().rev().take(3) {
            let Ok(entries) = std::fs::read_dir(day) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.starts_with("rollout-") && name.ends_with(&suffix) {
                    let path = entry.path();
                    self.found.insert(id.to_owned(), path.clone());
                    return Some(path);
                }
            }
        }
        None
    }
}

impl ChildSource for Rollouts {
    fn read(&mut self, id: &str) -> Option<ChildLog> {
        // A thread id names a file: nothing that could leave the sessions folder.
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return None;
        }
        let path = self.find(id)?;
        let text = std::fs::read_to_string(path).ok()?;
        child_log(&text, id)
    }
}

/// A command as the parent's stream words one: `/bin/zsh -lc 'echo hi'`.
fn command_line(command: &Value) -> String {
    match command {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(Value::as_str)
            .map(|part| {
                if !part.is_empty()
                    && part
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c))
                {
                    part.to_owned()
                } else {
                    format!("'{}'", part.replace('\'', r"'\''"))
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    }
}

fn texts(blocks: Option<&Value>) -> String {
    blocks
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|b| b.get("text").and_then(Value::as_str).or_else(|| b.as_str()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The steps of one completed item of the child's, as the parent's would be.
fn item_steps(item: &Value) -> Vec<AgentEvent> {
    let id = item
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    match item.get("type").and_then(Value::as_str) {
        Some("AgentMessage") => {
            let text = texts(item.get("content"));
            if text.trim().is_empty() {
                Vec::new()
            } else {
                vec![AgentEvent::Text(text)]
            }
        }
        Some("Reasoning") => {
            let text = texts(item.get("summary_text"));
            if text.trim().is_empty() {
                Vec::new()
            } else {
                vec![AgentEvent::Thinking(text)]
            }
        }
        Some("CommandExecution") => {
            let command = command_line(item.get("command").unwrap_or(&Value::Null));
            let failed = item.get("status").and_then(Value::as_str) != Some("completed")
                || item
                    .get("exit_code")
                    .and_then(Value::as_i64)
                    .is_some_and(|code| code != 0);
            vec![
                AgentEvent::ToolCall {
                    id: id.clone(),
                    name: "command_execution".to_owned(),
                    input: json!({ "command": command }),
                },
                AgentEvent::ToolResult {
                    id,
                    output: item
                        .get("aggregated_output")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    is_error: failed,
                },
            ]
        }
        Some("McpToolCall") => {
            let part = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or_default();
            let result = item.get("result").unwrap_or(&Value::Null);
            let is_error = item.get("status").and_then(Value::as_str) != Some("completed")
                || result
                    .get("isError")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            let output = match item.get("error").filter(|e| !e.is_null()) {
                Some(error) => error
                    .get("message")
                    .and_then(Value::as_str)
                    .map_or_else(|| error.to_string(), str::to_owned),
                None => texts(result.get("content")),
            };
            vec![
                AgentEvent::ToolCall {
                    id: id.clone(),
                    name: format!("mcp__{}__{}", part("server"), part("tool")),
                    input: item.get("arguments").cloned().unwrap_or(Value::Null),
                },
                AgentEvent::ToolResult {
                    id,
                    output,
                    is_error,
                },
            ]
        }
        _ => Vec::new(),
    }
}

/// What child `id`'s rollout (`text`) records so far; `None` when it is not that child's.
#[must_use]
pub fn child_log(text: &str, id: &str) -> Option<ChildLog> {
    let mut log = ChildLog::default();
    let mut start: Option<u64> = None;
    let mut is_child = false;
    // Without the start ordinal, the child's part begins at its own `task_started`.
    let mut in_child = false;
    for line in text.lines() {
        let Ok(raw) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let payload = raw.get("payload").unwrap_or(&Value::Null);
        let kind = payload.get("type").and_then(Value::as_str);
        match raw.get("type").and_then(Value::as_str) {
            Some("session_meta") if payload.get("id").and_then(Value::as_str) == Some(id) => {
                is_child = true;
                start = payload
                    .get("subagent_history_start_ordinal")
                    .and_then(Value::as_u64);
                let path = payload.get("agent_path").and_then(Value::as_str);
                log.title = path
                    .and_then(|p| p.rsplit('/').next())
                    .filter(|name| !name.is_empty())
                    .map(|name| name.replace('_', " "))
                    .or_else(|| {
                        payload
                            .get("agent_nickname")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    });
                continue;
            }
            Some("event_msg") => {}
            _ => continue,
        }
        let ordinal = raw.get("ordinal").and_then(Value::as_u64);
        if kind == Some("task_started")
            && payload
                .pointer("/turn_attribution/parent_turn_id")
                .is_some_and(|p| !p.is_null())
        {
            in_child = true;
        }
        let own = match (start, ordinal) {
            (Some(start), Some(ordinal)) => ordinal >= start,
            _ => in_child,
        };
        if !own {
            continue;
        }
        match kind {
            Some("item_completed") => {
                if payload.get("thread_id").and_then(Value::as_str) != Some(id) {
                    continue;
                }
                if let Some(item) = payload.get("item") {
                    log.steps.extend(item_steps(item));
                }
            }
            Some("task_complete") => log.ended = Some(SubagentOutcome::Completed),
            Some("turn_aborted") => log.ended = Some(SubagentOutcome::Stopped),
            Some("error") => {
                log.ended = Some(SubagentOutcome::Failed {
                    message: payload
                        .get("message")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                });
            }
            _ => {}
        }
    }
    is_child.then_some(log)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parents_copied_history_is_skipped_and_the_end_read() {
        let rollout = [
            r#"{"ordinal":0,"type":"session_meta","payload":{"id":"kid","agent_path":"/root/subagent_a","subagent_history_start_ordinal":2}}"#,
            r#"{"ordinal":1,"type":"event_msg","payload":{"type":"item_completed","thread_id":"kid","item":{"type":"AgentMessage","id":"m0","content":[{"type":"Text","text":"the parent's"}]}}}"#,
            r#"{"ordinal":2,"type":"event_msg","payload":{"type":"task_started","turn_attribution":{"parent_turn_id":"p"}}}"#,
            r#"{"ordinal":3,"type":"event_msg","payload":{"type":"item_completed","thread_id":"kid","item":{"type":"CommandExecution","id":"c1","command":["/bin/zsh","-lc","echo hi > a.txt"],"status":"completed","aggregated_output":"hi\n","exit_code":0}}}"#,
            r#"{"ordinal":4,"type":"event_msg","payload":{"type":"item_completed","thread_id":"kid","item":{"type":"AgentMessage","id":"m1","content":[{"type":"Text","text":"hi"}]}}}"#,
            r#"{"ordinal":5,"type":"event_msg","payload":{"type":"task_complete","last_agent_message":"hi"}}"#,
        ]
        .join("\n");
        let log = child_log(&rollout, "kid");
        assert_eq!(
            log,
            Some(ChildLog {
                title: Some("subagent a".to_owned()),
                prompt: None,
                steps: vec![
                    AgentEvent::ToolCall {
                        id: "c1".to_owned(),
                        name: "command_execution".to_owned(),
                        input: json!({ "command": "/bin/zsh -lc 'echo hi > a.txt'" }),
                    },
                    AgentEvent::ToolResult {
                        id: "c1".to_owned(),
                        output: "hi\n".to_owned(),
                        is_error: false,
                    },
                    AgentEvent::Text("hi".to_owned()),
                ],
                ended: Some(SubagentOutcome::Completed),
            })
        );
        assert_eq!(child_log(&rollout, "other"), None);
    }

    #[test]
    fn a_thread_id_that_could_leave_the_sessions_folder_is_not_read() {
        let mut rollouts = Rollouts::new(Path::new("/nonexistent"));
        assert_eq!(rollouts.read("../../etc"), None);
    }
}
