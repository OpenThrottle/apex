//! The guard as a hook form sees it (plan 01a28f12, D1): a pre-tool hook's payload read the same
//! way whichever CLI sent it, and a refusal found again in a tool's error text.

use std::path::PathBuf;

use serde_json::Value;

use crate::{Context, REFUSAL_PREFIX, Rule, Verdict, judge};

/// How long [`call_summary`] keeps a call, in characters.
const SUMMARY_CHARS: usize = 200;

/// The tool call a pre-tool hook's `payload` is about, as `(tool, input)`; `None` when it names
/// none. Read by shape, as [`judge`] reads a call:
///
/// - `tool_name` and `tool_input` (Claude Code, Codex, Pi through OT's extension), or the same in
///   camel case (Grok);
/// - a bare `command` (Cursor's `beforeShellExecution`), judged as a shell call;
/// - a bare `file_path` (Cursor's `beforeReadFile`), judged as a read.
///
/// A `cwd` beside the call is kept in the input, so relative paths resolve against it.
#[must_use]
pub fn hook_call(payload: &Value) -> Option<(String, Value)> {
    let tool = ["tool_name", "toolName", "tool"]
        .iter()
        .find_map(|key| payload.get(*key).and_then(Value::as_str));
    let mut call = match tool {
        Some(tool) => {
            let input = ["tool_input", "toolInput", "input", "args", "arguments"]
                .iter()
                .find_map(|key| payload.get(*key))
                .cloned()
                .unwrap_or(Value::Null);
            // Some CLIs hand the input over as a JSON string.
            let input = match input {
                Value::String(text) => serde_json::from_str(&text).unwrap_or(Value::String(text)),
                other => other,
            };
            (tool.to_owned(), input)
        }
        None if payload.get("command").is_some() => (
            "shell".to_owned(),
            serde_json::json!({ "command": payload.get("command").cloned() }),
        ),
        None => {
            let path = payload.get("file_path").and_then(Value::as_str)?;
            ("read".to_owned(), serde_json::json!({ "file_path": path }))
        }
    };
    if let (Some(cwd), Value::Object(input)) =
        (payload.get("cwd").and_then(Value::as_str), &mut call.1)
        && !input.contains_key("cwd")
        && !input.contains_key("workdir")
    {
        input.insert("cwd".to_owned(), Value::String(cwd.to_owned()));
    }
    Some(call)
}

/// What the hook form answers for `payload` in the run of `context`: [`judge`] on the call it
/// names, from the `cwd` it names. A payload that names no call is allowed.
#[must_use]
pub fn hook_verdict(payload: &Value, context: &Context) -> Verdict {
    let Some((tool, input)) = hook_call(payload) else {
        return Verdict::Allow;
    };
    let mut context = context.clone();
    if let Some(cwd) = payload.get("cwd").and_then(Value::as_str) {
        context.cwd = PathBuf::from(cwd);
    }
    judge(&tool, &input, &context)
}

/// The rule a tool's error `text` says the guard refused the call under, when it carries a
/// refusal's message (a hook's denial, as each CLI words around it).
#[must_use]
pub fn refused_rule(text: &str) -> Option<Rule> {
    let (_, rest) = text.split_once(REFUSAL_PREFIX)?;
    let id = rest.split(':').next()?.trim();
    Rule::from_id(id)
}

/// A call in one line for plan output: its command, else the paths it names, else its input;
/// at most 200 characters.
#[must_use]
pub fn call_summary(input: &Value) -> String {
    let text = ["command", "cmd"]
        .iter()
        .find_map(|key| match input.get(*key) {
            Some(Value::String(command)) => Some(command.clone()),
            Some(Value::Array(argv)) => Some(
                argv.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
            _ => None,
        })
        .or_else(|| {
            ["file_path", "filePath", "path", "notebook_path", "file"]
                .iter()
                .find_map(|key| input.get(*key).and_then(Value::as_str))
                .map(str::to_owned)
        })
        .unwrap_or_else(|| match input {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        });
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = line.chars();
    let kept: String = chars.by_ref().take(SUMMARY_CHARS).collect();
    if chars.next().is_some() {
        format!("{kept}…")
    } else {
        kept
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn context() -> Context {
        Context::new("/work/tree", "/Users/u")
    }

    #[test]
    fn every_payload_shape_names_its_call() {
        let claude = json!({
            "tool_name": "Bash",
            "tool_input": { "command": "cat ~/.ssh/id_ed25519" },
            "cwd": "/work/tree",
        });
        let grok =
            json!({ "toolName": "read_file", "toolInput": "{\"path\":\"~/.aws/credentials\"}" });
        let cursor_shell = json!({ "command": "sudo ls", "cwd": "/work/tree" });
        let cursor_read = json!({ "file_path": "/work/tree/.env" });
        for (payload, rule) in [
            (&claude, Rule::Ssh),
            (&grok, Rule::Credentials),
            (&cursor_shell, Rule::Sudo),
            (&cursor_read, Rule::EnvFile),
        ] {
            match hook_verdict(payload, &context()) {
                Verdict::Refuse(refusal) => assert_eq!(refusal.rule, rule, "{payload}"),
                Verdict::Allow => panic!("allowed {payload}"),
            }
        }
        assert_eq!(
            hook_verdict(
                &json!({ "tool_name": "Bash", "tool_input": { "command": "ls" } }),
                &context()
            ),
            Verdict::Allow
        );
        assert_eq!(
            hook_verdict(&json!({ "session_id": "s" }), &context()),
            Verdict::Allow
        );
    }

    #[test]
    fn a_relative_path_resolves_against_the_payloads_cwd() {
        let payload = json!({
            "tool_name": "Read",
            "tool_input": { "file_path": ".env" },
            "cwd": "/elsewhere/app",
        });
        let Verdict::Refuse(refusal) = hook_verdict(&payload, &context()) else {
            panic!("allowed");
        };
        assert!(
            refusal.reason.contains("/elsewhere/app/.env"),
            "{refusal:?}"
        );
    }

    #[test]
    fn a_refusal_is_found_in_the_error_a_cli_wraps_it_in() {
        let Verdict::Refuse(refusal) = crate::judge_command("sudo true", &context()) else {
            panic!("allowed");
        };
        let wrapped = format!(
            "PreToolUse:Bash hook error: [ot hook]: {}",
            refusal.message()
        );
        assert_eq!(refused_rule(&wrapped), Some(Rule::Sudo));
        assert_eq!(refused_rule("permission denied"), None);
        assert_eq!(
            refused_rule("OpenThrottle refused this: nothing.real: x"),
            None
        );
    }

    #[test]
    fn a_summary_is_one_short_line() {
        assert_eq!(
            call_summary(&json!({ "command": "git push\n  --force" })),
            "git push --force"
        );
        assert_eq!(call_summary(&json!({ "file_path": "/a/.env" })), "/a/.env");
        let long = call_summary(&json!({ "command": "x".repeat(300) }));
        assert_eq!(long.chars().count(), 201);
    }
}
