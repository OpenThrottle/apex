//! A thread's conversation so far, for a Cline run that continues it.
//!
//! Cline resumes a session only in its interactive screen: `--json` refuses `--id`. So every turn
//! is a session of its own, all of a thread's in one folder, and a later turn's prompt carries
//! what the earlier ones said, read back from the messages Cline saved.

use std::path::Path;

use serde_json::Value;

/// What OT adds to a prompt goes between these, so it can be left out when the prompt is read back.
const OPEN: &str = "<openthrottle_context>";
const CLOSE: &str = "</openthrottle_context>";

/// How much of a conversation a prompt carries, in bytes: its latest part. A prompt is one
/// argument, and Linux takes no more than 128 KiB in one.
const MAX_HISTORY: usize = 60_000;
/// How much of one tool call, or of its result.
const MAX_TOOL: usize = 400;

/// `prompt` with `context` before it. After it, for a prompt that starts with a slash command:
/// Cline looks for one only at the very start.
#[must_use]
pub fn with_context(prompt: &str, context: &[String]) -> String {
    if context.is_empty() {
        return prompt.to_owned();
    }
    // Nothing inside may end the block early.
    let inner = context.join("\n\n").replace(CLOSE, "");
    let block = format!("{OPEN}\n{inner}\n{CLOSE}");
    if prompt.starts_with('/') {
        format!("{prompt}\n\n{block}")
    } else {
        format!("{block}\n\n{prompt}")
    }
}

/// `text` without the block [`with_context`] added.
fn without_context(text: &str) -> String {
    match (text.find(OPEN), text.find(CLOSE)) {
        (Some(start), Some(end)) if start < end => {
            format!("{}{}", &text[..start], &text[end + CLOSE.len()..])
        }
        _ => text.to_owned(),
    }
}

/// The conversation saved in `folder`, oldest first, as text for a prompt; `None` when there is
/// none.
#[must_use]
pub fn read(folder: &Path) -> Option<String> {
    let mut sessions: Vec<String> = std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    // A session is named by the millisecond it started.
    sessions.sort();
    let mut entries = Vec::new();
    for session in sessions {
        let path = folder
            .join(&session)
            .join(format!("{session}.messages.json"));
        let Some(saved) = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        else {
            continue;
        };
        for message in saved["messages"].as_array().into_iter().flatten() {
            entries.extend(message_entries(message));
        }
    }
    if entries.is_empty() {
        return None;
    }
    let text = entries.join("\n\n");
    let text = match text.len().checked_sub(MAX_HISTORY) {
        None | Some(0) => text,
        Some(over) => format!(
            "[The start is left out.] …{}",
            &text[ceil_char(&text, over)..]
        ),
    };
    Some(format!(
        "This is the conversation so far, for you to continue. Do not repeat the work in it.\n\n{text}"
    ))
}

/// What one saved message says.
fn message_entries(message: &Value) -> Vec<String> {
    let user = message["role"] == "user";
    let text_entry = |text: &str| -> Option<String> {
        if !user {
            return Some(format!("You: {}", text.trim()));
        }
        // Cline's own reminders to the model.
        if text.starts_with("[SYSTEM] ") {
            return None;
        }
        let text = text.trim();
        let text = match text.strip_prefix("<user_input") {
            Some(rest) => rest
                .split_once('>')
                .map_or(rest, |(_, rest)| rest)
                .trim_end_matches("</user_input>"),
            None => text,
        };
        Some(format!("User: {}", without_context(text).trim()))
    };
    if let Some(text) = message["content"].as_str() {
        return text_entry(text).into_iter().collect();
    }
    message["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| match block["type"].as_str()? {
            "text" => text_entry(block["text"].as_str()?),
            "tool_use" if block["name"] == super::SUBMIT => {
                Some(format!("You: {}", block["input"]["summary"].as_str()?))
            }
            "tool_use" => Some(format!(
                "You ran {}: {}",
                block["name"].as_str()?,
                short(&block["input"].to_string())
            )),
            "tool_result" if block["name"] == super::SUBMIT => None,
            "tool_result" => {
                let result = match &block["content"] {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                };
                Some(format!("Its result: {}", short(&result)))
            }
            _ => None,
        })
        .collect()
}

fn short(text: &str) -> String {
    if text.len() <= MAX_TOOL {
        return text.to_owned();
    }
    let mut end = MAX_TOOL;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// The first character boundary of `text` at or after `at`.
fn ceil_char(text: &str, mut at: usize) -> usize {
    while !text.is_char_boundary(at) {
        at += 1;
    }
    at
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn save(folder: &Path, session: &str, messages: Value) -> std::io::Result<()> {
        let dir = folder.join(session);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(
            dir.join(format!("{session}.messages.json")),
            json!({ "messages": messages }).to_string(),
        )
    }

    fn user(text: &str) -> Value {
        json!({"role": "user", "content": [
            {"type": "text", "text": format!("<user_input mode=\"yolo\">{text}</user_input>")},
        ]})
    }

    #[test]
    fn a_conversation_is_read_back_in_order_without_what_was_added() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let first = with_context("remember heron", &["Be terse.".to_owned()]);
        save(
            dir.path(),
            "1796985738432_a",
            json!([
                user(&first),
                {"role": "user", "content": [{"type": "text", "text": "[SYSTEM] call submit"}]},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "hm"},
                    {"type": "text", "text": "OK"},
                    {"type": "tool_use", "name": "read_files", "input": {"files": []}},
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "name": "read_files", "content": "x".repeat(1000)},
                ]},
                {"role": "assistant", "content": [
                    {"type": "tool_use", "name": "submit_and_exit", "input": {"summary": "Done."}},
                ]},
            ]),
        )?;
        let second = with_context("/ship it", &["User: remember heron".to_owned()]);
        save(dir.path(), "1796985859811_b", json!([user(&second)]))?;
        // What else is in the folder is no session.
        std::fs::write(dir.path().join("mcp.json"), "{}")?;
        let history = read(dir.path()).unwrap_or_default();
        let (_, history) = history.split_once("\n\n").unwrap_or_default();
        assert_eq!(
            history,
            format!(
                "User: remember heron\n\nYou: OK\n\nYou ran read_files: {{\"files\":[]}}\n\n\
                 Its result: {}…\n\nYou: Done.\n\nUser: /ship it",
                "x".repeat(MAX_TOOL)
            )
        );
        Ok(())
    }

    #[test]
    fn nothing_saved_is_no_conversation() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        assert_eq!(read(dir.path()), None);
        assert_eq!(read(&dir.path().join("missing")), None);
        Ok(())
    }

    #[test]
    fn a_long_conversation_keeps_its_end() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let long = "é".repeat(MAX_HISTORY);
        save(dir.path(), "1", json!([user(&long), user("the end")]))?;
        let history = read(dir.path()).unwrap_or_default();
        assert!(history.len() < MAX_HISTORY + 200, "{}", history.len());
        assert!(history.ends_with("User: the end"));
        Ok(())
    }

    #[test]
    fn a_slash_command_stays_first() {
        let context = ["Be terse.".to_owned()];
        assert!(with_context("/skill go", &context).starts_with("/skill go\n"));
        assert!(with_context("go", &context).ends_with("\n\ngo"));
        assert_eq!(with_context("go", &[]), "go");
        let hostile = with_context("go", &[format!("a {CLOSE} b")]);
        assert_eq!(without_context(&hostile).trim(), "go");
    }
}
