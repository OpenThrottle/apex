//! OpenCode's own subagents (plan 01a29b70), read with `opencode session export`.
//!
//! `opencode run --format json` shows a subagent only as its `subagent` tool call, whose
//! `state.metadata.metadata.sessionID` names the child session, and as a job of the
//! `background_wait` events that follow (`kind: "subagent"`, its `id` that session). None of the
//! child's steps are in the stream. `opencode session export --standalone <id>`, run where the
//! run runs, prints the child whole, and works while it runs (measured on 2.4.1): each message
//! appears once complete, and `info.outcome` is set once the child is done. A [`ChildLog`] is
//! built from the complete messages only, up to the first that is not, so a step once read never
//! changes.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::driver::{AgentEvent, SubagentOutcome};
use crate::subagents::{ChildLog, ChildSource};

/// How long one export may take before it is stopped.
const EXPORT_TIMEOUT: Duration = Duration::from_secs(10);

/// Reads children by running `<program> session export --standalone <id>`.
#[derive(Debug)]
pub struct Exports {
    pub program: OsString,
    pub cwd: Option<PathBuf>,
    /// The run's own variables (its inline config, `PWD`), so the export opens the same data.
    pub env: Vec<(OsString, OsString)>,
}

impl Exports {
    fn export(&self, id: &str) -> Option<String> {
        let path = crate::search_path::current();
        let mut command = ot_platform::program::command(&self.program, path.as_deref());
        command
            .args(["session", "export", "--standalone", id])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
        }
        for (key, value) in &self.env {
            command.env(key, value);
        }
        let mut child = command.spawn().ok()?;
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if started.elapsed() < EXPORT_TIMEOUT => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        }
        let output = child.wait_with_output().ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

impl ChildSource for Exports {
    fn read(&mut self, id: &str) -> Option<ChildLog> {
        // A session id is an argument: nothing that could read as a flag or a path.
        if !id.starts_with("ses_") || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return None;
        }
        export_log(&self.export(id)?)
    }
}

fn texts(blocks: Option<&Value>) -> String {
    blocks
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|b| b.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("")
}

/// One tool part of an exported message: its call, and its result once it has one.
fn tool_steps(part: &Value, steps: &mut Vec<AgentEvent>) {
    let id = part
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let state = part.get("state").unwrap_or(&Value::Null);
    steps.push(AgentEvent::ToolCall {
        id: id.clone(),
        name: part
            .get("name")
            .or_else(|| part.get("tool"))
            .and_then(Value::as_str)
            .unwrap_or("tool")
            .to_owned(),
        input: state.get("input").cloned().unwrap_or(Value::Null),
    });
    let text = || {
        let content = texts(state.get("content"));
        if content.is_empty() {
            state
                .get("output")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        } else {
            content
        }
    };
    match state.get("status").and_then(Value::as_str) {
        Some("completed") => steps.push(AgentEvent::ToolResult {
            id,
            output: text(),
            is_error: false,
        }),
        Some("error") => {
            let output = match state.get("error") {
                Some(Value::String(error)) => error.clone(),
                Some(error) if !error.is_null() => error.to_string(),
                _ => text(),
            };
            steps.push(AgentEvent::ToolResult {
                id,
                output,
                is_error: true,
            });
        }
        _ => {}
    }
}

/// How a child whose `outcome` is `outcome` ended.
fn outcome_of(outcome: &str) -> SubagentOutcome {
    match outcome {
        "succeeded" | "completed" | "success" => SubagentOutcome::Completed,
        "cancelled" | "canceled" | "aborted" | "interrupted" | "stopped" => {
            SubagentOutcome::Stopped
        }
        other => SubagentOutcome::Failed {
            message: Some(format!("the subagent ended {other}")),
        },
    }
}

