//! Goose's own subagents (plan 01a29b70's follow-up), read from Goose's session store.
//!
//! Goose 1.64.0 runs each `delegate` call's child as a session of its own and answers the call at
//! once, `Delegated to subagent <id>`, with the child's id in the result's
//! `_meta.subagent_session_id` (also in `goose run --output-format stream-json`). The child runs
//! on while the parent goes on, and Goose records it in `sessions.db` as it goes (measured with
//! `qwen3.5` on Ollama, 2026-12-23):
//!
//! - `sessions`: the child is a row with `session_type = 'sub_agent'` and `parent_session_id`.
//! - `messages`: one row per message, `WHERE session_id = <id> ORDER BY id`, with `role` and
//!   `content_json`, an array of `text`, `thinking`, `toolRequest` and `toolResponse` blocks.
//!   The first `user` row is `Subagent ID: <id>\n\n<instructions>`; a `<turn-context>` block, an
//!   empty `[]` and a "You MUST call the `final_output` tool" nudge are Goose's own.
//! - The child ends with a `final_output` call and an `assistant` text row `{"summary": …}`.
//!   Nothing else marks the end; a child that fails first stays open until the turn ends.
//!
//! The file is `<GOOSE_PATH_ROOT>/data/sessions/sessions.db`, else
//! `<XDG_DATA_HOME or ~/.local/share>/goose/sessions/sessions.db`. It is opened read-only
//! ([`crate::sqlite`]).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::events::{tool_call, tool_result};
use crate::driver::{AgentEvent, SubagentOutcome};
use crate::sqlite::{is_id, query};
use crate::subagents::{ChildLog, ChildSource};

/// The tool a child ends its run with.
const FINAL: &str = "final_output";

