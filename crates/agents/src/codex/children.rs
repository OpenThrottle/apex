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
//! - `response_item` `custom_tool_call` named `exec`, written before its command starts: a script
//!   (`await tools.exec_command({cmd:"…"})`) with a `call_id`, and `custom_tool_call_output` with
//!   the same `call_id` once the script ended. A running command is shown from it ([`ExecCall`]);
//!   the `CommandExecution` it runs comes only when done, and shares no id with it.
//! - `response_item` `function_call` in namespace `collaboration` (`spawn_agent`, `wait_agent`,
//!   `send_message`), and `function_call_output` with the same `call_id`: a step and its result.
//! - `event_msg` `item_completed` `SubAgentActivity` of `kind: "started"`: a subagent the child
//!   started itself, with its thread (`agent_thread_id`), its `agent_path` and, as `id`, the
//!   `call_id` of the `spawn_agent`. Its own rollout is read the same way. The other kinds
//!   (`interacted`, `completed`) can name any thread, the parent's among them.
//! - `event_msg` `task_complete` once it is done (`turn_aborted` when stopped, `error` when it
//!   failed).
//!
//! The task's prompt is encrypted in the rollout, so a child has none to show.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::driver::{AgentEvent, SubagentOutcome};
use crate::subagents::{ChildLog, ChildSource, NestedChild};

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

fn command_call(id: &str, command: &str) -> AgentEvent {
    AgentEvent::ToolCall {
        id: id.to_owned(),
        name: "command_execution".to_owned(),
        input: json!({ "command": command }),
    }
}

/// The result of a completed `CommandExecution` item, for the call `id`.
fn command_result(id: String, item: &Value) -> AgentEvent {
    let failed = item.get("status").and_then(Value::as_str) != Some("completed")
        || item
            .get("exit_code")
            .and_then(Value::as_i64)
            .is_some_and(|code| code != 0);
    AgentEvent::ToolResult {
        id,
        output: item
            .get("aggregated_output")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        is_error: failed,
    }
}

/// An `exec` script the child started, shown as a running command until it has a result.
///
/// Its step is the first command its script names, or the script when it names none plainly.
/// One result closes it, whichever of these comes first:
///
/// 1. a `CommandExecution` of the same turn that ran that very command;
/// 2. for a script shown whole, the first `CommandExecution` of a script that runs commands;
/// 3. its own output, when no command of it completed (Codex records none for one its sandbox
///    refused, and a script may run no command at all). An output that only says the command
///    still runs does not close it: its `CommandExecution` comes during a later call.
///
/// Every other `CommandExecution` (the second command of a script, say) is a call and its result
/// together, so nothing is ever put before a step already reported.
#[derive(Debug)]
struct ExecCall {
    id: String,
    turn: Option<String>,
    /// The command the script names, when it could be read.
    command: Option<String>,
    /// Whether the script runs commands at all.
    runs: bool,
}