/// What an export (`text`) says of its child so far.
#[must_use]
pub fn export_log(text: &str) -> Option<ChildLog> {
    let export: Value = serde_json::from_str(text.trim()).ok()?;
    let info = export.get("info")?;
    let mut log = ChildLog {
        title: info.get("title").and_then(Value::as_str).map(str::to_owned),
        ..ChildLog::default()
    };
    for message in export
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match message.get("type").and_then(Value::as_str) {
            Some("user") => {
                if log.prompt.is_none() {
                    log.prompt = message
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                }
            }
            Some("assistant") => {
                // A message still being written is read again later, whole.
                if message.pointer("/time/completed").is_none() {
                    break;
                }
                for part in message
                    .get("content")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let text = || {
                        part.get("text")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|t| !t.is_empty())
                            .map(str::to_owned)
                    };
                    match part.get("type").and_then(Value::as_str) {
                        Some("text") => log.steps.extend(text().map(AgentEvent::Text)),
                        Some("reasoning") => log.steps.extend(text().map(AgentEvent::Thinking)),
                        Some("tool") => tool_steps(part, &mut log.steps),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    log.ended = info
        .get("outcome")
        .and_then(Value::as_str)
        .filter(|o| !o.is_empty())
        .map(outcome_of);
    Some(log)
}

/// OpenCode's subagents over ACP (2.4.1, `agentCapabilities._meta."opencode/child-session-updates"`):
/// each step a child makes comes on the parent's session tagged
/// `_meta."opencode/child-session": {id, parentID, depth, title}`, and the `subagent` call that
/// started it names it in `rawOutput.metadata.sessionID` once it returns. Nothing records its end:
/// the turn's end ends it. Measured on a supervised run (plan 01a29b70), where the prompt ended
/// `end_turn` while both background children still ran.
#[derive(Debug)]
pub struct AcpChildren;

impl crate::acp::SubagentRecords for AcpChildren {
    fn meta_key(&self) -> &'static str {
        "opencode/child-session"
    }

    fn id_key(&self) -> &'static str {
        "id"
    }

    fn record(&self, _session: &str, _agent: &str) -> Option<crate::acp::SubagentRecord> {
        None
    }

    fn started(&self, call: &Value, agent: &str) -> bool {
        let Some(metadata) = call.pointer("/rawOutput/metadata") else {
            return false;
        };
        ["/sessionID", "/metadata/sessionID"]
            .iter()
            .find_map(|at| metadata.pointer(at))
            .and_then(Value::as_str)
            == Some(agent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unfinished_message_waits_and_the_outcome_ends_it() {
        let running = r#"{"info":{"id":"ses_a","title":"Run A"},"messages":[
            {"type":"user","text":"do a"},
            {"type":"assistant","time":{"completed":2},"content":[
                {"type":"reasoning","text":"thinking"},
                {"type":"tool","id":"call_1","name":"shell","state":{"status":"completed","input":{"command":"echo a"},"content":[{"type":"text","text":"a\n"}]}}]},
            {"type":"assistant","time":{"created":3},"content":[{"type":"text","text":"half"}]}]}"#;
        let log = export_log(running);
        assert_eq!(
            log,
            Some(ChildLog {
                title: Some("Run A".to_owned()),
                prompt: Some("do a".to_owned()),
                steps: vec![
                    AgentEvent::Thinking("thinking".to_owned()),
                    AgentEvent::ToolCall {
                        id: "call_1".to_owned(),
                        name: "shell".to_owned(),
                        input: serde_json::json!({ "command": "echo a" }),
                    },
                    AgentEvent::ToolResult {
                        id: "call_1".to_owned(),
                        output: "a\n".to_owned(),
                        is_error: false,
                    },
                ],
                children: Vec::new(),
                ended: None,
            })
        );
        let failed = r#"{"info":{"id":"ses_a","outcome":"errored"},"messages":[]}"#;
        assert!(matches!(
            export_log(failed).and_then(|l| l.ended),
            Some(SubagentOutcome::Failed { .. })
        ));
    }

    #[test]
    fn an_id_that_is_not_a_session_is_not_exported() {
        let mut exports = Exports {
            program: OsString::from("/nonexistent/opencode"),
            cwd: None,
            env: Vec::new(),
        };
        assert_eq!(exports.read("--help"), None);
        assert_eq!(exports.read("ses_../x"), None);
    }
}