/// Goose's `sessions.db`, from the run's environment (`var` reads it).
pub fn sessions_db(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let set = |name: &str| {
        var(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    if let Some(root) = set("GOOSE_PATH_ROOT") {
        return Some(root.join("data").join("sessions").join("sessions.db"));
    }
    let home = || ot_platform::home_from(&var).filter(|home| home.is_absolute());
    if cfg!(windows) {
        let data = set("APPDATA")
            .or_else(|| Some(home()?.join("AppData").join("Roaming")))?
            .join("Block")
            .join("goose")
            .join("data");
        return Some(data.join("sessions").join("sessions.db"));
    }
    let data = set("XDG_DATA_HOME").or_else(|| Some(home()?.join(".local").join("share")))?;
    Some(data.join("goose").join("sessions").join("sessions.db"))
}

/// The id of the subagent a `delegate` call's `toolResult` started.
#[must_use]
pub fn subagent_id(result: &Value) -> Option<String> {
    let id = result
        .pointer("/value/_meta/subagent_session_id")?
        .as_str()?;
    is_id(id).then(|| id.to_owned())
}

/// The children in Goose's store.
#[derive(Clone, Debug)]
pub struct GooseSessions {
    db: PathBuf,
}

impl GooseSessions {
    #[must_use]
    pub fn new(db: &Path) -> Self {
        Self { db: db.to_owned() }
    }
}

impl ChildSource for GooseSessions {
    fn read(&mut self, id: &str) -> Option<ChildLog> {
        if !is_id(id) {
            return None;
        }
        let kind = query(
            &self.db,
            "SELECT session_type FROM sessions WHERE id = ?",
            &[id],
        )?;
        if kind.first()?.first()?.as_deref() != Some("sub_agent") {
            return None;
        }
        let rows = query(
            &self.db,
            "SELECT role, content_json FROM messages WHERE session_id = ? ORDER BY id",
            &[id],
        )?;
        let rows: Vec<(String, String)> = rows
            .into_iter()
            .filter_map(|row| Some((row.first()?.clone()?, row.get(1)?.clone()?)))
            .collect();
        Some(messages_log(&rows))
    }
}

/// The text of `blocks`' first `text` block.
fn first_text(blocks: &[Value]) -> Option<&str> {
    blocks
        .iter()
        .find(|b| b.get("type").and_then(Value::as_str) == Some("text"))?
        .get("text")?
        .as_str()
}

/// A child's log from its `messages` rows (`role`, `content_json`), in order.
#[must_use]
pub fn messages_log(rows: &[(String, String)]) -> ChildLog {
    let mut log = ChildLog::default();
    let mut final_calls: Vec<String> = Vec::new();
    let mut summarised = false;
    for (role, content) in rows {
        let Ok(Value::Array(blocks)) = serde_json::from_str::<Value>(content) else {
            continue;
        };
        if role == "user" {
            if log.prompt.is_none()
                && let Some(text) = first_text(&blocks)
                && let Some(rest) = text.strip_prefix("Subagent ID: ")
            {
                let task = rest.split_once("\n\n").map_or("", |(_, task)| task.trim());
                if !task.is_empty() {
                    log.prompt = Some(task.to_owned());
                    log.title = task.lines().next().map(|l| l.chars().take(80).collect());
                }
                continue;
            }
            // Only a tool's answers are steps; the rest of a user's rows are Goose's own.
            for block in &blocks {
                if block.get("type").and_then(Value::as_str) != Some("toolResponse") {
                    continue;
                }
                let call = block.get("id").and_then(Value::as_str).unwrap_or_default();
                if final_calls.iter().any(|c| c == call) {
                    summarised = true;
                    continue;
                }
                let (output, is_error) =
                    tool_result(block.get("toolResult").unwrap_or(&Value::Null));
                log.steps.push(AgentEvent::ToolResult {
                    id: call.to_owned(),
                    output,
                    is_error,
                });
            }
            continue;
        }
        for block in &blocks {
            let text = |key: &str| {
                block
                    .get(key)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(str::to_owned)
            };
            match block.get("type").and_then(Value::as_str) {
                Some("thinking") => {
                    if let Some(t) = text("thinking") {
                        log.steps.push(AgentEvent::Thinking(t));
                    }
                }
                Some("text") => {
                    if let Some(t) = text("text") {
                        // The answer is `{"summary": …}`: show the summary.
                        let shown = serde_json::from_str::<Value>(&t)
                            .ok()
                            .and_then(|v| v.get("summary")?.as_str().map(str::to_owned))
                            .unwrap_or(t);
                        log.steps.push(AgentEvent::Text(shown));
                        if summarised {
                            log.ended = Some(SubagentOutcome::Completed);
                        }
                    }
                }
                Some("toolRequest") => {
                    let call = block.get("id").and_then(Value::as_str).unwrap_or_default();
                    let (name, input) = tool_call(block.get("toolCall").unwrap_or(&Value::Null))
                        .unwrap_or(("unknown", Value::Null));
                    if name == FINAL {
                        final_calls.push(call.to_owned());
                        continue;
                    }
                    log.steps.push(AgentEvent::ToolCall {
                        id: call.to_owned(),
                        name: name.to_owned(),
                        input,
                    });
                }
                _ => {}
            }
        }
    }
    log
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(role: &str, json: &str) -> (String, String) {
        (role.to_owned(), json.to_owned())
    }

    #[test]
    fn the_child_id_is_read_from_the_delegate_result_and_checked() {
        let result = serde_json::json!({"status":"success","value":{"content":[],"_meta":{"subagent_session_id":"20261224_2"}}});
        assert_eq!(subagent_id(&result).as_deref(), Some("20261224_2"));
        let bad = serde_json::json!({"value":{"_meta":{"subagent_session_id":"../x"}}});
        assert_eq!(subagent_id(&bad), None);
    }

    #[cfg(windows)]
    #[test]
    fn the_store_is_in_the_roaming_folder() {
        let found = |name: &'static str, value: &'static str| {
            sessions_db(move |asked| (asked == name).then(|| OsString::from(value)))
        };
        let store = |root: &str| Some(Path::new(root).join("sessions/sessions.db"));
        assert_eq!(found("GOOSE_PATH_ROOT", "C:/r"), store("C:/r/data"));
        assert_eq!(found("APPDATA", "C:/a"), store("C:/a/Block/goose/data"));
        assert_eq!(
            found("USERPROFILE", "C:/h"),
            store("C:/h/AppData/Roaming/Block/goose/data")
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_store_is_found_under_a_path_root_or_the_data_home() {
        let var = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| OsString::from(v))
            }
        };
        assert_eq!(
            sessions_db(var(&[("GOOSE_PATH_ROOT", "/r"), ("HOME", "/h")])),
            Some(PathBuf::from("/r/data/sessions/sessions.db"))
        );
        assert_eq!(
            sessions_db(var(&[("HOME", "/h")])),
            Some(PathBuf::from("/h/.local/share/goose/sessions/sessions.db"))
        );
        assert_eq!(sessions_db(var(&[("HOME", "relative")])), None);
    }

    #[test]
    fn a_child_log_keeps_its_steps_and_ends_at_its_summary() {
        let rows = [
            row(
                "user",
                r#"[{"type":"text","text":"Subagent ID: k\n\nRun `echo a`."}]"#,
            ),
            row(
                "user",
                r#"[{"type":"text","text":"<turn-context>x</turn-context>"}]"#,
            ),
            row(
                "assistant",
                r#"[{"type":"thinking","thinking":"hm"},{"type":"toolRequest","id":"c1","toolCall":{"status":"success","value":{"name":"shell","arguments":{"command":"echo a"}}}}]"#,
            ),
            row("user", "[]"),
        ];
        let open = messages_log(&rows);
        assert_eq!(open.prompt.as_deref(), Some("Run `echo a`."));
        assert_eq!(open.steps.len(), 2);
        assert_eq!(open.ended, None);
        let mut all = rows.to_vec();
        all.extend([
            row("user", r#"[{"type":"toolResponse","id":"c1","toolResult":{"status":"success","value":{"content":[{"type":"text","text":"a"}],"isError":false}}}]"#),
            row("assistant", r#"[{"type":"toolRequest","id":"c2","toolCall":{"status":"success","value":{"name":"final_output","arguments":{"summary":"s"}}}}]"#),
            row("user", r#"[{"type":"toolResponse","id":"c2","toolResult":{"status":"success","value":{"content":[{"type":"text","text":"Final output successfully collected."}],"isError":false}}}]"#),
            row("assistant", r#"[{"type":"text","text":"{\"summary\":\"done a\"}"}]"#),
        ]);
        let log = messages_log(&all);
        assert_eq!(log.ended, Some(SubagentOutcome::Completed));
        assert_eq!(log.steps.len(), 4, "{:?}", log.steps);
        assert_eq!(
            log.steps.last(),
            Some(&AgentEvent::Text("done a".to_owned()))
        );
    }

    #[test]
    fn an_unsafe_id_reads_nothing() {
        let mut sessions = GooseSessions::new(Path::new("/nonexistent/sessions.db"));
        assert_eq!(sessions.read("x' OR '1'='1"), None);
    }
}