impl ExecCall {
    fn read(payload: &Value) -> Option<(Self, AgentEvent)> {
        if payload.get("name").and_then(Value::as_str) != Some("exec") {
            return None;
        }
        let id = payload.get("call_id").and_then(Value::as_str)?;
        let script = payload.get("input").and_then(Value::as_str)?;
        let command = script_command(script);
        let step = command_call(id, command.as_deref().unwrap_or(script.trim()));
        let call = Self {
            id: id.to_owned(),
            turn: payload
                .pointer("/internal_chat_message_metadata_passthrough/turn_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            command,
            runs: script.contains("exec_command"),
        };
        Some((call, step))
    }

    fn same_turn(&self, turn: Option<&str>) -> bool {
        match (self.turn.as_deref(), turn) {
            (Some(own), Some(turn)) => own == turn,
            _ => true,
        }
    }
}

/// Take the open call that the completed command `item` of `turn` is the result of.
fn take_call(open: &mut Vec<ExecCall>, item: &Value, turn: Option<&str>) -> Option<ExecCall> {
    // `[shell, "-lc", command]`.
    let ran = match item.get("command") {
        Some(Value::Array(parts)) => parts.last().and_then(Value::as_str),
        Some(Value::String(text)) => Some(text.as_str()),
        _ => None,
    };
    let at = open
        .iter()
        .position(|c| c.same_turn(turn) && c.command.is_some() && c.command.as_deref() == ran)
        .or_else(|| {
            open.iter()
                .position(|c| c.same_turn(turn) && c.command.is_none() && c.runs)
        })?;
    Some(open.remove(at))
}

/// The result of an `exec` script that no completed command closed; `None` while its command
/// still runs (`exec_command` gave up waiting and returned a session, or the script itself did).
fn script_result(id: &str, output: &Value) -> Option<AgentEvent> {
    let text = output
        .as_str()
        .map_or_else(|| texts(Some(output)), str::to_owned);
    if text.starts_with("Script running") || text.contains("\"session_id\":") {
        return None;
    }
    // "Script completed\nWall time 0.1 seconds\nOutput:\n", then what the script printed.
    let printed = if text.starts_with("Script ") {
        text.split_once("\nOutput:\n")
            .map_or(text.as_str(), |(_, rest)| rest.trim_start_matches('\n'))
    } else {
        text.as_str()
    };
    Some(AgentEvent::ToolResult {
        id: id.to_owned(),
        output: printed.to_owned(),
        is_error: text.starts_with("Script failed"),
    })
}

/// A call of the child's to Codex's collaboration tools, under its rollout name. The run's own
/// stream names them alike, but for `wait_agent`, which it calls `wait`. The `message` is
/// encrypted, so it is left out of the input.
fn collab_call(payload: &Value) -> Option<(&str, AgentEvent)> {
    if payload.get("namespace").and_then(Value::as_str) != Some("collaboration") {
        return None;
    }
    let id = payload.get("call_id").and_then(Value::as_str)?;
    let name = payload.get("name").and_then(Value::as_str)?;
    let mut input = payload
        .get("arguments")
        .and_then(Value::as_str)
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    if let Some(input) = input.as_object_mut() {
        input.remove("message");
    }
    let step = AgentEvent::ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        input,
    };
    Some((id, step))
}

/// The result of a collaboration call. Codex records no status with it: one that worked answers
/// with a JSON object or nothing, so any other text is why it was refused.
fn collab_result(id: &str, output: &Value) -> AgentEvent {
    let text = output
        .as_str()
        .map_or_else(|| texts(Some(output)), str::to_owned);
    let worked = text.trim().is_empty()
        || serde_json::from_str::<Value>(&text).is_ok_and(|value| value.is_object());
    AgentEvent::ToolResult {
        id: id.to_owned(),
        output: text,
        is_error: !worked,
    }
}

/// The first command an `exec` script names: the string of its first `cmd:` property. `None`
/// when there is none, or it is not a plain string (a variable, `"a" + b`, `` `${a}` ``).
fn script_command(script: &str) -> Option<String> {
    let value = script.match_indices("cmd").find_map(|(at, key)| {
        let before = script[..at].trim_end_matches(['"', '\'']);
        if before.ends_with(|c: char| c.is_alphanumeric() || "_$.".contains(c)) {
            return None;
        }
        script[at + key.len()..]
            .trim_start_matches(['"', '\''])
            .trim_start()
            .strip_prefix(':')
            .map(str::trim_start)
    })?;
    let (text, rest) = js_string(value)?;
    let plain = rest.trim_start().starts_with([',', '}']) && !text.trim().is_empty();
    plain.then_some(text)
}

/// The JavaScript string literal `source` starts with, and what follows it.
fn js_string(source: &str) -> Option<(String, &str)> {
    let mut chars = source.chars();
    let quote = chars.next().filter(|c| "\"'`".contains(*c))?;
    let mut text = String::new();
    loop {
        match chars.next()? {
            c if c == quote => return Some((text, chars.as_str())),
            '$' if quote == '`' && chars.as_str().starts_with('{') => return None,
            '\\' => match chars.next()? {
                'n' => text.push('\n'),
                't' => text.push('\t'),
                'r' => text.push('\r'),
                'b' => text.push('\u{8}'),
                'f' => text.push('\u{c}'),
                'v' => text.push('\u{b}'),
                '0' => text.push('\0'),
                '\n' => {}
                // An escape this does not read shows the script instead.
                escape @ ('x' | 'u') => {
                    let digits = if escape == 'x' { 2 } else { 4 };
                    let hex = chars.as_str().get(..digits)?;
                    text.push(char::from_u32(u32::from_str_radix(hex, 16).ok()?)?);
                    chars = chars.as_str().get(digits..)?.chars();
                }
                c => text.push(c),
            },
            c => text.push(c),
        }
    }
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
            vec![command_call(&id, &command), command_result(id, item)]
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

/// The name for people in an `agent_path` (`/root/<task name>/<task name>`): its last part.
fn path_title(path: Option<&Value>) -> Option<String> {
    path.and_then(Value::as_str)
        .and_then(|p| p.rsplit('/').next())
        .filter(|name| !name.is_empty())
        .map(|name| name.replace('_', " "))
}

/// The subagent that a `SubAgentActivity` item says the child started.
fn started_child(item: &Value) -> Option<NestedChild> {
    let part = |key: &str| item.get(key).and_then(Value::as_str);
    if part("type") != Some("SubAgentActivity") || part("kind") != Some("started") {
        return None;
    }
    Some(NestedChild {
        id: part("agent_thread_id")?.to_owned(),
        call_id: part("id").map(str::to_owned),
        title: path_title(item.get("agent_path")),
    })
}

/// What child `id`'s rollout (`text`) records so far; `None` when it is not that child's.
#[must_use]
pub fn child_log(text: &str, id: &str) -> Option<ChildLog> {
    let mut log = ChildLog::default();
    let mut start: Option<u64> = None;
    let mut is_child = false;
    // Without the start ordinal, the child's part begins at its own `task_started`.
    let mut in_child = false;
    // The `exec` scripts whose step has no result yet, oldest first.
    let mut open: Vec<ExecCall> = Vec::new();
    // The collaboration calls that have no result yet.
    let mut collab: Vec<String> = Vec::new();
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
                log.title = path_title(payload.get("agent_path")).or_else(|| {
                    payload
                        .get("agent_nickname")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                });
                continue;
            }
            Some("event_msg" | "response_item") => {}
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
                let Some(item) = payload.get("item") else {
                    continue;
                };
                log.children.extend(started_child(item));
                let turn = payload.get("turn_id").and_then(Value::as_str);
                let call = (item.get("type").and_then(Value::as_str) == Some("CommandExecution"))
                    .then(|| take_call(&mut open, item, turn))
                    .flatten();
                match call {
                    Some(call) => log.steps.push(command_result(call.id, item)),
                    None => log.steps.extend(item_steps(item)),
                }
            }
            Some("custom_tool_call") => {
                if let Some((call, step)) = ExecCall::read(payload) {
                    open.push(call);
                    log.steps.push(step);
                }
            }
            Some("custom_tool_call_output") => {
                let id = payload.get("call_id").and_then(Value::as_str);
                if let Some(at) = open.iter().position(|c| Some(c.id.as_str()) == id) {
                    let output = payload.get("output").unwrap_or(&Value::Null);
                    if let Some(result) = script_result(&open[at].id, output) {
                        open.remove(at);
                        log.steps.push(result);
                    }
                }
            }
            Some("function_call") => {
                if let Some((id, step)) = collab_call(payload) {
                    collab.push(id.to_owned());
                    log.steps.push(step);
                }
            }
            Some("function_call_output") => {
                let id = payload.get("call_id").and_then(Value::as_str);
                if let Some(at) = collab.iter().position(|c| Some(c.as_str()) == id) {
                    let output = payload.get("output").unwrap_or(&Value::Null);
                    log.steps.push(collab_result(&collab.remove(at), output));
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
                children: Vec::new(),
                ended: Some(SubagentOutcome::Completed),
            })
        );
        assert_eq!(child_log(&rollout, "other"), None);
    }

    #[test]
    fn only_a_started_subagent_is_the_childs_own() {
        let activity = |ordinal: u32, thread: &str, kind: &str, agent: &str| {
            json!({ "ordinal": ordinal, "type": "event_msg", "payload": {
                "type": "item_completed", "thread_id": thread, "item": {
                    "type": "SubAgentActivity", "id": format!("call_{ordinal}"), "kind": kind,
                    "agent_thread_id": agent, "agent_path": "/root/kid/nested_runner" } } })
            .to_string()
        };
        let rollout = [
            r#"{"ordinal":0,"type":"session_meta","payload":{"id":"kid","subagent_history_start_ordinal":2}}"#.to_owned(),
            // The parent's own, in the history it copied in.
            activity(1, "parent", "started", "kid"),
            activity(2, "kid", "started", "grandkid"),
            activity(3, "kid", "interacted", "parent"),
            activity(4, "kid", "completed", "grandkid"),
        ]
        .join("\n");
        assert_eq!(
            child_log(&rollout, "kid").map(|log| log.children),
            Some(vec![NestedChild {
                id: "grandkid".to_owned(),
                call_id: Some("call_2".to_owned()),
                title: Some("nested runner".to_owned()),
            }])
        );
    }

    /// A child's rollout of `lines`, each a `(type, payload)`, all in turn `t1` unless said.
    fn steps(lines: &[(&str, Value)]) -> Vec<AgentEvent> {
        let head = [json!({ "ordinal": 0, "type": "session_meta",
                "payload": { "id": "kid", "subagent_history_start_ordinal": 1 } })];
        let rest = lines.iter().enumerate().map(
            |(n, (kind, payload))| json!({ "ordinal": n + 1, "type": kind, "payload": payload }),
        );
        let text: Vec<String> = head
            .into_iter()
            .chain(rest)
            .map(|l| l.to_string())
            .collect();
        child_log(&text.join("\n"), "kid").unwrap().steps
    }

    fn exec(id: &str, script: &str) -> (&'static str, Value) {
        let payload = json!({ "type": "custom_tool_call", "name": "exec", "call_id": id,
            "input": script, "internal_chat_message_metadata_passthrough": { "turn_id": "t1" } });
        ("response_item", payload)
    }

    fn exec_output(id: &str, header: &str, printed: &str) -> (&'static str, Value) {
        let header = format!("{header}\nWall time 0.1 seconds\nOutput:\n");
        let payload = json!({ "type": "custom_tool_call_output", "call_id": id, "output": [
            { "type": "input_text", "text": header }, { "type": "input_text", "text": printed },
        ] });
        ("response_item", payload)
    }

    fn ran_in(turn: &str, id: &str, command: &str, output: &str) -> (&'static str, Value) {
        let payload = json!({ "type": "item_completed", "thread_id": "kid", "turn_id": turn,
            "item": { "type": "CommandExecution", "id": id, "status": "completed", "exit_code": 0,
                "command": ["/bin/zsh", "-lc", command], "aggregated_output": output } });
        ("event_msg", payload)
    }

    fn ran(id: &str, command: &str, output: &str) -> (&'static str, Value) {
        ran_in("t1", id, command, output)
    }

    fn result(id: &str, output: &str) -> AgentEvent {
        AgentEvent::ToolResult {
            id: id.to_owned(),
            output: output.to_owned(),
            is_error: false,
        }
    }

    const SLEEP: &str = r#"const r = await tools.exec_command({cmd:"sleep 9",yield_time_ms:1});"#;

    #[test]
    fn a_running_command_is_a_call_with_no_result_yet() {
        assert_eq!(steps(&[exec("c1", SLEEP)]), [command_call("c1", "sleep 9")]);
    }

    #[test]
    fn a_completed_command_is_the_result_of_the_call_that_ran_it() {
        let lines = [
            exec("c1", SLEEP),
            ran("exec-1", "sleep 9", "done\n"),
            exec_output("c1", "Script completed", "done\n"),
        ];
        let whole = [command_call("c1", "sleep 9"), result("c1", "done\n")];
        assert_eq!(steps(&lines), whole);
        // What each poll reported stays as it was.
        for cut in 0..lines.len() {
            let part = steps(&lines[..cut]);
            assert!(whole.starts_with(&part), "{cut}: {part:?}");
        }
    }

    #[test]
    fn a_completed_command_with_no_open_call_is_a_call_and_its_result() {
        let pair = [
            command_call("exec-1", "/bin/zsh -lc 'sleep 9'"),
            result("exec-1", "done"),
        ];
        assert_eq!(steps(&[ran("exec-1", "sleep 9", "done")]), pair);
        // A call of another turn is not the one that ran it.
        let other_turn = steps(&[exec("c1", SLEEP), ran_in("t2", "exec-1", "sleep 9", "done")]);
        assert_eq!(other_turn[1..], pair);
    }

    #[test]
    fn a_scripts_other_commands_are_steps_of_their_own() {
        let script = r#"await Promise.all([tools.exec_command({"cmd":"one"}), tools.exec_command({"cmd":"two"})]);"#;
        assert_eq!(
            steps(&[
                exec("c1", script),
                ran("exec-2", "two", "2"),
                ran("exec-1", "one", "1"),
                exec_output("c1", "Script completed", "12"),
            ]),
            [
                command_call("c1", "one"),
                command_call("exec-2", "/bin/zsh -lc two"),
                result("exec-2", "2"),
                result("c1", "1"),
            ]
        );
    }

    #[test]
    fn a_script_with_no_readable_command_is_shown_whole() {
        let script = "for (const c of list) await tools.exec_command({cmd: c});";
        assert_eq!(
            steps(&[exec("c1", script), ran("exec-1", "one", "1")]),
            [command_call("c1", script), result("c1", "1")]
        );
        // One that runs no command takes no command's result, only its own output.
        let script = "text(ALL_TOOLS.length);";
        assert_eq!(
            steps(&[
                exec("c1", script),
                ran("exec-1", "one", "1"),
                exec_output("c1", "Script completed", "7"),
            ]),
            [
                command_call("c1", script),
                command_call("exec-1", "/bin/zsh -lc one"),
                result("exec-1", "1"),
                result("c1", "7"),
            ]
        );
    }

    #[test]
    fn a_script_whose_command_never_completed_ends_with_its_own_output() {
        assert_eq!(
            steps(&[
                exec("c1", SLEEP),
                exec_output("c1", "Script failed", "Script error:\nrejected"),
            ]),
            [
                command_call("c1", "sleep 9"),
                AgentEvent::ToolResult {
                    id: "c1".to_owned(),
                    output: "Script error:\nrejected".to_owned(),
                    is_error: true,
                },
            ]
        );
    }

    /// `exec_command` returns a session when the command outlives its `yield_time_ms`; the
    /// command completes during the `write_stdin` that waits on it.
    #[test]
    fn a_command_that_outlives_its_script_runs_until_it_completes() {
        let wait = "await tools.write_stdin({session_id:47});";
        assert_eq!(
            steps(&[
                exec("c1", SLEEP),
                exec_output("c1", "Script completed", r#"{"session_id":47,"output":""}"#),
                exec("c2", wait),
                ran("exec-1", "sleep 9", "done"),
                exec_output("c2", "Script completed", "ok"),
            ]),
            [
                command_call("c1", "sleep 9"),
                command_call("c2", wait),
                result("c1", "done"),
                result("c2", "ok"),
            ]
        );
    }

    #[test]
    fn a_scripts_command_is_read_as_javascript_reads_it() {
        for (script, command) in [
            (r#"f({cmd:"echo \"a\"\n\u0041"})"#, Some("echo \"a\"\nA")),
            (r"f({ cmd: 'echo $i', workdir: '/' })", Some("echo $i")),
            ("f({'cmd' : `ls`})", Some("ls")),
            ("f({cmd:`ls ${dir}`})", None),
            (r#"f({cmd:"ls " + dir})"#, None),
            ("f({cmd})", None),
            (r#"f({cmd:"ls"#, None),
            (r#"f({cmd:"\u00é"})"#, None),
            (r#"f({parsed_cmd:"no", cmd:"yes"})"#, Some("yes")),
        ] {
            assert_eq!(script_command(script).as_deref(), command, "{script}");
        }
    }

    fn collab(id: &str, name: &str, arguments: &str) -> (&'static str, Value) {
        let payload = json!({ "type": "function_call", "namespace": "collaboration",
            "name": name, "call_id": id, "arguments": arguments });
        ("response_item", payload)
    }

    fn collab_output(id: &str, output: &str) -> (&'static str, Value) {
        let payload = json!({ "type": "function_call_output", "call_id": id, "output": output });
        ("response_item", payload)
    }

    #[test]
    fn a_collaboration_call_is_a_step_without_its_encrypted_message() {
        let mut other = collab("f1", "shell", "{}");
        other.1["namespace"] = Value::Null;
        let call = |id: &str, name: &str, input: Value| AgentEvent::ToolCall {
            id: id.to_owned(),
            name: name.to_owned(),
            input,
        };
        assert_eq!(
            steps(&[
                other,
                collab_output("f1", "not a collaboration call's"),
                collab(
                    "c1",
                    "spawn_agent",
                    r#"{"task_name":"b","fork_turns":"all","message":"gAAAAsecret"}"#,
                ),
                collab_output("c1", "no more agents can be started"),
                collab("c2", "wait_agent", r#"{"timeout_ms":30000}"#),
            ]),
            [
                call(
                    "c1",
                    "spawn_agent",
                    json!({ "task_name": "b", "fork_turns": "all" })
                ),
                AgentEvent::ToolResult {
                    id: "c1".to_owned(),
                    output: "no more agents can be started".to_owned(),
                    is_error: true,
                },
                // Still waiting: a step with no result yet.
                call("c2", "wait_agent", json!({ "timeout_ms": 30000 })),
            ]
        );
    }

    #[test]
    fn a_thread_id_that_could_leave_the_sessions_folder_is_not_read() {
        let mut rollouts = Rollouts::new(Path::new("/nonexistent"));
        assert_eq!(rollouts.read("../../etc"), None);
    }
}
